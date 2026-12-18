//! Servicio gRPC `CodeService`.

use std::collections::HashSet;
use std::sync::Arc;

use myfactory_llm::settings::{LOCAL_PROFILE, LlmSettings};
use myfactory_proto::code::v1::{
    ApprovePlanRequest, BackfillExamplesRequest, BackfillExamplesResponse, CancelTaskRequest,
    CreatePlanRequest, FreeMemoryRequest, FreeMemoryResponse, GetHealthRequest, GetPlanRequest,
    Health, ListPlansRequest, ListPlansResponse, PausePlanRequest, Plan, ResumePlanRequest,
    RetryTaskRequest, ReviewStudentTaskRequest, SetTaskCyclesRequest, SetTaskProfileRequest,
    SplitTaskRequest, StartTaskRequest, StopPlanRequest, Task, code_service_server::CodeService,
};
use myfactory_proto::memory::v1::{
    GetLlmSettingsRequest, GetModuleRequest, GetProjectRequest, ListFilesRequest, ModuleKind,
};
use myfactory_proto::tracking::v1::StepStatus;
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

use crate::{Ctx, store, tracker};

/// Tamaño máximo del cambio pedido con un prompt.
pub const MAX_REQUEST_CHARS: usize = 8000;

/// Comienzo del cambio pedido, para los mensajes.
pub fn preview(request: &str) -> String {
    let line = request.lines().next().unwrap_or_default();
    if line.chars().count() > 80 || request.lines().count() > 1 {
        format!("{}…", line.chars().take(80).collect::<String>())
    } else {
        line.to_owned()
    }
}

pub struct Coder {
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

fn who(s: &str) -> String {
    if s.trim().is_empty() {
        "user".into()
    } else {
        s.chars().take(100).collect()
    }
}

fn memory_error(s: Status) -> Status {
    match s.code() {
        Code::NotFound | Code::InvalidArgument => s,
        _ => Status::unavailable("myfactory-memory is not responding"),
    }
}

impl Coder {
    async fn plan_with_tasks(&self, id: Uuid) -> Result<Plan, Status> {
        let plan = store::get_plan(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the plan does not exist"))?;
        let tasks = store::tasks_of(&self.ctx.pool, id).await.map_err(db)?;
        Ok(plan.to_proto(tasks.iter().map(store::TaskRow::to_proto).collect()))
    }

    async fn task(&self, id: Uuid) -> Result<store::TaskRow, Status> {
        store::get_task(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the task does not exist"))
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
                "module_id is required: the plan belongs to a module",
            ));
        }
        let module_id = uuid(&req.module_id, "module_id")?;
        // Cambio pedido con un prompt: se planifica sobre el código que ya
        // tiene el módulo.
        let request = req.request.trim().to_owned();
        if request.chars().count() > MAX_REQUEST_CHARS {
            return Err(Status::invalid_argument(format!(
                "the requested change is too long (maximum {MAX_REQUEST_CHARS} characters)"
            )));
        }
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
            return Err(Status::invalid_argument("the module does not belong to this project"));
        }
        // Todo módulo se escribe desde sus reglas (salen de su plan o de su
        // legacy): tienen que existir y estar aprobadas.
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
        if !has_rules {
            let from = if module.source_path.is_empty() {
                "its plan".to_owned()
            } else {
                format!("{} and its plan", module.source_path)
            };
            return Err(Status::failed_precondition(format!(
                "module {} has no rules yet: they are written from {from}; review and approve them before generating",
                module.name
            )));
        }
        if module.rules_commit.is_empty() {
            return Err(Status::failed_precondition(format!(
                "the rules of {} are not approved: review and approve them before generating",
                module.name
            )));
        }
        if !request.is_empty()
            && !store::module_has_done_plan(&self.ctx.pool, module_id)
                .await
                .map_err(db)?
        {
            let why = match store::module_unfinished_plan(&self.ctx.pool, module_id)
                .await
                .map_err(db)?
            {
                Some((status, left)) if status == "running" || status == "paused" => format!(
                    "its plan has not finished yet ({left} tasks not integrated): finish it in Modules (retry the blocked ones) and then request changes"
                ),
                Some(_) => "its plan is awaiting approval: approve it in Modules and, when it finishes, request changes".to_owned(),
                None => "generate the module first and then request changes".to_owned(),
            };
            return Err(Status::failed_precondition(format!(
                "module {} has no code yet: {why}",
                module.name
            )));
        }
        let kind = match ModuleKind::try_from(module.kind) {
            Ok(ModuleKind::Frontend) => "frontend",
            Ok(ModuleKind::Api) => "api",
            Ok(ModuleKind::Service) => "service",
            _ => "",
        };
        let rules_commit = module.rules_commit.clone();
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
            &store::PlanSource {
                plan_markdown: &module.plan_markdown,
                request: &request,
            },
            &project.head_commit,
            &effective,
        )
        .await
        .map_err(db)?;
        if !created && plan.request != request {
            return Err(Status::failed_precondition(format!(
                "module {} already has a plan being planned: wait for it to finish",
                module.name
            )));
        }
        if created {
            // El primer paso del trabajo lleva el módulo: los demás lo heredan.
            let mut step = tracker::step(
                &req.project_id,
                &plan.id.to_string(),
                "plan.queued",
                StepStatus::Started,
                if request.is_empty() {
                    format!(
                        "Plan for module {} queued (requested by {})",
                        module.name,
                        who(&req.requested_by)
                    )
                } else {
                    format!(
                        "Change to {} queued (requested by {}): {}",
                        module.name,
                        who(&req.requested_by),
                        preview(&request)
                    )
                },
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
            .ok_or_else(|| Status::not_found("the plan does not exist"))?;
        if plan.status != "proposed" {
            return Err(Status::failed_precondition(
                "the plan has no tasks pending approval",
            ));
        }
        let tasks = store::tasks_of(&self.ctx.pool, id).await.map_err(db)?;
        // Tras parar el plan, las que estaban en marcha tardan en soltarse.
        if tasks
            .iter()
            .any(|t| matches!(t.status.as_str(), "running" | "verifying"))
        {
            return Err(Status::failed_precondition(
                "some tasks are still stopping: wait for them to finish stopping",
            ));
        }
        // Las integradas (de antes de parar el plan) ya están hechas.
        let done: HashSet<i32> = tasks
            .iter()
            .filter(|t| t.status == "integrated")
            .map(|t| t.seq)
            .collect();
        let all: HashSet<i32> = tasks
            .iter()
            .filter(|t| t.status == "proposed")
            .map(|t| t.seq)
            .collect();
        let approved: HashSet<i32> = if req.approved_seqs.is_empty() {
            all.clone()
        } else {
            req.approved_seqs.iter().copied().collect()
        };
        if let Some(bad) = approved.iter().find(|s| !all.contains(s)) {
            return Err(Status::invalid_argument(format!(
                "task {bad} does not exist"
            )));
        }
        // Una tarea aprobada no puede depender de otra que no se aprueba.
        for t in tasks.iter().filter(|t| approved.contains(&t.seq)) {
            if let Some(d) = t
                .depends_on
                .iter()
                .find(|d| !approved.contains(d) && !done.contains(d))
            {
                return Err(Status::invalid_argument(format!(
                    "task {} depends on task {d}, which is not approved",
                    t.seq
                )));
            }
        }
        if let Some((seq, c)) = req.max_cycles.iter().find(|(_, c)| !(1..=20).contains(*c)) {
            return Err(Status::invalid_argument(format!(
                "task {seq} has {c} cycles: they must be from 1 to 20"
            )));
        }
        if let Some(seq) = req.max_cycles.keys().find(|s| !all.contains(s)) {
            return Err(Status::invalid_argument(format!(
                "task {seq} is not pending approval"
            )));
        }
        let max_cycles: std::collections::HashMap<i32, i32> = req
            .max_cycles
            .iter()
            .filter(|(s, _)| approved.contains(s))
            .map(|(s, c)| (*s, *c))
            .collect();
        let seqs: Vec<i32> = approved.iter().copied().collect();
        let n = store::approve(&self.ctx.pool, id, &seqs, &max_cycles)
            .await
            .map_err(db)?;
        self.step(
            &plan.project_id.to_string(),
            &plan.id.to_string(),
            "plan.approved",
            StepStatus::Progress,
            format!("{n} tasks approved by {}", who(&req.approved_by)),
        )
        .await;
        self.ctx.wake.notify_waiters();
        Ok(Response::new(self.plan_with_tasks(id).await?))
    }

    async fn stop_plan(&self, request: Request<StopPlanRequest>) -> Result<Response<Plan>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.plan_id, "plan_id")?;
        let plan = store::get_plan(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the plan does not exist"))?;
        let Some((back, stopping)) = store::stop_plan(&self.ctx.pool, id).await.map_err(db)? else {
            return Err(Status::failed_precondition(
                "only a running, paused or finished plan can be stopped",
            ));
        };
        self.step(
            &plan.project_id.to_string(),
            &plan.id.to_string(),
            "plan.stopped",
            StepStatus::Progress,
            if stopping > 0 {
                format!(
                    "Plan stopped by {}: {back} tasks are pending again and {stopping} are stopping",
                    who(&req.stopped_by)
                )
            } else {
                format!(
                    "Plan stopped by {}: {back} tasks are pending approval again",
                    who(&req.stopped_by)
                )
            },
        )
        .await;
        Ok(Response::new(self.plan_with_tasks(id).await?))
    }

    async fn pause_plan(
        &self,
        request: Request<PausePlanRequest>,
    ) -> Result<Response<Plan>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.plan_id, "plan_id")?;
        let plan = store::get_plan(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the plan does not exist"))?;
        if !store::pause_plan(&self.ctx.pool, id).await.map_err(db)? {
            return Err(Status::failed_precondition(
                "only a running plan can be paused",
            ));
        }
        let running = store::tasks_of(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .iter()
            .filter(|t| matches!(t.status.as_str(), "running" | "verifying"))
            .count();
        self.step(
            &plan.project_id.to_string(),
            &plan.id.to_string(),
            "plan.paused",
            StepStatus::Progress,
            if running > 0 {
                format!(
                    "Plan paused by {}: no more tasks are started; {running} running ones will finish",
                    who(&req.paused_by)
                )
            } else {
                format!(
                    "Plan paused by {}: no more tasks are started",
                    who(&req.paused_by)
                )
            },
        )
        .await;
        Ok(Response::new(self.plan_with_tasks(id).await?))
    }

    async fn resume_plan(
        &self,
        request: Request<ResumePlanRequest>,
    ) -> Result<Response<Plan>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.plan_id, "plan_id")?;
        let plan = store::get_plan(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the plan does not exist"))?;
        if !store::resume_plan(&self.ctx.pool, id).await.map_err(db)? {
            return Err(Status::failed_precondition(
                "only a paused plan can be resumed",
            ));
        }
        self.step(
            &plan.project_id.to_string(),
            &plan.id.to_string(),
            "plan.resumed",
            StepStatus::Progress,
            format!("Plan resumed by {}", who(&req.resumed_by)),
        )
        .await;
        self.ctx.wake.notify_waiters();
        Ok(Response::new(self.plan_with_tasks(id).await?))
    }

    async fn start_task(
        &self,
        request: Request<StartTaskRequest>,
    ) -> Result<Response<Task>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.task_id, "task_id")?;
        let task = self.task(id).await?;
        if task.status != "skipped" {
            return Err(Status::failed_precondition(
                "only tasks that were not approved can be started",
            ));
        }
        if task.split_requested {
            return Err(Status::failed_precondition("the task is being split"));
        }
        // Sus dependencias tienen que estar hechas o en camino.
        let tasks = store::tasks_of(&self.ctx.pool, task.plan_id)
            .await
            .map_err(db)?;
        let started = ["integrated", "queued", "running", "verifying"];
        if let Some(d) = task.depends_on.iter().find(|d| {
            !tasks
                .iter()
                .any(|t| t.seq == **d && started.contains(&t.status.as_str()))
        }) {
            return Err(Status::failed_precondition(format!(
                "task {} depends on task {d}, which is neither integrated nor running: start task {d} first",
                task.seq
            )));
        }
        store::requeue(&self.ctx.pool, id, "", 0)
            .await
            .map_err(db)?;
        store::reopen_plan(&self.ctx.pool, task.plan_id)
            .await
            .map_err(db)?;
        self.step(
            &task.project_id.to_string(),
            &task.id.to_string(),
            "task.queued",
            StepStatus::Progress,
            format!(
                "Task {} started by {}",
                task.seq,
                who(&req.requested_by)
            ),
        )
        .await;
        self.ctx.wake.notify_waiters();
        Ok(Response::new(self.task(id).await?.to_proto()))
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
                "only blocked, failed or cancelled tasks can be retried",
            ));
        }
        if task.split_requested {
            return Err(Status::failed_precondition("the task is being split"));
        }
        if req.max_cycles != 0 && !(1..=20).contains(&req.max_cycles) {
            return Err(Status::invalid_argument(
                "a retry's cycles go from 1 to 20",
            ));
        }
        let plan = store::get_plan(&self.ctx.pool, task.plan_id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("the plan does not exist"))?;
        // Un reintento concede otro presupuesto de tarea completo.
        let extra = myfactory_llm::settings::LlmSettings::from_json(&plan.llm_settings)
            .map(|s| (s.limits.task_cost_usd * 1e6) as i64)
            .unwrap_or(0);
        if req.max_cycles > 0 {
            store::set_max_cycles(&self.ctx.pool, id, req.max_cycles)
                .await
                .map_err(db)?;
        }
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
            if req.max_cycles > 0 {
                format!(
                    "Task {} retried by {} with {} cycles",
                    task.seq,
                    who(&req.requested_by),
                    req.max_cycles
                )
            } else {
                format!(
                    "Task {} retried by {}",
                    task.seq,
                    who(&req.requested_by)
                )
            },
        )
        .await;
        self.ctx.wake.notify_waiters();
        Ok(Response::new(self.task(id).await?.to_proto()))
    }

    async fn set_task_cycles(
        &self,
        request: Request<SetTaskCyclesRequest>,
    ) -> Result<Response<Task>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.task_id, "task_id")?;
        if !(1..=20).contains(&req.max_cycles) {
            return Err(Status::invalid_argument("cycles go from 1 to 20"));
        }
        let task = self.task(id).await?;
        match task.status.as_str() {
            "proposed" => {
                return Err(Status::failed_precondition(
                    "the cycles of a proposed task are chosen when approving the plan",
                ));
            }
            "integrated" | "split" => {
                return Err(Status::failed_precondition(
                    "the task has already finished: its cycles cannot be changed",
                ));
            }
            _ => {}
        }
        store::set_max_cycles(&self.ctx.pool, id, req.max_cycles)
            .await
            .map_err(db)?;
        self.step(
            &task.project_id.to_string(),
            &task.id.to_string(),
            "task.cycles",
            StepStatus::Progress,
            format!(
                "Task {}: {} cycles, by {}",
                task.seq,
                req.max_cycles,
                who(&req.requested_by)
            ),
        )
        .await;
        Ok(Response::new(self.task(id).await?.to_proto()))
    }

    async fn set_task_profile(
        &self,
        request: Request<SetTaskProfileRequest>,
    ) -> Result<Response<Task>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.task_id, "task_id")?;
        let task = self.task(id).await?;
        if matches!(task.status.as_str(), "integrated" | "split") {
            return Err(Status::failed_precondition(
                "the task has already finished: its model cannot be changed",
            ));
        }
        let profile = req.profile.trim();
        if !profile.is_empty() {
            // Tiene que ser un perfil de los ajustes del proyecto, y no el
            // local: el Student solo entra por sus propias condiciones.
            let plan = store::get_plan(&self.ctx.pool, task.plan_id)
                .await
                .map_err(db)?
                .ok_or_else(|| Status::not_found("the task's plan does not exist"))?;
            let settings = LlmSettings::from_json(&plan.llm_settings)
                .map_err(|e| Status::internal(e.to_string()))?;
            if profile == LOCAL_PROFILE || !settings.profiles.contains_key(profile) {
                return Err(Status::invalid_argument(format!(
                    "invalid profile: {profile}"
                )));
            }
        }
        store::set_profile_override(&self.ctx.pool, id, profile)
            .await
            .map_err(db)?;
        self.step(
            &task.project_id.to_string(),
            &task.id.to_string(),
            "task.profile",
            StepStatus::Progress,
            format!(
                "Task {}: {}, by {}",
                task.seq,
                if profile.is_empty() {
                    "profile from the settings".to_owned()
                } else {
                    format!("perfil {profile}")
                },
                who(&req.requested_by)
            ),
        )
        .await;
        Ok(Response::new(self.task(id).await?.to_proto()))
    }

    async fn review_student_task(
        &self,
        request: Request<ReviewStudentTaskRequest>,
    ) -> Result<Response<Task>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.task_id, "task_id")?;
        let task = self.task(id).await?;
        let note = req.note.trim();
        let by = who(&req.requested_by);
        if !store::decide_student(&self.ctx.pool, id, req.approve, note, &by)
            .await
            .map_err(db)?
        {
            return Err(Status::failed_precondition(format!(
                "task {} is not awaiting Student review (it is {})",
                task.seq, task.status
            )));
        }
        let what = if req.approve {
            "approved the Student's work: it is checked on main and integrated"
        } else {
            "rejected the Student's work: Claude programs it"
        };
        self.step(
            &task.project_id.to_string(),
            &task.id.to_string(),
            "task.student_review",
            StepStatus::Progress,
            if note.is_empty() {
                format!("Task {}: {by} {what}", task.seq)
            } else {
                format!("Task {}: {by} {what}. Reason: {note}", task.seq)
            },
        )
        .await;
        Ok(Response::new(self.task(id).await?.to_proto()))
    }

    async fn get_health(
        &self,
        _request: Request<GetHealthRequest>,
    ) -> Result<Response<Health>, Status> {
        Ok(Response::new(
            crate::health::health(&self.ctx).await.map_err(db)?,
        ))
    }

    async fn backfill_examples(
        &self,
        request: Request<BackfillExamplesRequest>,
    ) -> Result<Response<BackfillExamplesResponse>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        if self.ctx.distill.is_none() {
            return Err(Status::unavailable("myfactory-distill is not configured"));
        }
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
        let collect = myfactory_llm::settings::LlmSettings::from_json(&effective)
            .map(|s| s.distill.collect)
            .unwrap_or(false);
        if !collect {
            return Err(Status::failed_precondition(
                "the project does not let its tasks train: enable distill.collect in its AI settings",
            ));
        }
        let tasks = store::integrated_from_rules(&self.ctx.pool, project_id)
            .await
            .map_err(db)?;
        let n = tasks.len() as i32;
        let ctx = self.ctx.clone();
        tokio::spawn(async move {
            let (new, dup, skipped) = crate::student::backfill(&ctx, project_id, tasks).await;
            tracker::record_best_effort(
                &ctx.tracker,
                tracker::step(
                    &project_id.to_string(),
                    "",
                    "distill.backfill",
                    StepStatus::Succeeded,
                    format!(
                        "Examples from already integrated tasks: {new} new, {dup} already there and \
                         {skipped} tasks not usable (they touch more than src/ops/ and its tests)"
                    ),
                ),
            )
            .await;
        });
        Ok(Response::new(BackfillExamplesResponse { tasks: n }))
    }

    async fn free_memory(
        &self,
        _request: Request<FreeMemoryRequest>,
    ) -> Result<Response<FreeMemoryResponse>, Status> {
        let summary = crate::cleanup::free_memory(&self.ctx)
            .await
            .map_err(|e| Status::unavailable(format!("could not free memory: {e:#}")))?;
        Ok(Response::new(FreeMemoryResponse { summary }))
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
                "Cancellation of task {} requested by {}",
                task.seq,
                who(&req.requested_by)
            ),
        )
        .await;
        self.ctx.wake.notify_waiters();
        Ok(Response::new(self.task(id).await?.to_proto()))
    }

    async fn split_task(
        &self,
        request: Request<SplitTaskRequest>,
    ) -> Result<Response<Task>, Status> {
        let req = request.into_inner();
        let id = uuid(&req.task_id, "task_id")?;
        let task = self.task(id).await?;
        if task.split_requested {
            return Err(Status::failed_precondition("the task is already being split"));
        }
        if !store::SPLITTABLE.contains(&task.status.as_str()) {
            return Err(Status::failed_precondition(
                "an integrated or already split task cannot be split",
            ));
        }
        let hint: String = req.hint.trim().chars().take(2000).collect();
        if !store::request_split(&self.ctx.pool, id, &hint)
            .await
            .map_err(db)?
        {
            return Err(Status::failed_precondition(
                "the task changed state: try again",
            ));
        }
        let running = ["running", "verifying"].contains(&task.status.as_str());
        self.step(
            &task.project_id.to_string(),
            &task.id.to_string(),
            "task.split",
            StepStatus::Progress,
            format!(
                "{} requested splitting task {}{}",
                who(&req.requested_by),
                task.seq,
                if running { ": it is stopped first" } else { "" }
            ),
        )
        .await;
        self.ctx.wake.notify_waiters();
        Ok(Response::new(self.task(id).await?.to_proto()))
    }
}
