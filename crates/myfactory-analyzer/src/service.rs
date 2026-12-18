//! Servicio gRPC `AnalyzerService`.

use std::sync::Arc;

use myfactory_proto::analyzer::v1::{
    Analysis, AnalysisReport, GetAnalysisReportRequest, GetAnalysisRequest,
    GetRulesExtractionRequest, ListAnalysesRequest, ListAnalysesResponse,
    ListRulesExtractionsRequest, ListRulesExtractionsResponse, RulesExtraction,
    StartAnalysisRequest, StartRulesExtractionRequest, StopRulesExtractionRequest,
    analyzer_service_server::AnalyzerService,
};
use myfactory_proto::memory::v1::{GetModuleRequest, GetProjectRequest};
use myfactory_proto::tracking::v1::StepStatus;
use tonic::{Code, Request, Response, Status};

use crate::worker::LEGACY_DIR;
use uuid::Uuid;

use crate::extraction::store as rules_store;
use crate::{Ctx, store, tracker};

pub struct Analyzer {
    pub ctx: Arc<Ctx>,
}

fn uuid(value: &str, field: &str) -> Result<Uuid, Status> {
    Uuid::parse_str(value)
        .map_err(|_| Status::invalid_argument(format!("{field} is not a valid UUID")))
}

/// Carpeta que se analiza: relativa, sin `..`. Vacía = `legacy`.
fn root(path: &str) -> Result<String, Status> {
    let path = path.trim().trim_matches('/');
    if path.is_empty() {
        return Ok(LEGACY_DIR.to_owned());
    }
    let ok = path.len() <= 300
        && !path.contains(['\0', '\\'])
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && p != ".git");
    if !ok {
        return Err(Status::invalid_argument(
            "path is not a valid workspace folder",
        ));
    }
    Ok(path.to_owned())
}

fn db(e: sqlx::Error) -> Status {
    tracing::error!(error = %e, "Postgres error");
    Status::internal("database error")
}

#[tonic::async_trait]
impl AnalyzerService for Analyzer {
    async fn start_analysis(
        &self,
        request: Request<StartAnalysisRequest>,
    ) -> Result<Response<Analysis>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let root = root(&req.path)?;
        // El proyecto debe existir (lo gestiona myfactory-memory).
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
        let requested_by = if req.requested_by.is_empty() {
            "user".to_owned()
        } else {
            req.requested_by.chars().take(100).collect()
        };
        let (row, created) = store::enqueue(&self.ctx.pool, project_id, &root, &requested_by)
            .await
            .map_err(db)?;
        if created {
            tracker::record_best_effort(
                &self.ctx.tracker,
                tracker::step(
                    &req.project_id,
                    &row.id.to_string(),
                    "analysis.queued",
                    StepStatus::Started,
                    format!("Analysis of {root}/ queued (requested by {requested_by})"),
                ),
            )
            .await;
            self.ctx.wake.notify_one();
        }
        Ok(Response::new(row.to_proto()))
    }

    async fn get_analysis(
        &self,
        request: Request<GetAnalysisRequest>,
    ) -> Result<Response<Analysis>, Status> {
        let id = uuid(&request.get_ref().analysis_id, "analysis_id")?;
        let row = store::get(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the analysis does not exist"))?;
        Ok(Response::new(row.to_proto()))
    }

    async fn list_analyses(
        &self,
        request: Request<ListAnalysesRequest>,
    ) -> Result<Response<ListAnalysesResponse>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let limit = match req.page_size {
            n if n <= 0 => 20,
            n => n.min(100),
        };
        let rows = store::list(&self.ctx.pool, project_id, limit.into())
            .await
            .map_err(db)?;
        Ok(Response::new(ListAnalysesResponse {
            analyses: rows.iter().map(store::AnalysisRow::to_proto).collect(),
        }))
    }

    async fn get_analysis_report(
        &self,
        request: Request<GetAnalysisReportRequest>,
    ) -> Result<Response<AnalysisReport>, Status> {
        let id = uuid(&request.get_ref().analysis_id, "analysis_id")?;
        let (pdf, commit, project_id) = store::pdf(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the analysis does not exist"))?;
        let pdf = pdf.ok_or_else(|| Status::not_found("this analysis has no PDF report"))?;
        // Nombre del proyecto para el fichero; si no responde, el id.
        let name = self
            .ctx
            .memory
            .projects
            .clone()
            .get_project(GetProjectRequest {
                project_id: project_id.to_string(),
            })
            .await
            .map(|p| p.into_inner().name)
            .unwrap_or_else(|_| project_id.to_string());
        let slug: String = name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        Ok(Response::new(AnalysisReport {
            file_name: format!("audit-{slug}-{}.pdf", &commit[..commit.len().min(8)]),
            pdf,
        }))
    }

    async fn start_rules_extraction(
        &self,
        request: Request<StartRulesExtractionRequest>,
    ) -> Result<Response<RulesExtraction>, Status> {
        let req = request.into_inner();
        let module_id = uuid(&req.module_id, "module_id")?;
        let module = self
            .ctx
            .memory
            .modules
            .clone()
            .get_module(GetModuleRequest {
                module_id: req.module_id.clone(),
            })
            .await
            .map_err(|s| match s.code() {
                Code::NotFound | Code::InvalidArgument => s,
                _ => Status::unavailable("myfactory-memory is not responding"),
            })?
            .into_inner();
        // Uno importado conserva su código: no tiene reglas de las que generar.
        if module.imported {
            return Err(Status::failed_precondition(format!(
                "module {} was imported without migrating: it keeps its code and has no rules",
                module.name
            )));
        }
        // Un módulo migrado parte de su legacy; uno nuevo, de su plan.
        let migrated = !module.source_path.is_empty() && !module.analysis_id.is_empty();
        if !migrated && myfactory_rules::plan::is_blank(&module.plan_markdown) {
            return Err(Status::failed_precondition(
                "the module has no plan: write it and its rules will come from it",
            ));
        }
        let project_id = uuid(&module.project_id, "project_id")?;
        let requested_by = if req.requested_by.is_empty() {
            "user".to_owned()
        } else {
            req.requested_by.chars().take(100).collect()
        };
        let (row, created) =
            rules_store::enqueue(&self.ctx.pool, project_id, module_id, &requested_by)
                .await
                .map_err(db)?;
        if created {
            tracker::record_best_effort(
                &self.ctx.tracker,
                tracker::step(
                    &module.project_id,
                    &row.id.to_string(),
                    "rules.queued",
                    StepStatus::Started,
                    format!(
                        "Rules extraction of {} queued (requested by {requested_by})",
                        module.name
                    ),
                ),
            )
            .await;
            self.ctx.wake_rules.notify_one();
        }
        Ok(Response::new(row.to_proto()))
    }

    async fn get_rules_extraction(
        &self,
        request: Request<GetRulesExtractionRequest>,
    ) -> Result<Response<RulesExtraction>, Status> {
        let id = uuid(&request.get_ref().extraction_id, "extraction_id")?;
        let row = rules_store::get(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the extraction does not exist"))?;
        Ok(Response::new(row.to_proto()))
    }

    async fn stop_rules_extraction(
        &self,
        request: Request<StopRulesExtractionRequest>,
    ) -> Result<Response<RulesExtraction>, Status> {
        let req = request.into_inner();
        let module_id = uuid(&req.module_id, "module_id")?;
        let by = if req.requested_by.is_empty() {
            "user".to_owned()
        } else {
            req.requested_by.chars().take(100).collect()
        };
        let row = rules_store::stop(&self.ctx.pool, module_id, &by)
            .await
            .map_err(db)?
            .ok_or_else(|| {
                Status::failed_precondition("the module has no queued or running extraction")
            })?;
        tracker::record_best_effort(
            &self.ctx.tracker,
            tracker::step(
                &row.project_id.to_string(),
                &row.id.to_string(),
                "rules.stop",
                StepStatus::Progress,
                format!("Rules extraction stopped by {by}"),
            ),
        )
        .await;
        Ok(Response::new(row.to_proto()))
    }

    async fn list_rules_extractions(
        &self,
        request: Request<ListRulesExtractionsRequest>,
    ) -> Result<Response<ListRulesExtractionsResponse>, Status> {
        let req = request.into_inner();
        let module_id = uuid(&req.module_id, "module_id")?;
        let limit = match req.page_size {
            n if n <= 0 => 20,
            n => n.min(100),
        };
        let rows = rules_store::list(&self.ctx.pool, module_id, limit.into())
            .await
            .map_err(db)?;
        Ok(Response::new(ListRulesExtractionsResponse {
            extractions: rows
                .iter()
                .map(rules_store::ExtractionRow::to_proto)
                .collect(),
        }))
    }
}
