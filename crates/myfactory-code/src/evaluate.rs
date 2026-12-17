//! Evaluación de una versión del Student, sin IA (docs/llm-plan.md).
//!
//! El entrenador genera la salida de cada caso del benchmark; aquí se
//! comprueba como cualquier tarea: un worktree en el commit base, la salida
//! en `src/ops/<op>.rs`, `cargo build` y `cargo test` en el sandbox y el test
//! de cada regla que cita la tarea. Los tests generados desde las reglas son
//! la prueba de que el código hace lo que debe. Nada se integra.
//!
//! Los trabajos `evaluate` salen de la cola de myfactory-distill.

use std::sync::Arc;
use std::time::Duration;

use myfactory_proto::distill::v1::{ClaimJobRequest, FinishJobRequest, GetExampleRequest};
use myfactory_proto::memory::v1::{AcquireWorktreeRequest, ReleaseWorktreeRequest, WorktreeMode};
use serde_json::{Value, json};

use crate::sandbox::{CheckReport, CheckRequest};
use crate::{Ctx, rules, sandbox, student};

/// Cada cuánto se mira si hay evaluaciones pendientes.
const POLL: Duration = Duration::from_secs(30);

/// Un caso del benchmark tal como llega en el trabajo.
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct Case {
    pub example_id: String,
    pub project_id: String,
    pub module: String,
    pub operation: String,
    pub base_commit: String,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub latency_ms: u64,
}

/// ¿Compiló? Si no hay un paso de build aparte, cuenta el resultado entero.
pub fn compiled(report: &CheckReport) -> bool {
    let builds: Vec<bool> = report
        .modules
        .iter()
        .flat_map(|m| &m.steps)
        .filter(|s| s.name.contains("build") || s.name.contains("check"))
        .map(|s| s.ok)
        .collect();
    if builds.is_empty() {
        report.passed
    } else {
        builds.iter().all(|ok| *ok)
    }
}

/// ¿Implementa lo que el Teacher implementó? Una salida que deja más
/// `NotImplemented` que la del Teacher compila y pasa los tests (el stub ya
/// lo hacía), pero no hace la tarea: no cuenta como aprobada.
pub fn implemented(output: &str, teacher: &str) -> bool {
    let left = |s: &str| s.matches("NotImplemented").count();
    !output.trim().is_empty() && left(output) <= left(teacher)
}

/// Los ids de reglas que cita la tarea: los de su sección `# Tarea` (lo que
/// el runner exige que tenga test).
pub fn cited_ids(input: &str) -> Vec<String> {
    let task = input.split("\n# Fichero").next().unwrap_or("");
    rules::ids_in(&[task])
}

/// Comprueba un caso. Devuelve su resultado para myfactory-distill.
pub async fn check_case(ctx: &Arc<Ctx>, version: &str, case: &Case) -> Value {
    let job = format!("eval-{version}-{}", case.example_id);
    let mut out = json!({
        "example_id": case.example_id,
        "implemented": false,
        "compiled": false,
        "tests_passed": false,
        "rules_tested": false,
        "latency_ms": case.latency_ms,
        "error": "",
    });
    let (input, teacher) = match ctx.distill.clone() {
        Some(d) => d
            .clone()
            .get_example(GetExampleRequest {
                id: case.example_id.clone(),
            })
            .await
            .map(|e| {
                let e = e.into_inner();
                (e.input, e.output)
            })
            .unwrap_or_default(),
        None => Default::default(),
    };
    out["implemented"] = json!(implemented(&case.output, &teacher));
    let wt = match ctx
        .memory
        .workspace
        .clone()
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: case.project_id.clone(),
            mode: WorktreeMode::Write as i32,
            base_commit: case.base_commit.clone(),
            holder: crate::tracker::SERVICE.to_owned(),
            job_id: job.clone(),
            ttl_seconds: 3600,
        })
        .await
    {
        Ok(w) => w.into_inner(),
        Err(s) => {
            out["error"] = json!(format!("no se pudo pedir el worktree: {}", s.message()));
            return out;
        }
    };
    let path = student::op_path(&case.module, &case.operation);
    let root = std::path::PathBuf::from(&wt.path);
    let written = std::fs::create_dir_all(root.join(&path).parent().unwrap_or(&root))
        .and_then(|_| std::fs::write(root.join(&path), &case.output));
    if let Err(e) = written {
        out["error"] = json!(format!("no se pudo escribir {path}: {e}"));
    } else {
        let changed = vec![path.clone()];
        let report = ctx
            .sandbox
            .check(CheckRequest {
                project_id: &case.project_id,
                task_id: &job,
                worktree: &root,
                changed: &changed,
            })
            .await;
        if report.infra_error || report.out_of_disk() {
            out["error"] = json!(report.note);
        } else {
            out["compiled"] = json!(compiled(&report));
            out["tests_passed"] = json!(report.passed);
            out["rules_tested"] =
                json!(rules::missing(&root, &case.module, &cited_ids(&input)).is_empty());
            if !report.passed {
                let mut f = report.failures();
                crate::tools::truncate_bytes(&mut f, 2000);
                out["error"] = json!(f);
            }
        }
    }
    let _ = ctx
        .memory
        .workspace
        .clone()
        .release_worktree(ReleaseWorktreeRequest { worktree_id: wt.id })
        .await;
    sandbox::cleanup(&ctx.config.sandbox_root, &case.project_id, &job);
    out
}

/// Pide un trabajo `evaluate` (o `teacher`) y lo hace. `false` si no había.
pub async fn evaluate_next(ctx: &Arc<Ctx>) -> anyhow::Result<bool> {
    let Some(client) = ctx.distill.clone() else {
        return Ok(false);
    };
    let Some(job) = client
        .clone()
        .claim_job(ClaimJobRequest {
            kinds: vec!["evaluate".into(), "teacher".into()],
            worker: crate::tracker::SERVICE.to_owned(),
        })
        .await?
        .into_inner()
        .job
    else {
        return Ok(false);
    };
    let payload: Value = serde_json::from_str(&job.payload).unwrap_or_default();
    if job.kind == "teacher" {
        let id = uuid::Uuid::parse_str(&job.id).unwrap_or_default();
        let (ok, error, result) = match crate::teacher::run(ctx, id, &payload).await {
            Ok(r) => (true, String::new(), r),
            Err(e) => (false, format!("{e:#}"), json!({})),
        };
        client
            .clone()
            .finish_job(FinishJobRequest {
                id: job.id,
                ok,
                error,
                result: result.to_string(),
            })
            .await?;
        return Ok(true);
    }
    let version = payload["version"].as_str().unwrap_or("").to_owned();
    let cases: Vec<Case> = serde_json::from_value(payload["cases"].clone()).unwrap_or_default();
    tracing::info!(
        version,
        cases = cases.len(),
        "evaluando una versión del Student"
    );
    let mut results = Vec::with_capacity(cases.len());
    for case in &cases {
        results.push(check_case(ctx, &version, case).await);
    }
    client
        .clone()
        .finish_job(FinishJobRequest {
            id: job.id,
            ok: true,
            error: String::new(),
            result: json!({"cases": results}).to_string(),
        })
        .await?;
    Ok(true)
}

/// Bucle de las evaluaciones.
pub async fn evaluate_loop(ctx: Arc<Ctx>, mut stop: tokio::sync::watch::Receiver<bool>) {
    if ctx.distill.is_none() {
        return;
    }
    loop {
        let mut more = true;
        while more {
            more = match evaluate_next(&ctx).await {
                Ok(m) => m,
                Err(e) => {
                    tracing::debug!(error = %e, "no se pudo pedir una evaluación");
                    false
                }
            };
            if *stop.borrow() {
                return;
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(POLL) => {}
            _ = stop.changed() => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::{Ecosystem, ModuleCheck, StepResult};

    #[test]
    fn compiled_looks_at_the_build_step() {
        let r = |steps: Vec<(&str, bool)>| CheckReport {
            passed: steps.iter().all(|(_, ok)| *ok),
            modules: vec![ModuleCheck {
                dir: "m".into(),
                ecosystem: Ecosystem::Rust,
                steps: steps
                    .into_iter()
                    .map(|(n, ok)| StepResult {
                        name: n.into(),
                        ok,
                        output: String::new(),
                    })
                    .collect(),
            }],
            ..Default::default()
        };
        assert!(compiled(&r(vec![("build", true), ("test", false)])));
        assert!(!compiled(&r(vec![("build", false)])));
        assert!(compiled(&r(vec![("test", true)])));
    }

    #[test]
    fn leaving_the_stub_is_not_implementing() {
        let stub = "fn a() { Err(OpError::NotImplemented(x)) }\nfn b() { Err(OpError::NotImplemented(y)) }";
        let teacher = "fn a() { Ok(()) }\nfn b() { Err(OpError::NotImplemented(y)) }";
        assert!(!implemented(stub, teacher), "deja el stub de a");
        assert!(implemented(teacher, teacher));
        assert!(implemented("fn a() { Ok(()) }\nfn b() { Ok(()) }", teacher));
        assert!(!implemented("  ", teacher));
    }

    #[test]
    fn cites_only_the_task_section() {
        let input = "# Tarea\nUsa R-002.\n\n# Fichero\nx\n# Reglas\n\"R-009\"";
        assert_eq!(cited_ids(input), ["R-002"]);
    }
}
