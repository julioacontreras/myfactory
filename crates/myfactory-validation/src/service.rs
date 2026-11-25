//! Servicio gRPC `ValidationService`.

use std::sync::Arc;

use myfactory_proto::memory::v1::GetProjectRequest;
use myfactory_proto::tracking::v1::StepStatus;
use myfactory_proto::validation::v1::{
    CancelValidationRequest, GetPreviewRequest, GetServiceDataRequest, GetServiceRowsRequest,
    GetValidationRequest, ListValidationsRequest, ListValidationsResponse, MigrateServiceRequest,
    MigrateServiceResponse, Preview, ServiceData, ServiceRows, StartPreviewRequest,
    StartValidationRequest, Validation, validation_service_server::ValidationService,
};
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

use crate::{Context, devdata, preview, store};

pub struct Validator {
    pub ctx: Arc<Context>,
}

fn uuid(v: &str, field: &str) -> Result<Uuid, Status> {
    Uuid::parse_str(v)
        .map_err(|_| Status::invalid_argument(format!("{field} no es un UUID válido")))
}

fn db(e: sqlx::Error) -> Status {
    tracing::error!(error = %e, "error de Postgres");
    Status::internal("error de base de datos")
}

fn data_status(e: devdata::DataError) -> Status {
    match e {
        devdata::DataError::NotFound(m) => Status::not_found(m),
        devdata::DataError::Failed(m) => Status::failed_precondition(m),
    }
}

impl Validator {
    /// Data en develop: el proyecto sin validación en marcha y un nombre de
    /// módulo que sirve como carpeta.
    async fn data_check(&self, project_id: &str, module: &str) -> Result<(), Status> {
        let id = uuid(project_id, "project_id")?;
        let ok = !module.is_empty()
            && module.len() <= 100
            && module
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !ok {
            return Err(Status::invalid_argument("module no es un nombre de módulo"));
        }
        if store::active(&self.ctx.pool, id).await.map_err(db)? {
            return Err(Status::failed_precondition(
                "hay una validación en marcha: su base de datos se ve cuando acabe",
            ));
        }
        Ok(())
    }
}

#[tonic::async_trait]
impl ValidationService for Validator {
    async fn start_validation(
        &self,
        request: Request<StartValidationRequest>,
    ) -> Result<Response<Validation>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        self.ctx
            .memory
            .projects
            .clone()
            .get_project(GetProjectRequest {
                project_id: req.project_id.clone(),
            })
            .await
            .map_err(|s| match s.code() {
                Code::NotFound | Code::InvalidArgument => s,
                _ => Status::unavailable("myfactory-memory no responde"),
            })?;
        let module_ids = req
            .module_ids
            .iter()
            .map(|m| uuid(m, "module_ids"))
            .collect::<Result<Vec<_>, _>>()?;
        let who = if req.requested_by.trim().is_empty() {
            "usuario".to_owned()
        } else {
            req.requested_by.chars().take(100).collect()
        };
        let (row, created) = store::enqueue(&self.ctx.pool, project_id, &module_ids, &who)
            .await
            .map_err(db)?;
        if created {
            self.ctx
                .tracker
                .step(
                    &req.project_id,
                    &row.id.to_string(),
                    if module_ids.len() == 1 {
                        &req.module_ids[0]
                    } else {
                        ""
                    },
                    "validation.queued",
                    StepStatus::Started,
                    format!("Validación en cola (pedida por {who})"),
                )
                .await;
            self.ctx.wake.notify_one();
        }
        Ok(Response::new(row.to_proto(true)))
    }

    async fn get_validation(
        &self,
        request: Request<GetValidationRequest>,
    ) -> Result<Response<Validation>, Status> {
        let id = uuid(&request.into_inner().validation_id, "validation_id")?;
        let row = store::get(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("la validación no existe"))?;
        Ok(Response::new(row.to_proto(true)))
    }

    async fn list_validations(
        &self,
        request: Request<ListValidationsRequest>,
    ) -> Result<Response<ListValidationsResponse>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let module_id = if req.module_id.is_empty() {
            None
        } else {
            Some(uuid(&req.module_id, "module_id")?)
        };
        let limit = match req.limit {
            n if n <= 0 => 20,
            n => i64::from(n).min(200),
        };
        let rows = store::list(&self.ctx.pool, project_id, module_id, limit)
            .await
            .map_err(db)?;
        Ok(Response::new(ListValidationsResponse {
            validations: rows.iter().map(|r| r.to_proto(false)).collect(),
        }))
    }

    async fn cancel_validation(
        &self,
        request: Request<CancelValidationRequest>,
    ) -> Result<Response<Validation>, Status> {
        let id = uuid(&request.into_inner().validation_id, "validation_id")?;
        let row = store::cancel(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("la validación no existe"))?;
        Ok(Response::new(row.to_proto(true)))
    }

    async fn start_preview(
        &self,
        request: Request<StartPreviewRequest>,
    ) -> Result<Response<Preview>, Status> {
        let id = uuid(&request.into_inner().module_id, "module_id")?;
        Ok(Response::new(
            preview::start(&self.ctx, &id.to_string()).await?,
        ))
    }

    async fn get_preview(
        &self,
        request: Request<GetPreviewRequest>,
    ) -> Result<Response<Preview>, Status> {
        let id = uuid(&request.into_inner().module_id, "module_id")?;
        Ok(Response::new(
            preview::get(&self.ctx, &id.to_string()).await?,
        ))
    }

    async fn get_service_data(
        &self,
        request: Request<GetServiceDataRequest>,
    ) -> Result<Response<ServiceData>, Status> {
        let req = request.into_inner();
        let module = req.module.trim().to_owned();
        self.data_check(&req.project_id, &module).await?;
        let body = self
            .ctx
            .devdata
            .tables(&self.ctx.runner, &req.project_id, &module)
            .await
            .map_err(data_status)?;
        Ok(Response::new(ServiceData {
            module,
            data_json: body.to_string(),
        }))
    }

    async fn get_service_rows(
        &self,
        request: Request<GetServiceRowsRequest>,
    ) -> Result<Response<ServiceRows>, Status> {
        let req = request.into_inner();
        let module = req.module.trim().to_owned();
        self.data_check(&req.project_id, &module).await?;
        let body = self
            .ctx
            .devdata
            .rows(
                &self.ctx.runner,
                &req.project_id,
                &module,
                &req.table,
                req.limit,
                req.offset,
            )
            .await
            .map_err(data_status)?;
        Ok(Response::new(ServiceRows {
            rows_json: body.to_string(),
        }))
    }

    async fn migrate_service(
        &self,
        request: Request<MigrateServiceRequest>,
    ) -> Result<Response<MigrateServiceResponse>, Status> {
        let req = request.into_inner();
        let module = req.module.trim().to_owned();
        self.data_check(&req.project_id, &module).await?;
        let sources: Vec<myfactory_dbschema::migrate::Source> =
            serde_json::from_str(&req.sources_json).map_err(|e| {
                Status::invalid_argument(format!("sources_json no se entiende: {e}"))
            })?;
        let body = self
            .ctx
            .devdata
            .migrate(
                &self.ctx.runner,
                &self.ctx.memory,
                &req.project_id,
                &module,
                sources,
            )
            .await
            .map_err(data_status)?;
        Ok(Response::new(MigrateServiceResponse {
            module,
            report_json: body.to_string(),
        }))
    }
}
