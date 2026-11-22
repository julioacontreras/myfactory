//! Resolución de la configuración con el módulo entero.
//!
//! Cada fichero da sus hechos `config` por separado; aquí se completa lo
//! que un fichero solo no puede saber:
//! - Funciones auxiliares (`helper:readInt:0`): cada llamada con un texto en
//!   esa posición da una variable (`readInt('RATE_LIMIT_MAX', 100)`).
//! - Ficheros de configuración (`env.json`): sus claves, del propio fichero
//!   (o su `.example`) si está en el repositorio, o de los tipos con campos
//!   en MAYÚSCULAS del fichero que lo lee (`TenantConfig`). Nunca los
//!   valores.
//! - `.env`, `.env.example`, `.env.sample`, `.env.template`: sus nombres; el
//!   valor por defecto solo de los de ejemplo (un `.env` puede tener
//!   secretos reales).
//!
//! Lo que no se resuelve se queda con `resolved: false`: la extracción lo
//! escribe en `unresolved`.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use super::facts::{CallSite, Fact, FactData, is_screaming};
use super::files::SourceFile;

/// Las mismas que se ignoran en el código: el entorno de ejecución.
const IGNORED: &[&str] = &["NODE_ENV", "MODE", "DEV", "PROD", "SSR", "BASE_URL"];

/// Completa los hechos `config` de `facts` con las llamadas (`(fichero,
/// llamada)`) y los ficheros del módulo.
pub fn resolve(facts: &mut Vec<Fact>, calls: &[(String, CallSite)], files: &[SourceFile]) {
    let types: Vec<Fact> = facts
        .iter()
        .filter(|f| matches!(f.data, FactData::Type { .. }))
        .cloned()
        .collect();
    let mut out = Vec::with_capacity(facts.len());
    for f in facts.drain(..) {
        match &f.data {
            FactData::Config {
                resolved: false,
                via,
                ..
            } if via.starts_with("helper:") => out.extend(helper(f.clone(), calls)),
            FactData::Config {
                resolved: false,
                source,
                name,
                ..
            } if source == "file" && name.is_empty() => {
                out.extend(config_file(f.clone(), files, &types))
            }
            _ => out.push(f),
        }
    }
    out.extend(env_files(files));
    *facts = out;
}

/// `helper:<función>:<parámetro>` → una variable por cada llamada con un
/// texto en esa posición. Sin llamadas, sin resolver (`helper:<función>`).
fn helper(f: Fact, calls: &[(String, CallSite)]) -> Vec<Fact> {
    let FactData::Config { via, .. } = &f.data else {
        return vec![f];
    };
    let mut parts = via.splitn(3, ':');
    let (_, func, index) = (parts.next(), parts.next().unwrap_or(""), parts.next());
    let index: usize = index.and_then(|i| i.parse().ok()).unwrap_or(0);
    let func = func.to_owned();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (file, c) in calls {
        if c.callee != func {
            continue;
        }
        let Some(Some(name)) = c.args.get(index) else {
            continue;
        };
        if !is_screaming(name) || IGNORED.contains(&name.as_str()) {
            continue;
        }
        if !seen.insert((file.clone(), c.line, name.clone())) {
            continue;
        }
        out.push(Fact {
            id: String::new(),
            file: file.clone(),
            line: c.line,
            scope: String::new(),
            data: FactData::Config {
                name: name.clone(),
                source: "env".into(),
                via: format!("helper:{func}"),
                file_path: String::new(),
                default: None,
                // La función decide qué hacer si falta: no se sabe si es
                // obligatoria.
                optional: true,
                resolved: true,
                detail: String::new(),
            },
        });
    }
    if out.is_empty() {
        let mut f = f;
        if let FactData::Config { via, .. } = &mut f.data {
            *via = format!("helper:{func}");
        }
        return vec![f];
    }
    out
}

/// Marca de un fichero de configuración → una clave por cada una que se
/// conoce. Sin claves, la marca sin resolver.
fn config_file(f: Fact, files: &[SourceFile], types: &[Fact]) -> Vec<Fact> {
    let FactData::Config { file_path, via, .. } = &f.data else {
        return vec![f];
    };
    let file_path = file_path.clone();
    let via = via.clone();
    let make = |name: String, line: usize, optional: bool| Fact {
        id: String::new(),
        file: f.file.clone(),
        line,
        scope: f.scope.clone(),
        data: FactData::Config {
            name,
            source: "file".into(),
            via: via.clone(),
            file_path: file_path.clone(),
            default: None,
            optional,
            resolved: true,
            detail: String::new(),
        },
    };
    // 1. El fichero (o su ejemplo) en el repositorio.
    let mut out: Vec<Fact> = keys_of_file(&file_path, files)
        .unwrap_or_default()
        .into_iter()
        .map(|k| make(k, f.line, false))
        .collect();
    // 2. Los tipos del fichero que lo lee con campos en MAYÚSCULAS (también
    //    las claves opcionales que el fichero no trae).
    let known: BTreeSet<String> = out
        .iter()
        .filter_map(|x| match &x.data {
            FactData::Config { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    for t in types.iter().filter(|t| t.file == f.file) {
        let FactData::Type { fields, .. } = &t.data else {
            continue;
        };
        if fields.is_empty() || !fields.iter().all(|x| is_screaming(&x.name)) {
            continue;
        }
        for x in fields.iter().filter(|x| !known.contains(&x.name)) {
            out.push(make(x.name.clone(), t.line, x.optional));
        }
    }
    if out.is_empty() { vec![f] } else { out }
}

/// Claves de un fichero JSON del repositorio (o de su ejemplo). Si es un
/// objeto de objetos con claves que no son de configuración (tenants), las
/// de dentro.
fn keys_of_file(name: &str, files: &[SourceFile]) -> Option<Vec<String>> {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let candidates = [
        name.to_owned(),
        format!("{name}.example"),
        format!("{stem}.example.{ext}"),
        format!("{name}.sample"),
        format!("{stem}.sample.{ext}"),
    ];
    let file = candidates
        .iter()
        .find_map(|c| files.iter().find(|f| f.name() == c && f.text.is_some()))?;
    let value: serde_json::Value = serde_json::from_str(file.text.as_deref()?).ok()?;
    let top = value.as_object()?;
    let nested = !top.is_empty()
        && top.values().all(|v| v.is_object())
        && !top.keys().any(|k| is_screaming(k));
    let mut keys = BTreeSet::new();
    if nested {
        for v in top.values() {
            keys.extend(v.as_object().into_iter().flat_map(|o| o.keys().cloned()));
        }
    } else {
        keys.extend(top.keys().cloned());
    }
    Some(keys.into_iter().collect())
}

/// Nombres de los `.env*` (con el valor por defecto de los de ejemplo).
fn env_files(files: &[SourceFile]) -> Vec<Fact> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*?)\s*$").unwrap()
    });
    let mut out = Vec::new();
    for f in files {
        let name = f.name();
        if !name.starts_with(".env") || f.is_test() {
            continue;
        }
        let Some(text) = &f.text else { continue };
        let example = [".example", ".sample", ".template"]
            .iter()
            .any(|x| name.ends_with(x));
        for (i, line) in text.lines().enumerate() {
            if line.trim_start().starts_with('#') {
                continue;
            }
            let Some(c) = LINE.captures(line) else {
                continue;
            };
            let var = c[1].to_owned();
            if IGNORED.contains(&var.as_str()) {
                continue;
            }
            let default = if example {
                let v = c[2].split(" #").next().unwrap_or("").trim();
                let v = v.trim_matches(|ch| ch == '"' || ch == '\'');
                (!v.is_empty()).then(|| v.to_owned())
            } else {
                None
            };
            out.push(Fact {
                id: String::new(),
                file: f.path.clone(),
                line: i + 1,
                scope: String::new(),
                data: FactData::Config {
                    name: var,
                    source: "env".into(),
                    via: name.to_owned(),
                    file_path: String::new(),
                    optional: default.is_some(),
                    default,
                    resolved: true,
                    detail: String::new(),
                },
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::facts::Field;
    use super::*;

    fn file(path: &str, text: &str) -> SourceFile {
        SourceFile {
            path: path.into(),
            language: None,
            size: text.len() as u64,
            lines: text.lines().count(),
            text: Some(text.into()),
        }
    }

    fn config(file: &str, line: usize, name: &str, source: &str, via: &str, path: &str) -> Fact {
        Fact {
            id: String::new(),
            file: file.into(),
            line,
            scope: String::new(),
            data: FactData::Config {
                name: name.into(),
                source: source.into(),
                via: via.into(),
                file_path: path.into(),
                default: None,
                optional: false,
                resolved: !name.is_empty(),
                detail: String::new(),
            },
        }
    }

    fn rows(facts: &[Fact]) -> Vec<(String, String, String, usize, bool, Option<String>)> {
        facts
            .iter()
            .filter_map(|f| match &f.data {
                FactData::Config {
                    name,
                    via,
                    resolved,
                    default,
                    ..
                } => Some((
                    name.clone(),
                    via.clone(),
                    f.file.clone(),
                    f.line,
                    *resolved,
                    default.clone(),
                )),
                _ => None,
            })
            .collect()
    }

    fn call(callee: &str, args: &[Option<&str>], line: usize) -> CallSite {
        CallSite {
            callee: callee.into(),
            args: args.iter().map(|a| a.map(Into::into)).collect(),
            line,
        }
    }

    #[test]
    fn helpers_are_resolved_with_their_calls() {
        let mut facts = vec![
            config("src/policy.ts", 3, "", "env", "helper:readInt:0", ""),
            config("src/policy.ts", 9, "", "env", "helper:unused:0", ""),
        ];
        let calls = vec![
            (
                "src/policy.ts".to_owned(),
                call("readInt", &[Some("RATE_LIMIT_MAX"), None], 20),
            ),
            (
                "src/login.ts".to_owned(),
                call("readInt", &[Some("LOGIN_MAX"), None], 7),
            ),
            (
                "src/login.ts".to_owned(),
                call("other", &[Some("NOT_THIS")], 8),
            ),
        ];
        resolve(&mut facts, &calls, &[]);
        let r = rows(&facts);
        assert_eq!(
            r,
            [
                (
                    "RATE_LIMIT_MAX".into(),
                    "helper:readInt".into(),
                    "src/policy.ts".into(),
                    20,
                    true,
                    None
                ),
                (
                    "LOGIN_MAX".into(),
                    "helper:readInt".into(),
                    "src/login.ts".into(),
                    7,
                    true,
                    None
                ),
                // Sin llamadas: sin resolver.
                (
                    "".into(),
                    "helper:unused".into(),
                    "src/policy.ts".into(),
                    9,
                    false,
                    None
                ),
            ]
        );
    }

    #[test]
    fn config_files_from_the_repo_or_their_type() {
        let ty = Fact {
            id: String::new(),
            file: "src/tenant-manager.ts".into(),
            line: 13,
            scope: String::new(),
            data: FactData::Type {
                name: "TenantConfig".into(),
                source: "interface".into(),
                extends: String::new(),
                table: String::new(),
                fields: vec![
                    Field {
                        name: "DATABASE_URL".into(),
                        type_hint: "string".into(),
                        optional: false,
                    },
                    Field {
                        name: "JWT_SECRET".into(),
                        type_hint: "string".into(),
                        optional: false,
                    },
                    Field {
                        name: "JWT_SECRET_LEGACY".into(),
                        type_hint: "string".into(),
                        optional: true,
                    },
                ],
            },
        };
        // Sin el fichero: del tipo.
        let mut facts = vec![
            ty.clone(),
            config(
                "src/tenant-manager.ts",
                85,
                "",
                "file",
                "readFileSync",
                "env.json",
            ),
        ];
        resolve(&mut facts, &[], &[]);
        let names: Vec<(String, usize, bool)> = facts
            .iter()
            .filter_map(|f| match &f.data {
                FactData::Config { name, optional, .. } => Some((name.clone(), f.line, *optional)),
                _ => None,
            })
            .collect();
        assert_eq!(
            names,
            [
                ("DATABASE_URL".into(), 13, false),
                ("JWT_SECRET".into(), 13, false),
                ("JWT_SECRET_LEGACY".into(), 13, true),
            ]
        );

        // Con su ejemplo en el repositorio, por tenant: sus claves, sin valores.
        let mut facts = vec![
            ty,
            config(
                "src/tenant-manager.ts",
                85,
                "",
                "file",
                "readFileSync",
                "env.json",
            ),
        ];
        let files = [file(
            "env.example.json",
            r#"{"acme": {"DATABASE_URL": "postgres://x", "JWT_SECRET": "s"}, "beta": {"JWT_EXPIRATION": "7d"}}"#,
        )];
        resolve(&mut facts, &[], &files);
        let names: Vec<String> = rows(&facts).into_iter().map(|r| r.0).collect();
        // Las del fichero y, del tipo, las que el fichero no trae.
        assert_eq!(
            names,
            [
                "DATABASE_URL",
                "JWT_EXPIRATION",
                "JWT_SECRET",
                "JWT_SECRET_LEGACY"
            ]
        );

        // Sin fichero ni tipo: sin resolver.
        let mut facts = vec![config(
            "src/a.ts",
            4,
            "",
            "file",
            "readFileSync",
            "app.yaml",
        )];
        resolve(&mut facts, &[], &[]);
        assert!(!rows(&facts)[0].4);
    }

    #[test]
    fn env_files_names_and_example_defaults() {
        let files = [
            file(
                ".env.example",
                "# comentario\nNODE_ENV=development\nPORT=3000\nHOST=\"0.0.0.0\"\nAPI_KEY=\n",
            ),
            file(".env", "export JWT_SECRET=valor-real-secreto\n"),
        ];
        let mut facts = Vec::new();
        resolve(&mut facts, &[], &files);
        assert_eq!(
            rows(&facts),
            [
                (
                    "PORT".into(),
                    ".env.example".into(),
                    ".env.example".into(),
                    3,
                    true,
                    Some("3000".into())
                ),
                (
                    "HOST".into(),
                    ".env.example".into(),
                    ".env.example".into(),
                    4,
                    true,
                    Some("0.0.0.0".into())
                ),
                (
                    "API_KEY".into(),
                    ".env.example".into(),
                    ".env.example".into(),
                    5,
                    true,
                    None
                ),
                // Del .env, solo el nombre.
                (
                    "JWT_SECRET".into(),
                    ".env".into(),
                    ".env".into(),
                    1,
                    true,
                    None
                ),
            ]
        );
    }
}
