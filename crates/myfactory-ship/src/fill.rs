//! El LLM completa los huecos de la plantilla de un módulo.
//!
//! No escribe ficheros: devuelve solo los datos que faltan (orden de
//! arranque, carpeta de salida, paquete main de Go, binario de Rust y
//! puerto) en JSON, y cada valor se valida antes de usarlo. Si un valor no es
//! válido se descarta y el Dockerfile avisa de lo que falta.

use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::detect::{Ecosystem, Gap, Spec, source_files};

/// Contenido máximo de un manifiesto que se envía al modelo.
const MAX_MANIFEST: usize = 12_000;
const MAX_LISTED_FILES: usize = 300;
const MAX_COMMAND: usize = 300;

pub const SYSTEM: &str = "Eres el ingeniero de despliegue de una fábrica de software. \
Preparas el Dockerfile de un módulo con una plantilla fija y solo te piden los datos que la \
plantilla no ha podido deducir de los ficheros.

Reglas:
- Responde solo con lo que se te pide; deja en null lo que no puedas deducir con seguridad de \
los ficheros que ves. Es mejor null que inventar.
- start_command: una orden de una sola línea que arranca el servidor en primer plano, \
escuchando en 0.0.0.0 y en el puerto de la variable de entorno PORT si el código lo permite. \
Usa las herramientas que ya están en las dependencias del módulo.
- output_dir: carpeta relativa a la raíz del módulo donde la build deja los ficheros \
estáticos (por ejemplo dist o dist/mi-app/browser).
- go_main: paquete main que se compila, como ./cmd/api o .
- rust_bin: nombre del binario de Cargo que se despliega.
- port: puerto en el que escucha el servidor.
- notes: una frase en español con lo que la persona debe revisar, o vacío.";

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "start_command": {"type": ["string", "null"]},
            "output_dir": {"type": ["string", "null"]},
            "go_main": {"type": ["string", "null"]},
            "rust_bin": {"type": ["string", "null"]},
            "port": {"type": ["integer", "null"]},
            "notes": {"type": "string"}
        },
        "required": ["start_command", "output_dir", "go_main", "rust_bin", "port", "notes"],
        "additionalProperties": false
    })
}

#[derive(Deserialize, Debug, Default)]
pub struct Answer {
    pub start_command: Option<String>,
    pub output_dir: Option<String>,
    pub go_main: Option<String>,
    pub rust_bin: Option<String>,
    pub port: Option<i64>,
    #[serde(default)]
    pub notes: String,
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[cortado]", &s[..end])
}

/// Mensaje con lo que el modelo necesita ver del módulo.
pub fn prompt(dir: &Path, name: &str, kind: &str, spec: &Spec) -> String {
    let manifests: &[&str] = match spec.ecosystem {
        Some(Ecosystem::Node) => &[
            "package.json",
            "angular.json",
            "vite.config.ts",
            "vite.config.js",
        ],
        Some(Ecosystem::Python) => &["requirements.txt", "pyproject.toml", "Procfile"],
        Some(Ecosystem::Go) => &["go.mod"],
        Some(Ecosystem::Rust) => &["Cargo.toml"],
        None => &[],
    };
    let mut out = format!(
        "<modulo>\nNombre: {name}\nTipo: {kind}\nEcosistema: {}\nFramework detectado: {}\n</modulo>\n\n",
        spec.ecosystem
            .map(Ecosystem::as_str)
            .unwrap_or("desconocido"),
        if spec.framework.is_empty() {
            "ninguno"
        } else {
            &spec.framework
        }
    );
    for m in manifests {
        let p = dir.join(m);
        if let Ok(meta) = std::fs::symlink_metadata(&p)
            && meta.is_file()
            && let Ok(text) = std::fs::read_to_string(&p)
        {
            out.push_str(&format!(
                "<fichero ruta=\"{m}\">\n{}\n</fichero>\n\n",
                truncate(&text, MAX_MANIFEST)
            ));
        }
    }
    let exts: &[&str] = &[
        ".js", ".mjs", ".cjs", ".ts", ".tsx", ".py", ".go", ".rs", ".json", ".toml", ".html",
    ];
    let files = source_files(dir, exts);
    out.push_str("<ficheros>\n");
    for f in files.iter().take(MAX_LISTED_FILES) {
        out.push_str(f);
        out.push('\n');
    }
    if files.len() > MAX_LISTED_FILES {
        out.push_str(&format!(
            "[{} ficheros más]\n",
            files.len() - MAX_LISTED_FILES
        ));
    }
    out.push_str("</ficheros>\n\nFaltan estos datos:\n");
    for g in &spec.gaps {
        out.push_str(&format!("- {}: {}\n", gap_field(*g), g.describe()));
    }
    out.push_str("\nPuedes indicar también el puerto (port) si lo ves en los ficheros.");
    out
}

fn gap_field(g: Gap) -> &'static str {
    match g {
        Gap::StartCommand => "start_command",
        Gap::OutputDir => "output_dir",
        Gap::GoMain => "go_main",
        Gap::RustBin => "rust_bin",
    }
}

/// Orden de una sola línea, sin caracteres de control ni sustituciones.
pub fn valid_command(c: &str) -> bool {
    let c = c.trim();
    !c.is_empty()
        && c.len() <= MAX_COMMAND
        && !c.chars().any(char::is_control)
        && !c.contains("`")
        && !c.contains("$(")
}

/// Ruta relativa limpia (sin `..`, sin raíz, sin caracteres raros).
pub fn valid_dir(d: &str) -> bool {
    let d = d.trim().trim_end_matches('/');
    !d.is_empty()
        && d.len() <= 200
        && !d.starts_with('/')
        && d.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | '@'))
        && d.split('/')
            .all(|p| !p.is_empty() && p != ".." && (p != "." || d == "."))
}

/// Aplica la respuesta a `spec`. Devuelve los avisos de lo descartado.
pub fn apply(spec: &mut Spec, answer: &Answer) -> Vec<String> {
    let mut warnings = Vec::new();
    for gap in spec.gaps.clone() {
        match gap {
            Gap::StartCommand => match answer.start_command.as_deref() {
                Some(c) if valid_command(c) => spec.start_command = c.trim().to_owned(),
                Some(_) => warnings
                    .push("El LLM propuso una orden de arranque no válida: se descarta.".into()),
                None => {}
            },
            Gap::OutputDir => match answer.output_dir.as_deref().map(|d| {
                let d = d.trim();
                d.strip_prefix("./").filter(|r| !r.is_empty()).unwrap_or(d)
            }) {
                Some(d) if valid_dir(d) => spec.output_dir = d.trim_end_matches('/').to_owned(),
                Some(_) => warnings
                    .push("El LLM propuso una carpeta de salida no válida: se descarta.".into()),
                None => {}
            },
            Gap::GoMain => match answer.go_main.as_deref() {
                Some(m) if valid_dir(m.trim_start_matches("./")) || m.trim() == "." => {
                    let m = m.trim().trim_end_matches('/');
                    spec.go_main = if m == "." || m.starts_with("./") {
                        m.to_owned()
                    } else {
                        format!("./{m}")
                    };
                }
                Some(_) => {
                    warnings.push("El LLM propuso un paquete main no válido: se descarta.".into())
                }
                None => {}
            },
            Gap::RustBin => match answer.rust_bin.as_deref() {
                Some(b)
                    if !b.is_empty()
                        && b.len() <= 64
                        && b.chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
                {
                    spec.rust_bin = b.to_owned()
                }
                Some(_) => {
                    warnings.push("El LLM propuso un binario no válido: se descarta.".into())
                }
                None => {}
            },
        }
    }
    if let Some(p) = answer.port {
        if (1..=65535).contains(&p) && spec.serve == crate::detect::Serve::Server {
            spec.port = p as u16;
        } else if !(1..=65535).contains(&p) {
            warnings.push(format!(
                "El LLM propuso un puerto no válido ({p}): se descarta."
            ));
        }
    }
    let notes = answer.notes.trim();
    if !notes.is_empty() {
        warnings.push(format!(
            "Nota del LLM: {}",
            notes.chars().take(300).collect::<String>()
        ));
    }
    spec.refresh_gaps();
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::detect;

    fn node_service() -> (tempfile::TempDir, Spec) {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("package.json"),
            r#"{"dependencies":{"koa":"2"}}"#,
        )
        .unwrap();
        std::fs::write(d.path().join("server.js"), "x").unwrap();
        let s = detect(d.path(), "service");
        (d, s)
    }

    #[test]
    fn prompt_shows_manifest_files_and_gaps() {
        let (d, s) = node_service();
        let p = prompt(d.path(), "worker", "service", &s);
        assert!(p.contains("<fichero ruta=\"package.json\">"));
        assert!(p.contains("server.js\n"));
        assert!(p.contains("- start_command: la orden que arranca el servidor"));
        assert!(p.contains("Framework detectado: koa"));
    }

    #[test]
    fn applies_only_valid_values() {
        let (_d, mut s) = node_service();
        let w = apply(
            &mut s,
            &Answer {
                start_command: Some("node server.js".into()),
                port: Some(5000),
                notes: "Revisa las variables de entorno.".into(),
                ..Default::default()
            },
        );
        assert_eq!(s.start_command, "node server.js");
        assert_eq!(s.port, 5000);
        assert!(s.gaps.is_empty());
        assert_eq!(w, ["Nota del LLM: Revisa las variables de entorno."]);

        for bad in ["node a.js\nrm -rf /", "node `x`", "node $(x)", ""] {
            let (_d, mut s) = node_service();
            let w = apply(
                &mut s,
                &Answer {
                    start_command: Some(bad.into()),
                    port: Some(70000),
                    ..Default::default()
                },
            );
            assert_eq!(s.gaps, [Gap::StartCommand], "{bad:?}");
            assert_eq!(s.port, 3000);
            assert_eq!(w.len(), 2, "{w:?}");
        }
    }

    #[test]
    fn dirs() {
        for ok in ["dist", "dist/app/browser", "build/", "."] {
            assert!(valid_dir(ok), "{ok}");
        }
        for bad in ["", "/dist", "../x", "a/../b", "a b", "a;b", "./dist"] {
            assert!(!valid_dir(bad), "{bad}");
        }
    }
}
