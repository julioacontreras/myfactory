//! Trabajador de la cola: una ejecución genera los ficheros de despliegue de
//! todos los módulos del proyecto.
//!
//! 1. Pide a myfactory-memory un worktree de escritura.
//! 2. Por cada módulo, detecta lo que necesita su plantilla; si falta algo,
//!    se lo pregunta al LLM (solo esos datos, validados).
//! 3. Escribe los ficheros de cada módulo y los del proyecto. No toca los que
//!    una persona editó (sin la marca de generado).
//! 4. Pide a myfactory-memory que integre el worktree en main (un commit).
//!
//! Cada paso se registra en myfactory-tracking con el id de la ejecución; los
//! de un módulo llevan su module_id.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use myfactory_llm::settings::{Choice, LlmSettings};
use myfactory_llm::{Message, Request};
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, GetLlmSettingsRequest, GetProjectRequest, IntegrateRequest,
    ListModulesRequest, Module, ModuleKind, ReleaseWorktreeRequest, WorktreeMode,
    integrate_response::Result as IntegrateResult,
};
use myfactory_proto::tracking::v1::{LlmUsage, StepStatus};

use crate::detect::{self, Ecosystem};
use crate::store::{self, ModuleResult, RunResult, RunRow};
use crate::templates::{self, File, ModuleInfo};
use crate::{Ctx, fill, tracker};

pub const COMMIT_MESSAGE: &str = "Ficheros de despliegue (myfactory-ship)";

pub async fn run(ctx: Arc<Ctx>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    loop {
        match store::claim(&ctx.pool).await {
            Ok(Some(job)) => {
                process(&ctx, job).await;
                continue;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "no se pudo leer la cola"),
        }
        tokio::select! {
            _ = ctx.wake.notified() => {}
            _ = tokio::time::sleep(ctx.config.poll_interval) => {}
            _ = shutdown.changed() => return,
        }
    }
}

async fn process(ctx: &Arc<Ctx>, job: RunRow) {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    tracker::record_best_effort(
        &ctx.tracker,
        tracker::step(
            &project,
            &id,
            "ship.start",
            StepStatus::Started,
            "Generando los ficheros de despliegue",
        ),
    )
    .await;
    match execute(ctx, &job).await {
        Ok((commit, result)) => {
            let written =
                result.modules.iter().map(|m| m.files.len()).sum::<usize>() + result.files.len();
            let skipped = result.modules.iter().filter(|m| m.skipped).count();
            let mut message = format!(
                "Ficheros de despliegue listos: {written} ficheros para {} módulos",
                result.modules.len() - skipped
            );
            if skipped > 0 {
                message.push_str(&format!("; {skipped} sin plantilla"));
            }
            if let Err(e) = store::succeed(&ctx.pool, job.id, &commit, &result).await {
                tracing::error!(error = %e, "no se pudo guardar el resultado");
            }
            let mut step =
                tracker::step(&project, &id, "ship.finish", StepStatus::Succeeded, message);
            step.commit = commit;
            tracker::record_best_effort(&ctx.tracker, step).await;
        }
        Err(e) => {
            let message = format!("{e:#}");
            tracing::warn!(run = %id, error = %message, "generación fallida");
            if let Err(db) = store::fail(&ctx.pool, job.id, &message).await {
                tracing::error!(error = %db, "no se pudo guardar el fallo");
            }
            tracker::record_best_effort(
                &ctx.tracker,
                tracker::step(
                    &project,
                    &id,
                    "ship.finish",
                    StepStatus::Failed,
                    format!("No se pudieron generar los ficheros de despliegue: {message}"),
                ),
            )
            .await;
        }
    }
}

/// Nombre del proyecto válido para Docker Compose y para las imágenes.
/// Las bases de datos que usa el legacy del módulo (de su análisis), sin
/// las cachés.
fn legacy_databases(m: &Module) -> Vec<String> {
    m.analysis
        .as_ref()
        .map(myfactory_rpc::json::struct_to_json)
        .and_then(|a| {
            a["databases"].as_array().map(|xs| {
                xs.iter()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .filter(|d| d != "redis")
                    .collect()
            })
        })
        .unwrap_or_default()
}

pub fn slug(name: &str) -> String {
    let s = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let s: String = s.chars().take(40).collect();
    let s = s.trim_matches('-');
    if s.is_empty() {
        "proyecto".into()
    } else {
        s.to_owned()
    }
}

fn kind_name(m: &Module) -> &'static str {
    match m.kind() {
        ModuleKind::Frontend => "frontend",
        ModuleKind::Api => "api",
        ModuleKind::Service => "service",
        ModuleKind::Unspecified => "service",
    }
}

async fn execute(ctx: &Arc<Ctx>, job: &RunRow) -> anyhow::Result<(String, RunResult)> {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    let p = ctx
        .memory
        .projects
        .clone()
        .get_project(GetProjectRequest {
            project_id: project.clone(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
        .into_inner();
    let modules = ctx
        .memory
        .modules
        .clone()
        .list_modules(ListModulesRequest {
            project_id: project.clone(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
        .into_inner()
        .modules;
    if modules.is_empty() {
        anyhow::bail!("el proyecto no tiene módulos: crea al menos uno");
    }
    // Ajustes de IA del proyecto. Sin ellos se sigue, sin LLM.
    let settings = ctx
        .memory
        .projects
        .clone()
        .get_llm_settings(GetLlmSettingsRequest {
            project_id: project.clone(),
        })
        .await
        .ok()
        .and_then(|s| s.into_inner().effective)
        .map(|e| myfactory_rpc::json::struct_to_json(&e))
        .and_then(|v| LlmSettings::from_json(&v).ok());

    let wt = ctx
        .memory
        .workspace
        .clone()
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: project.clone(),
            mode: WorktreeMode::Write as i32,
            base_commit: String::new(),
            holder: tracker::SERVICE.to_owned(),
            job_id: id.clone(),
            ttl_seconds: ctx.config.worktree_ttl_seconds,
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudo pedir el worktree: {}", s.message()))?
        .into_inner();

    let generated = generate(
        ctx,
        job,
        &p.name,
        &modules,
        settings.as_ref(),
        Path::new(&wt.path),
    )
    .await;
    let result = match generated {
        Ok(r) => r,
        Err(e) => {
            release(ctx, &wt.id).await;
            return Err(e);
        }
    };
    let integrated = ctx
        .memory
        .workspace
        .clone()
        .integrate(IntegrateRequest {
            worktree_id: wt.id.clone(),
            commit_message: COMMIT_MESSAGE.into(),
            job_id: id.clone(),
        })
        .await;
    match integrated.map(|r| r.into_inner().result) {
        Ok(Some(IntegrateResult::Success(s))) => Ok((s.commit, result)),
        Ok(Some(IntegrateResult::Conflict(c))) => {
            release(ctx, &wt.id).await;
            anyhow::bail!(
                "main cambió mientras se generaban los ficheros ({}): vuelve a generar",
                c.conflicting_paths.join(", ")
            )
        }
        Ok(None) => {
            release(ctx, &wt.id).await;
            anyhow::bail!("myfactory-memory no devolvió resultado")
        }
        Err(s) => {
            release(ctx, &wt.id).await;
            anyhow::bail!("no se pudo integrar: {}", s.message())
        }
    }
}

async fn release(ctx: &Ctx, worktree: &str) {
    if let Err(e) = ctx
        .memory
        .workspace
        .clone()
        .release_worktree(ReleaseWorktreeRequest {
            worktree_id: worktree.to_owned(),
        })
        .await
    {
        tracing::warn!(error = %e.message(), "no se pudo devolver el worktree");
    }
}

/// Detecta, completa con el LLM y escribe. Devuelve lo hecho.
async fn generate(
    ctx: &Arc<Ctx>,
    job: &RunRow,
    project_name: &str,
    modules: &[Module],
    settings: Option<&LlmSettings>,
    root: &Path,
) -> anyhow::Result<RunResult> {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    let choice = settings.and_then(|s| s.choose("ship").ok());
    // Límite de la ejecución (el coste máximo por tarea) y presupuesto del
    // proyecto (el gasto de todos los servicios, según myfactory-tracking).
    let budget = settings
        .map(|s| (s.limits.task_cost_usd * 1e6) as i64)
        .unwrap_or(0);
    let project_budget = settings
        .map(|s| (s.limits.project_budget_usd * 1e6) as i64)
        .unwrap_or(0);
    let mut spent = job.cost_micros;
    let mut project_spent = match ctx.tracker.llm_spend(&project).await {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(error = %e, "myfactory-tracking no responde: no se sabe el gasto del proyecto");
            None
        }
    };

    let mut infos = Vec::with_capacity(modules.len());
    let mut results = Vec::with_capacity(modules.len());
    for m in modules {
        let kind = kind_name(m);
        let dir = root.join(&m.path);
        let mut result = ModuleResult {
            module_id: m.id.clone(),
            name: m.name.clone(),
            kind: kind.to_owned(),
            ..Default::default()
        };
        if !is_real_dir(root, &m.path) {
            result.skipped = true;
            result.warnings.push(format!(
                "No existe la carpeta {}/ en el repositorio.",
                m.path
            ));
            results.push(result);
            continue;
        }
        let mut spec = detect::detect(&dir, kind);
        let mut warnings = std::mem::take(&mut spec.warnings);
        // Sin código todavía, pero su legacy usa base de datos: tendrá la suya
        // (PostgreSQL, la de la fábrica), con el nombre del módulo.
        let legacy_dbs = legacy_databases(m);
        if !detect::has_code(&dir) && kind != "frontend" && !legacy_dbs.is_empty() {
            spec.backing = vec![detect::Backing::Postgres];
            warnings.push(format!(
                "Su legacy usa {}: tendrá su propia base PostgreSQL, {}.",
                legacy_dbs.join(", "),
                templates::db_name(&m.path)
            ));
        }
        // Al generar un solo módulo, los demás solo se miran (sus puertos y
        // dependencias van en los ficheros del proyecto): sin LLM.
        let target = job.module_id.is_none_or(|t| t.to_string() == m.id);

        if target && !spec.gaps.is_empty() {
            match &choice {
                None => warnings.push(
                    "Faltan datos para la plantilla y no hay modelo configurado para el \
                     propósito ship: revisa el Dockerfile."
                        .into(),
                ),
                Some(_) if budget > 0 && spent >= budget => warnings.push(
                    "Se agotó el presupuesto de la ejecución: los datos que faltan no se \
                     preguntan al LLM."
                        .into(),
                ),
                Some(_)
                    if project_budget > 0 && project_spent.is_some_and(|s| s >= project_budget) =>
                {
                    warnings.push(
                        "Se agotó el presupuesto de IA del proyecto: los datos que faltan no se \
                         preguntan al LLM."
                            .into(),
                    )
                }
                Some(choice) => match ask(ctx, job, m, choice, &dir, kind, &spec).await {
                    Ok((answer, cost)) => {
                        spent += cost;
                        if let Some(p) = project_spent.as_mut() {
                            *p += cost;
                        }
                        result.used_llm = true;
                        warnings.extend(fill::apply(&mut spec, &answer));
                    }
                    Err(e) => warnings.push(format!("El LLM no pudo completar la plantilla: {e}")),
                },
            }
        }
        for gap in &spec.gaps {
            warnings.push(format!(
                "Falta {}: el Dockerfile avisa al arrancar hasta que lo completes.",
                gap.describe()
            ));
        }
        result.ecosystem = spec
            .ecosystem
            .map(Ecosystem::as_str)
            .unwrap_or("")
            .to_owned();
        result.framework = spec.framework.clone();
        result.port = spec.port;
        result.backing = spec.backing.iter().map(|b| b.as_str().to_owned()).collect();
        result.warnings = warnings;
        let info = ModuleInfo {
            name: m.path.clone(),
            kind: kind.to_owned(),
            spec,
        };
        result.skipped = !info.deployable();
        infos.push(info);
        results.push(result);
    }

    // Rutas públicas y aviso de los frontends que no van en la raíz.
    for (name, route) in templates::routes(&infos) {
        if let Some(r) = results.iter_mut().find(|r| r.name == name) {
            if r.kind == "frontend" && route != "/" {
                r.warnings.push(format!(
                    "Se publica en {route}: configura la ruta base de la build para que sus \
                     ficheros carguen desde ahí."
                ));
            }
            r.route = route;
        }
    }

    // Escritura: los ficheros de cada módulo (o solo los del pedido).
    let only: Option<String> = job.module_id.and_then(|t| {
        modules
            .iter()
            .find(|m| m.id == t.to_string())
            .map(|m| m.path.clone())
    });
    for info in &infos {
        if only.as_ref().is_some_and(|o| *o != info.name) {
            continue;
        }
        let files = templates::module_files(info);
        let r = results
            .iter_mut()
            .find(|r| r.name == info.name)
            .expect("cada info tiene su resultado");
        for f in files {
            match write(root, &f)? {
                Written::Yes => r.files.push(f.path),
                Written::Kept => r.kept.push(f.path),
            }
        }
        let mut step = tracker::step(
            &project,
            &id,
            "ship.module",
            if r.skipped {
                StepStatus::Failed
            } else {
                StepStatus::Progress
            },
            if r.skipped {
                format!("{}: sin plantilla, no se genera", r.name)
            } else {
                format!(
                    "{}: {} ({}{}), puerto {}",
                    r.name,
                    r.kind,
                    r.ecosystem,
                    if r.framework.is_empty() {
                        String::new()
                    } else {
                        format!(", {}", r.framework)
                    },
                    r.port
                )
            },
        );
        step.module_id = r.module_id.clone();
        tracker::record_best_effort(&ctx.tracker, step).await;
    }
    let mut out = RunResult {
        modules: results,
        ..Default::default()
    };
    for f in templates::project_files(&slug(project_name), &infos) {
        // El compose de un módulo es suyo: va con sus ficheros. Al generar
        // uno solo, los de los demás no se tocan.
        let owner = infos
            .iter()
            .find(|i| f.path == templates::module_compose(&i.name))
            .map(|i| i.name.clone());
        match owner {
            Some(o) if only.as_ref().is_some_and(|t| *t != o) => continue,
            Some(o) => {
                let r = out
                    .modules
                    .iter_mut()
                    .find(|r| r.name == o)
                    .expect("cada info tiene su resultado");
                match write(root, &f)? {
                    Written::Yes => r.files.push(f.path),
                    Written::Kept => r.kept.push(f.path),
                }
            }
            None => match write(root, &f)? {
                Written::Yes => out.files.push(f.path),
                Written::Kept => out.kept.push(f.path),
            },
        }
    }
    Ok(out)
}

/// Genera los ficheros en `root` sin LLM ni servicios: lo usa el subcomando
/// `generate` del binario.
pub fn generate_local(root: &Path, modules: &[(String, String)]) -> anyhow::Result<RunResult> {
    let project = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut infos = Vec::new();
    let mut out = RunResult::default();
    for (name, kind) in modules {
        let mut spec = detect::detect(&root.join(name), kind);
        let mut r = ModuleResult {
            name: name.clone(),
            kind: kind.clone(),
            ecosystem: spec
                .ecosystem
                .map(Ecosystem::as_str)
                .unwrap_or("")
                .to_owned(),
            framework: spec.framework.clone(),
            port: spec.port,
            warnings: std::mem::take(&mut spec.warnings),
            ..Default::default()
        };
        r.warnings
            .extend(spec.gaps.iter().map(|g| format!("Falta {}", g.describe())));
        let info = ModuleInfo {
            name: name.clone(),
            kind: kind.clone(),
            spec,
        };
        r.skipped = !info.deployable();
        for f in templates::module_files(&info) {
            match write(root, &f)? {
                Written::Yes => r.files.push(f.path),
                Written::Kept => r.kept.push(f.path),
            }
        }
        infos.push(info);
        out.modules.push(r);
    }
    for (name, route) in templates::routes(&infos) {
        if let Some(r) = out.modules.iter_mut().find(|r| r.name == name) {
            r.route = route;
        }
    }
    for f in templates::project_files(&slug(&project), &infos) {
        match write(root, &f)? {
            Written::Yes => out.files.push(f.path),
            Written::Kept => out.kept.push(f.path),
        }
    }
    Ok(out)
}

/// Pregunta al LLM los datos que faltan. Devuelve la respuesta y su coste.
async fn ask(
    ctx: &Arc<Ctx>,
    job: &RunRow,
    module: &Module,
    choice: &Choice,
    dir: &Path,
    kind: &str,
    spec: &detect::Spec,
) -> anyhow::Result<(fill::Answer, i64)> {
    let provider = ctx.providers.get(&choice.provider).ok_or_else(|| {
        anyhow::anyhow!(
            "el proveedor {} no está configurado (falta su clave de API)",
            choice.provider
        )
    })?;
    let mut req = Request::new(&choice.model, fill::SYSTEM);
    req.messages = vec![Message::user_text(fill::prompt(
        dir,
        &module.name,
        kind,
        spec,
    ))];
    req.json_schema = Some(fill::schema());
    req.max_tokens = 2_000;
    let response = provider.complete(&req).await;
    let (usage, model, status, message) = match &response {
        Ok(r) => (
            r.usage.clone(),
            r.model.clone(),
            StepStatus::Progress,
            format!("{}: datos de la plantilla con {}", module.name, r.model),
        ),
        Err(e) => (
            Default::default(),
            choice.model.clone(),
            StepStatus::Failed,
            format!("{}: la llamada a {} falló: {e}", module.name, choice.model),
        ),
    };
    let cost = usage.cost_micros_usd as i64;
    let (read, written) = (usage.tokens_read() as i64, usage.output_tokens as i64);
    if (cost > 0 || read > 0 || written > 0)
        && let Err(e) = store::add_cost(&ctx.pool, job.id, cost, read, written).await
    {
        tracing::error!(error = %e, "no se pudo guardar el coste");
    }
    let mut step = tracker::step(
        &job.project_id.to_string(),
        &job.id.to_string(),
        "llm.call",
        status,
        message,
    );
    step.module_id = module.id.clone();
    step.llm_usage = Some(LlmUsage {
        purpose: choice.purpose.clone(),
        profile: choice.profile.clone(),
        provider: choice.provider.clone(),
        model,
        input_tokens: usage.input_tokens as i64,
        output_tokens: usage.output_tokens as i64,
        cache_read_tokens: usage.cache_read_tokens as i64,
        cache_write_tokens: usage.cache_write_tokens as i64,
        cost_micros_usd: cost,
    });
    tracker::record_best_effort(&ctx.tracker, step).await;
    let text = response?.text();
    let answer: fill::Answer =
        serde_json::from_str(&text).context("la respuesta no es el JSON esperado")?;
    Ok((answer, cost))
}

/// La carpeta existe y ningún tramo es un enlace simbólico.
fn is_real_dir(root: &Path, rel: &str) -> bool {
    safe_path(root, rel).is_some_and(|p| p.is_dir())
}

/// Ruta dentro de `root` sin pasar por enlaces simbólicos (los ficheros del
/// repositorio vienen de fuera: un enlace podría apuntar fuera del worktree).
fn safe_path(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for part in rel.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        cur.push(part);
        if std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
            return None;
        }
    }
    Some(cur)
}

#[derive(Debug, PartialEq)]
enum Written {
    Yes,
    /// Lo editó una persona (sin la marca): no se toca.
    Kept,
}

fn write(root: &Path, f: &File) -> anyhow::Result<Written> {
    let path = safe_path(root, &f.path)
        .with_context(|| format!("{} pasa por un enlace simbólico: no se escribe", f.path))?;
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        if !meta.is_file() {
            anyhow::bail!("{} existe y no es un fichero", f.path);
        }
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if !templates::is_generated(&current) {
            return Ok(Written::Kept);
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("no se pudo crear {}", parent.display()))?;
    }
    std::fs::write(&path, &f.content).with_context(|| format!("no se pudo escribir {}", f.path))?;
    Ok(Written::Yes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slug("Mi Tienda 2"), "mi-tienda-2");
        assert_eq!(slug("¡¡!!"), "proyecto");
    }

    #[test]
    fn writes_only_generated_files() {
        let d = tempfile::tempdir().unwrap();
        let f = |c: &str| File {
            path: "web/Dockerfile".into(),
            content: format!("{}\n{c}", templates::MARK),
        };
        assert_eq!(write(d.path(), &f("v1")).unwrap(), Written::Yes);
        assert_eq!(write(d.path(), &f("v2")).unwrap(), Written::Yes);
        assert!(
            std::fs::read_to_string(d.path().join("web/Dockerfile"))
                .unwrap()
                .ends_with("v2")
        );
        // Una persona quita la marca: es suyo.
        std::fs::write(d.path().join("web/Dockerfile"), "FROM mio\n").unwrap();
        assert_eq!(write(d.path(), &f("v3")).unwrap(), Written::Kept);
        assert_eq!(
            std::fs::read_to_string(d.path().join("web/Dockerfile")).unwrap(),
            "FROM mio\n"
        );
    }

    #[test]
    fn never_follows_symlinks() {
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), d.path().join("web")).unwrap();
        let f = File {
            path: "web/Dockerfile".into(),
            content: templates::MARK.into(),
        };
        assert!(write(d.path(), &f).is_err());
        assert!(!outside.path().join("Dockerfile").exists());
        assert!(!is_real_dir(d.path(), "web"));
        std::fs::create_dir(d.path().join("api")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", d.path().join("api/Dockerfile")).unwrap();
        let f = File {
            path: "api/Dockerfile".into(),
            content: templates::MARK.into(),
        };
        assert!(write(d.path(), &f).is_err());
    }
}
