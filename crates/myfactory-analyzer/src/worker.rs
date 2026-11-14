//! Trabajador de la cola: ejecuta los análisis uno a uno.
//!
//! Por cada análisis:
//! 1. Pide a myfactory-memory un worktree de lectura sobre el commit actual.
//! 2. Analiza la carpeta `legacy/` (en un hilo de bloqueo).
//! 3. Envía símbolos, imports, paquetes y endpoints al grafo (myfactory-memory
//!    es el único que escribe en MyGraph).
//! 4. Busca vulnerabilidades con Trivy, escribe el borrador de plan y el
//!    informe en PDF (Typst). Si Trivy o Typst no están, el análisis sigue.
//! 5. Guarda el informe y deja un resumen en `Project.analysis`.
//! 6. Devuelve el worktree, también si algo falla.
//!
//! Cada etapa se registra en myfactory-tracking con el id del análisis.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, CodeEndpoint, CodeFile, CodeSymbol, GetProjectRequest,
    ReleaseWorktreeRequest, UpdateProjectRequest, WorktreeMode, WriteCodeGraphRequest,
};
use myfactory_proto::tracking::v1::StepStatus;

use crate::analysis::{self, CodeFileInfo};
use crate::store::{self, AnalysisRow};
use crate::{Ctx, pdf, plan, security, tracker};

/// Carpeta del workspace con el código importado.
pub const LEGACY_DIR: &str = "legacy";
/// Versión del formato del informe.
pub const REPORT_VERSION: u32 = 1;

/// Bucle del trabajador: toma análisis hasta que `shutdown` se cierre.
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

async fn process(ctx: &Arc<Ctx>, job: AnalysisRow) {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    tracing::info!(analysis = %id, project = %project, "análisis empezado");
    tracker::record_best_effort(
        &ctx.tracker,
        tracker::step(
            &project,
            &id,
            "analysis.start",
            StepStatus::Started,
            "Análisis empezado",
        ),
    )
    .await;
    let result = execute(ctx, &job).await;
    match result {
        Ok((commit, summary)) => {
            let mut step = tracker::step(
                &project,
                &id,
                "analysis.finish",
                StepStatus::Succeeded,
                summary,
            );
            step.commit = commit;
            tracker::record_best_effort(&ctx.tracker, step).await;
        }
        Err(e) => {
            let message = format!("{e:#}");
            tracing::warn!(analysis = %id, error = %message, "análisis fallido");
            if let Err(db) = store::fail(&ctx.pool, job.id, &message).await {
                tracing::error!(error = %db, "no se pudo guardar el fallo del análisis");
            }
            tracker::record_best_effort(
                &ctx.tracker,
                tracker::step(
                    &project,
                    &id,
                    "analysis.finish",
                    StepStatus::Failed,
                    format!("Análisis fallido: {message}"),
                ),
            )
            .await;
        }
    }
}

/// Ejecuta el análisis. Devuelve el commit y el texto final.
async fn execute(ctx: &Arc<Ctx>, job: &AnalysisRow) -> anyhow::Result<(String, String)> {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    let wt = ctx
        .memory
        .workspace
        .clone()
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: project.clone(),
            mode: WorktreeMode::Read as i32,
            base_commit: String::new(),
            holder: tracker::SERVICE.to_owned(),
            job_id: id.clone(),
            ttl_seconds: ctx.config.worktree_ttl_seconds,
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudo pedir el worktree: {}", s.message()))?
        .into_inner();
    let result = analyze_worktree(ctx, job, &wt.path, &wt.base_commit).await;
    if let Err(e) = ctx
        .memory
        .workspace
        .clone()
        .release_worktree(ReleaseWorktreeRequest {
            worktree_id: wt.id.clone(),
        })
        .await
    {
        tracing::warn!(error = %e.message(), "no se pudo devolver el worktree");
    }
    let summary = result?;
    Ok((wt.base_commit, summary))
}

async fn analyze_worktree(
    ctx: &Arc<Ctx>,
    job: &AnalysisRow,
    worktree: &str,
    commit: &str,
) -> anyhow::Result<String> {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    store::set_commit(&ctx.pool, job.id, commit).await?;
    let root: PathBuf = Path::new(worktree).join(LEGACY_DIR);
    if !root.is_dir() {
        anyhow::bail!("el workspace no tiene la carpeta {LEGACY_DIR}/: importa primero un zip");
    }

    // El análisis es CPU y disco: va en un hilo de bloqueo. Las etapas llegan
    // por un canal y se registran según pasan.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let walk_root = root.clone();
    let task = tokio::task::spawn_blocking(move || {
        analysis::analyze(&walk_root, |stage| {
            let _ = tx.send(stage.to_owned());
        })
    });
    let progress = |stage: String| {
        let mut step = tracker::step(
            &project,
            &id,
            "analysis.progress",
            StepStatus::Progress,
            stage,
        );
        step.commit = commit.to_owned();
        tracker::record_best_effort(&ctx.tracker, step)
    };
    while let Some(stage) = rx.recv().await {
        progress(stage).await;
    }
    let output = task
        .await
        .context("la tarea de análisis falló")?
        .context("no se pudo leer la carpeta legacy/")?;

    // Vulnerabilidades.
    progress("Vulnerabilidades (Trivy)".into()).await;
    let security = security::scan(&root, &ctx.config.trivy).await;
    if !security.available {
        tracing::warn!(error = %security.error, "sin análisis de vulnerabilidades");
    }

    // Grafo.
    progress("Grafo de legacy".into()).await;
    let graph = ctx
        .memory
        .graph
        .clone()
        .write_code_graph(WriteCodeGraphRequest {
            project_id: project.clone(),
            commit: commit.to_owned(),
            prefix: LEGACY_DIR.to_owned(),
            files: output.files.iter().map(to_code_file).collect(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudo escribir el grafo: {}", s.message()))?
        .into_inner();

    // Plan e informe.
    progress("Plan e informe PDF".into()).await;
    let project_name = ctx
        .memory
        .projects
        .clone()
        .get_project(GetProjectRequest {
            project_id: project.clone(),
        })
        .await
        .map(|p| p.into_inner().name)
        .unwrap_or_else(|_| project.clone());
    let report = &output.report;
    let plan_markdown = plan::generate(&project_name, commit, report, &security);
    let mut result = serde_json::to_value(report).context("informe no serializable")?;
    let finished_at = chrono::Utc::now().to_rfc3339();
    if let serde_json::Value::Object(map) = &mut result {
        map.insert("version".into(), REPORT_VERSION.into());
        map.insert("analysis_id".into(), id.clone().into());
        map.insert("commit".into(), commit.into());
        map.insert("root".into(), LEGACY_DIR.into());
        map.insert("generated_at".into(), finished_at.clone().into());
        map.insert(
            "graph".into(),
            serde_json::json!({
                "symbols": graph.symbols,
                "imports": graph.imports,
                "packages": graph.packages,
                "endpoints": graph.endpoints,
            }),
        );
        map.insert("security".into(), serde_json::to_value(&security)?);
        map.insert("plan_markdown".into(), plan_markdown.into());
    }
    // Sin PDF el análisis sigue siendo válido: se registra y se continúa.
    let pdf = match pdf::render(&project_name, &result, &ctx.config.typst).await {
        Ok(bytes) => Some(bytes),
        Err(e) => {
            tracing::warn!(error = format!("{e:#}"), "no se pudo generar el PDF");
            let step = tracker::step(
                &project,
                &id,
                "analysis.pdf",
                StepStatus::Failed,
                format!("No se pudo generar el informe PDF: {e}"),
            );
            tracker::record_best_effort(&ctx.tracker, step).await;
            None
        }
    };
    if let serde_json::Value::Object(map) = &mut result {
        map.insert("has_pdf".into(), pdf.is_some().into());
    }
    let summary = serde_json::json!({
        "analysis_id": id,
        "commit": commit,
        "finished_at": finished_at,
        "root": LEGACY_DIR,
        "totals": report.totals,
        "languages": report.languages.iter().filter(|l| l.programming).take(5).collect::<Vec<_>>(),
        "architecture": {
            "style": report.architecture.style,
            "summary": report.architecture.summary,
        },
        "duplication_percent": report.duplication.percent,
        "accessibility_issues": report.accessibility.total,
        "security": {
            "available": security.available,
            "by_severity": security.by_severity,
            "vulnerabilities": security.vulnerability_count,
            "secrets": security.secret_count,
            "misconfigurations": security.misconfiguration_count,
        },
    });
    if let Err(s) = ctx
        .memory
        .projects
        .clone()
        .update_project(UpdateProjectRequest {
            project_id: project.clone(),
            analysis: myfactory_rpc::json::json_to_struct(&summary),
            plan_markdown: None,
        })
        .await
    {
        // El informe ya está guardado: el resumen del proyecto no es crítico.
        tracing::warn!(error = %s.message(), "no se pudo guardar el resumen en el proyecto");
    }

    // Al final, para que quien vea el análisis terminado ya tenga el resumen.
    store::succeed(&ctx.pool, job.id, &result, pdf.as_deref()).await?;

    let t = &report.totals;
    let vulns = if security.available {
        format!(
            ", {} vulnerabilidades críticas o altas",
            security.critical_or_high()
        )
    } else {
        String::new()
    };
    Ok(format!(
        "Análisis terminado: {} ficheros, {} símbolos, {} endpoints, {}% de código duplicado{vulns}",
        t.files, t.symbols, t.endpoints, report.duplication.percent
    ))
}

/// Ruta de la carpeta analizada → ruta en el repositorio (`legacy/...`).
fn to_code_file(f: &CodeFileInfo) -> CodeFile {
    let full = |p: &str| format!("{LEGACY_DIR}/{p}");
    CodeFile {
        path: full(&f.path),
        language: f.language.clone(),
        lines: f.lines as i32,
        symbols: f
            .symbols
            .iter()
            .map(|s| CodeSymbol {
                name: s.name.clone(),
                kind: s.kind.clone(),
                line: s.line as i32,
            })
            .collect(),
        imports: f.imports.iter().map(|p| full(p)).collect(),
        packages: f.packages.clone(),
        endpoints: f
            .endpoints
            .iter()
            .map(|e| CodeEndpoint {
                method: e.method.clone(),
                route: e.route.clone(),
                line: e.line as i32,
                framework: e.framework.clone(),
            })
            .collect(),
    }
}
