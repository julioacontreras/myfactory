//! `rules/config.json` desde los hechos `config` del análisis, sin LLM.
//!
//! - Un valor por nombre, origen y fichero, con todas las veces que se lee
//!   (`trace`).
//! - `secret`: por su nombre ([`myfactory_rules::is_secret_name`]).
//! - `required`: ninguna lectura tiene alternativa ni valor por defecto.
//! - `default`: el primero que aparece; nunca el de un secreto (suele ser una
//!   clave de desarrollo).
//! - Lo que no se resolvió va en `unresolved`, con su motivo.
//! - Fuera lo que la extracción tampoco mira: scripts, migraciones, tests,
//!   dependencias y salidas de build ([`super::agent::is_noise`]).

use std::collections::BTreeMap;

use myfactory_rules::{
    ConfigFile, ConfigSource, ConfigVar, Trace, Unresolved, VERSION, is_secret_name,
};

use crate::analysis::facts::{FactData, FactSet};

pub fn from_facts(facts: &FactSet) -> ConfigFile {
    let mut vars: BTreeMap<(ConfigSource, String, String), ConfigVar> = BTreeMap::new();
    let mut optional: BTreeMap<(ConfigSource, String, String), bool> = BTreeMap::new();
    let mut unresolved = Vec::new();
    for f in facts
        .facts
        .iter()
        .filter(|f| !super::agent::is_noise(&f.file))
    {
        let FactData::Config {
            name,
            source,
            via,
            file_path,
            default,
            optional: opt,
            resolved,
            detail,
        } = &f.data
        else {
            continue;
        };
        let trace = Trace {
            file: f.file.clone(),
            line: f.line as u32,
            fact: (!f.id.is_empty()).then(|| f.id.clone()),
        };
        if !resolved || name.is_empty() {
            unresolved.push(Unresolved {
                file: trace.file,
                line: trace.line,
                expression: if detail.is_empty() {
                    via.clone()
                } else {
                    detail.clone()
                },
                reason: reason(source, via, file_path),
                fact: trace.fact,
            });
            continue;
        }
        let source = if source == "file" {
            ConfigSource::File
        } else {
            ConfigSource::Env
        };
        let file = (source == ConfigSource::File).then(|| file_path.clone());
        let key = (source, file.clone().unwrap_or_default(), name.clone());
        let secret = is_secret_name(name);
        let v = vars.entry(key.clone()).or_insert_with(|| ConfigVar {
            id: name.clone(),
            source,
            file,
            secret,
            required: false,
            default: None,
            via: via.clone(),
            trace: Vec::new(),
        });
        if v.default.is_none() && !secret {
            v.default = default.clone();
        }
        v.trace.push(trace);
        *optional.entry(key).or_insert(false) |= *opt || default.is_some();
    }
    let config = vars
        .into_iter()
        .map(|(k, mut v)| {
            v.required = !optional.get(&k).copied().unwrap_or(false);
            v
        })
        .collect();
    unresolved.sort_by(|a: &Unresolved, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    ConfigFile {
        version: VERSION.to_owned(),
        config,
        unresolved,
    }
}

/// Por qué no se resolvió, para la persona que lo revisa.
fn reason(source: &str, via: &str, file_path: &str) -> String {
    if source == "file" {
        return format!(
            "the keys of `{file_path}` are unknown: it is not in the repository and there is no type with its fields"
        );
    }
    if let Some(func) = via.strip_prefix("helper:") {
        let func = func.split(':').next().unwrap_or(func);
        return format!(
            "it reads the name `{func}` receives, and no call to `{func}` passes it a string"
        );
    }
    if via == "destructuring" {
        return "it copies the whole environment (`...rest`): which variables it uses is unknown".into();
    }
    "the name is built at runtime".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::facts::Fact;

    fn fact(id: &str, file: &str, line: usize, data: FactData) -> Fact {
        Fact {
            id: id.into(),
            file: file.into(),
            line,
            scope: String::new(),
            data,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn config(
        name: &str,
        source: &str,
        via: &str,
        file_path: &str,
        default: Option<&str>,
        optional: bool,
        resolved: bool,
        detail: &str,
    ) -> FactData {
        FactData::Config {
            name: name.into(),
            source: source.into(),
            via: via.into(),
            file_path: file_path.into(),
            default: default.map(Into::into),
            optional,
            resolved,
            detail: detail.into(),
        }
    }

    #[test]
    fn config_json_from_facts() {
        let set = FactSet::new(vec![
            fact(
                "config:1",
                "legacy/a/src/db.ts",
                5,
                config(
                    "DB_CONNECTION_LIMIT",
                    "env",
                    "process.env",
                    "",
                    Some("2"),
                    true,
                    true,
                    "",
                ),
            ),
            fact(
                "config:2",
                "legacy/a/src/x.ts",
                9,
                config(
                    "DB_CONNECTION_LIMIT",
                    "env",
                    "process.env",
                    "",
                    None,
                    false,
                    true,
                    "",
                ),
            ),
            fact(
                "config:3",
                "legacy/a/src/mfa.ts",
                3,
                config(
                    "MFA_ENCRYPTION_KEY",
                    "env",
                    "process.env",
                    "",
                    Some("dev-key"),
                    true,
                    true,
                    "",
                ),
            ),
            fact(
                "config:4",
                "legacy/a/src/t.ts",
                13,
                config(
                    "JWT_SECRET",
                    "file",
                    "readFileSync",
                    "env.json",
                    None,
                    false,
                    true,
                    "",
                ),
            ),
            fact(
                "config:5",
                "legacy/a/.env.example",
                2,
                config(
                    "PORT",
                    "env",
                    ".env.example",
                    "",
                    Some("3000"),
                    true,
                    true,
                    "",
                ),
            ),
            fact(
                "config:6",
                "legacy/a/src/p.ts",
                7,
                config(
                    "",
                    "env",
                    "helper:readInt",
                    "",
                    None,
                    false,
                    false,
                    "process.env[name]",
                ),
            ),
            fact(
                "config:7",
                "legacy/a/src/t.ts",
                85,
                config(
                    "",
                    "file",
                    "readFileSync",
                    "app.yaml",
                    None,
                    false,
                    false,
                    "fs.readFileSync(p)",
                ),
            ),
            // Un script no es el servicio.
            fact(
                "config:8",
                "legacy/a/src/scripts/seed.ts",
                3,
                config("USER", "env", "process.env", "", None, false, true, ""),
            ),
            fact(
                "branch:1",
                "legacy/a/src/t.ts",
                90,
                FactData::Branch {
                    condition: "x".into(),
                    outcome: "throw".into(),
                    detail: String::new(),
                },
            ),
        ]);
        let c = from_facts(&set);
        assert_eq!(c.version, VERSION);
        // (id, origen, fichero, secreto, obligatoria, por defecto, lecturas)
        type Row<'a> = (
            &'a str,
            ConfigSource,
            Option<&'a str>,
            bool,
            bool,
            Option<&'a str>,
            usize,
        );
        let rows: Vec<Row> = c
            .config
            .iter()
            .map(|v| {
                (
                    v.id.as_str(),
                    v.source,
                    v.file.as_deref(),
                    v.secret,
                    v.required,
                    v.default.as_deref(),
                    v.trace.len(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "DB_CONNECTION_LIMIT",
                    ConfigSource::Env,
                    None,
                    false,
                    false,
                    Some("2"),
                    2
                ),
                // Secreto: sin valor por defecto, aunque el código tenga uno.
                (
                    "MFA_ENCRYPTION_KEY",
                    ConfigSource::Env,
                    None,
                    true,
                    false,
                    None,
                    1
                ),
                (
                    "PORT",
                    ConfigSource::Env,
                    None,
                    false,
                    false,
                    Some("3000"),
                    1
                ),
                (
                    "JWT_SECRET",
                    ConfigSource::File,
                    Some("env.json"),
                    true,
                    true,
                    None,
                    1
                ),
            ]
        );
        assert_eq!(c.config[0].trace[0].fact.as_deref(), Some("config:1"));
        let un: Vec<(&str, &str)> = c
            .unresolved
            .iter()
            .map(|u| (u.expression.as_str(), u.reason.as_str()))
            .collect();
        assert_eq!(un.len(), 2);
        assert!(un[0].1.contains("readInt"), "{un:?}");
        assert!(un[1].1.contains("app.yaml"), "{un:?}");
        // Lo que sale se puede leer y validar como rules/config.json.
        let set = myfactory_rules::RuleSet {
            config: Some(c),
            ..Default::default()
        };
        let (again, issues) = myfactory_rules::RuleSet::parse(&set.to_files());
        assert!(issues.is_empty(), "{issues:?}");
        assert!(
            myfactory_rules::validate(&again, &Default::default())
                .issues
                .is_empty()
        );
    }
}
