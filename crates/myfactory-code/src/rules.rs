//! Código desde reglas.
//!
//! Un módulo que sale de un análisis no copia el código legacy: se escribe
//! desde cero a partir de sus reglas aprobadas (`<módulo>/rules/`, formato
//! `rules/v1`) y con el stack de su tipo. Aquí está lo que eso añade a la
//! generación:
//! - el stack de cada tipo ([`stack`]);
//! - las reglas para el planificador ([`load`], [`prompt`]);
//! - el `.proto` de un `service`, generado sin LLM desde `operations.json`
//!   antes de planificar ([`write_proto`]);
//! - las carpetas que los programadores no pueden tocar ([`protected`]);
//! - la comprobación fija del verificador: cada regla o decisión que cita
//!   una tarea aparece en el código del módulo, en sus tests ([`missing`]).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, IntegrateRequest, ListFilesRequest, ReadFilesRequest,
    ReleaseWorktreeRequest, WorktreeMode, integrate_response,
};
use myfactory_rules::RuleSet;
use regex::Regex;

use crate::Ctx;

/// Caracteres de reglas que se ponen en el prompt del planificador.
const MAX_PROMPT_CHARS: usize = 150_000;

/// Stack de un tipo de módulo. `module` es su carpeta.
pub fn stack(kind: &str, module: &str) -> String {
    let proto = proto_path(module);
    match kind {
        "service" => format!(
            "Servicio interno en Rust (edición 2024) que expone sus operaciones por gRPC con \
             `tonic` y `prost`, sobre `tokio`.\n\
             - El contrato es `{proto}`: se genera desde `rules/operations.json` y no se edita a \
             mano. Compílalo en `build.rs` con `tonic-prost-build`; usa `protoc-bin-vendored` para \
             protoc (en el contenedor de build no hay protoc).\n\
             - Escucha por TCP en el puerto de la variable `PORT` (por defecto 50051).\n\
             - Los errores de negocio son `tonic::Status` con el motivo de `ErrorReason` del \
             .proto.\n\
             - `Cargo.toml` en la raíz del módulo; `cargo build` y `cargo test` deben pasar."
        ),
        "api" => "API pública en Rust (edición 2024) con `axum` sobre `tokio` y `utoipa` para el \
             OpenAPI (en `/openapi.json`).\n\
             - Escucha en el puerto de la variable `PORT` (por defecto 8080).\n\
             - Si llama a un módulo `service`, lo hace por gRPC con `tonic`, compilando su .proto \
             (`../<servicio>/proto/`) en `build.rs` con `tonic-prost-build` y `protoc-bin-vendored`. \
             Su dirección está en la variable `<SERVICIO>_GRPC_ADDR` (en mayúsculas y con `_`: \
             `PEDIDOS_GRPC_ADDR=http://pedidos:50051`).\n\
             - `Cargo.toml` en la raíz del módulo; `cargo build` y `cargo test` deben pasar."
            .to_owned(),
        "frontend" => "Frontend con Vite, React, TypeScript y Tailwind CSS.\n\
             - Llama a los módulos `api` con tipos generados de su OpenAPI.\n\
             - Tests con Vitest; `npm run build` y `npm test` deben pasar."
            .to_owned(),
        _ => String::new(),
    }
}

/// Ruta del .proto de un `service`: `<módulo>/proto/<módulo_con_guiones_bajos>.proto`.
pub fn proto_path(module: &str) -> String {
    format!("{module}/proto/{}.proto", module.replace('-', "_"))
}

/// Carpetas del módulo que un programador no puede tocar.
pub fn protected(module: &str) -> Vec<String> {
    vec![format!("{module}/rules"), format!("{module}/proto")]
}

/// Reglas del módulo en un commit: ficheros por nombre y ya leídas.
pub async fn load(
    ctx: &Ctx,
    project: &str,
    commit: &str,
    module: &str,
) -> anyhow::Result<(BTreeMap<String, String>, RuleSet)> {
    let dir = format!("{module}/rules");
    let entries = ctx
        .memory
        .workspace
        .clone()
        .list_files(ListFilesRequest {
            project_id: project.to_owned(),
            commit: commit.to_owned(),
            prefix: dir.clone(),
            recursive: false,
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudieron listar {dir}/: {}", s.message()))?
        .into_inner()
        .entries;
    let paths: Vec<String> = entries
        .into_iter()
        .filter(|e| !e.is_dir && e.path.ends_with(".json"))
        .map(|e| e.path)
        .collect();
    if paths.is_empty() {
        anyhow::bail!("{dir}/ no tiene reglas en el commit {commit}");
    }
    let read = ctx
        .memory
        .workspace
        .clone()
        .read_files(ReadFilesRequest {
            project_id: project.to_owned(),
            commit: commit.to_owned(),
            paths,
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudieron leer las reglas: {}", s.message()))?
        .into_inner();
    let mut files = BTreeMap::new();
    for f in read.files {
        if f.truncated {
            anyhow::bail!("{} es demasiado grande para leerlo", f.path);
        }
        let name = f.path.rsplit('/').next().unwrap_or_default().to_owned();
        files.insert(name, String::from_utf8_lossy(&f.content).into_owned());
    }
    let (set, issues) = RuleSet::parse(&files);
    if let Some(i) = issues.first() {
        anyhow::bail!("las reglas no se pueden leer: {i}");
    }
    Ok((files, set))
}

/// Las reglas para el prompt del planificador, recortadas si son muy largas.
pub fn prompt(files: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for (name, content) in files {
        out.push_str(&format!("--- rules/{name}\n{content}\n"));
    }
    if out.chars().count() > MAX_PROMPT_CHARS {
        let cut: String = out.chars().take(MAX_PROMPT_CHARS).collect();
        format!("{cut}\n[recortado: los programadores leen rules/ completo con sus herramientas]")
    } else {
        out
    }
}

/// Escribe el .proto de un `service` desde sus reglas y lo integra. Devuelve
/// el commit de main después (el mismo si no cambió nada).
pub async fn write_proto(
    ctx: &Ctx,
    project: &str,
    job: &str,
    module: &str,
    set: &RuleSet,
) -> anyhow::Result<String> {
    let proto = myfactory_rules::proto::generate(module, set)
        .map_err(|e| anyhow::anyhow!("no se pudo generar el .proto: {e}"))?;
    let path = proto_path(module);
    for _ in 0..2 {
        let wt = ctx
            .memory
            .workspace
            .clone()
            .acquire_worktree(AcquireWorktreeRequest {
                project_id: project.to_owned(),
                mode: WorktreeMode::Write as i32,
                base_commit: String::new(),
                holder: crate::tracker::SERVICE.to_owned(),
                job_id: job.to_owned(),
                ttl_seconds: 0,
            })
            .await
            .map_err(|s| anyhow::anyhow!("no se pudo pedir el worktree: {}", s.message()))?
            .into_inner();
        let written = (|| {
            let full = Path::new(&wt.path).join(&path);
            std::fs::create_dir_all(full.parent().expect("tiene carpeta"))?;
            std::fs::write(&full, &proto)
        })();
        let result = match written {
            Ok(()) => ctx
                .memory
                .workspace
                .clone()
                .integrate(IntegrateRequest {
                    worktree_id: wt.id.clone(),
                    commit_message: format!("proto: contrato de {module} desde sus reglas"),
                    job_id: job.to_owned(),
                })
                .await
                .map(|r| r.into_inner().result)
                .map_err(|s| anyhow::anyhow!("no se pudo integrar el .proto: {}", s.message())),
            Err(e) => Err(anyhow::anyhow!("no se pudo escribir {path}: {e}")),
        };
        let _ = ctx
            .memory
            .workspace
            .clone()
            .release_worktree(ReleaseWorktreeRequest { worktree_id: wt.id })
            .await;
        match result? {
            Some(integrate_response::Result::Success(s)) => return Ok(s.commit),
            Some(integrate_response::Result::Conflict(_)) => continue,
            None => anyhow::bail!("respuesta de integración vacía"),
        }
    }
    anyhow::bail!("el .proto da conflicto con main dos veces seguidas")
}

static RULE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([RD])-([0-9]{3,})\b").unwrap());

/// Ids de reglas y decisiones citados en un texto (`R-014`, `D-002`), sin
/// repetir y en orden.
pub fn ids_in(texts: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in texts {
        for c in RULE_ID.captures_iter(t) {
            let id = format!("{}-{}", &c[1], &c[2]);
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

/// Cómo se nombra un id en el código: `R-014` → `r_014`.
pub fn code_name(id: &str) -> String {
    id.to_ascii_lowercase().replace('-', "_")
}

/// Ids que no aparecen en ningún fichero del módulo (fuera de `rules/` y
/// `proto/`) ni como `r_014` ni como `R-014`. `root` es el worktree.
pub fn missing(root: &Path, module: &str, ids: &[String]) -> Vec<String> {
    if ids.is_empty() {
        return Vec::new();
    }
    let mut pending: Vec<&String> = ids.iter().collect();
    let skip = protected(module);
    let mut stack = vec![root.join(module)];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                let skipped = skip.contains(&rel)
                    || matches!(name.as_ref(), "target" | "node_modules" | ".git" | "dist");
                if !skipped {
                    stack.push(path);
                }
                continue;
            }
            if e.metadata().map(|m| m.len()).unwrap_or(0) > 1024 * 1024 {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let lower = text.to_ascii_lowercase();
            pending.retain(|id| !(lower.contains(&code_name(id)) || text.contains(id.as_str())));
            if pending.is_empty() {
                return Vec::new();
            }
        }
    }
    pending.into_iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_names() {
        let ids = ids_in(&["Implementa R-014 y D-002", "otra vez R-014; R-3 no cuenta"]);
        assert_eq!(ids, ["R-014", "D-002"]);
        assert_eq!(code_name("R-014"), "r_014");
        assert_eq!(
            proto_path("order-service"),
            "order-service/proto/order_service.proto"
        );
    }

    #[test]
    fn finds_missing_rule_tests() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        // Las reglas citan todos los ids: no cuentan.
        w(
            "orders/rules/rules.json",
            r#"{"rules": [{"id": "R-001"}, {"id": "R-002"}]}"#,
        );
        w(
            "orders/src/lib.rs",
            "#[test]\nfn r_001_rejects_orders_below_minimum() {}\n",
        );
        w("orders/target/debug/x", "r_002");
        let ids = vec!["R-001".to_owned(), "R-002".to_owned()];
        assert_eq!(missing(d.path(), "orders", &ids), ["R-002"]);
        w("orders/tests/rules.rs", "// Prueba de R-002\n");
        assert!(missing(d.path(), "orders", &ids).is_empty());
    }

    #[test]
    fn stacks() {
        assert!(stack("service", "pagos").contains("pagos/proto/pagos.proto"));
        assert!(stack("api", "x").contains("axum"));
        assert!(stack("frontend", "x").contains("React"));
        assert_eq!(stack("", "x"), "");
    }
}
