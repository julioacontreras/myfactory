//! Servicio gRPC `ShipService`.

use std::sync::Arc;

use myfactory_proto::memory::v1::GetProjectRequest;
use myfactory_proto::ship::v1::{
    Deploy, GetDeployRequest, GetShipRequest, ListDeploysRequest, ListDeploysResponse,
    ListShipsRequest, ListShipsResponse, ShipRun, StartDeployRequest, StartShipRequest,
    ship_service_server::ShipService,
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
        .map_err(|_| Status::invalid_argument(format!("{field} no es un UUID válido")))
}

fn db(e: sqlx::Error) -> Status {
    tracing::error!(error = %e, "error de Postgres");
    Status::internal("error de base de datos")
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
                _ => Status::unavailable("myfactory-memory no responde"),
            })?;
        Ok(())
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
        let (row, created) = store::enqueue(&self.ctx.pool, project_id, &requested_by)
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
                    format!("Ficheros de despliegue en cola (pedido por {requested_by})"),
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
            .ok_or_else(|| Status::not_found("la ejecución no existe"))?;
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
                "myfactory-ship no tiene la clave privada age (AGE_PRIVATE_KEY_FILE): no puede descifrar la clave SSH",
            ));
        }
        let requested_by = who(&req.requested_by);
        let (row, created) = store::enqueue_deploy(&self.ctx.pool, project_id, &requested_by)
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
                    format!("Despliegue en cola (pedido por {requested_by})"),
                ),
            )
            .await;
            self.ctx.wake_deploy.notify_one();
        }
        Ok(Response::new(row.to_proto()))
    }

    async fn get_deploy(
        &self,
        request: Request<GetDeployRequest>,
    ) -> Result<Response<Deploy>, Status> {
        let id = uuid(&request.get_ref().deploy_id, "deploy_id")?;
        let row = store::get_deploy(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("el despliegue no existe"))?;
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
        let rows = store::list_deploys(&self.ctx.pool, project_id, limit.into())
            .await
            .map_err(db)?;
        Ok(Response::new(ListDeploysResponse {
            deploys: rows.iter().map(store::DeployRow::to_proto).collect(),
        }))
    }
}
