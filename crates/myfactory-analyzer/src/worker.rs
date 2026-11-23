//! Trabajador de la cola: ejecuta los análisis uno a uno.
//!
//! Por cada análisis:
//! 1. Pide a myfactory-memory un worktree de lectura sobre el commit actual.
//! 2. Analiza la carpeta pedida (en un hilo de bloqueo): una importación
//!    (`legacy/<importación>/`) o la carpeta de un módulo.
//! 3. Envía símbolos, imports, paquetes y endpoints al grafo (myfactory-memory
//!    es el único que escribe en MyGraph).
//! 4. Busca vulnerabilidades con Trivy, escribe el borrador de plan y el
//!    informe en PDF (Typst). Si Trivy o Typst no están, el análisis sigue.
//! 5. Si la carpeta es una importación, propone un módulo por cada parte
//!    detectada, con su tipo y su plan. No los crea: los crea
//!    myfactory-memory cuando una persona les pone nombre. Si es la carpeta
//!    de un módulo, deja el resumen en el módulo.
//! 6. Guarda el informe y devuelve el worktree, también si algo falla.
//!
//! Cada etapa se registra en myfactory-tracking con el id del análisis.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context;
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, CodeEndpoint, CodeFile, CodeSymbol, GetProjectRequest,
    ListModulesRequest, ReleaseWorktreeRequest, UpdateModuleRequest, WorktreeMode,
    WriteCodeGraphRequest,
};
use myfactory_proto::tracking::v1::StepStatus;

use crate::analysis::{self, CodeFileInfo, Report, facts};
use crate::security::Security;
use crate::store::{self, AnalysisRow};
use crate::{Ctx, pdf, plan, security, tracker};

/// Carpeta del workspace con el código importado (`legacy/<importación>/`).
pub const LEGACY_DIR: &str = "legacy";
/// Versión del formato del informe.
pub const REPORT_VERSION: u32 = 2;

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
    let result = if crate::database::is_database(&job.root) {
        crate::database::analyze(ctx, job, &wt.path, &wt.base_commit).await
    } else if crate::database_link::is_database_link(&job.root) {
        crate::database_link::analyze(ctx, job, &wt.path, &wt.base_commit).await
    } else {
        analyze_worktree(ctx, job, &wt.path, &wt.base_commit).await
    };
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

/// Lo que tarda cada etapa de un análisis (`timings` del informe): para ver
/// dónde se va el tiempo.
#[derive(Debug)]
struct Stopwatch {
    began: Instant,
    current: Option<(String, Instant)>,
    stages: Vec<serde_json::Value>,
}

/// Segundos con una décima (las etapas del análisis suelen durar poco).
fn tenths(d: std::time::Duration) -> f64 {
    (d.as_secs_f64() * 10.0).round() / 10.0
}

impl Stopwatch {
    fn new() -> Self {
        Self {
            began: Instant::now(),
            current: None,
            stages: Vec::new(),
        }
    }

    /// Empieza la etapa `stage` en `at` y cierra la anterior.
    fn start(&mut self, stage: &str, at: Instant) {
        self.close(at);
        self.current = Some((stage.to_owned(), at));
    }

    fn close(&mut self, at: Instant) {
        if let Some((stage, from)) = self.current.take() {
            self.stages.push(serde_json::json!({
                "stage": stage,
                "seconds": tenths(at.saturating_duration_since(from)),
            }));
        }
    }

    /// Cierra la última etapa: `{"total_seconds", "stages": [{stage, seconds}]}`.
    fn finish(mut self) -> serde_json::Value {
        self.close(Instant::now());
        serde_json::json!({
            "total_seconds": tenths(self.began.elapsed()),
            "stages": self.stages,
        })
    }
}

async fn analyze_worktree(
    ctx: &Arc<Ctx>,
    job: &AnalysisRow,
    worktree: &str,
    commit: &str,
) -> anyhow::Result<String> {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    let mut watch = Stopwatch::new();
    store::set_commit(&ctx.pool, job.id, commit).await?;
    let root_rel = job.root.as_str();
    let is_import = root_rel == LEGACY_DIR || root_rel.starts_with(&format!("{LEGACY_DIR}/"));
    let root: PathBuf = Path::new(worktree).join(root_rel);
    // El worktree es de solo lectura y sin enlaces que salgan de él, pero la
    // ruta viene de fuera: se comprueba que sigue dentro.
    let inside = root
        .canonicalize()
        .ok()
        .zip(Path::new(worktree).canonicalize().ok())
        .is_some_and(|(r, w)| r.starts_with(w));
    if !root.is_dir() || !inside {
        if is_import {
            anyhow::bail!("el workspace no tiene la carpeta {root_rel}/: importa primero un zip");
        }
        anyhow::bail!("el workspace no tiene la carpeta {root_rel}/");
    }

    // El análisis es CPU y disco: va en un hilo de bloqueo. Las etapas llegan
    // por un canal y se registran según pasan.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, Instant)>();
    let walk_root = root.clone();
    // Los ficheros se leen y se parsean una vez: las partes propuestas salen
    // del mismo `Scan`.
    let task = tokio::task::spawn_blocking(move || {
        let mut progress = |stage: &str| {
            let _ = tx.send((stage.to_owned(), Instant::now()));
        };
        let scan = analysis::scan(&walk_root, &mut progress)?;
        let output = analysis::build(&scan, progress);
        Ok::<_, std::io::Error>((Arc::new(scan), output))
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
    while let Some((stage, at)) = rx.recv().await {
        watch.start(&stage, at);
        progress(stage).await;
    }
    let (scan, output) = task
        .await
        .context("la tarea de análisis falló")?
        .with_context(|| format!("no se pudo leer la carpeta {root_rel}/"))?;

    // Vulnerabilidades.
    watch.start("Vulnerabilidades (Trivy)", Instant::now());
    progress("Vulnerabilidades (Trivy)".into()).await;
    let security = security::scan(&root, &ctx.config.trivy).await;
    if !security.available {
        tracing::warn!(error = %security.error, "sin análisis de vulnerabilidades");
    }

    // Grafo.
    watch.start("Grafo", Instant::now());
    progress(format!("Grafo de {root_rel}")).await;
    let graph = ctx
        .memory
        .graph
        .clone()
        .write_code_graph(WriteCodeGraphRequest {
            project_id: project.clone(),
            commit: commit.to_owned(),
            prefix: root_rel.to_owned(),
            files: output
                .files
                .iter()
                .map(|f| to_code_file(root_rel, f))
                .collect(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudo escribir el grafo: {}", s.message()))?
        .into_inner();

    // Plan e informe.
    watch.start("Plan", Instant::now());
    progress("Plan".into()).await;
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
    let root_title = root_rel.rsplit('/').next().unwrap_or(root_rel);
    let plan_markdown = plan::generate(root_title, root_rel, commit, report, &security, &[]);
    let proposed = if is_import {
        watch.start("Módulos propuestos y hechos", Instant::now());
        progress("Módulos propuestos".into()).await;
        let parts = propose_modules(&scan, root_rel, report, &security, &output.facts).await;
        // Hechos de cada parte, con las rutas relativas al repositorio: son
        // la entrada de la extracción de reglas de su módulo.
        let mut proposed = Vec::with_capacity(parts.len());
        for (mut prop, part_facts) in parts {
            let source = prop["source_path"].as_str().unwrap_or_default().to_owned();
            let part_path = prop["part_path"].as_str().unwrap_or_default().to_owned();
            let set = facts::FactSet::new(
                part_facts
                    .into_iter()
                    .map(|mut f| {
                        f.file = format!("{source}/{}", f.file);
                        f
                    })
                    .collect(),
            );
            store::save_facts(&ctx.pool, job.id, &part_path, &source, &set)
                .await
                .context("no se pudieron guardar los hechos")?;
            if let serde_json::Value::Object(map) = &mut prop {
                map.insert("facts".into(), serde_json::to_value(set.counts())?);
                map.insert("facts_truncated".into(), set.truncated.into());
            }
            proposed.push(prop);
        }
        proposed
    } else {
        Vec::new()
    };
    let mut result = serde_json::to_value(report).context("informe no serializable")?;
    let finished_at = chrono::Utc::now().to_rfc3339();
    if let serde_json::Value::Object(map) = &mut result {
        map.insert("version".into(), REPORT_VERSION.into());
        map.insert("analysis_id".into(), id.clone().into());
        map.insert("commit".into(), commit.into());
        map.insert("root".into(), root_rel.into());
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
        map.insert("proposed_modules".into(), proposed.clone().into());
    }
    // Sin PDF el análisis sigue siendo válido: se registra y se continúa.
    watch.start("Informe PDF", Instant::now());
    progress("Informe PDF".into()).await;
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
    // Análisis de la carpeta de un módulo: su resumen queda en el módulo.
    if !is_import {
        let mut summary = summarize(report, &security);
        if let serde_json::Value::Object(map) = &mut summary {
            map.insert("analysis_id".into(), id.clone().into());
            map.insert("commit".into(), commit.into());
            map.insert("finished_at".into(), finished_at.clone().into());
            map.insert("root".into(), root_rel.into());
        }
        if let Err(e) = save_module_summary(ctx, &project, root_rel, &summary).await {
            // El informe ya está guardado: el resumen del módulo no es crítico.
            tracing::warn!(error = %e, "no se pudo guardar el resumen en el módulo");
        }
    }

    // Lo que tardó cada etapa (sin guardar el informe, que es lo último).
    if let serde_json::Value::Object(map) = &mut result {
        map.insert("timings".into(), watch.finish());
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

/// Resumen del informe que se guarda en cada módulo.
fn summarize(report: &Report, security: &Security) -> serde_json::Value {
    serde_json::json!({
        "totals": report.totals,
        "languages": report.languages.iter().filter(|l| l.programming).take(5).collect::<Vec<_>>(),
        "architecture": {
            "style": report.architecture.style,
            "summary": report.architecture.summary,
        },
        "duplication_percent": report.duplication.percent,
        "accessibility_issues": report.accessibility.total,
        // Bases de datos que usa el legacy: el módulo tendrá la suya.
        "databases": databases_of(report),
        "security": {
            "available": security.available,
            "by_severity": security.by_severity,
            "vulnerabilities": security.vulnerability_count,
            "secrets": security.secret_count,
            "misconfigurations": security.misconfiguration_count,
        },
    })
}

/// Las bases de datos de todas las partes de un informe, sin repetir.
fn databases_of(report: &Report) -> Vec<String> {
    let mut dbs: Vec<String> = report
        .modules
        .iter()
        .flat_map(|m| m.databases.iter().cloned())
        .collect();
    dbs.sort();
    dbs.dedup();
    dbs
}

/// Guarda el resumen en el módulo cuya carpeta es `root` (si existe).
async fn save_module_summary(
    ctx: &Arc<Ctx>,
    project: &str,
    root: &str,
    summary: &serde_json::Value,
) -> anyhow::Result<()> {
    let modules = ctx
        .memory
        .modules
        .clone()
        .list_modules(ListModulesRequest {
            project_id: project.to_owned(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("{}", s.message()))?
        .into_inner()
        .modules;
    let Some(module) = modules.into_iter().find(|m| m.path == root) else {
        return Ok(());
    };
    ctx.memory
        .modules
        .clone()
        .update_module(UpdateModuleRequest {
            module_id: module.id,
            kind: None,
            plan_markdown: None,
            analysis: myfactory_rpc::json::json_to_struct(summary),
        })
        .await
        .map_err(|s| anyhow::anyhow!("{}", s.message()))?;
    Ok(())
}

/// Nombre sugerido para un módulo: válido como carpeta ('' si no sale ninguno).
pub fn suggest_name(name: &str) -> String {
    let slug = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug: String = slug
        .trim_start_matches(|c: char| !c.is_ascii_lowercase())
        .chars()
        .take(40)
        .collect();
    let slug = slug.trim_end_matches('-');
    if slug == LEGACY_DIR {
        String::new()
    } else {
        slug.to_owned()
    }
}

/// Tipo de módulo que se propone para una parte detectada. `None`: no se
/// propone módulo (librerías).
pub fn suggest_kind(detected: &str, endpoints: usize) -> Option<&'static str> {
    match detected {
        "frontend" => Some("frontend"),
        "fullstack" => Some("api"),
        "backend" | "gateway" if endpoints > 0 => Some("api"),
        "backend" | "gateway" => Some("service"),
        _ => None,
    }
}

/// Un módulo propuesto por cada parte detectada, con su tipo, su resumen y
/// sus notas (decisiones pendientes), y los hechos de esa parte (rutas
/// relativas a su carpeta). El plan del módulo lo escribe la persona al
/// crearlo. Los hechos de cada parte salen del análisis de su carpeta; si
/// esa carpeta es la raíz, son los del análisis completo (`root_facts`).
async fn propose_modules(
    scan: &Arc<analysis::Scan>,
    root_rel: &str,
    report: &Report,
    security: &Security,
    root_facts: &[facts::Fact],
) -> Vec<(serde_json::Value, Vec<facts::Fact>)> {
    let libraries: Vec<&str> = report
        .modules
        .iter()
        .filter(|m| m.kind == "library")
        .map(|m| m.path.as_str())
        .collect();
    let mut out = Vec::new();
    for m in &report.modules {
        let Some(kind) = suggest_kind(&m.kind, m.endpoints) else {
            continue;
        };
        let (part, part_facts) = if m.path.is_empty() {
            (report.clone(), root_facts.to_vec())
        } else {
            let (scan, dir) = (Arc::clone(scan), m.path.clone());
            match tokio::task::spawn_blocking(move || analysis::build(&scan.part(&dir), |_| {}))
                .await
            {
                Ok(o) => (o.report, o.facts),
                Err(_) => {
                    tracing::warn!(part = %m.path, "no se pudo analizar la parte: se omite");
                    continue;
                }
            }
        };
        let part_security = security.scoped(&m.path);
        let source = if m.path.is_empty() {
            root_rel.to_owned()
        } else {
            format!("{root_rel}/{}", m.path)
        };
        let mut notes = Vec::new();
        if m.kind == "fullstack" {
            notes.push(
                "Separar el frontend en su propio módulo de tipo frontend: esta parte mezcla                  interfaz y backend."
                    .to_owned(),
            );
        }
        for lib in &libraries {
            notes.push(format!(
                "Decidir qué se hace con el código compartido de {root_rel}/{lib}: no se                  propone como módulo."
            ));
        }
        let title = if m.name.is_empty() {
            source.rsplit('/').next().unwrap_or(&source).to_owned()
        } else {
            m.name.clone()
        };
        out.push((
            serde_json::json!({
                "source_path": source,
                "part_path": m.path,
                "detected_name": m.name,
                "suggested_name": suggest_name(&title),
                "kind": kind,
                "detected_kind": m.kind,
                "frameworks": m.frameworks,
                "databases": m.databases,
                "languages": m.languages,
                "files": m.files,
                "lines": m.lines,
                "endpoints": m.endpoints,
                "analysis": summarize(&part, &part_security),
                // Decisiones pendientes para quien escriba su plan.
                "notes": notes,
                "duplication_percent": part.duplication.percent,
                "accessibility_issues": part.accessibility.total,
                "security": part_summary_security(&part_security),
            }),
            part_facts,
        ));
    }
    if out.is_empty() {
        // Sin manifiestos reconocibles: se propone la carpeta entera.
        let kind = if report.totals.endpoints > 0 {
            "api"
        } else if !report.architecture.frontends.is_empty() {
            "frontend"
        } else {
            "service"
        };
        let title = root_rel.rsplit('/').next().unwrap_or(root_rel);
        out.push((serde_json::json!({
            "source_path": root_rel,
            "part_path": "",
            "detected_name": "",
            "suggested_name": suggest_name(title),
            "kind": kind,
            "detected_kind": "unknown",
            "frameworks": [],
            "databases": databases_of(report),
            "languages": report.languages.iter().filter(|l| l.programming).take(5).map(|l| l.name.clone()).collect::<Vec<_>>(),
            "files": report.totals.files,
            "lines": report.totals.lines,
            "endpoints": report.totals.endpoints,
            "analysis": summarize(report, security),
            "notes": [],
            "duplication_percent": report.duplication.percent,
            "accessibility_issues": report.accessibility.total,
            "security": part_summary_security(security),
        }), root_facts.to_vec()));
    }
    out
}

/// Recuento de hallazgos de seguridad de una parte (para el PDF y la interfaz).
fn part_summary_security(security: &Security) -> serde_json::Value {
    serde_json::json!({
        "available": security.available,
        "by_severity": security.by_severity,
        "vulnerabilities": security.vulnerability_count,
        "secrets": security.secret_count,
        "misconfigurations": security.misconfiguration_count,
    })
}

/// Ruta de la carpeta analizada → ruta en el repositorio (`<root>/...`).
fn to_code_file(root: &str, f: &CodeFileInfo) -> CodeFile {
    let full = |p: &str| format!("{root}/{p}");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopwatch_times_each_stage_until_the_next() {
        let mut w = Stopwatch::new();
        let t0 = w.began;
        w.start("Leyendo ficheros", t0);
        w.start("Endpoints", t0 + std::time::Duration::from_millis(1500));
        w.start("Grafo", t0 + std::time::Duration::from_millis(4250));
        let t = w.finish();
        let stages = t["stages"].as_array().unwrap();
        assert_eq!(stages.len(), 3);
        assert_eq!(stages[0]["stage"], "Leyendo ficheros");
        assert_eq!(stages[0]["seconds"], 1.5);
        assert_eq!(stages[1]["seconds"], 2.8);
        assert_eq!(stages[2]["stage"], "Grafo");
        assert!(t["total_seconds"].as_f64().unwrap() >= 0.0);
    }

    /// Compila el PDF de un proyecto con dos partes. Necesita Typst: se salta
    /// si no está `TEST_TYPST_BIN`. Con `TEST_PDF_OUT` deja el PDF ahí.
    #[tokio::test]
    async fn pdf_has_a_section_per_part() {
        let Ok(bin) = std::env::var("TEST_TYPST_BIN") else {
            eprintln!("TEST_TYPST_BIN no definida: prueba saltada");
            return;
        };
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w(
            "web/package.json",
            r#"{"name":"shop-web","dependencies":{"react":"18","react-dom":"18"}}"#,
        );
        w(
            "web/src/App.jsx",
            "export const App = () => <img src=\"a.png\" />;\n",
        );
        w(
            "api/package.json",
            r#"{"name":"shop-api","dependencies":{"express":"4"}}"#,
        );
        w(
            "api/src/app.js",
            "const app = require('express')();\napp.get('/orders', h);\napp.post('/orders', h);\n",
        );
        let scan = Arc::new(analysis::scan(d.path(), |_| {}).unwrap());
        let report = analysis::build(&scan, |_| {}).report;
        let security = Security::unavailable("trivy", "no instalado");
        let proposed: Vec<_> = propose_modules(&scan, "legacy/shop", &report, &security, &[])
            .await
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert_eq!(proposed.len(), 2);
        assert!(
            proposed
                .iter()
                .all(|p| p["tasks"].as_array().is_some_and(|t| !t.is_empty()))
        );

        let mut result = serde_json::to_value(&report).unwrap();
        let map = result.as_object_mut().unwrap();
        map.insert("analysis_id".into(), "a1".into());
        map.insert("commit".into(), "0123456789abcdef".into());
        map.insert("root".into(), "legacy/shop".into());
        map.insert("generated_at".into(), "2026-11-14T10:00:00Z".into());
        map.insert("security".into(), serde_json::to_value(&security).unwrap());
        map.insert("proposed_modules".into(), proposed.into());
        let config = pdf::TypstConfig {
            bin,
            ..Default::default()
        };
        let bytes = pdf::render("Tienda", &result, &config).await.unwrap();
        assert!(bytes.starts_with(b"%PDF"));
        if let Ok(out) = std::env::var("TEST_PDF_OUT") {
            std::fs::write(out, &bytes).unwrap();
        }
    }

    /// Cada parte propuesta lleva sus propios hechos, con rutas relativas a
    /// su carpeta (el worker les pone delante `source_path`).
    #[tokio::test]
    async fn proposals_carry_their_facts() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w(
            "web/package.json",
            r#"{"name":"shop-web","dependencies":{"react":"18","react-dom":"18"}}"#,
        );
        w(
            "web/src/cart.js",
            "export function total(lines) { if (!lines.length) { throw new Error('vacío'); } return 1; }\n",
        );
        w(
            "api/composer.json",
            r#"{"name":"shop/api","require":{"laravel/framework":"^10"}}"#,
        );
        w(
            "api/app/Models/Order.php",
            "<?php\nclass Order extends Model { protected $fillable = ['total']; }\n",
        );
        w(
            "api/routes/api.php",
            "<?php\nRoute::post('/orders', [OrderController::class, 'store']);\n",
        );
        let scan = Arc::new(analysis::scan(d.path(), |_| {}).unwrap());
        let out = analysis::build(&scan, |_| {});
        assert!(out.report.totals.facts >= 3, "{:?}", out.report.facts);
        let security = Security::unavailable("trivy", "no instalado");
        let parts = propose_modules(&scan, "legacy/shop", &out.report, &security, &out.facts).await;
        assert_eq!(parts.len(), 2);
        for (prop, part_facts) in &parts {
            assert!(!part_facts.is_empty(), "{prop}");
            let files: Vec<&str> = part_facts.iter().map(|f| f.file.as_str()).collect();
            match prop["part_path"].as_str().unwrap() {
                "web" => assert_eq!(files, ["src/cart.js", "src/cart.js"]),
                "api" => {
                    assert!(files.contains(&"app/Models/Order.php"), "{files:?}");
                    // El endpoint es una operación con su ruta.
                    assert!(part_facts.iter().any(|f| matches!(
                        &f.data,
                        facts::FactData::Operation { http: Some(h), .. } if h.route == "/orders"
                    )));
                }
                other => panic!("parte inesperada {other}"),
            }
            assert!(part_facts.iter().all(|f| !f.id.is_empty()));
        }
    }

    #[test]
    fn names_and_kinds() {
        assert_eq!(suggest_name("@shop/Web App"), "shop-web-app");
        assert_eq!(suggest_name("2fa-service"), "fa-service");
        assert_eq!(suggest_name("legacy"), "");
        assert_eq!(suggest_name("---"), "");
        assert_eq!(suggest_kind("frontend", 0), Some("frontend"));
        assert_eq!(suggest_kind("backend", 3), Some("api"));
        assert_eq!(suggest_kind("backend", 0), Some("service"));
        assert_eq!(suggest_kind("gateway", 2), Some("api"));
        assert_eq!(suggest_kind("fullstack", 0), Some("api"));
        assert_eq!(suggest_kind("library", 0), None);
    }
}
