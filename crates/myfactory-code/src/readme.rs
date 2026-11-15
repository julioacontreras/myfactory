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

use regex::Regex;

/// Primera línea del README generado.
pub fn marker() -> String {
    format!(
        "<!-- {} al terminar el plan. Si lo editas, borra esta línea para que no se vuelva a generar. -->",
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

/// Variable de entorno que lee el código.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvVar {
    pub name: String,
    /// Valor por defecto si el código lo tiene.
    pub default: Option<String>,
    /// El código falla si no está.
    pub required: bool,
    /// Dónde se lee (`src/main.rs:6`).
    pub location: String,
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

    // Configuración.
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

/// Ficheros de código del módulo (ruta relativa y texto), sin dependencias
/// ni salidas de build.
fn sources(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !matches!(
                    name.as_str(),
                    "target" | "node_modules" | ".git" | "dist" | "build" | "legacy"
                ) {
                    stack.push(p);
                }
                continue;
            }
            let code = ["rs", "ts", "tsx", "js", "jsx", "mjs"]
                .iter()
                .any(|x| name.ends_with(&format!(".{x}")));
            if !code || e.metadata().map(|m| m.len()).unwrap_or(0) > 512 * 1024 {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&p) {
                let rel = p
                    .strip_prefix(dir)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .into_owned();
                out.push((rel, text));
            }
        }
    }
    out.sort();
    out
}

/// Variables de entorno de un proyecto Rust: `env::var("X")` (fuera de los
/// tests), con el valor de `unwrap_or` si lo hay.
pub fn rust_env(sources: &[(String, String)]) -> Vec<EnvVar> {
    // Directa: `env::var("PORT")`.
    static VAR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"env::var(?:_os)?\(\s*"([A-Z][A-Z0-9_]*)"\s*\)"#).unwrap());
    // Indirectas, en ficheros que leen el entorno: una constante con el
    // nombre (`const KEY_ENV: &str = "TOKEN_SIGNING_KEY"`) o el nombre
    // pasado a una función de búsqueda (`read_bool(&lookup, "X", ..)`,
    // `lookup("X")`).
    static INDIRECT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?:const\s+[A-Z0-9_]*_(?:ENV|VAR)\s*:\s*&(?:'static\s+)?str\s*=\s*|&?lookup\s*(?:,|\()\s*)"([A-Z][A-Z0-9_]{2,})""#,
        )
        .unwrap()
    });
    static DEFAULT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"unwrap_or(?:_else)?\(\s*(?:\|[^|]*\|\s*)?(?:(?:String::from|[A-Za-z_:]*::from)\(\s*)?(?:"([^"]*)"|(-?[0-9][0-9_.]*|true|false))"#,
        )
        .unwrap()
    });
    let mut vars: BTreeMap<String, EnvVar> = BTreeMap::new();
    for (path, text) in sources {
        if !path.ends_with(".rs") || path.starts_with("tests/") || !text.contains("env::var") {
            continue;
        }
        // Lo que va detrás de `#[cfg(test)]` no cuenta.
        let text = text.split("#[cfg(test)]").next().unwrap_or(text);
        let line = |at: usize| format!("{path}:{}", text[..at].matches('\n').count() + 1);
        for c in VAR.captures_iter(text) {
            let name = c[1].to_owned();
            let m = c.get(0).unwrap();
            let rest = &text[m.end()..];
            let stmt = &rest[..rest.find(';').unwrap_or(rest.len()).min(400)];
            // Texto tal cual; los números sin los `_` de separación.
            let default = DEFAULT.captures(stmt).and_then(|d| {
                d.get(1)
                    .map(|m| m.as_str().to_owned())
                    .or_else(|| d.get(2).map(|m| m.as_str().replace('_', "")))
            });
            let required = default.is_none()
                && (stmt.contains("expect(")
                    || stmt.trim_start().starts_with('?')
                    || stmt.contains(")?"));
            let e = vars.entry(name.clone()).or_insert(EnvVar {
                name,
                default: None,
                required: false,
                location: line(m.start()),
            });
            if e.default.is_none() {
                e.default = default;
            }
            e.required = e.default.is_none() && (e.required || required);
        }
        for c in INDIRECT.captures_iter(text) {
            let at = c.get(1).unwrap().start();
            vars.entry(c[1].to_owned()).or_insert(EnvVar {
                name: c[1].to_owned(),
                default: None,
                required: false,
                location: line(at),
            });
        }
    }
    vars.into_values().collect()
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

    fn src(path: &str, text: &str) -> (String, String) {
        (path.to_owned(), text.to_owned())
    }

    #[test]
    fn rust_env_vars_and_defaults() {
        let vars = rust_env(&[
            src(
                "src/main.rs",
                r#"let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(50051);
                let key = std::env::var("JWT_SECRET").expect("falta JWT_SECRET");
                let db = env::var("DATABASE_URL").unwrap_or_else(|_| "postgres://localhost/app".into());
                let x = env::var("OPTIONAL_FLAG").ok();
                #[cfg(test)]
                mod tests { fn t() { std::env::var("ONLY_IN_TESTS").unwrap(); } }"#,
            ),
            src("tests/a.rs", r#"std::env::var("TEST_ONLY").unwrap();"#),
        ]);
        let get = |n: &str| vars.iter().find(|v| v.name == n).cloned();
        assert_eq!(get("PORT").unwrap().default.as_deref(), Some("50051"));
        assert!(get("JWT_SECRET").unwrap().required);
        assert_eq!(
            get("DATABASE_URL").unwrap().default.as_deref(),
            Some("postgres://localhost/app")
        );
        let opt = get("OPTIONAL_FLAG").unwrap();
        assert!(!opt.required && opt.default.is_none());
        assert!(get("ONLY_IN_TESTS").is_none() && get("TEST_ONLY").is_none());
    }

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
}
