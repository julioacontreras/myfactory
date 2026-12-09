//! Ejemplos que genera el Teacher (docs/llm-plan.md, aprendizaje continuo).
//!
//! Opcional: gasta cuota de la suscripción. Claude programa operaciones de un
//! módulo con reglas aprobadas, una a una, en un worktree que nunca se
//! integra: parte de la firma generada, como si fuera la primera vez. Solo se
//! guarda lo que pasa las comprobaciones de siempre (build, tests, test por
//! regla y revisión del diff). Necesita el permiso `distill.collect`.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use myfactory_llm::Message;
use myfactory_llm::settings::LlmSettings;
use myfactory_proto::distill::v1::{self as dpb, Origin};
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, GetLlmSettingsRequest, ListModulesRequest, ModuleKind,
    ReleaseWorktreeRequest, WorktreeMode,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::agents::{self, Attempt, ToolCtx};
use crate::llmcall::{Caller, Job};
use crate::tools::Workspace;
use crate::{Ctx, rules, sandbox, student};

/// Tamaño máximo del diff que ve el revisor.
const MAX_DIFF: usize = 150_000;

/// Lo que pide el trabajo.
#[derive(Debug, serde::Deserialize)]
struct Payload {
    project_id: String,
    module: String,
    #[serde(default)]
    limit: usize,
}

async fn project_settings(ctx: &Ctx, project: &str) -> anyhow::Result<LlmSettings> {
    let s = ctx
        .memory
        .projects
        .clone()
        .get_llm_settings(GetLlmSettingsRequest {
            project_id: project.to_owned(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudieron leer los ajustes de IA: {}", s.message()))?
        .into_inner();
    let effective = s
        .effective
        .as_ref()
        .map(myfactory_rpc::json::struct_to_json)
        .unwrap_or_default();
    LlmSettings::from_json(&effective)
}

async fn module_kind(ctx: &Ctx, project: &str, module: &str) -> anyhow::Result<String> {
    let modules = ctx
        .memory
        .modules
        .clone()
        .list_modules(ListModulesRequest {
            project_id: project.to_owned(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudieron listar los módulos: {}", s.message()))?
        .into_inner()
        .modules;
    let m = modules
        .into_iter()
        .find(|m| m.path == module)
        .ok_or_else(|| anyhow::anyhow!("el módulo {module} no existe"))?;
    if m.rules_commit.is_empty() {
        anyhow::bail!("las reglas de {module} no están aprobadas");
    }
    Ok(match ModuleKind::try_from(m.kind) {
        Ok(ModuleKind::Api) => "api",
        Ok(ModuleKind::Service) => "service",
        _ => anyhow::bail!("{module} no es un service ni una api"),
    }
    .to_owned())
}

/// Las operaciones del módulo que escribe el programador, con su firma
/// generada y la tarea que las describe.
async fn operations(
    ctx: &Ctx,
    project: &str,
    module: &str,
) -> anyhow::Result<Vec<(String, String, student::TaskText)>> {
    let (_, set) = rules::load(ctx, project, "", module).await?;
    let ir = myfactory_ir::lower(module, &set)
        .map_err(|_| anyhow::anyhow!("las reglas de {module} tienen problemas de tipos"))?;
    let files = myfactory_codegen_rust::generate(module, &set)?;
    let mut out = Vec::new();
    for op in &ir.operations {
        let path = student::op_path(module, &op.fn_name);
        let Some(stub) = files.iter().find(|f| f.path == path) else {
            continue;
        };
        let mut cited: Vec<String> = op.rules.clone();
        cited.extend(op.decisions.iter().cloned());
        let title = format!("Operación {}", op.id);
        let description = if cited.is_empty() {
            format!("Implementa {}: {}", op.id, op.description)
        } else {
            format!(
                "Implementa {}: {} Usa las reglas y decisiones generadas: {}.",
                op.id,
                op.description,
                cited.join(", ")
            )
        };
        out.push((
            op.fn_name.clone(),
            stub.content.clone(),
            student::TaskText {
                title,
                description,
                acceptance: vec![
                    "cargo build y cargo test pasan".into(),
                    "cada regla y decisión que cita tiene su test".into(),
                ],
            },
        ));
    }
    Ok(out)
}

/// Programa una operación con Claude y, si pasa todo, la guarda como ejemplo.
/// Devuelve si se guardó.
#[allow(clippy::too_many_arguments)]
async fn one(
    ctx: &Arc<Ctx>,
    job: Uuid,
    project: &str,
    module: &str,
    kind: &str,
    settings: &LlmSettings,
    op: &str,
    stub: &str,
    text: &student::TaskText,
) -> anyhow::Result<bool> {
    let job_id = format!("teacher-{job}-{op}");
    let limits = &settings.limits;
    let timeout = Duration::from_secs(u64::from(limits.task_timeout_minutes) * 60);
    let wt = ctx
        .memory
        .workspace
        .clone()
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: project.to_owned(),
            mode: WorktreeMode::Write as i32,
            base_commit: String::new(),
            holder: crate::tracker::SERVICE.to_owned(),
            job_id: job_id.clone(),
            ttl_seconds: (timeout.as_secs() + 1800) as i32,
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudo pedir el worktree: {}", s.message()))?
        .into_inner();
    let result = async {
        let path = student::op_path(module, op);
        // Como la primera vez: la firma generada, sin lo que ya hubiera.
        std::fs::write(std::path::Path::new(&wt.path).join(&path), stub)?;
        let workspace = Workspace::new(&wt.path)
            .writable_in(module)
            .protect(&rules::protected(module));
        let mut tools_ctx = ToolCtx {
            ctx: ctx.clone(),
            project_id: project.to_owned(),
            task_id: job_id.clone(),
            workspace,
        };
        let files = vec![path.clone()];
        let brief = agents::task_brief(
            module,
            &text.title,
            &text.description,
            &files,
            &text.acceptance,
            &rules::stack(kind, module),
        );
        let choice = settings.choose("code_low")?;
        let review_choice = settings.choose("review")?;
        let mut caller = Caller {
            ctx: ctx.clone(),
            project_id: Uuid::parse_str(project)?,
            job: Job::Distill(job),
            settings: settings.clone(),
            job_budget_micros: (limits.task_cost_usd * 1e6) as i64,
            spent_micros: 0,
        };
        let mut conversation = vec![Message::user_text(brief.clone())];
        let attempt = agents::program(
            &mut caller,
            &choice,
            &mut conversation,
            &mut tools_ctx,
            limits.tool_turns_per_attempt.max(1),
            tokio::time::Instant::now() + timeout,
            &AtomicBool::new(false),
        )
        .await?;
        if !matches!(attempt, Attempt::Done(_)) {
            return Ok(false);
        }
        let checks = tools_ctx.checks().await;
        let cited = rules::ids_in(&[&text.title, &text.description]);
        if !checks.passed || !rules::missing(tools_ctx.workspace.root(), module, &cited).is_empty()
        {
            return Ok(false);
        }
        // Solo el fichero de la operación: si tocó más, no es un ejemplo.
        if student::captured_op(module, &tools_ctx.workspace.changed()).as_deref() != Some(op) {
            return Ok(false);
        }
        let diff = tools_ctx.workspace.diff(MAX_DIFF);
        let review = agents::review(&mut caller, &review_choice, &brief, &checks, &diff).await?;
        if !review.approved {
            return Ok(false);
        }
        let output = std::fs::read_to_string(std::path::Path::new(&wt.path).join(&path))?;
        let (input, base) =
            student::build_input(ctx, project, &wt.base_commit, module, kind, text, op).await?;
        let Some(client) = ctx.distill.clone() else {
            return Ok(false);
        };
        let mut checks_text = checks.render();
        crate::tools::truncate_bytes(&mut checks_text, 4000);
        client
            .clone()
            .record_example(dpb::RecordExampleRequest {
                project_id: project.to_owned(),
                module: module.to_owned(),
                module_kind: kind.to_owned(),
                operation: op.to_owned(),
                task_id: job_id.clone(),
                base_commit: base,
                commit: String::new(),
                origin: Origin::Teacher as i32,
                system: student::SYSTEM.to_owned(),
                input,
                output,
                model: choice.model.clone(),
                cycles: 1,
                checks: checks_text,
                review: review.summary,
                corrects_failure_ids: Vec::new(),
            })
            .await
            .map_err(|s| anyhow::anyhow!("myfactory-distill: {}", s.message()))?;
        anyhow::Ok(true)
    }
    .await;
    let _ = ctx
        .memory
        .workspace
        .clone()
        .release_worktree(ReleaseWorktreeRequest { worktree_id: wt.id })
        .await;
    sandbox::cleanup(&ctx.config.sandbox_root, project, &job_id);
    result
}

/// Hace un trabajo `teacher`. Devuelve el resultado para myfactory-distill.
pub async fn run(ctx: &Arc<Ctx>, job: Uuid, payload: &Value) -> anyhow::Result<Value> {
    let p: Payload = serde_json::from_value(payload.clone())?;
    let settings = project_settings(ctx, &p.project_id).await?;
    if !settings.distill.collect {
        anyhow::bail!("el proyecto no deja que sus tareas entrenen (distill.collect)");
    }
    let kind = module_kind(ctx, &p.project_id, &p.module).await?;
    let ops = operations(ctx, &p.project_id, &p.module).await?;
    let limit = if p.limit == 0 { 5 } else { p.limit };
    let (mut tried, mut saved) = (0, 0);
    for (op, stub, text) in ops.into_iter().take(limit) {
        tried += 1;
        match one(
            ctx,
            job,
            &p.project_id,
            &p.module,
            &kind,
            &settings,
            &op,
            &stub,
            &text,
        )
        .await
        {
            Ok(true) => saved += 1,
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, op, "teacher: la operación no dio ejemplo"),
        }
    }
    Ok(json!({"tried": tried, "saved": saved}))
}
