//! Servicio gRPC `ShipService`.

use std::sync::Arc;

use myfactory_proto::memory::v1::{GetProjectRequest, ListModulesRequest};
use myfactory_proto::ship::v1::{
    Deploy, FetchLogsRequest, FetchLogsResponse, GetDeployRequest, GetServiceDataRequest,
    GetServiceRowsRequest, GetShipRequest, ListDeploysRequest, ListDeploysResponse,
    ListShipsRequest, ListShipsResponse, MigrateServiceRequest, MigrateServiceResponse,
    ServiceData, ServiceRows, ShipRun, StartDeployAllRequest, StartDeployAllResponse,
    StartDeployRequest, StartShipRequest, ship_service_server::ShipService,
};
use myfactory_proto::tracking::v1::StepStatus;
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

use crate::{Ctx, store, tracker};

pub struct Shipper {
    pub ctx: Arc<Ctx>,
}

fn uuid(value: &str, field: &str) -> Result<Uuid, Status> {
    Uuid::parse_str(value)
        .map_err(|_| Status::invalid_argument(format!("{field} is not a valid UUID")))
}

fn db(e: sqlx::Error) -> Status {
    tracing::error!(error = %e, "Postgres error");
    Status::internal("database error")
}

impl Shipper {
    /// El proyecto existe (lo gestiona myfactory-memory).
    async fn check_project(&self, project_id: &str) -> Result<(), Status> {
        self.ctx
            .memory
            .projects
            .clone()
            .get_project(GetProjectRequest {
                project_id: project_id.to_owned(),
            })
            .await
            .map_err(|s| match s.code() {
                Code::NotFound | Code::InvalidArgument => s,
                _ => Status::unavailable("myfactory-memory is not responding"),
            })?;
        Ok(())
    }
}

fn data_status(e: crate::servicedb::DataError) -> Status {
    match e {
        crate::servicedb::DataError::NotFound(m) => Status::not_found(m),
        crate::servicedb::DataError::Failed(m) => Status::failed_precondition(m),
    }
}

fn who(s: &str) -> String {
    if s.trim().is_empty() {
        "usuario".to_owned()
    } else {
        s.chars().take(100).collect()
    }
}

#[tonic::async_trait]
impl ShipService for Shipper {
    async fn start_ship(
        &self,
        request: Request<StartShipRequest>,
    ) -> Result<Response<ShipRun>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        self.check_project(&req.project_id).await?;
        let requested_by = who(&req.requested_by);
        // Solo un módulo: debe ser del proyecto.
        let module = if req.module_id.is_empty() {
            None
        } else {
            let m = self
                .ctx
                .memory
                .modules
                .clone()
                .get_module(myfactory_proto::memory::v1::GetModuleRequest {
                    module_id: req.module_id.clone(),
                })
                .await
                .map_err(|s| match s.code() {
                    tonic::Code::NotFound | tonic::Code::InvalidArgument => s,
                    _ => Status::unavailable("myfactory-memory is not responding"),
                })?
                .into_inner();
            if m.project_id != req.project_id {
                return Err(Status::invalid_argument("the module belongs to another project"));
            }
            Some(m)
        };
        let (row, created) = store::enqueue(
            &self.ctx.pool,
            project_id,
            module
                .as_ref()
                .map(|m| uuid(&m.id, "module_id"))
                .transpose()?,
            &requested_by,
        )
        .await
        .map_err(db)?;
        if created {
            tracker::record_best_effort(
                &self.ctx.tracker,
                tracker::step(
                    &req.project_id,
                    &row.id.to_string(),
                    "ship.queued",
                    StepStatus::Started,
                    match &module {
                        Some(m) => {
                            format!("Docker for {} queued (requested by {requested_by})", m.name)
                        }
                        None => {
                            format!("Deployment files queued (requested by {requested_by})")
                        }
                    },
                ),
            )
            .await;
            self.ctx.wake.notify_one();
        }
        Ok(Response::new(row.to_proto()))
    }

    async fn get_ship(
        &self,
        request: Request<GetShipRequest>,
    ) -> Result<Response<ShipRun>, Status> {
        let id = uuid(&request.get_ref().ship_id, "ship_id")?;
        let row = store::get(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the run does not exist"))?;
        Ok(Response::new(row.to_proto()))
    }

    async fn list_ships(
        &self,
        request: Request<ListShipsRequest>,
    ) -> Result<Response<ListShipsResponse>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let limit = match req.page_size {
            n if n <= 0 => 20,
            n => n.min(100),
        };
        let rows = store::list(&self.ctx.pool, project_id, limit.into())
            .await
            .map_err(db)?;
        Ok(Response::new(ListShipsResponse {
            runs: rows.iter().map(store::RunRow::to_proto).collect(),
        }))
    }

    async fn start_deploy(
        &self,
        request: Request<StartDeployRequest>,
    ) -> Result<Response<Deploy>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        self.check_project(&req.project_id).await?;
        if self.ctx.identity.is_none() {
            return Err(Status::failed_precondition(
                "myfactory-ship does not have the age private key (AGE_PRIVATE_KEY_FILE): it cannot decrypt the SSH key",
            ));
        }
        let requested_by = who(&req.requested_by);
        // El módulo: el pedido o, al volver atrás, el del despliegue anterior.
        let mut module_id = req.module_id.clone();
        let rollback_of = if req.rollback_to.is_empty() {
            None
        } else {
            let to = uuid(&req.rollback_to, "rollback_to")?;
            let previous = store::get_deploy(&self.ctx.pool, to)
                .await
                .map_err(db)?
                .ok_or_else(|| Status::not_found("the deployment to roll back to does not exist"))?;
            if previous.project_id != project_id {
                return Err(Status::invalid_argument(
                    "the deployment to roll back to belongs to another project",
                ));
            }
            if previous.status != "succeeded" || previous.release.is_empty() {
                return Err(Status::failed_precondition(
                    "you can only roll back to a deployment that succeeded",
                ));
            }
            let Some(prev_module) = previous.module_id else {
                return Err(Status::failed_precondition(
                    "that deployment predates per-module deployments: deploy the module again",
                ));
            };
            if !module_id.is_empty() && module_id != prev_module.to_string() {
                return Err(Status::invalid_argument(
                    "the deployment to roll back to belongs to another module",
                ));
            }
            module_id = prev_module.to_string();
            Some(to)
        };
        if module_id.is_empty() {
            return Err(Status::invalid_argument(
                "module_id is required: each module is deployed separately",
            ));
        }
        let module = self
            .ctx
            .memory
            .modules
            .clone()
            .get_module(myfactory_proto::memory::v1::GetModuleRequest {
                module_id: module_id.clone(),
            })
            .await
            .map_err(|s| match s.code() {
                tonic::Code::NotFound | tonic::Code::InvalidArgument => s,
                _ => Status::unavailable("myfactory-memory is not responding"),
            })?
            .into_inner();
        if module.project_id != req.project_id {
            return Err(Status::invalid_argument("the module belongs to another project"));
        }
        let (row, created) = store::enqueue_deploy(
            &self.ctx.pool,
            project_id,
            uuid(&module.id, "module_id")?,
            &module.name,
            &requested_by,
            rollback_of,
        )
        .await
        .map_err(db)?;
        if created {
            tracker::record_best_effort(
                &self.ctx.tracker,
                tracker::step(
                    &req.project_id,
                    &row.id.to_string(),
                    "deploy.queued",
                    StepStatus::Started,
                    if rollback_of.is_some() {
                        format!(
                            "Rollback of {} to a previous release queued (requested by {requested_by})",
                            module.name
                        )
                    } else {
                        format!("Deployment of {} queued (requested by {requested_by})", module.name)
                    },
                ),
            )
            .await;
            self.ctx.wake_deploy.notify_one();
        }
        Ok(Response::new(row.to_proto()))
    }

    async fn start_deploy_all(
        &self,
        request: Request<StartDeployAllRequest>,
    ) -> Result<Response<StartDeployAllResponse>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        self.check_project(&req.project_id).await?;
        if self.ctx.identity.is_none() {
            return Err(Status::failed_precondition(
                "myfactory-ship does not have the age private key (AGE_PRIVATE_KEY_FILE): it cannot decrypt the SSH key",
            ));
        }
        let requested_by = who(&req.requested_by);
        let modules = self
            .ctx
            .memory
            .modules
            .clone()
            .list_modules(ListModulesRequest {
                project_id: req.project_id.clone(),
            })
            .await
            .map_err(|_| Status::unavailable("myfactory-memory is not responding"))?
            .into_inner()
            .modules;
        let generated = store::latest_modules(&self.ctx.pool, project_id)
            .await
            .map_err(db)?;
        let mut order = Vec::new();
        let mut skipped = Vec::new();
        for m in modules {
            match generated.get(&m.id) {
                None => skipped.push(format!(
                    "{}: no deployment files (generate its Docker first)",
                    m.name
                )),
                Some(g) if g.skipped => skipped.push(format!(
                    "{}: there is no Docker template for its ecosystem",
                    m.name
                )),
                Some(g) => order.push((store::deploy_rank(&g.kind), m.name.clone(), m.id.clone())),
            }
        }
        if order.is_empty() {
            return Err(Status::failed_precondition(
                "no module has deployment files: generate them first",
            ));
        }
        order.sort();
        let mut deploys = Vec::new();
        for (_, name, id) in order {
            let (row, created) = store::enqueue_deploy(
                &self.ctx.pool,
                project_id,
                uuid(&id, "module_id")?,
                &name,
                &requested_by,
                None,
            )
            .await
            .map_err(db)?;
            if created {
                tracker::record_best_effort(
                    &self.ctx.tracker,
                    tracker::step(
                        &req.project_id,
                        &row.id.to_string(),
                        "deploy.queued",
                        StepStatus::Started,
                        format!(
                            "Deployment of {name} queued, with the rest of the project (requested by {requested_by})"
                        ),
                    ),
                )
                .await;
            }
            deploys.push(row.to_proto());
        }
        self.ctx.wake_deploy.notify_one();
        Ok(Response::new(StartDeployAllResponse { deploys, skipped }))
    }

    async fn get_deploy(
        &self,
        request: Request<GetDeployRequest>,
    ) -> Result<Response<Deploy>, Status> {
        let id = uuid(&request.get_ref().deploy_id, "deploy_id")?;
        let row = store::get_deploy(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the deployment does not exist"))?;
        Ok(Response::new(row.to_proto()))
    }

    async fn list_deploys(
        &self,
        request: Request<ListDeploysRequest>,
    ) -> Result<Response<ListDeploysResponse>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let limit = match req.page_size {
            n if n <= 0 => 20,
            n => n.min(100),
        };
        let module_id = if req.module_id.is_empty() {
            None
        } else {
            Some(uuid(&req.module_id, "module_id")?)
        };
        let rows = store::list_deploys(&self.ctx.pool, project_id, module_id, limit.into())
            .await
            .map_err(db)?;
        Ok(Response::new(ListDeploysResponse {
            deploys: rows.iter().map(store::DeployRow::to_proto).collect(),
        }))
    }

    async fn fetch_logs(
        &self,
        request: Request<FetchLogsRequest>,
    ) -> Result<Response<FetchLogsResponse>, Status> {
        let req = request.into_inner();
        uuid(&req.project_id, "project_id")?;
        uuid(&req.module_id, "module_id")?;
        if self.ctx.identity.is_none() {
            return Err(Status::failed_precondition(
                "myfactory-ship does not have the age private key (AGE_PRIVATE_KEY_FILE): it cannot decrypt the SSH key",
            ));
        }
        let since = match &req.since {
            Some(t) => chrono::DateTime::from_timestamp(t.seconds, t.nanos.max(0) as u32)
                .ok_or_else(|| Status::invalid_argument("invalid since"))?,
            None => chrono::Utc::now() - chrono::TimeDelta::hours(1),
        };
        let max = match req.max_lines {
            n if n <= 0 => 5000,
            n => n.min(20_000) as u32,
        };
        let (module, lines) = crate::deploy::fetch_logs(
            &self.ctx,
            &req.project_id,
            &req.module_id,
            &since.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            max,
        )
        .await
        .map_err(|e| Status::failed_precondition(format!("{e:#}")))?;
        Ok(Response::new(FetchLogsResponse { module, lines }))
    }

    async fn get_service_data(
        &self,
        request: Request<GetServiceDataRequest>,
    ) -> Result<Response<ServiceData>, Status> {
        let req = request.into_inner();
        uuid(&req.project_id, "project_id")?;
        let module = req.module.trim().to_owned();
        let data_json = crate::servicedb::tables(&self.ctx, &req.project_id, &module)
            .await
            .map_err(data_status)?;
        Ok(Response::new(ServiceData { module, data_json }))
    }

    async fn get_service_rows(
        &self,
        request: Request<GetServiceRowsRequest>,
    ) -> Result<Response<ServiceRows>, Status> {
        let req = request.into_inner();
        uuid(&req.project_id, "project_id")?;
        let rows_json = crate::servicedb::rows(
            &self.ctx,
            &req.project_id,
            req.module.trim(),
            &req.table,
            req.limit,
            req.offset,
        )
        .await
        .map_err(data_status)?;
        Ok(Response::new(ServiceRows { rows_json }))
    }

    async fn migrate_service(
        &self,
        request: Request<MigrateServiceRequest>,
    ) -> Result<Response<MigrateServiceResponse>, Status> {
        let req = request.into_inner();
        uuid(&req.project_id, "project_id")?;
        let module = req.module.trim().to_owned();
        let sources: Vec<myfactory_dbschema::migrate::Source> =
            serde_json::from_str(&req.sources_json).map_err(|e| {
                Status::invalid_argument(format!("sources_json cannot be parsed: {e}"))
            })?;
        let report_json = crate::servicedb::migrate(&self.ctx, &req.project_id, &module, sources)
            .await
            .map_err(data_status)?;
        Ok(Response::new(MigrateServiceResponse {
            module,
            report_json,
        }))
    }
}
