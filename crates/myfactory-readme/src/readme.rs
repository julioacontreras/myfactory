//! README.md de un módulo, sin LLM.
//!
//! Al terminar un plan se lee el código ya integrado del módulo y se
//! escribe `<módulo>/README.md` con la instalación y los primeros pasos:
//! requisitos y comandos según el stack (`Cargo.toml` o `package.json`),
//! variables de entorno que lee el código (con su valor por defecto),
//! operaciones del `.proto`, tests y estructura. Se regenera mientras
//! conserve la marca en la primera línea; si alguien lo edita y la quita, no
//! se toca.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use crate::code_env::{EnvVar, rust_env, sources};
use regex::Regex;

/// Primera línea del README generado.
pub fn marker() -> String {
    format!(
        "<!-- {}. Si lo editas, borra esta línea para que no se vuelva a generar. -->",
        myfactory_codegen_rust::MARK
    )
}

/// Escribe `<módulo>/README.md` en `root` si no existe o conserva la marca
/// y cambia. Devuelve 1 si lo escribió y 0 si no.
pub fn write(root: &Path, module: &str, kind: &str) -> anyhow::Result<usize> {
    let dir = root.join(module);
    if !dir.is_dir() {
        return Ok(0);
    }
    let path = dir.join("README.md");
    let current = std::fs::read_to_string(&path).ok();
    if current
        .as_deref()
        .is_some_and(|c| !myfactory_codegen_rust::is_generated(c))
    {
        return Ok(0);
    }
    let text = generate(&dir, module, kind);
    if current.as_deref() == Some(text.as_str()) {
        return Ok(0);
    }
    std::fs::write(&path, text)
        .map_err(|e| anyhow::anyhow!("no se pudo escribir {module}/README.md: {e}"))?;
    Ok(1)
}

/// Una operación del contrato gRPC.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rpc {
    name: String,
    request: String,
    doc: String,
    /// Petición de ejemplo en JSON con sus campos obligatorios.
    example: String,
}

#[derive(Debug, Default)]
struct Proto {
    file: String,
    package: String,
    service: String,
    rpcs: Vec<Rpc>,
}

/// Texto del README del módulo que está en `dir`.
pub fn generate(dir: &Path, module: &str, kind: &str) -> String {
    let cargo = std::fs::read_to_string(dir.join("Cargo.toml")).ok();
    let package = std::fs::read_to_string(dir.join("package.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let sources = sources(dir);
    let proto = proto(dir);
    let rules = rules_counts(dir);
    let is_rust = cargo.is_some();
    let is_node = package.is_some() && !is_rust;
    let env = if is_rust {
        rust_env(&sources)
    } else {
        node_env(dir, &sources)
    };
    let cargo = cargo.unwrap_or_default();

    let mut s = marker();
    s.push_str(&format!("\n# {module}\n\n"));

    // Qué es.
    let what = match kind {
        "service" => "Servicio interno en Rust que expone sus operaciones por gRPC (`tonic`).",
        "api" => "API HTTP en Rust (`axum`).",
        "frontend" => "Frontend web con Vite, React y TypeScript.",
        _ if is_rust => "Proyecto en Rust.",
        _ if is_node => "Proyecto en Node.js.",
        _ => "Módulo del proyecto.",
    };
    s.push_str(what);
    if let Some((r, d, o)) = rules {
        s.push_str(&format!(
            " Se escribió desde sus reglas de negocio (`rules/`): {}, {} y {}.",
            plural(r, "regla", "reglas"),
            plural(d, "decisión", "decisiones"),
            plural(o, "operación", "operaciones")
        ));
    }
    s.push_str("\n\n");

    // Sin código todavía (solo sus reglas): lo que hay y la configuración
    // del legacy.
    let has_code = is_rust || package.is_some();
    if !has_code {
        s.push_str(
            "## Estado\n\nTodavía no tiene código: se escribirá desde sus reglas (`rules/`) \
             con el plan de código del módulo.\n\n",
        );
        if let Some(c) = legacy_config(dir) {
            s.push_str(&legacy_config_section(&c));
        }
        return s;
    }

    // Requisitos e instalación.
    s.push_str("## Requisitos\n\n");
    if is_rust {
        let edition = edition(&cargo);
        let version = match edition.as_deref() {
            Some("2024") => "1.85 o posterior (edición 2024)",
            Some("2021") => "1.56 o posterior (edición 2021)",
            _ => "estable",
        };
        s.push_str(&format!(
            "- Rust {version}: se instala con [rustup](https://rustup.rs).\n"
        ));
        if cargo.contains("protoc-bin-vendored") {
            s.push_str("- No hace falta `protoc`: el build usa el de `protoc-bin-vendored`.\n");
        } else if cargo.contains("tonic") || cargo.contains("prost") {
            s.push_str("- `protoc` (Protocol Buffers) en el `PATH`.\n");
        }
        if proto.is_some() {
            s.push_str(
                "- Opcional, para probarlo a mano: [grpcurl](https://github.com/fullstorydev/grpcurl).\n",
            );
        }
        s.push_str(&format!(
            "\n## Instalación\n\n```sh\ncd {module}\ncargo build --release\n```\n\n"
        ));
    } else if let Some(pkg) = &package {
        s.push_str("- Node.js 20 o posterior y npm.\n");
        s.push_str(&format!(
            "\n## Instalación\n\n```sh\ncd {module}\nnpm install\n```\n\n"
        ));
        if script(pkg, "build").is_some() {
            s.push_str("Para la versión de producción: `npm run build`.\n\n");
        }
    } else {
        s.push_str("- Los del stack del módulo.\n\n");
    }

    // Configuración (la del código).
    s.push_str("## Configuración\n\n");
    if env.is_empty() {
        s.push_str("No lee variables de entorno.\n\n");
    } else {
        s.push_str(
            "Variables de entorno que lee el código. Sin valor por defecto en la tabla, puede \
             tenerlo en el código: mira dónde se lee.\n\n\
             | Variable | Por defecto | Dónde se lee |\n|---|---|---|\n",
        );
        for v in &env {
            let default = match (&v.default, v.required) {
                (Some(d), _) => format!("`{d}`"),
                (None, true) => "obligatoria".into(),
                (None, false) => "—".into(),
            };
            s.push_str(&format!(
                "| `{}` | {default} | `{}` |\n",
                v.name, v.location
            ));
        }
        s.push('\n');
    }

    // Configuración del legacy (rules/config.json).
    if let Some(c) = legacy_config(dir) {
        s.push_str(&legacy_config_section(&c));
    }

    // Primeros pasos.
    s.push_str("## Primeros pasos\n\n");
    if is_rust {
        let port = env
            .iter()
            .find(|v| v.name == "PORT")
            .and_then(|v| v.default.clone());
        s.push_str("Arranca el servidor:\n\n```sh\n");
        let required: Vec<String> = env
            .iter()
            .filter(|v| v.required && v.default.is_none())
            .map(|v| format!("{}=...", v.name))
            .collect();
        if required.is_empty() {
            s.push_str("cargo run\n```\n\n");
        } else {
            s.push_str(&format!("{} cargo run\n```\n\n", required.join(" ")));
        }
        if let Some(p) = &proto {
            let port = port.unwrap_or_else(|| "50051".into());
            let full = if p.package.is_empty() {
                p.service.clone()
            } else {
                format!("{}.{}", p.package, p.service)
            };
            s.push_str(&format!(
                "Lista sus operaciones y llama a una con `grpcurl` (en otra terminal, desde `{module}/`):\n\n```sh\n\
                 grpcurl -plaintext -import-path proto -proto {file} localhost:{port} list {full}\n",
                file = p.file
            ));
            if let Some(r) = p.rpcs.first() {
                s.push_str(&format!(
                    "grpcurl -plaintext -import-path proto -proto {file} -d '{example}' localhost:{port} {full}/{name}\n",
                    file = p.file,
                    name = r.name,
                    example = r.example
                ));
            }
            s.push_str("```\n\n");
            if !p.rpcs.is_empty() {
                s.push_str(&format!(
                    "Operaciones (`proto/{}`):\n\n| Operación | Petición | Qué hace |\n|---|---|---|\n",
                    p.file
                ));
                for r in &p.rpcs {
                    s.push_str(&format!(
                        "| `{}` | `{}` | {} |\n",
                        r.name,
                        r.request,
                        first_sentence(&r.doc).replace('|', "\\|")
                    ));
                }
                s.push('\n');
            }
        } else if kind == "api" || cargo.contains("axum") {
            let port = port.unwrap_or_else(|| "8080".into());
            if cargo.contains("utoipa") {
                s.push_str(&format!(
                    "La documentación OpenAPI está en `/openapi.json`:\n\n```sh\ncurl http://localhost:{port}/openapi.json\n```\n\n"
                ));
            } else {
                s.push_str(&format!("Escucha en `http://localhost:{port}`.\n\n"));
            }
        }
    } else if let Some(pkg) = &package {
        if script(pkg, "dev").is_some() {
            s.push_str("Arranca el servidor de desarrollo:\n\n```sh\nnpm run dev\n```\n\n");
            if pkg.to_string().contains("vite") {
                s.push_str(
                    "y abre la dirección que muestra (por defecto `http://localhost:5173`).\n\n",
                );
            }
        } else if script(pkg, "start").is_some() {
            s.push_str("```sh\nnpm start\n```\n\n");
        }
    }

    // Tests.
    s.push_str("## Tests\n\n");
    if is_rust {
        s.push_str("```sh\ncargo test\n```\n\n");
        if dir.join("src/generated/tests.rs").exists() {
            s.push_str(
                "Incluye los tests generados desde las reglas (`src/generated/tests.rs`): uno por fila de cada tabla de decisión y los valores frontera de las reglas.\n\n",
            );
        }
    } else if let Some(pkg) = &package {
        if script(pkg, "test").is_some() {
            s.push_str("```sh\nnpm test\n```\n\n");
        } else {
            s.push_str("El proyecto no tiene script de tests.\n\n");
        }
    }

    // Estructura.
    let parts = structure(dir);
    if !parts.is_empty() {
        s.push_str("## Estructura\n\n");
        for (path, what) in parts {
            s.push_str(&format!("- `{path}`: {what}\n"));
        }
        s.push('\n');
    }
    s
}

fn script<'a>(pkg: &'a serde_json::Value, name: &str) -> Option<&'a str> {
    pkg.get("scripts")?.get(name)?.as_str()
}

fn edition(cargo: &str) -> Option<String> {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?m)^\s*edition\s*=\s*"(\d{4})""#).unwrap());
    RE.captures(cargo).map(|c| c[1].to_owned())
}

/// Variables de un proyecto Node: `import.meta.env.VITE_X`, `process.env.X`
/// y las de `.env.example`.
fn node_env(dir: &Path, sources: &[(String, String)]) -> Vec<EnvVar> {
    static VAR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:import\.meta\.env|process\.env)\.([A-Z][A-Z0-9_]*)").unwrap()
    });
    let mut vars: BTreeMap<String, (Option<String>, String)> = BTreeMap::new();
    for (path, text) in sources {
        for c in VAR.captures_iter(text) {
            if !matches!(
                &c[1],
                "MODE" | "DEV" | "PROD" | "SSR" | "BASE_URL" | "NODE_ENV"
            ) {
                vars.entry(c[1].to_owned()).or_insert((None, path.clone()));
            }
        }
    }
    if let Ok(example) = std::fs::read_to_string(dir.join(".env.example")) {
        for line in example.lines() {
            if let Some((k, v)) = line.split_once('=')
                && !k.trim().starts_with('#')
            {
                let v = v.trim();
                let location = vars
                    .get(k.trim())
                    .map(|(_, l)| l.clone())
                    .unwrap_or_else(|| ".env.example".into());
                vars.insert(
                    k.trim().to_owned(),
                    ((!v.is_empty()).then(|| v.to_owned()), location),
                );
            }
        }
    }
    vars.into_iter()
        .map(|(name, (default, location))| EnvVar {
            name,
            default,
            required: false,
            location,
        })
        .collect()
}

/// El primer `.proto` del módulo (`proto/`).
fn proto(dir: &Path) -> Option<Proto> {
    static PACKAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([A-Za-z0-9_.]+)\s*;").unwrap());
    static SERVICE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^\s*service\s+(\w+)\s*\{").unwrap());
    static RPC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*rpc\s+(\w+)\s*\(\s*(?:stream\s+)?([\w.]+)\s*\)").unwrap()
    });
    let mut files: Vec<_> = std::fs::read_dir(dir.join("proto"))
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".proto"))
        .collect();
    files.sort();
    let file = files.into_iter().next()?;
    let text = std::fs::read_to_string(dir.join("proto").join(&file)).ok()?;
    let mut p = Proto {
        file,
        package: PACKAGE
            .captures(&text)
            .map(|c| c[1].to_owned())
            .unwrap_or_default(),
        service: SERVICE.captures(&text)?[1].to_owned(),
        rpcs: Vec::new(),
    };
    let mut doc: Vec<String> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(c) = t.strip_prefix("//") {
            doc.push(c.trim().to_owned());
            continue;
        }
        if let Some(c) = RPC.captures(line) {
            p.rpcs.push(Rpc {
                name: c[1].to_owned(),
                request: c[2].to_owned(),
                doc: doc.join(" "),
                example: example_json(&text, &c[2]),
            });
        }
        doc.clear();
    }
    Some(p)
}

/// `1 regla`, `3 reglas`.
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// La primera frase de un texto (lo que sigue suele ser la lista de reglas y
/// errores).
fn first_sentence(text: &str) -> &str {
    match text.find(". ") {
        Some(i) => &text[..=i],
        None => text,
    }
}

/// JSON de ejemplo para el mensaje `message` del .proto: sus campos
/// obligatorios (sin `optional` ni `repeated`) de tipos simples.
fn example_json(proto: &str, message: &str) -> String {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(optional\s+|repeated\s+)?([\w.]+)\s+(\w+)\s*=\s*\d+").unwrap()
    });
    let head = format!("message {message} {{");
    let Some(start) = proto.find(&head) else {
        return "{}".into();
    };
    let mut fields = Vec::new();
    for line in proto[start + head.len()..].lines() {
        if line.trim() == "}" {
            break;
        }
        let Some(c) = FIELD.captures(line) else {
            continue;
        };
        if c.get(1).is_some() {
            continue;
        }
        let name = &c[3];
        let value = match &c[2] {
            "string" => {
                let v = if name.contains("email") {
                    "ana@example.com"
                } else if name.contains("password") {
                    "una-contraseña-segura"
                } else if name.contains("token") {
                    "<token>"
                } else if name == "id" || name.ends_with("_id") {
                    "<id>"
                } else {
                    "..."
                };
                format!("\"{v}\"")
            }
            "bool" => "false".into(),
            "int32" | "int64" | "uint32" | "uint64" | "sint32" | "sint64" | "fixed32"
            | "fixed64" | "double" | "float" => "0".into(),
            _ => continue,
        };
        fields.push(format!("\"{name}\": {value}"));
    }
    format!("{{{}}}", fields.join(", "))
}

/// Reglas, decisiones y operaciones de `rules/`, si las hay.
/// `rules/config.json`, si existe y se puede leer.
fn legacy_config(dir: &Path) -> Option<myfactory_rules::ConfigFile> {
    let text = std::fs::read_to_string(dir.join("rules").join(myfactory_rules::CONFIG)).ok()?;
    serde_json::from_str(&text).ok()
}

/// «Configuración del legacy»: lo que lee el legacy, de dónde y dónde, y lo
/// que no se pudo resolver. Nunca valores de secretos.
fn legacy_config_section(c: &myfactory_rules::ConfigFile) -> String {
    use myfactory_rules::ConfigSource;
    let mut s = String::from("## Configuración del legacy\n\n");
    if c.config.is_empty() && c.unresolved.is_empty() {
        s.push_str("El análisis no encontró configuración en el legacy.\n\n");
        return s;
    }
    s.push_str(&format!(
        "Lo que lee el legacy, sacado en el análisis (`rules/{}`): {}.\n\n",
        myfactory_rules::CONFIG,
        plural(c.config.len(), "valor", "valores")
    ));
    if !c.config.is_empty() {
        s.push_str(
            "| Variable | Origen | Secreto | Obligatoria | Por defecto | Dónde se lee |\n\
             |---|---|---|---|---|---|\n",
        );
        for v in &c.config {
            let origin = match (v.source, &v.file) {
                (ConfigSource::Env, _) => "entorno".to_owned(),
                (ConfigSource::File, Some(f)) => format!("`{f}`"),
                (ConfigSource::File, None) => "fichero".to_owned(),
            };
            let default = match &v.default {
                Some(d) if !v.secret => format!("`{d}`"),
                _ => "—".to_owned(),
            };
            let at: Vec<String> = v
                .trace
                .iter()
                .take(3)
                .map(|t| format!("`{}:{}`", t.file, t.line))
                .collect();
            let more = v.trace.len().saturating_sub(3);
            let at = if more > 0 {
                format!("{} y {more} más", at.join(", "))
            } else {
                at.join(", ")
            };
            s.push_str(&format!(
                "| `{}` | {origin} | {} | {} | {default} | {at} |\n",
                v.id,
                if v.secret { "sí" } else { "no" },
                if v.required { "sí" } else { "no" },
            ));
        }
        s.push('\n');
    }
    if !c.unresolved.is_empty() {
        s.push_str(
            "### Sin resolver\n\nLecturas cuyo nombre no se puede saber sin ejecutar el código: \
             revísalas a mano.\n\n| Expresión | Por qué | Dónde |\n|---|---|---|\n",
        );
        for u in &c.unresolved {
            s.push_str(&format!(
                "| `{}` | {} | `{}:{}` |\n",
                u.expression.replace('|', "\\|"),
                u.reason,
                u.file,
                u.line
            ));
        }
        s.push('\n');
    }
    s
}

fn rules_counts(dir: &Path) -> Option<(usize, usize, usize)> {
    let count = |file: &str, key: &str| -> Option<usize> {
        let text = std::fs::read_to_string(dir.join("rules").join(file)).ok()?;
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        Some(v.get(key)?.as_array()?.len())
    };
    let r = count("rules.json", "rules");
    let d = count("decisions.json", "decisions");
    let o = count("operations.json", "operations");
    if r.is_none() && d.is_none() && o.is_none() {
        return None;
    }
    Some((r.unwrap_or(0), d.unwrap_or(0), o.unwrap_or(0)))
}

/// Carpetas principales que existen, con qué tienen.
fn structure(dir: &Path) -> Vec<(String, String)> {
    let known: &[(&str, &str)] = &[
        (
            "rules/",
            "reglas de negocio aprobadas (vocabulario, reglas, decisiones y operaciones). No se editan aquí: se editan y aprueban en MyFactory.",
        ),
        (
            "proto/",
            "contrato gRPC, generado desde `rules/operations.json`.",
        ),
        (
            "src/generated/",
            "generado desde las reglas sin LLM: tipos, reglas y decisiones compiladas, errores, repositorios, conversiones con el .proto y tests. No se edita: se regenera.",
        ),
        (
            "src/ops/",
            "una operación por fichero: el cuerpo de cada `rpc`.",
        ),
        ("src/routes/", "rutas HTTP."),
        ("src/components/", "componentes de React."),
        ("src/pages/", "páginas."),
        ("src/", "código fuente."),
        ("tests/", "tests de integración."),
        ("public/", "ficheros estáticos."),
    ];
    let mut out = Vec::new();
    for (path, what) in known {
        if dir.join(path).is_dir() {
            out.push(((*path).to_owned(), (*what).to_owned()));
        }
    }
    // Otras carpetas de src/ que no están en la lista.
    if let Ok(entries) = std::fs::read_dir(dir.join("src")) {
        let mut extra: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| format!("src/{}/", e.file_name().to_string_lossy()))
            .filter(|p| !known.iter().any(|(k, _)| k == p))
            .collect();
        extra.sort();
        for p in extra {
            out.push((p, "módulo de código.".into()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_readme() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join("pedidos").join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w(
            "Cargo.toml",
            "[package]\nname = \"pedidos\"\nedition = \"2024\"\n[build-dependencies]\nprotoc-bin-vendored = \"3\"\ntonic-prost-build = \"0.14\"\n",
        );
        w(
            "src/main.rs",
            r#"fn main() { let p = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(50051); }"#,
        );
        w("src/generated/tests.rs", "");
        w(
            "src/tokens.rs",
            "pub const KEY_ENV: &str = \"TOKEN_SIGNING_KEY\";\nfn f() { read_bool(&lookup, \"LOGIN_LOCK_ENFORCE\", true); std::env::var(name); }\n",
        );
        w("src/ops/confirm_order.rs", "");
        w(
            "proto/pedidos.proto",
            "syntax = \"proto3\";\npackage pedidos.v1;\nservice PedidosService {\n  // Confirma un pedido. Reglas: R-001.\n  rpc ConfirmOrder(ConfirmOrderRequest) returns (ConfirmOrderResponse);\n}\n\nmessage ConfirmOrderRequest {\n  string order_id = 1;\n  optional string note = 2;\n}\n",
        );
        w(
            "rules/rules.json",
            r#"{"rules": [{"id": "R-001"}, {"id": "R-002"}]}"#,
        );
        w(
            "rules/decisions.json",
            r#"{"decisions": [{"id": "D-001"}]}"#,
        );
        w(
            "rules/operations.json",
            r#"{"operations": [{"id": "ConfirmOrder"}]}"#,
        );

        assert_eq!(write(d.path(), "pedidos", "service").unwrap(), 1);
        assert_eq!(
            write(d.path(), "pedidos", "service").unwrap(),
            0,
            "sin cambios"
        );
        let text = std::fs::read_to_string(d.path().join("pedidos/README.md")).unwrap();
        assert!(myfactory_codegen_rust::is_generated(&text));
        for want in [
            "# pedidos",
            "2 reglas, 1 decisión y 1 operación",
            "Rust 1.85 o posterior",
            "No hace falta `protoc`",
            "cargo build --release",
            "| `PORT` | `50051` | `src/main.rs:1` |",
            "-d '{\"order_id\": \"<id>\"}' localhost:50051 pedidos.v1.PedidosService/ConfirmOrder",
            "| `ConfirmOrder` | `ConfirmOrderRequest` | Confirma un pedido. |",
            "| `TOKEN_SIGNING_KEY` | — | `src/tokens.rs:1` |",
            "| `LOGIN_LOCK_ENFORCE` | — | `src/tokens.rs:2` |",
            "cargo test",
            "`src/generated/`",
            "`src/ops/`",
        ] {
            assert!(text.contains(want), "falta {want:?} en:\n{text}");
        }
        // Editado a mano (sin la marca): no se pisa.
        std::fs::write(d.path().join("pedidos/README.md"), "# Mío\n").unwrap();
        assert_eq!(write(d.path(), "pedidos", "service").unwrap(), 0);
        // Sin la carpeta del módulo, nada.
        assert_eq!(write(d.path(), "otro", "service").unwrap(), 0);
    }

    #[test]
    fn frontend_readme() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join("web").join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w(
            "package.json",
            r#"{"scripts": {"dev": "vite", "build": "vite build", "test": "vitest"}, "devDependencies": {"vite": "5"}}"#,
        );
        w(
            "src/api.ts",
            "const base = import.meta.env.VITE_API_URL; if (import.meta.env.DEV) {}",
        );
        w(".env.example", "VITE_API_URL=http://localhost:8080\n");
        let text = generate(&d.path().join("web"), "web", "frontend");
        for want in [
            "npm install",
            "npm run dev",
            "npm test",
            "| `VITE_API_URL` | `http://localhost:8080` |",
        ] {
            assert!(text.contains(want), "falta {want:?} en:\n{text}");
        }
        assert!(!text.contains("`DEV`"));
    }
    const CONFIG_JSON: &str = r#"{
  "version": "rules/v1",
  "config": [
    {"id": "JWT_SECRET", "source": "file", "file": "env.json", "secret": true, "required": true,
     "via": "env.json", "trace": [{"file": "legacy/auth/src/tenant-manager.ts", "line": 15}]},
    {"id": "DB_CONNECTION_LIMIT", "source": "env", "secret": false, "required": false,
     "default": "2", "via": "process.env", "trace": [{"file": "legacy/auth/src/tenant-manager.ts", "line": 51}]}
  ],
  "unresolved": [
    {"file": "legacy/auth/src/x.ts", "line": 9, "expression": "process.env[key]", "reason": "el nombre se arma al ejecutar"}
  ]
}"#;

    #[test]
    fn legacy_config_in_a_module_with_code() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join("auth").join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w(
            "Cargo.toml",
            "[package]\nname = \"auth\"\nedition = \"2024\"\n",
        );
        w(
            "src/main.rs",
            r#"fn main() { std::env::var("PORT").ok(); }"#,
        );
        w("rules/config.json", CONFIG_JSON);
        let text = generate(&d.path().join("auth"), "auth", "service");
        assert!(text.contains("## Configuración\n"), "{text}");
        assert!(text.contains("## Configuración del legacy"), "{text}");
        assert!(
            text.contains("| `JWT_SECRET` | `env.json` | sí | sí | — | `legacy/auth/src/tenant-manager.ts:15` |"),
            "{text}"
        );
        assert!(
            text.contains("| `DB_CONNECTION_LIMIT` | entorno | no | no | `2` |"),
            "{text}"
        );
        assert!(text.contains("### Sin resolver"), "{text}");
        assert!(text.contains("`process.env[key]`"), "{text}");
    }

    #[test]
    fn module_with_only_rules_has_a_readme() {
        let d = tempfile::tempdir().unwrap();
        let rules = d.path().join("auth/rules");
        std::fs::create_dir_all(&rules).unwrap();
        std::fs::write(rules.join("config.json"), CONFIG_JSON).unwrap();
        std::fs::write(
            rules.join("operations.json"),
            r#"{"operations": [{"id": "Login"}]}"#,
        )
        .unwrap();
        assert_eq!(write(d.path(), "auth", "service").unwrap(), 1);
        let text = std::fs::read_to_string(d.path().join("auth/README.md")).unwrap();
        assert!(text.contains("Todavía no tiene código"), "{text}");
        assert!(text.contains("## Configuración del legacy"), "{text}");
        assert!(!text.contains("## Requisitos"), "{text}");
    }
}
