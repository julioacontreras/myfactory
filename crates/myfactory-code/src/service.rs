//! Servicio gRPC `CodeService`.

use std::collections::HashSet;
use std::sync::Arc;

use myfactory_proto::code::v1::{
    ApprovePlanRequest, CancelTaskRequest, CreatePlanRequest, GetPlanRequest, ListPlansRequest,
    ListPlansResponse, Plan, RetryTaskRequest, Task, code_service_server::CodeService,
};
use myfactory_proto::memory::v1::{
    GetLlmSettingsRequest, GetModuleRequest, GetProjectRequest, ListFilesRequest, ModuleKind,
};
use myfactory_proto::tracking::v1::StepStatus;
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

use crate::{Ctx, store, tracker};

pub struct Coder {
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

fn who(s: &str) -> String {
    if s.trim().is_empty() {
        "usuario".into()
    } else {
        s.chars().take(100).collect()
    }
}

fn memory_error(s: Status) -> Status {
    match s.code() {
        Code::NotFound | Code::InvalidArgument => s,
        _ => Status::unavailable("myfactory-memory no responde"),
    }
}

impl Coder {
    async fn plan_with_tasks(&self, id: Uuid) -> Result<Plan, Status> {
        let plan = store::get_plan(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("el plan no existe"))?;
        let tasks = store::tasks_of(&self.ctx.pool, id).await.map_err(db)?;
        Ok(plan.to_proto(tasks.iter().map(store::TaskRow::to_proto).collect()))
    }

    async fn task(&self, id: Uuid) -> Result<store::TaskRow, Status> {
        store::get_task(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("la tarea no existe"))
    }

    async fn step(&self, project: &str, job: &str, action: &str, status: StepStatus, msg: String) {
        tracker::record_best_effort(
            &self.ctx.tracker,
            tracker::step(project, job, action, status, msg),
        )
        .await;
    }
}

#[tonic::async_trait]
impl CodeService for Coder {
    async fn create_plan(
        &self,
        request: Request<CreatePlanRequest>,
    ) -> Result<Response<Plan>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let project = self
            .ctx
            .memory
            .projects
            .clone()
            .get_project(GetProjectRequest {
                project_id: req.project_id.clone(),
            })
            .await
            .map_err(memory_error)?
            .into_inner();
        if req.module_id.is_empty() {
            return Err(Status::invalid_argument(
                "module_id es obligatorio: el plan es de un módulo",
            ));
        }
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
            .map_err(memory_error)?
            .into_inner();
        if module.project_id != req.project_id {
            return Err(Status::invalid_argument("el módulo no es de este proyecto"));
        }
        if module.plan_markdown.trim().is_empty() {
            return Err(Status::failed_precondition(
                "el módulo no tiene plan: escríbelo antes de generar",
            ));
        }
        // Un módulo con reglas se escribe desde ellas: tienen que estar
        // aprobadas. Uno que sale de un análisis y sigue vacío necesita
        // primero sus reglas (el código legacy no se copia).
        let files: Vec<String> = self
            .ctx
            .memory
            .workspace
            .clone()
            .list_files(ListFilesRequest {
                project_id: req.project_id.clone(),
                commit: project.head_commit.clone(),
                prefix: module.path.clone(),
                recursive: true,
            })
            .await
            .map_err(memory_error)?
            .into_inner()
            .entries
            .into_iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.path)
            .collect();
        let rules_dir = format!("{}/rules/", module.path);
        let has_rules = files.iter().any(|f| f.starts_with(&rules_dir));
        if has_rules && module.rules_commit.is_empty() {
            return Err(Status::failed_precondition(format!(
                "las reglas de {} no están aprobadas: revísalas y apruébalas antes de generar",
                module.name
            )));
        }
        let empty = files.iter().all(|f| f.ends_with("/.gitkeep"));
        if !has_rules && empty && !module.source_path.is_empty() {
            return Err(Status::failed_precondition(format!(
                "el módulo {} aún no tiene reglas: extráelas de {} y apruébalas antes de generar",
                module.name, module.source_path
            )));
        }
        let kind = match ModuleKind::try_from(module.kind) {
            Ok(ModuleKind::Frontend) => "frontend",
            Ok(ModuleKind::Api) => "api",
            Ok(ModuleKind::Service) => "service",
            _ => "",
        };
        let rules_commit = if has_rules {
            module.rules_commit.clone()
        } else {
            String::new()
        };
        let module_analysis = module
            .analysis
            .as_ref()
            .map(myfactory_rpc::json::struct_to_json);
        // Copia de los ajustes de IA: el plan y sus tareas no cambian de modelo a mitad.
        let settings = self
            .ctx
            .memory
            .projects
            .clone()
            .get_llm_settings(GetLlmSettingsRequest {
                project_id: req.project_id.clone(),
            })
            .await
            .map_err(memory_error)?
            .into_inner();
        let effective = settings
            .effective
            .as_ref()
            .map(myfactory_rpc::json::struct_to_json)
            .unwrap_or_default();
        let (plan, created) = store::create_plan(
            &self.ctx.pool,
            project_id,
            &store::PlanModule {
                id: module_id,
                name: &module.path,
                analysis: module_analysis.as_ref(),
                kind,
                rules_commit: &rules_commit,
            },
            &who(&req.requested_by),
            &module.plan_markdown,
            &project.head_commit,
            &effective,
        )
        .await
        .map_err(db)?;
        if created {
            // El primer paso del trabajo lleva el módulo: los demás lo heredan.
            let mut step = tracker::step(
                &req.project_id,
                &plan.id.to_string(),
                "plan.queued",
                StepStatus::Started,
                format!(
                    "Plan del módulo {} en cola (pedido por {})",
                    module.name,
                    who(&req.requested_by)
                ),
            );
            step.module_id = req.module_id.clone();
            tracker::record_best_effort(&self.ctx.tracker, step).await;
            self.ctx.wake.notify_waiters();
        }
        Ok(Response::new(plan.to_proto(Vec::new())))
    }

    async fn get_plan(&self, request: Request<GetPlanRequest>) -> Result<Response<Plan>, Status> {
        let id = uuid(&request.get_ref().plan_id, "plan_id")?;
        Ok(Response::new(self.plan_with_tasks(id).await?))
    }

    async fn list_plans(
        &self,
        request: Request<ListPlansRequest>,
    ) -> Result<Response<ListPlansResponse>, Status> {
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
        let plans = store::list_plans(&self.ctx.pool, project_id, module_id, limit.into())
            .await
            .map_err(db)?;
        Ok(Response::new(ListPlansResponse {
            plans: plans.iter().map(|p| p.to_proto(Vec::new())).collect(),
        }))
    }

    async fn approve_plan(
        &self,
        request: Request<ApprovePlanRequest>,
    ) -> Result<Response<Plan>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.plan_id, "plan_id")?;
        let plan = store::get_plan(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("el plan no existe"))?;
        if plan.status != "proposed" {
            return Err(Status::failed_precondition(
                "el plan no tiene tareas pendientes de aprobación",
            ));
        }
        let tasks = store::tasks_of(&self.ctx.pool, id).await.map_err(db)?;
        let all: HashSet<i32> = tasks.iter().map(|t| t.seq).collect();
        let approved: HashSet<i32> = if req.approved_seqs.is_empty() {
            all.clone()
        } else {
            req.approved_seqs.iter().copied().collect()
        };
        if let Some(bad) = approved.iter().find(|s| !all.contains(s)) {
            return Err(Status::invalid_argument(format!(
                "la tarea {bad} no existe"
            )));
        }
        // Una tarea aprobada no puede depender de otra que no se aprueba.
        for t in tasks.iter().filter(|t| approved.contains(&t.seq)) {
            if let Some(d) = t.depends_on.iter().find(|d| !approved.contains(d)) {
                return Err(Status::invalid_argument(format!(
                    "la tarea {} depende de la {d}, que no está aprobada",
                    t.seq
                )));
            }
        }
        let seqs: Vec<i32> = approved.iter().copied().collect();
        let n = store::approve(&self.ctx.pool, id, &seqs)
            .await
            .map_err(db)?;
        self.step(
            &plan.project_id.to_string(),
            &plan.id.to_string(),
            "plan.approved",
            StepStatus::Progress,
            format!("{n} tareas aprobadas por {}", who(&req.approved_by)),
        )
        .await;
        self.ctx.wake.notify_waiters();
        Ok(Response::new(self.plan_with_tasks(id).await?))
    }

    async fn retry_task(
        &self,
        request: Request<RetryTaskRequest>,
    ) -> Result<Response<Task>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.task_id, "task_id")?;
        let task = self.task(id).await?;
        if !["blocked", "failed", "cancelled"].contains(&task.status.as_str()) {
            return Err(Status::failed_precondition(
                "solo se reintentan tareas bloqueadas, fallidas o canceladas",
            ));
        }
        let plan = store::get_plan(&self.ctx.pool, task.plan_id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("el plan no existe"))?;
        // Un reintento concede otro presupuesto de tarea completo.
        let extra = myfactory_llm::settings::LlmSettings::from_json(&plan.llm_settings)
            .map(|s| (s.limits.task_cost_usd * 1e6) as i64)
            .unwrap_or(0);
        store::requeue(&self.ctx.pool, id, "", extra)
            .await
            .map_err(db)?;
        store::reopen_plan(&self.ctx.pool, task.plan_id)
            .await
            .map_err(db)?;
        self.step(
            &task.project_id.to_string(),
            &task.id.to_string(),
            "task.retry",
            StepStatus::Progress,
            format!(
                "Tarea {} reintentada por {}",
                task.seq,
                who(&req.requested_by)
            ),
        )
        .await;
        self.ctx.wake.notify_waiters();
        Ok(Response::new(self.task(id).await?.to_proto()))
    }

    async fn cancel_task(
        &self,
        request: Request<CancelTaskRequest>,
    ) -> Result<Response<Task>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.task_id, "task_id")?;
        let task = self.task(id).await?;
        store::request_cancel(&self.ctx.pool, id)
            .await
            .map_err(db)?;
        self.step(
            &task.project_id.to_string(),
            &task.id.to_string(),
            "task.cancel",
            StepStatus::Progress,
            format!(
                "Cancelación de la tarea {} pedida por {}",
                task.seq,
                who(&req.requested_by)
            ),
        )
        .await;
        self.ctx.wake.notify_waiters();
        Ok(Response::new(self.task(id).await?.to_proto()))
    }
}
