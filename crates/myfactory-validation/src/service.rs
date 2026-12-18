//! Servicio gRPC `ValidationService`.

use std::sync::Arc;

use myfactory_proto::memory::v1::GetProjectRequest;
use myfactory_proto::tracking::v1::StepStatus;
use myfactory_proto::validation::v1::{
    CancelValidationRequest, DevSchema, GetPreviewRequest, GetServiceDataRequest,
    GetServiceRowsRequest, GetValidationRequest, ListValidationsRequest, ListValidationsResponse,
    MigrateServiceRequest, MigrateServiceResponse, Preview, ServiceData, ServiceRows,
    StartPreviewRequest, StartValidationRequest, Validation,
    validation_service_server::ValidationService,
};
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

use crate::{Context, devdata, preview, store};

pub struct Validator {
    pub ctx: Arc<Context>,
}

fn uuid(v: &str, field: &str) -> Result<Uuid, Status> {
    Uuid::parse_str(v)
        .map_err(|_| Status::invalid_argument(format!("{field} is not a valid UUID")))
}

fn db(e: sqlx::Error) -> Status {
    tracing::error!(error = %e, "Postgres error");
    Status::internal("database error")
}

/// Por qué `module` no tiene base de datos, según la última validación en
/// la que entró: no compiló, se canceló o falló antes de la fase stack.
pub(crate) fn no_database_reason(module: &str, last: Option<&store::ValidationRow>) -> String {
    let hint = "validate the project with its stack phase";
    let Some(row) = last else {
        return format!("{module} has no database: it has not been validated yet; {hint}");
    };
    let when = row.created_at.format("%Y-%m-%d %H:%M UTC");
    let mo = row
        .result
        .as_ref()
        .and_then(|r| r.modules.iter().find(|m| m.module == module));
    let why = match (row.status.as_str(), mo) {
        (_, Some(m)) if !m.built && !m.build_output.is_empty() => {
            format!("{module} did not build")
        }
        ("cancelled", _) => "it was cancelled".to_owned(),
        ("error", _) if !row.error.is_empty() => format!("it failed: {}", row.error),
        _ => "it did not reach the stack phase".to_owned(),
    };
    format!(
        "{module} has no database: in the last validation ({when}) {why}, so it was not created; fix it and {hint}"
    )
}

impl Validator {
    async fn data_status(&self, project_id: &str, e: devdata::DataError) -> Status {
        match e {
            devdata::DataError::NotFound(m) => Status::not_found(m),
            devdata::DataError::Failed(m) => Status::failed_precondition(m),
            devdata::DataError::NoDatabase(module) => {
                let rows = match uuid(project_id, "project_id") {
                    Ok(id) => store::list(&self.ctx.pool, id, None, 50)
                        .await
                        .unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                // La última en la que entró el módulo.
                let last = rows.iter().find(|r| {
                    r.result
                        .as_ref()
                        .is_some_and(|o| o.modules.iter().any(|m| m.module == module))
                });
                Status::not_found(no_database_reason(&module, last))
            }
        }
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
            return Err(Status::invalid_argument("module is not a module name"));
        }
        if store::active(&self.ctx.pool, id).await.map_err(db)? {
            return Err(Status::failed_precondition(
                "a validation is running: its database will be visible when it finishes",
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
                _ => Status::unavailable("myfactory-memory is not responding"),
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
                    format!("Validation queued (requested by {who})"),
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
            .ok_or_else(|| Status::not_found("the validation does not exist"))?;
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
            .ok_or_else(|| Status::not_found("the validation does not exist"))?;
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
            .await;
        let body = match body {
            Ok(b) => b,
            Err(e) => return Err(self.data_status(&req.project_id, e).await),
        };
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
            .await;
        let body = match body {
            Ok(b) => b,
            Err(e) => return Err(self.data_status(&req.project_id, e).await),
        };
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
                Status::invalid_argument(format!("sources_json cannot be parsed: {e}"))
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
            .await;
        let body = match body {
            Ok(b) => b,
            Err(e) => return Err(self.data_status(&req.project_id, e).await),
        };
        Ok(Response::new(MigrateServiceResponse {
            module,
            report_json: body.to_string(),
        }))
    }

    async fn get_dev_schema(
        &self,
        request: Request<GetServiceDataRequest>,
    ) -> Result<Response<DevSchema>, Status> {
        let req = request.into_inner();
        let module = req.module.trim().to_owned();
        self.data_check(&req.project_id, &module).await?;
        let body = self
            .ctx
            .devdata
            .schema(&self.ctx.runner, &req.project_id, &module)
            .await;
        let (schema, source) = match body {
            Ok(b) => b,
            Err(e) => return Err(self.data_status(&req.project_id, e).await),
        };
        Ok(Response::new(DevSchema {
            module,
            schema_json: schema.to_string(),
            source,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(status: &str, module: Option<(&str, bool, &str)>) -> store::ValidationRow {
        store::ValidationRow {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            module_ids: Vec::new(),
            status: status.into(),
            requested_by: String::new(),
            commit: String::new(),
            error: String::new(),
            stage: String::new(),
            result: module.map(|(m, built, out)| store::Outcome {
                modules: vec![store::ModuleOut {
                    module: m.into(),
                    built,
                    build_output: out.into(),
                    ..Default::default()
                }],
                cases: Vec::new(),
            }),
            passed: 0,
            failed: 0,
            skipped: 0,
            cancel_requested: false,
            created_at: chrono::DateTime::from_timestamp(0, 0).unwrap(),
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn sin_base_de_datos_dice_por_que() {
        assert!(no_database_reason("auth", None).contains("it has not been validated yet"));
        let r = row("failed", Some(("auth", false, "error[E0609]")));
        assert!(no_database_reason("auth", Some(&r)).contains("auth did not build"));
        let r = row("cancelled", Some(("auth", true, "")));
        assert!(no_database_reason("auth", Some(&r)).contains("it was cancelled"));
        let r = row("failed", Some(("auth", true, "")));
        assert!(no_database_reason("auth", Some(&r)).contains("it did not reach the stack phase"));
    }
}
