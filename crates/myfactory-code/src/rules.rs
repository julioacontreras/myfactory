//! Código desde reglas.
//!
//! Un módulo que sale de un análisis no copia el código legacy: se escribe
//! desde cero a partir de sus reglas aprobadas (`<módulo>/rules/`, formato
//! `rules/v1`) y con el stack de su tipo. Aquí está lo que eso añade a la
//! generación:
//! - el stack de cada tipo ([`stack`]);
//! - las reglas para el planificador ([`load`], [`prompt`]);
//! - en un `service`, lo que sale de las reglas sin LLM (`.proto`, tipos,
//!   reglas y decisiones compiladas, errores, repositorios, esqueleto
//!   `tonic`), con `myfactory-codegen-rust`, antes de planificar
//!   ([`write_generated`]);
//! - las carpetas que los programadores no pueden tocar ([`protected`]);
//! - la comprobación fija del verificador: cada regla o decisión que cita
//!   una tarea aparece en el código del módulo, en sus tests ([`missing`]).

use std::collections::{BTreeMap, BTreeSet};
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
             `tonic` y `prost`, sobre `tokio`. Casi todo sale de las reglas sin LLM y ya está \
             en el repositorio:\n\
             - `{proto}`: el contrato gRPC. No se edita.\n\
             - `{module}/src/generated/`: no se edita (se regenera cuando cambian las reglas). \
             `types.rs` (structs y enums del vocabulario), `rules.rs` (cada regla compilada: \
             `r_014(&order, &settings) -> bool`, las derivaciones devuelven el valor), \
             `decisions.rs` (cada tabla: `d_001(..) -> Option<D001Output>`), `errors.rs` \
             (`BusinessError`, con `.into()` a `tonic::Status` y su `ErrorReason`), `store.rs` \
             (`Repository<T>`: en Postgres con `DATABASE_URL`, en memoria sin ella; sus métodos devuelven `Result`, que `?` convierte en `Status`), `proto_conv.rs` (`From`/`TryFrom` entre \
             `crate::pb` y los tipos) y `tests.rs` (tests de reglas y decisiones).\n\
             - El esqueleto: `Cargo.toml`, `build.rs`, `src/main.rs` (puerto `PORT`, 50051), \
             `src/lib.rs`, `src/state.rs` (`AppState` con un repositorio por término; `AppState::from_env()` elige Postgres o memoria), \
             `src/server.rs` (cada `rpc` llama a `crate::ops::<op>::handle`) y `src/ops/mod.rs`. \
             Si hace falta cambiar uno (p. ej. una dependencia), se borra su primera línea, la \
             marca \"Generado por myfactory-codegen\", para que no se regenere.\n\
             - `src/generated/flows.rs`: las operaciones con flujo en las reglas, ya \
             escritas (cargar, comprobar reglas, decidir, guardar, responder). De ellas solo \
             faltan sus pasos `call`: funciones en `src/ops/<op>.rs` con la firma \
             `pub async fn paso(state: &AppState, flow: &mut XFlow) -> Result<(), OpError>` (`BusinessError::X.into()` para un error de negocio), \
             que leen y cambian las variables del flujo.\n\
             - Las operaciones sin flujo se escriben enteras en `src/ops/<op>.rs` \
             (`pub async fn handle(state: &AppState, request: pb::XRequest) -> \
             Result<pb::XResponse, Status>`), con sus tests de integración en `tests/`. \
             Llaman a las reglas y decisiones generadas: no las reimplementan.\n\
             - Su base de datos es solo suya (su propio Postgres, `DATABASE_URL`): no lee ni \
             escribe las tablas de otro módulo. Lo que necesite de otro, se lo pide por su contrato \
             (gRPC), y lo que otro necesite de este, lo expone como operación.\n\
             - Es un servicio interno: se comunica solo por gRPC (RG-002). No expone HTTP (nada \
             de `axum` ni rutas REST) ni llama a otros módulos por HTTP, aunque el legacy lo \
             hiciera: sus endpoints son operaciones del `.proto`.\n\
             - Logs con `tracing` (`tracing::info!`, `warn!`, `error!`), nunca `println!`: salen en \
             JSON con el `tracking_id` de la petición (`src/generated/tracking.rs`), que además \
             los envía a myfactory-logs al desplegar: no los envíes tú a ningún sitio. Si llama a \
             otro `service`, le pasa el mismo trackingId: `let (k, v) = \
             crate::generated::tracking::header(); request.metadata_mut().insert(k, v.parse().unwrap());`.\n\
             - `cargo build` y `cargo test` deben pasar."
        ),
        "api" => "API pública en Rust (edición 2024) con `axum` sobre `tokio`. Casi todo sale de \
             las reglas sin LLM y ya está en el repositorio:\n\
             - `src/generated/`: no se edita (se regenera cuando cambian las reglas). Tipos (en \
             JSON con serde), reglas y decisiones compiladas, `errors.rs` (`BusinessError` y \
             `OpError`), repositorios (Postgres con `DATABASE_URL`, memoria sin ella), \
             `flows.rs` (las operaciones con flujo) y `http.rs`: una ruta por operación (método y \
             ruta de `http` en `operations.json`), la entrada armada desde el cuerpo, la ruta y \
             la query, los errores como códigos HTTP y el OpenAPI en `/openapi.json` \
             (`openapi.json`, generado).\n\
             - El esqueleto: `Cargo.toml`, `src/main.rs` (puerto `PORT`, 8080), `src/lib.rs`, \
             `src/state.rs` y `src/ops/mod.rs`.\n\
             - Lo que falta: los pasos `call` de las operaciones con flujo y las operaciones sin \
             flujo, en `src/ops/<op>.rs` (`pub async fn handle(state: &AppState, input: \
             XRequest) -> Result<XResponse, OpError>`), con sus tests.\n\
             - Su base de datos es solo suya (su propio Postgres, `DATABASE_URL`): no lee ni \
             escribe las tablas de otro módulo; los datos de otro se piden por su contrato.\n\
             - Es la entrada de los clientes de fuera (frontend, apps, terceros). Con los demás \
             módulos del proyecto habla solo por gRPC, nunca por HTTP (RG-002).\n\
             - Si llama a un módulo `service`, lo hace por gRPC con `tonic`, compilando su .proto \
             (`../<servicio>/proto/`) en `build.rs` con `tonic-prost-build` y `protoc-bin-vendored`. \
             Su dirección está en la variable `<SERVICIO>_GRPC_ADDR` (en mayúsculas y con `_`: \
             `PEDIDOS_GRPC_ADDR=http://pedidos:50051`). En cada llamada le pasa el trackingId de la \
             petición: `let (k, v) = crate::generated::tracking::header(); \
             request.metadata_mut().insert(k, v.parse().unwrap());`.\n\
             - Logs con `tracing` (`tracing::info!`, `warn!`, `error!`), nunca `println!`: salen en \
             JSON con el `tracking_id` de la petición y `src/generated/tracking.rs` los envía a \
             myfactory-logs al desplegar: no los envíes tú a ningún sitio.\n\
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

/// Caracteres del contrato de cada servicio en el prompt.
const MAX_SERVICE_CHARS: usize = 40_000;

/// Variable con la dirección gRPC de un `service`: `PEDIDOS_CORE_GRPC_ADDR`.
/// Es la que pone myfactory-ship en el Docker Compose.
pub fn grpc_addr_var(module: &str) -> String {
    format!(
        "{}_GRPC_ADDR",
        module.to_ascii_uppercase().replace('-', "_")
    )
}

/// El .proto sin líneas vacías ni la cabecera «Generado por …», para que ocupe
/// menos en el prompt. Lo demás queda igual: rpc, comentarios, mensajes y enums.
fn compact_proto(text: &str) -> String {
    let mut out = String::new();
    let mut header = true;
    for line in text.lines() {
        let t = line.trim();
        if header && (t.is_empty() || t.starts_with("//")) {
            continue;
        }
        header = false;
        if !t.is_empty() {
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
    out
}

/// Los servicios internos a los que puede llamar un módulo: para cada uno, su
/// contrato gRPC (cada rpc con lo que recibe y devuelve), su .proto y la
/// variable con su dirección. `services` son pares (carpeta, .proto). Vacío si
/// no hay ninguno.
pub fn services_text(services: &[(String, String)]) -> String {
    if services.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "<servicios>\nServicios internos del proyecto. Este módulo los llama por gRPC con `tonic`: \
         compila su .proto en `build.rs` con `tonic-prost-build` y `protoc-bin-vendored`, y lee su \
         dirección de la variable que se indica. Lo que hace uno de ellos se le pide a él: no se \
         reimplementa ni se sustituye por una versión en memoria, y no queda pendiente decidir a \
         quién llamar. Los contratos son de solo lectura. Si a un servicio le falta algo que este \
         módulo necesita (un dato en un mensaje, un rpc), dilo en la tarea en vez de inventarlo.\n",
    );
    for (dir, proto) in services {
        let mut body = compact_proto(proto);
        if body.chars().count() > MAX_SERVICE_CHARS {
            body = body.chars().take(MAX_SERVICE_CHARS).collect();
            body.push_str("\n// [recortado: el contrato completo está en el .proto]\n");
        }
        s.push_str(&format!(
            "\n## {dir}\n- Contrato: `{path}` (desde otro módulo: `../{path}`).\n- Dirección: \
             `{var}` (en Docker Compose, `http://{dir}:50051`).\n\n```proto\n{body}```\n",
            path = proto_path(dir),
            var = grpc_addr_var(dir),
        ));
    }
    s.push_str("</servicios>\n\n");
    s
}

/// [`services_text`] de los `service` del proyecto que no son `own`, con sus
/// .proto en `commit` (vacío: el actual). Solo para módulos `api` y `service`.
/// Un servicio sin .proto (importado tal cual) no se incluye.
pub async fn services(ctx: &Ctx, project: &str, commit: &str, own: &str, kind: &str) -> String {
    use myfactory_proto::memory::v1::{ListModulesRequest, ModuleKind};
    if !matches!(kind, "api" | "service") {
        return String::new();
    }
    let modules = match ctx
        .memory
        .modules
        .clone()
        .list_modules(ListModulesRequest {
            project_id: project.to_owned(),
        })
        .await
    {
        Ok(r) => r.into_inner().modules,
        Err(s) => {
            tracing::warn!(error = %s.message(), "no se pudieron leer los módulos del proyecto");
            return String::new();
        }
    };
    let mut found = Vec::new();
    for m in modules
        .iter()
        .filter(|m| m.kind == ModuleKind::Service as i32 && m.path != own)
    {
        let read = ctx
            .memory
            .workspace
            .clone()
            .read_files(ReadFilesRequest {
                project_id: project.to_owned(),
                commit: commit.to_owned(),
                paths: vec![proto_path(&m.path)],
            })
            .await;
        if let Ok(r) = read
            && let Some(f) = r.into_inner().files.into_iter().next()
            && !f.content.is_empty()
        {
            found.push((
                m.path.clone(),
                String::from_utf8_lossy(&f.content).into_owned(),
            ));
        }
    }
    services_text(&found)
}

/// Carpetas del módulo que un programador no puede tocar.
pub fn protected(module: &str) -> Vec<String> {
    vec![
        format!("{module}/rules"),
        format!("{module}/proto"),
        format!("{module}/src/generated"),
    ]
}

/// Carpetas que no cuentan al buscar una regla en el código: las que solo la
/// citan. El código generado sí cuenta: ahí está la regla compilada.
fn not_code(module: &str) -> Vec<String> {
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

/// Escribe lo que sale de las reglas de un `service` (con
/// `myfactory-codegen-rust`) y lo integra en un solo commit. Devuelve el
/// commit de main después (el mismo si no cambió nada) y cuántos ficheros
/// se escribieron.
pub async fn write_generated(
    ctx: &Ctx,
    project: &str,
    job: &str,
    module: &str,
    set: &RuleSet,
) -> anyhow::Result<(String, usize)> {
    let files = myfactory_codegen_rust::generate(module, set)
        .map_err(|e| anyhow::anyhow!("no se pudo generar el código desde las reglas: {e}"))?;
    commit_in_worktree(
        ctx,
        project,
        job,
        &format!("codegen: {module} desde sus reglas"),
        |root| write_files(root, &files),
    )
    .await
}

/// Pide un worktree sobre main, escribe con `write` y lo integra en un solo
/// commit. Si da conflicto lo reintenta una vez sobre el main nuevo.
/// Devuelve el commit de main después (el mismo si no cambió nada) y lo que
/// devuelva `write` (cuántos ficheros escribió).
pub async fn commit_in_worktree(
    ctx: &Ctx,
    project: &str,
    job: &str,
    message: &str,
    write: impl Fn(&Path) -> anyhow::Result<usize>,
) -> anyhow::Result<(String, usize)> {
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
        let result = match write(Path::new(&wt.path)) {
            Ok(n) => ctx
                .memory
                .workspace
                .clone()
                .integrate(IntegrateRequest {
                    worktree_id: wt.id.clone(),
                    commit_message: message.to_owned(),
                    job_id: job.to_owned(),
                })
                .await
                .map(|r| (r.into_inner().result, n))
                .map_err(|s| anyhow::anyhow!("no se pudo integrar ({message}): {}", s.message())),
            Err(e) => Err(e),
        };
        let _ = ctx
            .memory
            .workspace
            .clone()
            .release_worktree(ReleaseWorktreeRequest { worktree_id: wt.id })
            .await;
        match result? {
            (Some(integrate_response::Result::Success(s)), n) => return Ok((s.commit, n)),
            (Some(integrate_response::Result::Conflict(_)), _) => continue,
            (None, _) => anyhow::bail!("respuesta de integración vacía"),
        }
    }
    anyhow::bail!("da conflicto con main dos veces seguidas ({message})")
}

/// Escribe los ficheros generados en `root` según su política (los de las
/// operaciones solo si no existen; el esqueleto, si conserva la marca).
/// Salen ya formateados del generador. Devuelve cuántos escribió.
pub fn write_files(root: &Path, files: &[myfactory_codegen_rust::File]) -> anyhow::Result<usize> {
    let mut written = 0;
    for f in files {
        let full = root.join(&f.path);
        let current = std::fs::read_to_string(&full).ok();
        let Some(content) = f.output(current.as_deref()) else {
            continue;
        };
        std::fs::create_dir_all(full.parent().expect("tiene carpeta"))
            .and_then(|()| std::fs::write(&full, content))
            .map_err(|e| anyhow::anyhow!("no se pudo escribir {}: {e}", f.path))?;
        written += 1;
    }
    Ok(written)
}

/// Lo que queda para el programador en un `service` tras generar su código.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    /// Una línea por operación, para el planificador.
    pub text: String,
    /// Todo sale de las reglas: no hace falta planificar.
    pub nothing: bool,
}

/// Qué operaciones están generadas enteras, cuáles solo les faltan sus pasos
/// `call` y cuáles se escriben a mano.
///
/// `new`: en una api, los endpoints que este plan añade a los que ya se
/// implementaron. Si no está vacío, solo ellos llevan tarea; los demás se
/// listan aparte para que el planificador no los toque. Vacío = todas.
pub fn pending(module: &str, set: &RuleSet, new: &BTreeSet<String>) -> Option<Pending> {
    use myfactory_rules::{DependencyKind, OperationKind};
    let ir = myfactory_ir::lower(module, set).ok()?;
    let mut text = String::new();
    let mut done = Vec::new();
    let mut nothing = true;
    for op in ir
        .operations
        .iter()
        .filter(|o| o.kind != OperationKind::Event)
    {
        if !new.is_empty() && !new.contains(&op.id) {
            done.push(format!("- {}", op.id));
            continue;
        }
        let file = format!("{module}/src/ops/{}.rs", op.fn_name);
        let line = match &op.flow {
            Some(f) if f.hooks.is_empty() => format!(
                "- {}: generada entera desde su flujo (`src/generated/flows.rs`). No necesita tarea.",
                op.id
            ),
            Some(f) => {
                nothing = false;
                let hooks: Vec<String> = f
                    .hooks
                    .iter()
                    .map(|h| format!("`{}` ({})", h.name, h.description.trim_end_matches('.')))
                    .collect();
                format!(
                    "- {}: generada desde su flujo; faltan sus pasos `call` en `{file}`, con la firma ya escrita: {}.",
                    op.id,
                    hooks.join(", ")
                )
            }
            None => {
                nothing = false;
                format!(
                    "- {}: sin flujo; se escribe entera en `{file}` (`handle`).",
                    op.id
                )
            }
        };
        text.push_str(&line);
        text.push('\n');
    }
    if !done.is_empty() {
        text = format!(
            "Endpoints nuevos en este plan (solo estos llevan tareas):\n{text}\n\
             Ya implementados en planes anteriores: no se tocan ni llevan tarea \
             (su código ya está en el módulo):\n{}\n",
            done.join("\n")
        );
    }
    // A quién llama: los pasos `call` que lo usan lo hacen con esto.
    let deps = set.operations.iter().flat_map(|o| &o.dependencies);
    let mut lines = Vec::new();
    for d in deps {
        let used = if d.used_by.is_empty() {
            String::new()
        } else {
            format!(" (la usan {})", d.used_by.join(", "))
        };
        lines.push(match d.kind {
            DependencyKind::Module => {
                let m = d.module.as_deref().unwrap_or(&d.id);
                format!(
                    "- {}: el módulo `{m}`{}{used}; llámalo por gRPC con su proto (`{m}/proto/{m}.proto`), dirección por variable de entorno.",
                    d.id,
                    d.operation.as_deref().map(|o| format!(", operación {o}")).unwrap_or_default()
                )
            }
            DependencyKind::Pending => format!(
                "- {}: servicio interno PENDIENTE ({} {}){used}. Aún no existe: déjalo como un trait con un cliente stub que devuelve error \"no implementado\", para implementarlo después. No lo inventes.",
                d.id, d.via, d.target
            ),
            DependencyKind::External => format!(
                "- {}: sistema externo ({} {}){used}; su URL y credenciales por variables de entorno.",
                d.id, d.via, d.target
            ),
        });
    }
    if !lines.is_empty() {
        text.push_str("\nDependencias:\n");
        text.push_str(&lines.join("\n"));
        text.push('\n');
    }
    Some(Pending { text, nothing })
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
    let skip = not_code(module);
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
    fn services_give_contract_and_address() {
        assert_eq!(services_text(&[]), "");
        let proto = "// Generado por myfactory-rules.\n// No se edita.\n\nsyntax = \"proto3\";\n\n\
                     service AuthService {\n  // Inicia sesión.\n  rpc Login(LoginRequest) returns (LoginResponse);\n}\n\n\
                     message LoginRequest {\n  string email = 1;\n\n  string password = 2;\n}\n";
        let s = services_text(&[("auth-core".into(), proto.into())]);
        assert!(s.starts_with("<servicios>"), "{s}");
        assert!(s.contains("## auth-core"), "{s}");
        assert!(s.contains("`../auth-core/proto/auth_core.proto`"), "{s}");
        assert!(s.contains("`AUTH_CORE_GRPC_ADDR`"), "{s}");
        assert!(s.contains("http://auth-core:50051"), "{s}");
        // El contrato entero, sin la cabecera ni líneas vacías.
        assert!(
            s.contains("  // Inicia sesión.\n  rpc Login(LoginRequest) returns (LoginResponse);")
        );
        assert!(
            s.contains("message LoginRequest {\n  string email = 1;\n  string password = 2;\n}")
        );
        assert!(!s.contains("Generado por"));
    }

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
    fn writes_generated_files_by_policy() {
        let d = tempfile::tempdir().unwrap();
        let mut files = std::collections::BTreeMap::new();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../myfactory-rules/tests/fixtures/shop/rules");
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            files.insert(
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            );
        }
        let (set, _) = RuleSet::parse(&files);
        let generated = myfactory_codegen_rust::generate("orders", &set).unwrap();
        let n = write_files(d.path(), &generated).unwrap();
        assert_eq!(n, generated.len());
        let root = d.path().join("orders");
        assert!(root.join("src/generated/rules.rs").exists());
        assert!(root.join("proto/orders.proto").exists());
        // La operación escrita y el lib.rs sin marca no se pisan; lo generado, sí.
        std::fs::write(root.join("src/ops/get_order.rs"), "// mío\n").unwrap();
        std::fs::write(root.join("src/lib.rs"), "// editado\n").unwrap();
        std::fs::write(root.join("src/generated/rules.rs"), "// roto\n").unwrap();
        let n = write_files(d.path(), &generated).unwrap();
        let ops = generated
            .iter()
            .filter(|f| f.overwrite == myfactory_codegen_rust::Overwrite::IfMissing)
            .count();
        assert_eq!(n, generated.len() - 1 - ops);
        assert_eq!(
            std::fs::read_to_string(root.join("src/ops/get_order.rs")).unwrap(),
            "// mío\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("src/lib.rs")).unwrap(),
            "// editado\n"
        );
        assert!(
            std::fs::read_to_string(root.join("src/generated/rules.rs"))
                .unwrap()
                .contains("pub fn r_002")
        );
        // El código generado cuenta para la comprobación de reglas.
        assert!(
            missing(
                d.path(),
                "orders",
                &["R-002".to_owned(), "D-001".to_owned()]
            )
            .is_empty()
        );
    }

    #[test]
    fn pending_work_after_codegen() {
        let mut files = std::collections::BTreeMap::new();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../myfactory-rules/tests/fixtures/shop/rules");
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            files.insert(
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            );
        }
        // La tienda: sus dos operaciones tienen flujo completo.
        let (set, _) = RuleSet::parse(&files);
        let p = pending("pedidos", &set, &BTreeSet::new()).unwrap();
        assert!(p.nothing, "{}", p.text);
        // Sus dependencias van al planificador; las pendientes, como stub.
        let mut v: serde_json::Value = serde_json::from_str(&files["operations.json"]).unwrap();
        v["dependencies"] = serde_json::json!([{"id": "payment_service", "kind": "pending", "target": "PaymentService", "via": "grpc", "used_by": ["ConfirmOrder"], "description": "d"}]);
        let mut with_deps = files.clone();
        with_deps.insert("operations.json".into(), v.to_string());
        let (set2, _) = RuleSet::parse(&with_deps);
        let p2 = pending("pedidos", &set2, &BTreeSet::new()).unwrap();
        assert!(
            p2.text
                .contains("- payment_service: servicio interno PENDIENTE"),
            "{}",
            p2.text
        );
        assert!(p.text.contains("- GetOrder: generada entera"), "{}", p.text);
        // Sin el flujo de GetOrder, hay que escribirla.
        let mut v: serde_json::Value = serde_json::from_str(&files["operations.json"]).unwrap();
        v["operations"][1].as_object_mut().unwrap().remove("flow");
        files.insert("operations.json".into(), v.to_string());
        let (set, _) = RuleSet::parse(&files);
        let p = pending("pedidos", &set, &BTreeSet::new()).unwrap();
        assert!(!p.nothing);
        assert!(
            p.text.contains(
                "- GetOrder: sin flujo; se escribe entera en `pedidos/src/ops/get_order.rs`"
            ),
            "{}",
            p.text
        );
    }

    #[test]
    fn pending_only_new_endpoints() {
        let mut files = std::collections::BTreeMap::new();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../myfactory-rules/tests/fixtures/shop/rules");
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            files.insert(
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            );
        }
        // Sin el flujo de GetOrder: a mano. ConfirmOrder ya estaba.
        let mut v: serde_json::Value = serde_json::from_str(&files["operations.json"]).unwrap();
        v["operations"][1].as_object_mut().unwrap().remove("flow");
        files.insert("operations.json".into(), v.to_string());
        let (set, _) = RuleSet::parse(&files);
        let only_confirm = BTreeSet::from(["ConfirmOrder".to_owned()]);
        let p = pending("pedidos", &set, &only_confirm).unwrap();
        // GetOrder se escribe a mano, pero no es nueva: no hay nada que planificar.
        assert!(p.nothing, "{}", p.text);
        assert!(
            p.text.starts_with("Endpoints nuevos en este plan"),
            "{}",
            p.text
        );
        assert!(
            p.text.contains("Ya implementados en planes anteriores"),
            "{}",
            p.text
        );
        assert!(p.text.contains("\n- GetOrder\n"), "{}", p.text);
        let only_get = BTreeSet::from(["GetOrder".to_owned()]);
        let p = pending("pedidos", &set, &only_get).unwrap();
        assert!(!p.nothing, "{}", p.text);
        assert!(p.text.contains("- GetOrder: sin flujo"), "{}", p.text);
        assert!(p.text.contains("\n- ConfirmOrder\n"), "{}", p.text);
    }

    #[test]
    fn stacks() {
        assert!(stack("service", "pagos").contains("pagos/proto/pagos.proto"));
        assert!(stack("api", "x").contains("axum"));
        // RG-002: los servicios internos solo por gRPC.
        assert!(stack("service", "x").contains("RG-002"));
        assert!(stack("api", "x").contains("RG-002"));
        assert!(stack("frontend", "x").contains("React"));
        assert_eq!(stack("", "x"), "");
    }
}
