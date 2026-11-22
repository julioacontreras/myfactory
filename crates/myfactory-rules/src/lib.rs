//! Reglas genéricas de un módulo (`rules/v1`).
//!
//! Un módulo creado desde un análisis no hereda el código del legacy: hereda
//! lo que hace, escrito como reglas sin código en `<módulo>/rules/`:
//!
//! - `vocabulary.json`: términos del dominio y sus atributos (SBVR).
//! - `rules.json`: reglas de negocio (SBVR), con condiciones en FEEL.
//! - `decisions.json`: tablas de decisión (DMN).
//! - `operations.json`: contratos de las operaciones.
//! - `screens.json`: pantallas (solo módulos `frontend`).
//! - `scenarios.json`: recorridos de prueba con estado (los ejecuta el
//!   Verifier; no los usa el generador).
//! - `endpoints.json`: qué endpoints de un módulo `api` se implementan (se
//!   elige en el paso Plan; ver [`RuleSet::selected`]).
//! - `config.json`: la configuración que lee el legacy (variables de entorno
//!   y ficheros de configuración). La escribe la extracción sin LLM
//!   ([`config`]).
//!
//! Este crate tiene sus tipos ([`model`]), el validador ([`validate()`]), que es
//! quien garantiza que no hay código, y el generador del `.proto` de un
//! módulo `service` ([`proto`]). Lo usan `myfactory-analyzer` (al extraer),
//! `myfactory-api` (al editar) y `myfactory-code` (al generar).

pub mod config;
pub mod feel;
pub mod model;
pub mod plan;
pub mod proto;
pub mod schema;
pub mod table;
mod validate;

use std::collections::BTreeMap;
use std::path::Path;

use serde::de::DeserializeOwned;

pub use config::{ConfigFile, ConfigSource, ConfigVar, Unresolved, is_secret_name};
pub use model::*;
pub use validate::{Issue, Options, Report, Severity, UNLISTED_TERMS, validate};

/// Nombres de los ficheros de `rules/`.
pub const VOCABULARY: &str = "vocabulary.json";
pub const RULES: &str = "rules.json";
pub const DECISIONS: &str = "decisions.json";
pub const OPERATIONS: &str = "operations.json";
pub const SCREENS: &str = "screens.json";
pub const SCENARIOS: &str = "scenarios.json";
pub const CONFIG: &str = "config.json";
pub const ENDPOINTS: &str = "endpoints.json";
pub const FILES: [&str; 8] = [
    VOCABULARY, RULES, DECISIONS, OPERATIONS, SCREENS, SCENARIOS, CONFIG, ENDPOINTS,
];

/// Las reglas de un módulo. Cada fichero es opcional.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuleSet {
    pub vocabulary: Option<Vocabulary>,
    pub rules: Option<Rules>,
    pub decisions: Option<Decisions>,
    pub operations: Option<Operations>,
    pub screens: Option<Screens>,
    pub scenarios: Option<Scenarios>,
    pub config: Option<ConfigFile>,
    pub endpoints: Option<Endpoints>,
}

impl RuleSet {
    /// Lee los ficheros por nombre (`vocabulary.json` → contenido). Los
    /// errores de lectura (JSON no válido, campos desconocidos o que faltan)
    /// vuelven como problemas del informe, todos a la vez, para que quien los
    /// escribió (el agente o la persona) pueda corregirlos de una vez.
    pub fn parse(files: &BTreeMap<String, String>) -> (RuleSet, Vec<Issue>) {
        let mut set = RuleSet::default();
        let mut issues = Vec::new();
        for (name, content) in files {
            match name.as_str() {
                VOCABULARY => set.vocabulary = parse_file(name, content, &mut issues),
                RULES => set.rules = parse_file(name, content, &mut issues),
                DECISIONS => set.decisions = parse_file(name, content, &mut issues),
                OPERATIONS => set.operations = parse_file(name, content, &mut issues),
                SCREENS => set.screens = parse_file(name, content, &mut issues),
                SCENARIOS => set.scenarios = parse_file(name, content, &mut issues),
                CONFIG => set.config = parse_file(name, content, &mut issues),
                ENDPOINTS => set.endpoints = parse_file(name, content, &mut issues),
                other => issues.push(Issue::error(
                    other,
                    "",
                    format!(
                        "fichero desconocido en rules/: solo se admiten {}",
                        FILES.join(", ")
                    ),
                )),
            }
        }
        (set, issues)
    }

    /// Lee `dir` (la carpeta `rules/` de un módulo). Ignora lo que no es
    /// `.json` (por ejemplo, un `README.md`).
    pub fn load_dir(dir: &Path) -> std::io::Result<(RuleSet, Vec<Issue>)> {
        let mut files = BTreeMap::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type()?.is_file() && name.ends_with(".json") {
                files.insert(name, std::fs::read_to_string(entry.path())?);
            }
        }
        Ok(Self::parse(&files))
    }

    /// Ficheros en JSON con formato estable (dos espacios, salto final), en
    /// el mismo orden que [`FILES`]. Solo los que existen.
    pub fn to_files(&self) -> BTreeMap<String, String> {
        fn put<T: serde::Serialize>(out: &mut BTreeMap<String, String>, name: &str, v: &Option<T>) {
            if let Some(v) = v {
                let mut s =
                    serde_json::to_string_pretty(v).expect("los tipos siempre se serializan");
                s.push('\n');
                out.insert(name.to_owned(), s);
            }
        }
        let mut out = BTreeMap::new();
        put(&mut out, VOCABULARY, &self.vocabulary);
        put(&mut out, RULES, &self.rules);
        put(&mut out, DECISIONS, &self.decisions);
        put(&mut out, OPERATIONS, &self.operations);
        put(&mut out, SCREENS, &self.screens);
        put(&mut out, SCENARIOS, &self.scenarios);
        put(&mut out, CONFIG, &self.config);
        put(&mut out, ENDPOINTS, &self.endpoints);
        out
    }

    pub fn is_empty(&self) -> bool {
        self.vocabulary.is_none()
            && self.rules.is_none()
            && self.decisions.is_none()
            && self.operations.is_none()
            && self.screens.is_none()
            && self.scenarios.is_none()
            && self.config.is_none()
            && self.endpoints.is_none()
    }

    /// Las reglas de un módulo `api` con solo los endpoints elegidos en
    /// `endpoints.json`: las operaciones públicas que no están seleccionadas
    /// desaparecen (sin `endpoints.json`, todas). Las internas y los eventos
    /// se quedan. El generador y el Verifier usan este mismo filtro, así
    /// nunca prueban lo que no se generó.
    pub fn selected(&self) -> RuleSet {
        let mut out = self.clone();
        let chosen = self
            .endpoints
            .as_ref()
            .map(|e| e.selected())
            .unwrap_or_default();
        if let Some(ops) = &mut out.operations {
            ops.operations
                .retain(|o| !is_endpoint(o) || chosen.contains(o.id.as_str()));
        }
        out
    }

    /// Las operaciones que son endpoints: públicas y que no son eventos.
    pub fn endpoint_operations(&self) -> impl Iterator<Item = &Operation> {
        self.operations
            .iter()
            .flat_map(|o| &o.operations)
            .filter(|o| is_endpoint(o))
    }

    pub fn term(&self, id: &str) -> Option<&Term> {
        self.vocabulary.as_ref()?.terms.iter().find(|t| t.id == id)
    }

    pub fn rule(&self, id: &str) -> Option<&Rule> {
        self.rules.as_ref()?.rules.iter().find(|r| r.id == id)
    }

    pub fn decision(&self, id: &str) -> Option<&Decision> {
        self.decisions
            .as_ref()?
            .decisions
            .iter()
            .find(|d| d.id == id)
    }

    pub fn operation(&self, id: &str) -> Option<&Operation> {
        self.operations
            .as_ref()?
            .operations
            .iter()
            .find(|o| o.id == id)
    }
}

/// Una operación que es un endpoint del módulo: pública y no evento.
pub fn is_endpoint(o: &Operation) -> bool {
    o.exposure == Exposure::Public && o.kind != OperationKind::Event
}

fn parse_file<T: DeserializeOwned>(
    name: &str,
    content: &str,
    issues: &mut Vec<Issue>,
) -> Option<T> {
    match serde_json::from_str(content) {
        Ok(v) => Some(v),
        Err(e) => {
            issues.push(Issue::error(
                name,
                "",
                format!(
                    "no se puede leer (línea {}, columna {}): {e}",
                    e.line(),
                    e.column()
                ),
            ));
            None
        }
    }
}
