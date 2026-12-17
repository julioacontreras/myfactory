//! Trabajadores de la cola: el planificador y las tareas.
//!
//! Ciclo de una tarea: worktree de escritura → programador → comprobaciones
//! en el sandbox → revisión con LLM → integración en main. Si las
//! comprobaciones o la revisión fallan, la tarea vuelve al programador con el
//! motivo; tras dos rechazos sube de perfil (si está permitido). Si agota un
//! límite (ciclos, turnos, coste, tiempo), queda bloqueada para revisión
//! humana. Si la integración da conflicto, vuelve a la cola para repetirse
//! sobre el commit nuevo.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::FutureExt;
use myfactory_llm::Message;
use myfactory_llm::settings::{LOCAL_PROFILE, LlmSettings};
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, GetLlmSettingsRequest, GetModuleRequest, IntegrateRequest,
    ListFilesRequest, ReadFilesRequest, ReleaseWorktreeRequest, WorktreeMode,
    integrate_response::Result as IntegrateResult,
};
use myfactory_proto::tracking::v1::StepStatus;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::agents::{self, Attempt, ToolCtx};
use crate::llmcall::{CallError, Caller, Job};
use crate::rules;
use crate::store::{self, PlanRow, TaskRow};
use crate::student;
use crate::tools::Workspace;
use crate::{Ctx, cleanup, sandbox, tracker};
use myfactory_readme as readme;

/// Tamaño máximo del diff que ve el verificador.
const MAX_DIFF: usize = 150_000;

async fn record(
    ctx: &Ctx,
    project: &str,
    job: &str,
    action: &str,
    status: StepStatus,
    msg: impl Into<String>,
    commit: &str,
) {
    let mut step = tracker::step(project, job, action, status, msg);
    step.commit = commit.to_owned();
    tracker::record_best_effort(&ctx.tracker, step).await;
}

/// Carpeta actual del módulo del plan. El módulo puede haberse renombrado
/// desde que se creó el plan: se pregunta a myfactory-memory y, si cambió, se
/// actualiza la copia del plan.
pub async fn module_dir(ctx: &Ctx, plan: &mut PlanRow) -> anyhow::Result<String> {
    let Some(module_id) = plan.module_id else {
        return Ok(plan.module_name.clone());
    };
    let module = ctx
        .memory
        .modules
        .clone()
        .get_module(GetModuleRequest {
            module_id: module_id.to_string(),
        })
        .await
        .map_err(|s| match s.code() {
            tonic::Code::NotFound => anyhow::anyhow!("el módulo del plan ya no existe"),
            _ => anyhow::anyhow!("myfactory-memory: {}", s.message()),
        })?
        .into_inner();
    if module.path != plan.module_name {
        store::set_plan_module_name(&ctx.pool, plan.id, &module.path).await?;
        plan.module_name = module.path.clone();
    }
    Ok(module.path)
}

// --- Planificador ----------------------------------------------------------------

pub async fn planner_loop(ctx: Arc<Ctx>, mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut failed: Vec<Uuid> = Vec::new();
    loop {
        match store::next_planning(&ctx.pool, &failed).await {
            Ok(Some(plan)) => {
                let id = plan.id;
                if let Err(e) = run_plan(&ctx, plan).await {
                    // No debería pasar (run_plan guarda sus errores); se evita repetirlo.
                    tracing::error!(error = format!("{e:#}"), "fallo al planificar");
                    failed.push(id);
                }
                continue;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "no se pudo leer la cola de planes"),
        }
        tokio::select! {
            _ = ctx.wake.notified() => {}
            _ = tokio::time::sleep(ctx.config.poll_interval) => {}
            _ = stop.changed() => return,
        }
    }
}

// --- Quebrar tareas ---------------------------------------------------------------

/// Quiebra las tareas pedidas en cuanto están paradas (las que estaban en
/// marcha, cuando el runner las suelta).
pub async fn splitter_loop(ctx: Arc<Ctx>, mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut failed: Vec<Uuid> = Vec::new();
    loop {
        match store::next_split(&ctx.pool, &failed).await {
            Ok(Some(task)) => {
                let id = task.id;
                if let Err(e) = split_task(&ctx, task).await {
                    // No debería pasar (split_task guarda sus errores); se evita repetirlo.
                    tracing::error!(error = format!("{e:#}"), "fallo al quebrar una tarea");
                    failed.push(id);
                }
                continue;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "no se pudo leer las tareas por quebrar"),
        }
        tokio::select! {
            _ = ctx.wake.notified() => {}
            _ = tokio::time::sleep(ctx.config.poll_interval) => {}
            _ = stop.changed() => return,
        }
    }
}

async fn split_task(ctx: &Arc<Ctx>, task: TaskRow) -> anyhow::Result<()> {
    let (project, job) = (task.project_id.to_string(), task.id.to_string());
    if task.status == "integrated" {
        // La revisión la aprobó antes de que llegara a pararse.
        store::clear_split(&ctx.pool, task.id, "").await?;
        record(
            ctx,
            &project,
            &job,
            "task.split.failed",
            StepStatus::Progress,
            format!(
                "La tarea {} se integró antes de pararse: no se quiebra",
                task.seq
            ),
            "",
        )
        .await;
        return Ok(());
    }
    record(
        ctx,
        &project,
        &job,
        "task.split.start",
        StepStatus::Progress,
        format!("Quebrando la tarea {} en subtareas", task.seq),
        "",
    )
    .await;
    // Por qué no salió (solo si se sabe: una bloqueada o fallida lo dice).
    let problem = if ["blocked", "failed"].contains(&task.status.as_str()) {
        task.status_reason.clone()
    } else {
        String::new()
    };
    let result = async {
        let mut plan = store::get_plan(&ctx.pool, task.plan_id)
            .await
            .map_err(|e| CallError::Other(e.into()))?
            .ok_or_else(|| CallError::Other(anyhow::anyhow!("el plan de la tarea no existe")))?;
        module_dir(ctx, &mut plan).await.map_err(CallError::Other)?;
        let settings = LlmSettings::from_json(&plan.llm_settings)
            .map_err(|e| CallError::Other(anyhow::anyhow!("ajustes de IA no válidos: {e}")))?;
        // Los ficheros del módulo tal como están ahora en main.
        let files = ctx
            .memory
            .workspace
            .clone()
            .list_files(ListFilesRequest {
                project_id: project.clone(),
                commit: String::new(),
                prefix: plan.module_name.clone(),
                recursive: true,
            })
            .await
            .map(|r| {
                r.into_inner()
                    .entries
                    .into_iter()
                    .filter(|e| !e.is_dir)
                    .map(|e| e.path)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let choice = settings.choose("plan")?;
        // Lo que cuesta quebrarla se carga a la tarea original.
        let mut caller = Caller {
            ctx: ctx.clone(),
            project_id: task.project_id,
            job: Job::Task(task.id),
            job_budget_micros: (settings.limits.task_cost_usd * 1e6) as i64,
            spent_micros: 0,
            settings,
        };
        // Lo que ya hay en los ficheros de la tarea: sin esto, quien la quiebra
        // solo ve nombres y redacta como pendiente lo que ya está escrito.
        let current = current_contents(ctx, &project, &task.files, &files).await;
        let prompt = agents::split_prompt(
            &plan.module_name,
            &task,
            &files,
            &current,
            &problem,
            &task.split_hint,
        );
        let module = plan.module_name.clone();
        agents::plan(&mut caller, &choice, agents::SPLIT_SYSTEM, prompt, |t| {
            agents::check_split(t)?;
            agents::check_module_files(t, &module)
        })
        .await
    }
    .await;
    match result {
        Ok(subs) => match store::split(&ctx.pool, &task, &subs).await? {
            Some(seqs) => {
                record(
                    ctx,
                    &project,
                    &job,
                    "task.split.done",
                    StepStatus::Succeeded,
                    format!(
                        "Tarea {} quebrada en las tareas {}",
                        task.seq,
                        seqs.iter()
                            .map(|s| s.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    "",
                )
                .await;
                ctx.wake.notify_waiters();
            }
            None => {
                store::clear_split(&ctx.pool, task.id, &task.status_reason).await?;
            }
        },
        Err(e) => {
            let msg = format!("No se pudo quebrar: {e}");
            store::clear_split(&ctx.pool, task.id, &msg).await?;
            record(
                ctx,
                &project,
                &job,
                "task.split.failed",
                StepStatus::Failed,
                format!("Tarea {}: {msg}", task.seq),
                "",
            )
            .await;
            ctx.wake.notify_waiters();
        }
    }
    Ok(())
}

/// Endpoints de una api que este plan implementa: los elegidos en
/// `rules/endpoints.json` (se guardan en el plan). Devuelve los nuevos, los
/// que no estaban en un plan anterior en marcha o terminado; vacío si no hay
/// ninguno nuevo (se vuelve a planificar todo lo elegido).
async fn choose_endpoints(
    ctx: &Ctx,
    plan: &PlanRow,
    set: &myfactory_rules::RuleSet,
) -> anyhow::Result<BTreeSet<String>> {
    let chosen: Vec<String> = set
        .selected()
        .endpoint_operations()
        .map(|o| o.id.clone())
        .collect();
    if chosen.is_empty() {
        anyhow::bail!(
            "no hay ningún endpoint elegido: marca en el paso Plan los endpoints que quieres implementar"
        );
    }
    store::set_plan_endpoints(&ctx.pool, plan.id, &chosen).await?;
    let before: BTreeSet<String> = match plan.module_id {
        Some(m) => store::implemented_endpoints(&ctx.pool, m, plan.id)
            .await?
            .into_iter()
            .collect(),
        None => BTreeSet::new(),
    };
    let new: BTreeSet<String> = chosen.into_iter().filter(|e| !before.contains(e)).collect();
    if before.is_empty() {
        // El primer plan: todo lo elegido es nuevo, sin separar.
        return Ok(BTreeSet::new());
    }
    Ok(new)
}

async fn run_plan(ctx: &Arc<Ctx>, mut plan: PlanRow) -> anyhow::Result<()> {
    let (project, job) = (plan.project_id.to_string(), plan.id.to_string());
    let began = std::time::Instant::now();
    record(
        ctx,
        &project,
        &job,
        "plan.start",
        StepStatus::Started,
        "Planificando las tareas",
        &plan.base_commit,
    )
    .await;
    let dir = module_dir(ctx, &mut plan).await.map_err(CallError::Other);
    let result = async {
        dir?;
        let settings = LlmSettings::from_json(&plan.llm_settings)
            .map_err(|e| CallError::Other(anyhow::anyhow!("ajustes de IA no válidos: {e}")))?;
        // Módulo escrito desde reglas: sus reglas, su stack y, en un
        // `service`, lo que sale de las reglas sin LLM (contrato, tipos,
        // reglas compiladas, esqueleto), generado antes de planificar.
        let mut listing_commit = plan.base_commit.clone();
        let mut rules_context = String::new();
        // Todo sale de las reglas: no hace falta el planificador.
        let mut nothing_left = false;
        // Un cambio pedido con un prompt trabaja sobre el código ya integrado:
        // no se regenera nada y siempre hace falta el planificador.
        let change = !plan.request.trim().is_empty();
        if !plan.rules_commit.is_empty() {
            let (mut files, mut set) =
                rules::load(ctx, &project, &plan.base_commit, &plan.module_name)
                    .await
                    .map_err(CallError::Other)?;
            // Un service (gRPC) o una api (HTTP): su código sale de las reglas.
            let generated = matches!(plan.module_kind.as_str(), "service" | "api");
            // Una api solo implementa los endpoints elegidos en el paso Plan
            // (rules/endpoints.json); el plan solo planifica los nuevos.
            let mut new_endpoints = BTreeSet::new();
            if plan.module_kind == "api" && !change {
                let chosen = choose_endpoints(ctx, &plan, &set)
                    .await
                    .map_err(CallError::Other)?;
                new_endpoints = chosen;
                set = set.selected();
                files = set.to_files();
                files.remove(myfactory_rules::ENDPOINTS);
            }
            if generated && !change {
                let (commit, written) =
                    rules::write_generated(ctx, &project, &job, &plan.module_name, &set)
                        .await
                        .map_err(CallError::Other)?;
                listing_commit = commit;
                record(
                    ctx,
                    &project,
                    &job,
                    "plan.codegen",
                    StepStatus::Progress,
                    format!(
                        "Código generado desde las reglas ({written} ficheros): tipos, reglas, \
                         decisiones, flujos, tablas y servidor en {}/src/generated",
                        plan.module_name
                    ),
                    &listing_commit,
                )
                .await;
            }
            rules_context = format!(
                "<stack>\nTipo del módulo: {}\n{}\n</stack>\n\n<reglas>\n{}</reglas>\n\n",
                plan.module_kind,
                rules::stack(&plan.module_kind, &plan.module_name),
                rules::prompt(&files)
            );
            if generated
                && !change
                && let Some(p) = rules::pending(&plan.module_name, &set, &new_endpoints)
            {
                rules_context.push_str(&format!("<generado>\n{}</generado>\n\n", p.text));
                nothing_left = p.nothing;
            }
        }
        // La base tal como quedará para las tareas (ya regenerada). Si no
        // compila o no pasa sus tests, el plan empieza por arreglarla: si no,
        // cada tarea chocaría con errores que no son suyos.
        let base = plan_base(ctx, &project, &job, &listing_commit, &plan.module_name).await;
        if let Some(why) = base
            .as_ref()
            .and_then(|b| agents::generated_is_broken(&plan.module_name, b))
        {
            return Err(CallError::Other(anyhow::anyhow!(why)));
        }
        if let Some(base) = &base {
            rules_context.push_str(&agents::broken_base_for_planner(base));
        }
        // Los servicios internos a los que puede llamar: su contrato gRPC.
        rules_context.push_str(
            &rules::services(
                ctx,
                &project,
                &listing_commit,
                &plan.module_name,
                &plan.module_kind,
            )
            .await,
        );
        // El planificador ve los ficheros de su módulo; el resto del
        // repositorio lo consultan los programadores con sus herramientas.
        let files = ctx
            .memory
            .workspace
            .clone()
            .list_files(ListFilesRequest {
                project_id: project.clone(),
                commit: listing_commit.clone(),
                prefix: plan.module_name.clone(),
                recursive: true,
            })
            .await
            .map(|r| {
                r.into_inner()
                    .entries
                    .into_iter()
                    .filter(|e| !e.is_dir)
                    .map(|e| e.path)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let analysis = plan
            .module_analysis
            .clone()
            .unwrap_or(serde_json::Value::Null);
        let choice = settings.choose("plan")?;
        // Con el Student, la implementación y los tests van en tareas
        // distintas (docs/patch-student.md).
        let student = settings.distill.use_student;
        let mut caller = Caller {
            ctx: ctx.clone(),
            project_id: plan.project_id,
            job: Job::Plan(plan.id),
            job_budget_micros: (settings.limits.task_cost_usd * 1e6) as i64,
            spent_micros: 0,
            settings,
        };
        let (system, prompt) = if change {
            (
                agents::CHANGE_SYSTEM.to_owned(),
                agents::change_prompt(&plan.module_name, &plan.request, &files, &rules_context),
            )
        } else {
            (
                agents::planner_system(student),
                agents::planner_prompt(
                    &plan.module_name,
                    &plan.plan_markdown,
                    &analysis,
                    &files,
                    &rules_context,
                ),
            )
        };
        let repair = base
            .as_ref()
            .map(|b| agents::base_repair_task(&plan.module_name, b));
        if nothing_left {
            return Ok::<_, CallError>(repair.into_iter().collect());
        }
        record(
            ctx,
            &project,
            &job,
            "plan.planner",
            StepStatus::Progress,
            format!(
                "El planificador divide {} en tareas con {} ({} ficheros del módulo)",
                if change { "el cambio" } else { "el plan" },
                choice.model,
                files.len()
            ),
            "",
        )
        .await;
        let tasks = agents::plan(&mut caller, &choice, &system, prompt, |_| Ok(())).await?;
        agents::check_module_files(&tasks, &plan.module_name)
            .map_err(|e| CallError::Other(anyhow::anyhow!(e)))?;
        let tasks = match repair {
            Some(r) => agents::with_repair_first(r, tasks),
            None => tasks,
        };
        Ok::<_, CallError>(tasks)
    }
    .await;
    match result {
        Ok(tasks) => {
            store::propose(&ctx.pool, &plan, &tasks).await?;
            let ms = began.elapsed().as_millis() as i64;
            if let Err(e) = store::set_planning_time(&ctx.pool, plan.id, ms).await {
                tracing::error!(error = %e, "no se pudo guardar el tiempo de la planificación");
            }
            record(
                ctx,
                &project,
                &job,
                "plan.proposed",
                StepStatus::Succeeded,
                if tasks.is_empty() {
                    "Todo el código sale de las reglas: no hay tareas para el programador. \
                     Aprueba el plan para cerrarlo."
                        .to_owned()
                } else {
                    format!("{} tareas propuestas: esperan aprobación", tasks.len())
                },
                &plan.base_commit,
            )
            .await;
        }
        Err(e) => {
            let msg = e.to_string();
            store::set_plan_status(&ctx.pool, plan.id, "failed", &msg).await?;
            record(
                ctx,
                &project,
                &job,
                "plan.failed",
                StepStatus::Failed,
                format!("No se pudo planificar: {msg}"),
                &plan.base_commit,
            )
            .await;
        }
    }
    Ok(())
}

/// Comprueba el módulo en `commit` antes de planificar. Devuelve el informe
/// solo si falla por el código; si no se pudo comprobar (sandbox caído, sin
/// worktree), se planifica igual y la tarea lo volverá a mirar al empezar.
async fn plan_base(
    ctx: &Arc<Ctx>,
    project: &str,
    job: &str,
    commit: &str,
    module_dir: &str,
) -> Option<sandbox::CheckReport> {
    let wt = match ctx
        .memory
        .workspace
        .clone()
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: project.to_owned(),
            mode: WorktreeMode::Read as i32,
            base_commit: commit.to_owned(),
            holder: tracker::SERVICE.to_owned(),
            job_id: job.to_owned(),
            ttl_seconds: 3600,
        })
        .await
    {
        Ok(r) => r.into_inner(),
        Err(s) => {
            tracing::warn!(error = %s.message(), "sin worktree para comprobar la base del plan");
            return None;
        }
    };
    let probe = if module_dir.is_empty() {
        "_".to_owned()
    } else {
        format!("{module_dir}/_")
    };
    let report = ctx
        .sandbox
        .check(sandbox::CheckRequest {
            project_id: project,
            task_id: job,
            worktree: std::path::Path::new(&wt.path),
            changed: &[probe],
        })
        .await;
    let _ = ctx
        .memory
        .workspace
        .clone()
        .release_worktree(ReleaseWorktreeRequest {
            worktree_id: wt.id.clone(),
        })
        .await;
    sandbox::cleanup(&ctx.config.sandbox_root, project, job);
    if report.passed || report.infra_error {
        if report.infra_error {
            tracing::warn!(note = %report.note, "no se pudo comprobar la base del plan");
        }
        return None;
    }
    record(
        ctx,
        project,
        job,
        "plan.base",
        StepStatus::Progress,
        format!(
            "El módulo ya no pasa sus comprobaciones: {}. El plan empieza por una tarea que lo \
             arregla",
            report.failures()
        ),
        commit,
    )
    .await;
    Some(report)
}

/// Escribe el README.md del módulo de un plan terminado (sin LLM, desde el
/// código integrado) y lo integra. Si alguien lo editó y quitó la marca, no
/// lo toca.
async fn write_readme(ctx: Arc<Ctx>, plan_id: Uuid) {
    let mut plan = match store::get_plan(&ctx.pool, plan_id).await {
        Ok(Some(p)) => p,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(error = %e, "no se pudo leer el plan para el README");
            return;
        }
    };
    let (project, job) = (plan.project_id.to_string(), plan.id.to_string());
    let module = match module_dir(&ctx, &mut plan).await {
        Ok(m) if !m.is_empty() => m,
        Ok(_) => return,
        Err(e) => {
            tracing::warn!(
                error = format!("{e:#}"),
                "no se encontró el módulo para el README"
            );
            return;
        }
    };
    let kind = plan.module_kind.clone();
    let result = rules::commit_in_worktree(
        &ctx,
        &project,
        &job,
        &format!("docs: README.md de {module}"),
        |root| readme::write(root, &module, &kind),
    )
    .await;
    match result {
        Ok((commit, 1)) => {
            record(
                &ctx,
                &project,
                &job,
                "plan.readme",
                StepStatus::Succeeded,
                format!("README.md generado: {module}/README.md"),
                &commit,
            )
            .await
        }
        Ok(_) => {}
        Err(e) => {
            record(
                &ctx,
                &project,
                &job,
                "plan.readme",
                StepStatus::Failed,
                format!("No se pudo generar el README.md: {e:#}"),
                "",
            )
            .await
        }
    }
}

/// Pide a myfactory-ship el Docker del módulo de un plan que terminó bien.
/// Si no responde, se registra y se sigue: se puede pedir desde su página.
async fn request_docker(ctx: &Ctx, plan_id: Uuid) {
    let Some(ship) = ctx.ship.clone() else { return };
    let plan = match store::get_plan(&ctx.pool, plan_id).await {
        Ok(Some(p)) if p.status == "done" => p,
        _ => return,
    };
    let (project, job) = (plan.project_id.to_string(), plan.id.to_string());
    let Some(module_id) = plan.module_id else {
        return;
    };
    let result = ship
        .clone()
        .start_ship(myfactory_proto::ship::v1::StartShipRequest {
            project_id: project.clone(),
            requested_by: "myfactory-code".into(),
            module_id: module_id.to_string(),
        })
        .await;
    let (status, message) = match result {
        Ok(r) if r.get_ref().module_id == module_id.to_string() => (
            StepStatus::Succeeded,
            "Docker del módulo pedido a Ship (Dockerfile y compose, con sus bases de datos)"
                .to_owned(),
        ),
        Ok(_) => (
            StepStatus::Failed,
            "Ship ya estaba generando otra cosa: pide el Docker del módulo desde su página"
                .to_owned(),
        ),
        Err(e) => (
            StepStatus::Failed,
            format!(
                "No se pudo pedir el Docker del módulo a Ship: {}",
                e.message()
            ),
        ),
    };
    record(ctx, &project, &job, "plan.docker", status, message, "").await;
}

// --- Despacho de tareas ----------------------------------------------------------

fn overlaps(a: &[String], b: &[String]) -> bool {
    let set: BTreeSet<&String> = a.iter().collect();
    b.iter().any(|f| set.contains(f))
}

/// Toma tareas listas respetando el límite global, el del proyecto y que no
/// toquen los mismos ficheros que otra en marcha del mismo proyecto.
/// Principio del motivo de las tareas que esperan disco o memoria.
pub const WAITING: &str = "esperando recursos";

/// Si la máquina tiene disco y memoria para empezar otra tarea.
#[derive(Default)]
struct Gate {
    /// El motivo con el que esperan ahora las tareas (`None` si no esperan).
    waiting: Option<String>,
}

impl Gate {
    /// `None` si se puede empezar; si no, el motivo. Antes de rendirse limpia
    /// (como mucho cada `cleanup::MIN_GAP`) y vuelve a medir.
    async fn check(&mut self, ctx: &Ctx) -> Option<String> {
        let short = ctx.sandbox.shortfall()?;
        if cleanup::recently_cleaned() {
            return Some(short);
        }
        tracing::warn!(motivo = %short, "faltan recursos para empezar tareas: se limpia");
        cleanup::free_space(ctx).await;
        ctx.sandbox.shortfall()
    }
}

pub async fn dispatch_loop(ctx: Arc<Ctx>, mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut running: JoinSet<()> = JoinSet::new();
    let mut settings_cache: HashMap<Uuid, u32> = HashMap::new();
    let mut gate = Gate::default();
    // Las copias del sandbox que dejó el reinicio las borra la primera vuelta
    // de `cleanup::hygiene_loop`, nada más arrancar.
    // Al arrancar, el README.md de los módulos con un plan terminado (los que
    // terminaron antes de que existiera, o con el generador de antes).
    match store::latest_done_plans(&ctx.pool).await {
        Ok(ids) => {
            for id in ids {
                tokio::spawn(write_readme(ctx.clone(), id));
            }
        }
        Err(e) => tracing::warn!(error = %e, "no se pudieron leer los planes terminados"),
    }
    loop {
        while running.try_join_next().is_some() {}
        match store::finish_plans(&ctx.pool).await {
            // Cada plan que termina deja el README.md de su módulo al día y
            // pide su Docker (Dockerfile y compose, con sus bases de datos).
            Ok(done) => {
                for id in done {
                    let ctx = ctx.clone();
                    tokio::spawn(async move {
                        write_readme(ctx.clone(), id).await;
                        request_docker(&ctx, id).await;
                    });
                }
            }
            Err(e) => tracing::warn!(error = %e, "no se pudieron cerrar los planes terminados"),
        }
        let capacity = ctx
            .config
            .max_concurrent_tasks
            .saturating_sub(running.len());
        if capacity > 0
            && let Err(e) =
                dispatch(&ctx, capacity, &mut running, &mut settings_cache, &mut gate).await
        {
            tracing::warn!(error = format!("{e:#}"), "no se pudo despachar tareas");
        }
        tokio::select! {
            _ = ctx.wake.notified() => {}
            _ = tokio::time::sleep(ctx.config.poll_interval) => {}
            Some(_) = running.join_next(), if !running.is_empty() => {}
            _ = stop.changed() => {
                running.abort_all();
                return;
            }
        }
    }
}

async fn dispatch(
    ctx: &Arc<Ctx>,
    mut capacity: usize,
    running: &mut JoinSet<()>,
    parallel_cache: &mut HashMap<Uuid, u32>,
    gate: &mut Gate,
) -> anyhow::Result<()> {
    let ready = store::ready_tasks(&ctx.pool, 50).await?;
    if ready.is_empty() {
        return Ok(());
    }
    // Sin disco o memoria para un build, las tareas esperan en la cola con
    // el motivo a la vista, y arrancan solas cuando hay sitio.
    match gate.check(ctx).await {
        Some(reason) => {
            let ids: Vec<Uuid> = ready.iter().map(|t| t.id).collect();
            store::set_waiting_reason(&ctx.pool, &ids, &reason, WAITING).await?;
            if gate.waiting.as_deref() != Some(reason.as_str()) {
                if gate.waiting.is_none() {
                    for t in &ready {
                        record(
                            ctx,
                            &t.project_id.to_string(),
                            &t.id.to_string(),
                            "task.waiting",
                            StepStatus::Progress,
                            format!("Tarea {} en espera: {reason}", t.seq),
                            "",
                        )
                        .await;
                    }
                }
                tracing::warn!(motivo = %reason, "las tareas esperan recursos");
                gate.waiting = Some(reason);
            }
            return Ok(());
        }
        None if gate.waiting.take().is_some() => {
            tracing::info!("vuelve a haber recursos: se despachan las tareas");
            store::clear_waiting_reason(&ctx.pool, WAITING).await?;
        }
        None => {}
    }
    let mut active = store::active_tasks(&ctx.pool).await?;
    for task in ready {
        if capacity == 0 {
            break;
        }
        let limit = match parallel_cache.get(&task.plan_id) {
            Some(l) => *l,
            None => {
                let l = store::get_plan(&ctx.pool, task.plan_id)
                    .await?
                    .and_then(|p| LlmSettings::from_json(&p.llm_settings).ok())
                    .map(|s| s.limits.parallel_tasks.max(1))
                    .unwrap_or(1);
                parallel_cache.insert(task.plan_id, l);
                l
            }
        };
        let same_project: Vec<&TaskRow> = active
            .iter()
            .filter(|t| t.project_id == task.project_id)
            .collect();
        if same_project.len() as u32 >= limit
            || same_project.iter().any(|t| overlaps(&t.files, &task.files))
        {
            continue;
        }
        if !store::start_task(&ctx.pool, task.id).await? {
            continue;
        }
        capacity -= 1;
        active.push(task.clone());
        let ctx = ctx.clone();
        running.spawn(async move {
            let (id, project) = (task.id, task.project_id);
            // Un pánico no puede dejar la tarea en marcha para siempre: se
            // convierte en un fallo con su motivo (y se puede reintentar).
            let result = std::panic::AssertUnwindSafe(run_task(&ctx, task))
                .catch_unwind()
                .await
                .unwrap_or_else(|p| {
                    let what = p
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_owned())
                        .or_else(|| p.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "pánico sin mensaje".into());
                    Err(anyhow::anyhow!("error interno de myfactory-code: {what}"))
                });
            if let Err(e) = result {
                let msg = format!("{e:#}");
                tracing::error!(task = %id, error = %msg, "la tarea falló");
                let _ = store::set_task_status(&ctx.pool, id, "failed", &msg).await;
                record(
                    &ctx,
                    &project.to_string(),
                    &id.to_string(),
                    "task.failed",
                    StepStatus::Failed,
                    format!("La tarea falló: {msg}"),
                    "",
                )
                .await;
            }
            ctx.wake.notify_waiters();
        });
    }
    Ok(())
}

// --- Una tarea --------------------------------------------------------------------

/// Cómo terminó la tarea (para cerrar el worktree).
enum Outcome {
    Integrated,
    Requeued,
    Stopped,
}

/// Los ajustes de IA del proyecto tal como están ahora. `None` si
/// myfactory-memory no contesta: entonces vale la copia del plan.
async fn current_settings(ctx: &Ctx, project: &str) -> Option<LlmSettings> {
    let r = ctx
        .memory
        .projects
        .clone()
        .get_llm_settings(GetLlmSettingsRequest {
            project_id: project.to_owned(),
        })
        .await;
    let effective = match r {
        Ok(r) => r.into_inner().effective,
        Err(e) => {
            tracing::warn!(error = %e.message(), "sin los ajustes actuales del proyecto: vale la copia del plan");
            return None;
        }
    };
    let json = myfactory_rpc::json::struct_to_json(effective.as_ref()?);
    LlmSettings::from_json(&json)
        .inspect_err(|e| tracing::warn!(error = %e, "ajustes actuales del proyecto ilegibles"))
        .ok()
}

async fn run_task(ctx: &Arc<Ctx>, task: TaskRow) -> anyhow::Result<()> {
    let (project, job) = (task.project_id.to_string(), task.id.to_string());
    let plan = store::get_plan(&ctx.pool, task.plan_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("el plan de la tarea no existe"))?;
    // La carpeta en la que escribe la tarea es la actual del módulo.
    let mut plan = plan;
    module_dir(ctx, &mut plan).await?;
    let settings = LlmSettings::from_json(&plan.llm_settings)?;
    // El Student se decide con el proyecto de ahora, no con la copia del plan.
    let settings = match current_settings(ctx, &project).await {
        Some(current) => settings.with_student_of(&current),
        None => settings,
    };
    let limits = settings.limits.clone();
    let purpose = format!("code_{}", task.complexity);
    // El perfil elegido a mano para esta tarea, si lo hay y sigue existiendo.
    let pick = |profile: &str| match profile {
        "" => settings.choose(&purpose),
        p => settings
            .choose_profile(&purpose, p)
            .or_else(|_| settings.choose(&purpose)),
    };
    let mut applied_override = task.profile_override.clone();
    let mut choice = pick(&applied_override)?;
    let review_choice = settings.choose("review")?;
    // Los ciclos elegidos al aprobarla o, si no, el límite del proyecto.
    let mut max_cycles = if task.max_cycles > 0 {
        task.max_cycles as u32
    } else {
        limits.cycles_per_task.max(1)
    };
    store::set_task_model(&ctx.pool, task.id, &choice.profile, &choice.model).await?;
    // El primer paso de la tarea lleva el módulo: los demás lo heredan.
    let mut start = tracker::step(
        &project,
        &job,
        "task.start",
        StepStatus::Started,
        format!(
            "Tarea {}: {} ({}, {})",
            task.seq, task.title, choice.profile, choice.model
        ),
    );
    start.module_id = plan.module_id.map(|m| m.to_string()).unwrap_or_default();
    tracker::record_best_effort(&ctx.tracker, start).await;

    let timeout = Duration::from_secs(u64::from(limits.task_timeout_minutes) * 60);
    let wt = ctx
        .memory
        .workspace
        .clone()
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: project.clone(),
            mode: WorktreeMode::Write as i32,
            base_commit: String::new(),
            holder: tracker::SERVICE.to_owned(),
            job_id: job.clone(),
            ttl_seconds: (timeout.as_secs() + 1800) as i32,
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudo pedir el worktree: {}", s.message()))?
        .into_inner();

    // Cancelación: se consulta la base de datos cada pocos segundos.
    let cancel = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (ctx, cancel, id) = (ctx.clone(), cancel.clone(), task.id);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(3)).await;
                if store::cancel_requested(&ctx.pool, id)
                    .await
                    .unwrap_or(false)
                {
                    cancel.store(true, Ordering::SeqCst);
                    return;
                }
            }
        })
    };

    let mut caller = Caller {
        ctx: ctx.clone(),
        project_id: task.project_id,
        job: Job::Task(task.id),
        job_budget_micros: (limits.task_cost_usd * 1e6) as i64 + task.extra_budget_micros,
        spent_micros: task.cost_micros,
        settings: settings.clone(),
    };
    // Con reglas: el stack del tipo, rules/ y proto/ de solo lectura, y las
    // reglas que cita la tarea, que tienen que acabar en el código.
    let from_rules = !plan.rules_commit.is_empty();
    let stack = if from_rules {
        rules::stack(&plan.module_kind, &plan.module_name)
    } else {
        String::new()
    };
    let mut cited: Vec<&str> = vec![task.title.as_str(), task.description.as_str()];
    cited.extend(task.acceptance.iter().map(String::as_str));
    let rule_ids = if from_rules {
        rules::ids_in(&cited)
    } else {
        Vec::new()
    };
    let brief = agents::task_brief(
        &plan.module_name,
        &task.title,
        &task.description,
        &task.files,
        &task.acceptance,
        &stack,
    );
    // Los contratos de los servicios internos, tal como están en main.
    let services = rules::services(ctx, &project, "", &plan.module_name, &plan.module_kind).await;
    let mut brief = if services.is_empty() {
        brief
    } else {
        format!("{brief}\n\n{}", services.trim_end())
    };
    let mut workspace = Workspace::new(&wt.path).writable_in(&plan.module_name);
    if from_rules {
        workspace = workspace.protect(&rules::protected(&plan.module_name));
    }
    let mut tools_ctx = ToolCtx {
        ctx: ctx.clone(),
        project_id: project.clone(),
        task_id: job.clone(),
        workspace,
    };
    // El Student (perfil local): solo tareas bajas de un módulo con reglas
    // que tocan un único fichero de src/ops/, con el permiso del proyecto y
    // una versión activa. Si la versión es Patch Student (`fn`), además la
    // tarea tiene que nombrar una sola función pendiente y no pedir tests
    // (docs/patch-student.md). Si algo falla al prepararlo, sigue como
    // siempre.
    let mut student_run: Option<student::Run> = None;
    if task.complexity == "low"
        && task.profile_override.is_empty()
        && task.student_review.is_none()
        && from_rules
        && settings.distill.use_student
        && ctx.providers.get("local").is_some()
        && let Some(op) = student::single_op(&plan.module_name, &task.files)
        && let Ok(local) = settings.choose_profile(&choice.purpose, LOCAL_PROFILE)
        && let Some(active) = student::active_version(ctx).await
    {
        let text = student::TaskText {
            title: task.title.clone(),
            description: task.description.clone(),
            acceptance: task.acceptance.clone(),
        };
        let path = student::op_path(&plan.module_name, &op);
        let built = student::build_input(
            ctx,
            &project,
            &wt.base_commit,
            &plan.module_name,
            &plan.module_kind,
            &text,
            &op,
        )
        .await;
        // Patch Student: la función que rellena, su entrada y el fichero de
        // partida. Las tareas que no son para él van con Claude.
        let picked = match built {
            Err(e) => {
                tracing::warn!(error = %e, task = %task.id, "no se pudo armar el contexto del Student");
                None
            }
            Ok((input, base)) if active.format == "fn" => {
                let current = std::fs::read_to_string(tools_ctx.workspace.root().join(&path))
                    .unwrap_or_default();
                match student::pick_fn(&input, &current) {
                    Ok((target, fn_input)) => Some((fn_input, base, target, current)),
                    Err(why) => {
                        record(
                            ctx,
                            &project,
                            &job,
                            "task.student_skip",
                            StepStatus::Progress,
                            format!("No la programa el Student: {why}"),
                            "",
                        )
                        .await;
                        None
                    }
                }
            }
            Ok((input, base)) => Some((input, base, String::new(), String::new())),
        };
        if let Some((input, base, target, current)) = picked {
            let what = if target.is_empty() {
                path.clone()
            } else {
                format!("`{target}` en {path}")
            };
            record(
                ctx,
                &project,
                &job,
                "task.student",
                StepStatus::Progress,
                format!(
                    "Programa el Student (versión {}, {}): {what}",
                    active.version, local.model
                ),
                "",
            )
            .await;
            choice = local;
            if let Err(e) =
                store::set_task_model(&ctx.pool, task.id, &choice.profile, &choice.model).await
            {
                tracing::warn!(error = %e, "no se pudo guardar el modelo de la tarea");
            }
            if let Err(e) = store::set_student_tried(&ctx.pool, task.id).await {
                tracing::warn!(error = %e, "no se pudo marcar la tarea del Student");
            }
            student_run = Some(student::Run {
                op,
                path,
                model_version_id: active.id,
                version: active.version,
                input,
                base,
                last_output: String::new(),
                rejection: None,
                give_up: None,
                target,
                current,
            });
        }
    }
    // Intentos del Student rechazados (los corrige quien programe después).
    let mut student_failures: Vec<String> = Vec::new();
    let mut conversation = vec![Message::user_text(brief.clone())];
    let mut deadline = tokio::time::Instant::now() + timeout;
    let mut rejections = 0u32;
    // Por qué volvió al programador la última vez (para el motivo del bloqueo).
    let mut last_problem = String::new();

    let outcome: anyhow::Result<Outcome> = async {
        // La base, antes de cambiar nada. Si el módulo ya no pasa sus
        // comprobaciones (p. ej. el código escrito a mano no casa con el
        // recién regenerado), la tarea empieza sabiéndolo y el revisor acepta
        // los arreglos; si no, cada ciclo choca con errores que no son suyos.
        // El build en frío se pagaría igual en la primera comprobación: este
        // deja la caché del sandbox caliente para las siguientes.
        let stage = std::time::Instant::now();
        let base = tools_ctx.baseline(&plan.module_name).await;
        stage_time(ctx, task.id, store::Stage::Checks, stage).await;
        if base.out_of_disk() {
            return back_to_queue(ctx, &task, &base.note).await;
        }
        if base.infra_error {
            return block(ctx, &task, &base.note).await;
        }
        if !base.passed
            && let Some(why) = agents::generated_is_broken(&plan.module_name, &base)
        {
            return block(ctx, &task, &why).await;
        }
        if !base.passed {
            record(
                ctx,
                &project,
                &job,
                "task.base",
                StepStatus::Progress,
                format!(
                    "El módulo ya no pasa sus comprobaciones antes de empezar: {}. La tarea \
                     empieza por arreglarlo",
                    base.failures()
                ),
                "",
            )
            .await;
            let note = agents::broken_base(&plan.module_name, &base);
            agents::push_user_text(&mut conversation, note.clone());
            brief.push_str("\n\n");
            brief.push_str(&note);
        }
        // Modo supervisado: la persona ya decidió sobre el trabajo del Student.
        if let Some(sr) = task.student_review.as_ref() {
            if sr.approved() {
                if let Some(r) =
                    apply_student(ctx, &task, &plan, &settings, &purpose, &wt.id, &mut tools_ctx, &rule_ids, sr)
                        .await?
                {
                    return Ok(r);
                }
                // Ya no pasa sobre main: Claude parte de ese fichero.
                agents::push_user_text(
                    &mut conversation,
                    format!(
                        "El fichero {} lo escribió el Student y una persona lo aprobó, pero ya no \
                         pasa las comprobaciones sobre el main de ahora. Está escrito en el \
                         worktree: corrígelo.",
                        sr.path
                    ),
                );
            } else if sr.decision == "rejected" && !sr.note.trim().is_empty() {
                agents::push_user_text(
                    &mut conversation,
                    format!(
                        "Una persona rechazó la versión del Student de esta tarea ({}). Su \
                         motivo: {}",
                        sr.path,
                        sr.note.trim()
                    ),
                );
            }
        }
        let mut cycle = 0u32;
        loop {
            cycle += 1;
            // Los ciclos se pueden cambiar con la tarea en marcha: el límite
            // nuevo cuenta desde el ciclo siguiente.
            if let Some(n) = store::max_cycles(&ctx.pool, task.id).await? {
                max_cycles = n as u32;
            }
            if cycle > max_cycles {
                break;
            }
            // Lo mismo con el perfil: si lo cambian, vale desde este ciclo.
            let wanted = store::profile_override(&ctx.pool, task.id).await?;
            if wanted != applied_override {
                applied_override = wanted;
                choice = pick(&applied_override)?;
                store::set_task_model(&ctx.pool, task.id, &choice.profile, &choice.model).await?;
            }
            store::set_task_cycles(&ctx.pool, task.id, cycle as i32).await?;
            store::set_task_status(&ctx.pool, task.id, "running", "").await?;
            record(
                ctx,
                &project,
                &job,
                "task.program",
                StepStatus::Progress,
                format!("Programando el ciclo {cycle} con {}", choice.model),
                "",
            )
            .await;
            let stage = std::time::Instant::now();
            let attempt = match student_run
                .as_mut()
                .filter(|_| choice.profile == LOCAL_PROFILE)
            {
                Some(run) => student::program(&mut caller, &choice, &mut tools_ctx, run).await,
                None => {
                    agents::program(
                        &mut caller,
                        &choice,
                        &mut conversation,
                        &mut tools_ctx,
                        limits.tool_turns_per_attempt.max(1),
                        deadline,
                        &cancel,
                    )
                    .await
                }
            };
            stage_time(ctx, task.id, store::Stage::Program, stage).await;
            let summary = match attempt {
                Ok(Attempt::Done(s)) => s,
                Ok(Attempt::Cancelled) => {
                    store::set_task_status(&ctx.pool, task.id, "cancelled", "Cancelada").await?;
                    record(
                        ctx,
                        &project,
                        &job,
                        "task.cancelled",
                        StepStatus::Failed,
                        "Tarea cancelada",
                        "",
                    )
                    .await;
                    return Ok(Outcome::Stopped);
                }
                Ok(Attempt::Blocked(reason)) | Err(CallError::Limit(reason)) => {
                    return block(ctx, &task, &reason).await;
                }
                Err(e) => return Err(e.into()),
            };

            // Una respuesta del Student cortada por el tope de tokens, o que
            // repite la que ya falló, no se compila (perdería minutos de
            // build): pasa a Claude ya.
            let give_up = student_run
                .as_mut()
                .filter(|_| choice.profile == LOCAL_PROFILE)
                .and_then(|r| r.give_up.take());
            let cut = give_up.is_some();
            if let Some(why) = give_up {
                last_problem = summary.clone();
                record(
                    ctx,
                    &project,
                    &job,
                    why.action(),
                    StepStatus::Progress,
                    summary.clone(),
                    "",
                )
                .await;
                // El rechazo que viene abajo deja el número par: sube ya.
                rejections |= 1;
            }

            // Verificación: comprobaciones fijas y revisión del diff.
            let changed = tools_ctx.workspace.changed();
            let feedback = if cut {
                summary.clone()
            } else if changed.is_empty() {
                // Sin cambios el árbol es el de la base, y sus comprobaciones
                // ya se pasaron. Si además el revisor ve cumplidos los
                // criterios en los ficheros tal como están, la tarea ya
                // estaba hecha: se cierra sin commit en vez de gastar ciclos
                // pidiendo un cambio que no hace falta.
                let untested =
                    rules::missing(tools_ctx.workspace.root(), &plan.module_name, &rule_ids);
                let verdict = if base.passed && untested.is_empty() {
                    record(
                        ctx,
                        &project,
                        &job,
                        "task.reviewing",
                        StepStatus::Progress,
                        format!(
                            "El ciclo {cycle} no cambia nada: {} comprueba si la tarea ya \
                             estaba hecha",
                            review_choice.model
                        ),
                        "",
                    )
                    .await;
                    let current = current_files(&tools_ctx.workspace, &task.files);
                    let stage = std::time::Instant::now();
                    let reviewed = agents::review_unchanged(
                        &mut caller,
                        &review_choice,
                        &brief,
                        &base,
                        &summary,
                        &current,
                    )
                    .await;
                    stage_time(ctx, task.id, store::Stage::Review, stage).await;
                    match reviewed {
                        Ok(r) => Some(r),
                        Err(CallError::Limit(reason)) => {
                            return block(ctx, &task, &reason).await;
                        }
                        Err(e) => return Err(e.into()),
                    }
                } else {
                    None
                };
                match verdict {
                    Some(r) if r.approved => {
                        return already_done(ctx, &task, &r.summary).await;
                    }
                    Some(r) => {
                        last_problem = format!(
                            "no cambió ningún fichero y la tarea no está hecha: {}",
                            r.summary
                        );
                        record(
                            ctx,
                            &project,
                            &job,
                            "task.review",
                            StepStatus::Progress,
                            format!("Sin cambios y la tarea no está hecha: {}", r.summary),
                            "",
                        )
                        .await;
                        format!(
                            "No has cambiado ningún fichero y el revisor no da la tarea por \
                             hecha: {}\n\nFalta:\n{}",
                            r.summary,
                            r.issues
                                .iter()
                                .map(|i| format!("- {i}"))
                                .collect::<Vec<_>>()
                                .join("\n")
                        )
                    }
                    None => {
                        last_problem = "no cambió ningún fichero".to_owned();
                        format!(
                            "No has cambiado ningún fichero. Si la tarea es imposible, explica \
                             por qué; si no, haz los cambios. Tu resumen fue:\n{summary}"
                        )
                    }
                }
            } else {
                store::set_task_status(&ctx.pool, task.id, "verifying", "").await?;
                record(
                    ctx,
                    &project,
                    &job,
                    "task.verify",
                    StepStatus::Progress,
                    format!(
                        "Verificando el ciclo {cycle}: {} ficheros cambiados",
                        changed.len()
                    ),
                    "",
                )
                .await;
                let stage = std::time::Instant::now();
                let checks = tools_ctx.checks().await;
                stage_time(ctx, task.id, store::Stage::Checks, stage).await;
                if checks.out_of_disk() {
                    return back_to_queue(ctx, &task, &checks.note).await;
                }
                if checks.infra_error {
                    return block(ctx, &task, &checks.note).await;
                }
                let untested =
                    rules::missing(tools_ctx.workspace.root(), &plan.module_name, &rule_ids);
                if checks.passed && !untested.is_empty() {
                    record(
                        ctx,
                        &project,
                        &job,
                        "task.rules",
                        StepStatus::Progress,
                        {
                            last_problem = format!("faltan tests de {}", untested.join(", "));
                            format!(
                                "Faltan tests de {}: vuelve al programador",
                                untested.join(", ")
                            )
                        },
                        "",
                    )
                    .await;
                    format!(
                        "El verificador no encuentra en el código del módulo estas reglas o \
                         decisiones que cita la tarea: {}. Cada una necesita al menos un test con \
                         su id en el nombre ({}).",
                        untested.join(", "),
                        untested
                            .iter()
                            .map(|i| format!("{}_...", rules::code_name(i)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                } else if !checks.passed {
                    record(
                        ctx,
                        &project,
                        &job,
                        "task.checks",
                        StepStatus::Progress,
                        {
                            last_problem = format!("fallan las comprobaciones: {}", checks.failures());
                            format!(
                                "Las comprobaciones del ciclo {cycle} fallan: {}. Vuelve al programador",
                                checks.failures()
                            )
                        },
                        "",
                    )
                    .await;
                    format!(
                        "El verificador ejecutó las comprobaciones y fallan. Corrígelo:\n\n{}",
                        checks.render()
                    )
                } else {
                    let diff = tools_ctx.workspace.diff(MAX_DIFF);
                    record(
                        ctx,
                        &project,
                        &job,
                        "task.reviewing",
                        StepStatus::Progress,
                        format!(
                            "Comprobaciones correctas: revisando el diff con {}",
                            review_choice.model
                        ),
                        "",
                    )
                    .await;
                    let stage = std::time::Instant::now();
                    let reviewed =
                        agents::review(&mut caller, &review_choice, &brief, &checks, &diff).await;
                    stage_time(ctx, task.id, store::Stage::Review, stage).await;
                    let review = match reviewed {
                        Ok(r) => r,
                        Err(CallError::Limit(reason)) => {
                            return block(ctx, &task, &reason).await;
                        }
                        Err(e) => return Err(e.into()),
                    };
                    if review.approved
                        && choice.profile == LOCAL_PROFILE
                        && settings.distill.supervise
                        && let Some(run) = &student_run
                    {
                        let content = std::fs::read_to_string(
                            tools_ctx.workspace.root().join(&run.path),
                        )
                        .unwrap_or_default();
                        let sr = store::StudentReviewRow {
                            path: run.path.clone(),
                            content,
                            diff: diff.clone(),
                            review: review.summary.clone(),
                            version: run.version.clone(),
                            ..Default::default()
                        };
                        store::await_review(&ctx.pool, task.id, &sr).await?;
                        record(
                            ctx,
                            &project,
                            &job,
                            "task.awaiting_review",
                            StepStatus::Progress,
                            format!(
                                "El Student ({}) pasó el verificador en el ciclo {cycle}: \
                                 espera tu revisión antes de integrarse. Revisor: {}",
                                run.version, review.summary
                            ),
                            "",
                        )
                        .await;
                        return Ok(Outcome::Stopped);
                    }
                    if review.approved {
                        let stage = std::time::Instant::now();
                        let r = integrate(ctx, &task, &wt.id, &summary, &changed).await;
                        stage_time(ctx, task.id, store::Stage::Integrate, stage).await;
                        if matches!(r, Ok(Outcome::Integrated)) && settings.distill.collect {
                            spawn_capture(
                                ctx,
                                &task,
                                &plan,
                                &choice,
                                cycle,
                                checks.render(),
                                review.summary.clone(),
                                student_failures.clone(),
                            );
                        }
                        return r;
                    }
                    record(
                        ctx,
                        &project,
                        &job,
                        "task.review",
                        StepStatus::Progress,
                        {
                            last_problem = format!("el revisor lo rechazó: {}", review.summary);
                            format!("Revisión rechazada: {}", review.summary)
                        },
                        "",
                    )
                    .await;
                    format!(
                        "El revisor rechazó el cambio: {}\n\nProblemas:\n{}",
                        review.summary,
                        review
                            .issues
                            .iter()
                            .map(|i| format!("- {i}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    )
                }
            };
            rejections += 1;
            if choice.profile == LOCAL_PROFILE
                && let Some(run) = &mut student_run
            {
                if let Some(id) =
                    student::record_failure(ctx, &project, &plan.module_name, &job, run, &feedback)
                        .await
                {
                    student_failures.push(id);
                }
                run.rejection = Some(feedback.clone());
            }
            agents::push_user_text(&mut conversation, feedback);
            // Subida de perfil tras dos rechazos.
            if rejections.is_multiple_of(2)
                && let Some(up) = settings.escalate(&choice)
            {
                record(
                    ctx,
                    &project,
                    &job,
                    "task.escalate",
                    StepStatus::Progress,
                    format!(
                        "Subida de perfil: {} → {} ({})",
                        choice.profile, up.profile, up.model
                    ),
                    "",
                )
                .await;
                // Los ciclos y el tiempo del Student no cuentan para quien
                // sube: Claude empieza con todos los suyos.
                if choice.profile == LOCAL_PROFILE {
                    max_cycles += cycle;
                    deadline = tokio::time::Instant::now() + timeout;
                }
                choice = up;
                store::set_task_model(&ctx.pool, task.id, &choice.profile, &choice.model).await?;
            }
        }
        block(
            ctx,
            &task,
            &format!(
                "agotó los {max_cycles} ciclos programador → verificador{}",
                if last_problem.is_empty() {
                    String::new()
                } else {
                    format!(". Último fallo: {last_problem}")
                }
            ),
        )
        .await
    }
    .await;

    watcher.abort();
    // El worktree se borra al integrar; en otro caso se devuelve aquí.
    if !matches!(outcome, Ok(Outcome::Integrated)) {
        let _ = ctx
            .memory
            .workspace
            .clone()
            .release_worktree(ReleaseWorktreeRequest {
                worktree_id: wt.id.clone(),
            })
            .await;
    }
    if !matches!(outcome, Ok(Outcome::Requeued)) {
        sandbox::cleanup(&ctx.config.sandbox_root, &project, &job);
    }
    // Si el plan se paró mientras tanto, la tarea vuelve a estar pendiente.
    match store::back_if_stopped(&ctx.pool, task.id).await {
        Ok(true) => {
            record(
                ctx,
                &project,
                &job,
                "task.stopped",
                StepStatus::Progress,
                format!(
                    "Tarea {} parada: vuelve a estar pendiente de aprobación",
                    task.seq
                ),
                "",
            )
            .await;
        }
        Ok(false) => {}
        Err(e) => tracing::error!(error = %e, "no se pudo devolver la tarea a pendiente"),
    }
    outcome.map(|_| ())
}

/// Escribe sobre main el trabajo del Student que una persona aprobó, lo
/// comprueba y lo integra, sin IA. `None` si ya no pasa: se marca como
/// rechazado y la tarea sigue con Claude.
#[allow(clippy::too_many_arguments)]
async fn apply_student(
    ctx: &Arc<Ctx>,
    task: &TaskRow,
    plan: &PlanRow,
    settings: &LlmSettings,
    purpose: &str,
    worktree_id: &str,
    tools_ctx: &mut ToolCtx,
    rule_ids: &[String],
    sr: &store::StudentReviewRow,
) -> anyhow::Result<Option<Outcome>> {
    let (project, job) = (task.project_id.to_string(), task.id.to_string());
    record(
        ctx,
        &project,
        &job,
        "task.student_apply",
        StepStatus::Progress,
        format!(
            "Aprobado por {}: se escribe el trabajo del Student ({}) sobre main y se comprueba",
            if sr.decided_by.is_empty() {
                "una persona"
            } else {
                &sr.decided_by
            },
            sr.path
        ),
        "",
    )
    .await;
    if let Err(e) = tools_ctx.workspace.write(&sr.path, &sr.content) {
        anyhow::bail!("no se pudo escribir {}: {e:?}", sr.path);
    }
    store::set_task_status(&ctx.pool, task.id, "verifying", "").await?;
    let stage = std::time::Instant::now();
    let checks = tools_ctx.checks().await;
    stage_time(ctx, task.id, store::Stage::Checks, stage).await;
    if checks.out_of_disk() {
        return back_to_queue(ctx, task, &checks.note).await.map(Some);
    }
    if checks.infra_error {
        return block(ctx, task, &checks.note).await.map(Some);
    }
    let untested = rules::missing(tools_ctx.workspace.root(), &plan.module_name, rule_ids);
    if checks.passed && untested.is_empty() {
        let local = settings.choose_profile(purpose, LOCAL_PROFILE).ok();
        if let Some(local) = &local {
            store::set_task_model(&ctx.pool, task.id, &local.profile, &local.model).await?;
        }
        let changed = tools_ctx.workspace.changed();
        let summary = format!(
            "Programado por el Student ({}) y aprobado en revisión.",
            sr.version
        );
        let stage = std::time::Instant::now();
        let r = integrate(ctx, task, worktree_id, &summary, &changed).await;
        stage_time(ctx, task.id, store::Stage::Integrate, stage).await;
        if matches!(r, Ok(Outcome::Integrated))
            && settings.distill.collect
            && let Some(local) = &local
        {
            spawn_capture(
                ctx,
                task,
                plan,
                local,
                task.cycles.max(1) as u32,
                checks.render(),
                sr.review.clone(),
                Vec::new(),
            );
        }
        return r.map(Some);
    }
    let why = if checks.passed {
        format!("faltan tests de {}", untested.join(", "))
    } else {
        format!("fallan las comprobaciones: {}", checks.failures())
    };
    store::student_stale(
        &ctx.pool,
        task.id,
        &format!("aprobado, pero sobre main {why}"),
    )
    .await?;
    record(
        ctx,
        &project,
        &job,
        "task.student_stale",
        StepStatus::Progress,
        format!("Lo aprobado del Student ya no pasa sobre main ({why}): la programa Claude"),
        "",
    )
    .await;
    Ok(None)
}

/// Guarda la tarea integrada como ejemplo para los modelos propios, en
/// segundo plano: capturar nunca bloquea la tarea.
#[allow(clippy::too_many_arguments)]
fn spawn_capture(
    ctx: &Arc<Ctx>,
    task: &TaskRow,
    plan: &PlanRow,
    choice: &myfactory_llm::settings::Choice,
    cycles: u32,
    checks: String,
    review: String,
    student_failures: Vec<String>,
) {
    if ctx.distill.is_none() {
        return;
    }
    let ctx = ctx.clone();
    let (task_id, module, kind) = (task.id, plan.module_name.clone(), plan.module_kind.clone());
    let text = student::TaskText {
        title: task.title.clone(),
        description: task.description.clone(),
        acceptance: task.acceptance.clone(),
    };
    let origin = student::origin(&choice.profile, !student_failures.is_empty());
    let model = choice.model.clone();
    tokio::spawn(async move {
        let row = match store::get_task(&ctx.pool, task_id).await {
            Ok(Some(t)) => t,
            _ => return,
        };
        let c = student::Capture {
            project_id: row.project_id.to_string(),
            task_id: task_id.to_string(),
            module,
            kind,
            task: text,
            commit: row.commit.clone(),
            changed: row.changed_paths.clone(),
            origin,
            model,
            cycles: cycles as i32,
            checks,
            review,
            corrects: student_failures,
        };
        if let Err(e) = student::capture(&ctx, c).await {
            tracing::warn!(error = %e, task = %task_id, "no se pudo guardar el ejemplo");
        }
    });
}

/// El disco de Docker se llenó a media tarea: no es culpa del código. Se
/// borra su copia del sandbox, se limpia y la tarea vuelve a la cola (sin
/// gastar un reintento); el despachador la arranca cuando haya sitio.
async fn back_to_queue(ctx: &Arc<Ctx>, task: &TaskRow, reason: &str) -> anyhow::Result<Outcome> {
    let (project, job) = (task.project_id.to_string(), task.id.to_string());
    sandbox::cleanup(&ctx.config.sandbox_root, &project, &job);
    let freed = cleanup::free_space(ctx).await;
    store::requeue(&ctx.pool, task.id, reason, 0).await?;
    record(
        ctx,
        &project,
        &job,
        "task.waiting",
        StepStatus::Progress,
        format!("Tarea {} vuelve a la cola: {reason}. {freed}", task.seq),
        "",
    )
    .await;
    Ok(Outcome::Requeued)
}

async fn block(ctx: &Arc<Ctx>, task: &TaskRow, reason: &str) -> anyhow::Result<Outcome> {
    store::set_task_status(&ctx.pool, task.id, "blocked", reason).await?;
    record(
        ctx,
        &task.project_id.to_string(),
        &task.id.to_string(),
        "task.blocked",
        StepStatus::Blocked,
        format!(
            "Tarea {} bloqueada para revisión humana: {reason}",
            task.seq
        ),
        "",
    )
    .await;
    Ok(Outcome::Stopped)
}

/// Máximo de bytes por fichero (y en total) del contenido actual que se
/// enseña al quebrar una tarea.
const SPLIT_FILE_BYTES: usize = 20_000;
const SPLIT_TOTAL_BYTES: usize = 120_000;

/// El contenido en main de los ficheros de una tarea que ya existen (los
/// demás se omiten: ReadFiles falla entero si falta alguno). Si no se puede
/// leer, vacío: quebrar sigue funcionando solo con los nombres.
async fn current_contents(
    ctx: &Arc<Ctx>,
    project: &str,
    task_files: &[String],
    existing: &[String],
) -> Vec<(String, String)> {
    let paths: Vec<String> = task_files
        .iter()
        .filter(|f| existing.contains(f))
        .take(50)
        .cloned()
        .collect();
    if paths.is_empty() {
        return Vec::new();
    }
    let read = ctx
        .memory
        .workspace
        .clone()
        .read_files(ReadFilesRequest {
            project_id: project.to_owned(),
            commit: String::new(),
            paths,
        })
        .await;
    let files = match read {
        Ok(r) => r.into_inner().files,
        Err(e) => {
            tracing::warn!(error = %e.message(), "no se pudo leer los ficheros de la tarea");
            return Vec::new();
        }
    };
    let mut total = 0;
    let mut out = Vec::new();
    for f in files {
        let mut body = String::from_utf8_lossy(&f.content).into_owned();
        let cut = f.truncated || body.len() > SPLIT_FILE_BYTES;
        crate::tools::truncate_bytes(&mut body, SPLIT_FILE_BYTES);
        if cut {
            body.push_str("\n[… recortado]");
        }
        if total + body.len() > SPLIT_TOTAL_BYTES {
            break;
        }
        total += body.len();
        out.push((f.path, body));
    }
    out
}

/// La tarea ya estaba hecha en el código: se cierra sin commit.
async fn already_done(ctx: &Arc<Ctx>, task: &TaskRow, why: &str) -> anyhow::Result<Outcome> {
    let mut reason = format!("Ya estaba hecha, sin cambios: {}", why.trim());
    crate::tools::truncate_bytes(&mut reason, 600);
    store::already_done(&ctx.pool, task.id, &reason).await?;
    record(
        ctx,
        &task.project_id.to_string(),
        &task.id.to_string(),
        "task.integrated",
        StepStatus::Succeeded,
        format!(
            "Tarea {} ya estaba hecha: no hizo falta cambiar nada",
            task.seq
        ),
        "",
    )
    .await;
    Ok(Outcome::Stopped)
}

/// Los ficheros de la tarea tal como están, para el revisor cuando no hay diff.
fn current_files(workspace: &crate::tools::Workspace, files: &[String]) -> String {
    let mut out = String::new();
    for path in files {
        let mut body = workspace
            .read(path, 0, 0)
            .unwrap_or_else(|e| format!("({e})\n"));
        crate::tools::truncate_bytes(&mut body, MAX_DIFF / files.len().max(1));
        out.push_str(&format!("<fichero ruta=\"{path}\">\n{body}</fichero>\n"));
    }
    out
}

/// Suma a la tarea lo que tardó una etapa (si no se puede, solo se avisa).
async fn stage_time(ctx: &Ctx, task: uuid::Uuid, stage: store::Stage, since: std::time::Instant) {
    let ms = since.elapsed().as_millis() as i64;
    if let Err(e) = store::add_stage_time(&ctx.pool, task, stage, ms).await {
        tracing::error!(error = %e, "no se pudo guardar el tiempo de la etapa");
    }
}

async fn integrate(
    ctx: &Arc<Ctx>,
    task: &TaskRow,
    worktree_id: &str,
    summary: &str,
    changed: &[String],
) -> anyhow::Result<Outcome> {
    let (project, job) = (task.project_id.to_string(), task.id.to_string());
    let mut message = format!("{}\n\n{}", task.title, summary.trim());
    crate::tools::truncate_bytes(&mut message, 1800);
    message.push_str(&format!("\n\nTarea {} del plan {}", task.seq, task.plan_id));
    let r = ctx
        .memory
        .workspace
        .clone()
        .integrate(IntegrateRequest {
            worktree_id: worktree_id.to_owned(),
            commit_message: message,
            job_id: job.clone(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudo integrar: {}", s.message()))?
        .into_inner();
    match r.result {
        Some(IntegrateResult::Success(s)) => {
            store::integrated(&ctx.pool, task.id, &s.commit, changed).await?;
            record(
                ctx,
                &project,
                &job,
                "task.integrated",
                StepStatus::Succeeded,
                format!("Tarea {} integrada: {}", task.seq, task.title),
                &s.commit,
            )
            .await;
            Ok(Outcome::Integrated)
        }
        Some(IntegrateResult::Conflict(c)) => {
            let reason = format!(
                "Conflicto al integrar ({}): se repite sobre el commit nuevo",
                c.conflicting_paths.join(", ")
            );
            store::requeue(&ctx.pool, task.id, &reason, 0).await?;
            record(
                ctx,
                &project,
                &job,
                "task.conflict",
                StepStatus::Progress,
                reason,
                &c.head_commit,
            )
            .await;
            Ok(Outcome::Requeued)
        }
        None => Err(anyhow::anyhow!(
            "myfactory-memory no devolvió resultado de la integración"
        )),
    }
}
