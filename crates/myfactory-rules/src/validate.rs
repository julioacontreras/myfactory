//! Validador de las reglas de un módulo.
//!
//! Lo que no se puede expresar con JSON Schema: que no haya código, que cada
//! referencia exista, que las expresiones usen solo el vocabulario y que las
//! tablas de decisión sean coherentes. Devuelve todos los problemas a la
//! vez, con el fichero y la ruta del elemento, para que el agente que extrae
//! las reglas (o la persona que las edita) pueda corregirlos.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::config::{ConfigFile, ConfigSource};
use crate::feel::{self, Expr, UnaryTests};
use crate::model::*;
use crate::table::{self, Kind};
use crate::{
    CONFIG, DECISIONS, ENDPOINTS, OPERATIONS, RULES, RuleSet, SCENARIOS, SCREENS, VERSION,
    VOCABULARY, is_endpoint,
};

/// Comienzo del aviso de una regla que usa términos que no lista en
/// `terms`; tras él van los términos, separados por `, `.
pub const UNLISTED_TERMS: &str = "uses but does not list: ";

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Las reglas no se pueden guardar ni aprobar.
    Error,
    /// Se pueden guardar, pero conviene revisarlo.
    Warning,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    /// Fichero de `rules/`.
    pub file: String,
    /// Elemento dentro del fichero (`rules[3].condition`). Vacío = el fichero.
    pub path: String,
    pub message: String,
}

impl Issue {
    pub fn error(file: &str, path: &str, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            file: file.to_owned(),
            path: path.to_owned(),
            message: message.into(),
        }
    }

    pub fn warning(file: &str, path: &str, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            ..Self::error(file, path, message)
        }
    }
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        if self.path.is_empty() {
            write!(f, "{sev}: {}: {}", self.file, self.message)
        } else {
            write!(f, "{sev}: {} {}: {}", self.file, self.path, self.message)
        }
    }
}

#[derive(Serialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub issues: Vec<Issue>,
}

impl Report {
    /// Sin errores (puede tener avisos).
    pub fn is_valid(&self) -> bool {
        !self.issues.iter().any(|i| i.severity == Severity::Error)
    }

    pub fn errors(&self) -> impl Iterator<Item = &Issue> {
        self.issues.iter().filter(|i| i.severity == Severity::Error)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &Issue> {
        self.issues
            .iter()
            .filter(|i| i.severity == Severity::Warning)
    }
}

/// Texto para devolver al agente o mostrar en un log: un problema por línea.
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for i in &self.issues {
            writeln!(f, "{i}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Palabras que no pueden aparecer en ids ni textos: nombres de
    /// frameworks, librerías o clases del legacy (`laravel`, `controller`,
    /// `OrderRepository`). Sin distinguir mayúsculas.
    pub forbidden_words: Vec<String>,
}

static SNAKE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_]*$").unwrap());
static RULE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^R-[0-9]{3,}$").unwrap());
static DECISION_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^D-[0-9]{3,}$").unwrap());
static PASCAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Za-z0-9]*$").unwrap());
static SCREAMING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9_]*$").unwrap());
static FACT_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z_]+:[0-9]+$").unwrap());
/// Operación de otro módulo en una pantalla: `<módulo>/<Operación>`.
static QUALIFIED_OP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]*/[A-Z][A-Za-z0-9]*$").unwrap());
/// Llamada de un escenario por su ruta: `POST /auth/login`.
static SCENARIO_CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(GET|POST|PUT|PATCH|DELETE) /\S*$").unwrap());
/// Columna de una tabla legacy (sin comillas).
static SQL_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_$]*$").unwrap());
/// Tabla legacy con su esquema: `public.auth_users`.
static SQL_TABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_$]*\.[A-Za-z_][A-Za-z0-9_$]*$").unwrap());
/// Valor de un escenario: `{{uniq}}`, `{{token}}`.
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{([a-z_][a-z0-9_]*)\}\}").unwrap());
/// Señales de código en un texto para personas.
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"`|=>|->|::|&&|\|\||==|!=|[{}]|\$[A-Za-z_]|\b[A-Za-z_][A-Za-z0-9_]*\(\)|\b(function|return|var|let|const|def|lambda|null|undefined|SELECT|INSERT INTO|DELETE FROM)\b",
    )
    .unwrap()
});

/// Palabras de un texto o un id, en minúsculas: separa por lo que no es
/// letra o número, por `_` y por camelCase (`OrderRepository` → `order`,
/// `repository`). Así una palabra prohibida no salta dentro de otra
/// (`vue` en "devuelve").
fn words(s: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                out.insert(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !cur.is_empty() {
            out.insert(std::mem::take(&mut cur));
        }
        prev_lower = c.is_lowercase() || c.is_numeric();
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        out.insert(cur);
    }
    out
}

/// Nombres de una salida que solo envuelve otra cosa sin decir qué.
const OPAQUE_NAMES: &[&str] = &[
    "result", "results", "data", "payload", "response", "body", "json", "value", "output",
    "content", "raw",
];

/// Un único texto con nombre de envoltorio (`result`, `data`…): lleva dentro
/// un JSON (u otro formato) que el contrato no describe.
fn is_opaque(a: &Attribute) -> bool {
    a.value_type == ValueType::String
        && !a.many
        && OPAQUE_NAMES.contains(&a.id.to_ascii_lowercase().as_str())
}

/// Valida las reglas ya leídas.
pub fn validate(set: &RuleSet, opts: &Options) -> Report {
    let mut v = V {
        set,
        forbidden: opts
            .forbidden_words
            .iter()
            .map(|w| w.trim().to_lowercase())
            .filter(|w| !w.is_empty())
            .collect(),
        issues: Vec::new(),
    };
    v.files();
    if let Some(voc) = &set.vocabulary {
        v.vocabulary(voc);
    }
    if let Some(r) = &set.rules {
        v.rules(r);
    }
    if let Some(d) = &set.decisions {
        v.decisions(d);
    }
    if let Some(o) = &set.operations {
        v.operations(o);
    }
    if let Some(s) = &set.screens {
        v.screens(s);
    }
    if let Some(s) = &set.scenarios {
        v.scenarios(s);
    }
    if let Some(c) = &set.config {
        v.config(c);
    }
    if let Some(e) = &set.endpoints {
        v.endpoints(e);
    }
    v.cross_references();
    v.issues
        .sort_by(|a, b| (a.severity, &a.file, &a.path).cmp(&(b.severity, &b.file, &b.path)));
    Report { issues: v.issues }
}

/// A qué lleva una ruta del vocabulario.
enum Resolved<'a> {
    Term,
    Attr(&'a Attribute),
}

struct V<'a> {
    set: &'a RuleSet,
    forbidden: Vec<String>,
    issues: Vec<Issue>,
}

impl<'a> V<'a> {
    fn err(&mut self, file: &str, path: &str, msg: impl Into<String>) {
        self.issues.push(Issue::error(file, path, msg));
    }

    fn warn(&mut self, file: &str, path: &str, msg: impl Into<String>) {
        self.issues.push(Issue::warning(file, path, msg));
    }

    fn files(&mut self) {
        let versions = [
            (VOCABULARY, self.set.vocabulary.as_ref().map(|x| &x.version)),
            (RULES, self.set.rules.as_ref().map(|x| &x.version)),
            (DECISIONS, self.set.decisions.as_ref().map(|x| &x.version)),
            (OPERATIONS, self.set.operations.as_ref().map(|x| &x.version)),
            (SCREENS, self.set.screens.as_ref().map(|x| &x.version)),
            (SCENARIOS, self.set.scenarios.as_ref().map(|x| &x.version)),
            (CONFIG, self.set.config.as_ref().map(|x| &x.version)),
            (ENDPOINTS, self.set.endpoints.as_ref().map(|x| &x.version)),
        ];
        for (file, version) in versions {
            if let Some(ver) = version
                && ver != VERSION
            {
                self.err(
                    file,
                    "version",
                    format!("version `{ver}` not supported: expected `{VERSION}`"),
                );
            }
        }
        // config.json y endpoints.json no dependen del vocabulario.
        let others = versions[1..]
            .iter()
            .any(|(f, v)| *f != CONFIG && *f != ENDPOINTS && v.is_some());
        if self.set.vocabulary.is_none() && others {
            self.err(VOCABULARY, "", "missing: rules, decisions, operations and screens are written on top of the vocabulary");
        }
    }

    /// Formato de un id.
    fn id_format(&mut self, file: &str, path: &str, id: &str, re: &Regex, what: &str) {
        if !re.is_match(id) {
            self.err(file, path, format!("invalid id `{id}`: {what}"));
        }
        self.forbidden(file, path, id);
    }

    /// Ids repetidos en una lista.
    fn unique<'b>(&mut self, file: &str, items: impl IntoIterator<Item = (String, &'b str)>) {
        let mut seen = BTreeSet::new();
        for (path, id) in items {
            if !seen.insert(id) {
                self.err(file, &path, format!("duplicate id `{id}`"));
            }
        }
    }

    fn forbidden(&mut self, file: &str, path: &str, s: &str) {
        let words = words(s);
        let hits: Vec<String> = self
            .forbidden
            .iter()
            .filter(|w| words.contains(w.as_str()))
            .cloned()
            .collect();
        for w in hits {
            self.err(file, path, format!("contains `{w}`, a legacy name: describe the domain, not the implementation"));
        }
    }

    /// Un texto para personas: no vacío y sin código.
    fn text(&mut self, file: &str, path: &str, s: &str) {
        if s.trim().is_empty() {
            self.err(file, path, "is empty");
            return;
        }
        if let Some(m) = CODE.find(s) {
            self.err(
                file,
                path,
                format!("looks like code (`{}`): write it in natural language; the logic goes in `condition` or in a decision table", m.as_str()),
            );
        }
        self.forbidden(file, path, s);
    }

    fn provenance(
        &mut self,
        file: &str,
        path: &str,
        trace: &[Trace],
        confidence: Confidence,
        status: Status,
    ) {
        match (status, confidence) {
            (Status::Extracted, Confidence::High)
            | (Status::NeedsReview, _)
            | (Status::Edited, _) => {}
            (Status::Extracted, _) => self.err(
                file,
                &format!("{path}.status"),
                "with medium or low confidence the status is `needs_review`",
            ),
        }
        if trace.is_empty() && status != Status::Edited {
            self.err(
                file,
                &format!("{path}.trace"),
                "missing the source in legacy/ (it may only be missing if a person edited it)",
            );
        }
        for (i, t) in trace.iter().enumerate() {
            let p = format!("{path}.trace[{i}]");
            let parts: Vec<&str> = t.file.split('/').collect();
            if parts.first() != Some(&"legacy")
                || parts.len() < 3
                || parts
                    .iter()
                    .any(|s| s.is_empty() || *s == "." || *s == "..")
                || t.file.contains('\\')
            {
                self.err(
                    file,
                    &p,
                    format!("`{}` is not a file of legacy/<import>/", t.file),
                );
            }
            if t.line == 0 {
                self.err(file, &p, "lines start at 1");
            }
            if let Some(f) = &t.fact
                && !FACT_ID.is_match(f)
            {
                self.err(
                    file,
                    &p,
                    format!("invalid fact id `{f}` (`branch:412`)"),
                );
            }
        }
    }

    // ---------------------------------------------------------------
    // Vocabulario y rutas

    fn resolve(&self, path: &[String]) -> Result<Resolved<'a>, String> {
        let Some(voc) = &self.set.vocabulary else {
            return Err("there is no vocabulary".into());
        };
        let find = |id: &str| voc.terms.iter().find(|t| t.id == id);
        let Some(mut term) = find(&path[0]) else {
            return Err(format!("`{}` is not a vocabulary term", path[0]));
        };
        let mut cur = Resolved::Term;
        for (i, seg) in path.iter().enumerate().skip(1) {
            if let Resolved::Attr(a) = cur {
                let prefix = path[..i].join(".");
                if a.value_type != ValueType::Ref {
                    return Err(format!("`{prefix}` is a value, it has no attributes"));
                }
                term = a
                    .reference
                    .as_deref()
                    .and_then(find)
                    .ok_or_else(|| format!("`{prefix}` points to a term that does not exist"))?;
            }
            let attr = term
                .attributes
                .iter()
                .find(|a| a.id == *seg)
                .ok_or_else(|| format!("`{}` has no attribute `{seg}`", term.id))?;
            cur = Resolved::Attr(attr);
        }
        Ok(cur)
    }

    fn resolve_str(&self, path: &str) -> Result<Resolved<'a>, String> {
        let parts: Vec<String> = path.split('.').map(str::to_owned).collect();
        if parts.iter().any(String::is_empty) {
            return Err(format!("`{path}` is not a vocabulary path"));
        }
        self.resolve(&parts)
    }

    /// Expresión FEEL cuyas rutas están en el vocabulario.
    fn expr(&mut self, file: &str, path: &str, src: &str) -> Option<Expr> {
        let e = match feel::parse_expr(src) {
            Ok(e) => e,
            Err(e) => {
                self.err(file, path, format!("invalid expression: {e}"));
                return None;
            }
        };
        self.paths(file, path, &e.paths());
        Some(e)
    }

    fn paths(&mut self, file: &str, path: &str, paths: &[&[String]]) {
        for p in paths {
            if let Err(m) = self.resolve(p) {
                self.err(file, path, m);
            }
        }
    }

    fn attribute(&mut self, file: &str, path: &str, a: &Attribute) {
        self.id_format(file, &format!("{path}.id"), &a.id, &SNAKE, "snake_case");
        if let Some(n) = &a.name {
            self.text(file, &format!("{path}.name"), n);
        }
        if let Some(d) = &a.description {
            self.text(file, &format!("{path}.description"), d);
        }
        match a.value_type {
            ValueType::Enum => {
                if a.values.is_empty() {
                    self.err(file, path, "an enum needs `values`");
                }
                let mut seen = BTreeSet::new();
                for v in &a.values {
                    if !SNAKE.is_match(v) {
                        self.err(file, path, format!("invalid value `{v}`: snake_case"));
                    }
                    if !seen.insert(v) {
                        self.err(file, path, format!("duplicate value `{v}`"));
                    }
                }
            }
            _ if !a.values.is_empty() => self.err(file, path, "`values` only goes with `type: enum`"),
            _ => {}
        }
        match (a.value_type, &a.reference) {
            (ValueType::Ref, None) => self.err(
                file,
                path,
                "a `ref` needs the term it points to (`ref`)",
            ),
            (ValueType::Ref, Some(r)) => {
                if self.set.term(r).is_none() {
                    self.err(
                        file,
                        path,
                        format!("`ref: {r}` is not a vocabulary term"),
                    );
                }
            }
            (_, Some(_)) => self.err(file, path, "`ref` only goes with `type: ref`"),
            (_, None) => {}
        }
    }

    fn vocabulary(&mut self, voc: &'a Vocabulary) {
        let f = VOCABULARY;
        if voc.terms.is_empty() {
            self.err(f, "terms", "the vocabulary has no terms");
        }
        self.unique(
            f,
            voc.terms
                .iter()
                .enumerate()
                .map(|(i, t)| (format!("terms[{i}]"), t.id.as_str())),
        );
        for (i, t) in voc.terms.iter().enumerate() {
            let p = format!("terms[{i}]");
            self.id_format(f, &format!("{p}.id"), &t.id, &SNAKE, "snake_case");
            self.text(f, &format!("{p}.name"), &t.name);
            if let Some(d) = &t.description {
                self.text(f, &format!("{p}.description"), d);
            }
            self.unique(
                f,
                t.attributes
                    .iter()
                    .enumerate()
                    .map(|(j, a)| (format!("{p}.attributes[{j}]"), a.id.as_str())),
            );
            for (j, a) in t.attributes.iter().enumerate() {
                self.attribute(f, &format!("{p}.attributes[{j}]"), a);
                if let Some(c) = &a.column {
                    let ap = format!("{p}.attributes[{j}].column");
                    if t.table.is_none() {
                        self.err(f, &ap, "`column` goes with its term's `table`");
                    }
                    if !SQL_NAME.is_match(c) {
                        self.err(f, &ap, format!("`{c}` is not a column name"));
                    }
                }
            }
            if let Some(table) = &t.table
                && !SQL_TABLE.is_match(table)
            {
                self.err(
                    f,
                    &format!("{p}.table"),
                    format!(
                        "`{table}` is not a table: expected `schema.table` (`public.orders`)"
                    ),
                );
            }
            self.provenance(f, &p, &t.trace, t.confidence, t.status);
        }
        // Una tabla legacy, un término.
        let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
        for (i, t) in voc.terms.iter().enumerate() {
            if let Some(table) = &t.table
                && let Some(other) = seen.insert(table.as_str(), t.id.as_str())
            {
                self.err(
                    f,
                    &format!("terms[{i}].table"),
                    format!("table `{table}` already belongs to term `{other}`"),
                );
            }
        }
    }

    // ---------------------------------------------------------------
    // Reglas

    fn rules(&mut self, rules: &'a Rules) {
        let f = RULES;
        self.unique(
            f,
            rules
                .rules
                .iter()
                .enumerate()
                .map(|(i, r)| (format!("rules[{i}]"), r.id.as_str())),
        );
        for (i, r) in rules.rules.iter().enumerate() {
            let p = format!("rules[{i}]");
            self.id_format(
                f,
                &format!("{p}.id"),
                &r.id,
                &RULE_ID,
                "`R-` and at least three digits",
            );
            self.text(f, &format!("{p}.statement"), &r.statement);
            self.provenance(f, &p, &r.trace, r.confidence, r.status);

            let mut used: Vec<String> = Vec::new();
            let mut collect = |e: &Option<Expr>| {
                if let Some(e) = e {
                    used.extend(e.paths().iter().map(|p| p.join(".")));
                }
            };
            match r.kind {
                RuleKind::Derivation => {
                    if r.target.is_none() || r.value.is_none() {
                        self.err(
                            f,
                            &p,
                            "a derivation needs `target` (what is computed) and `value` (how)",
                        );
                    }
                }
                RuleKind::Obligation | RuleKind::Prohibition | RuleKind::Permission => {
                    if r.condition.is_none() {
                        self.err(f, &p, "this rule needs `condition`");
                    }
                    if r.target.is_some() || r.value.is_some() {
                        self.err(f, &p, "`target` and `value` only go in a derivation");
                    }
                }
                RuleKind::Definition => {
                    if r.target.is_some() || r.value.is_some() {
                        self.err(f, &p, "`target` and `value` only go in a derivation");
                    }
                }
            }
            if let Some(c) = &r.condition {
                let e = self.expr(f, &format!("{p}.condition"), c);
                collect(&e);
            }
            if let Some(v) = &r.value {
                let e = self.expr(f, &format!("{p}.value"), v);
                collect(&e);
            }
            if let Some(t) = &r.target {
                match self.resolve_str(t) {
                    Ok(Resolved::Attr(_)) => used.push(t.clone()),
                    Ok(Resolved::Term) => self.err(
                        f,
                        &format!("{p}.target"),
                        format!("`{t}` is a term: an attribute is computed (`{t}.<attribute>`)"),
                    ),
                    Err(m) => self.err(f, &format!("{p}.target"), m),
                }
            }
            for (j, t) in r.terms.iter().enumerate() {
                if let Err(m) = self.resolve_str(t) {
                    self.err(f, &format!("{p}.terms[{j}]"), m);
                }
            }
            let listed: BTreeSet<&str> = r.terms.iter().map(String::as_str).collect();
            let missing: BTreeSet<&str> = used
                .iter()
                .map(String::as_str)
                .filter(|u| !listed.contains(u))
                .collect();
            if !missing.is_empty() {
                let list: Vec<&str> = missing.into_iter().collect();
                self.warn(
                    f,
                    &format!("{p}.terms"),
                    format!("{UNLISTED_TERMS}{}", list.join(", ")),
                );
            }
        }
    }

    // ---------------------------------------------------------------
    // Decisiones

    fn decisions(&mut self, decisions: &'a Decisions) {
        let f = DECISIONS;
        self.unique(
            f,
            decisions
                .decisions
                .iter()
                .enumerate()
                .map(|(i, d)| (format!("decisions[{i}]"), d.id.as_str())),
        );
        for (i, d) in decisions.decisions.iter().enumerate() {
            let p = format!("decisions[{i}]");
            self.id_format(
                f,
                &format!("{p}.id"),
                &d.id,
                &DECISION_ID,
                "`D-` and at least three digits",
            );
            self.text(f, &format!("{p}.name"), &d.name);
            if let Some(desc) = &d.description {
                self.text(f, &format!("{p}.description"), desc);
            }
            self.provenance(f, &p, &d.trace, d.confidence, d.status);
            self.decision_table(f, &p, d);
        }
    }

    fn decision_table(&mut self, f: &str, p: &str, d: &Decision) {
        if d.inputs.is_empty() {
            self.err(
                f,
                &format!("{p}.inputs"),
                "a decision table needs at least one input",
            );
        }
        if d.outputs.is_empty() {
            self.err(
                f,
                &format!("{p}.outputs"),
                "a decision table needs at least one output",
            );
        }
        if d.rows.is_empty() {
            self.err(f, &format!("{p}.rows"), "the table has no rows");
        }
        let columns = d
            .inputs
            .iter()
            .enumerate()
            .map(|(j, x)| (format!("{p}.inputs[{j}]"), x.id.as_str()))
            .chain(
                d.outputs
                    .iter()
                    .enumerate()
                    .map(|(j, x)| (format!("{p}.outputs[{j}]"), x.id.as_str())),
            )
            .collect::<Vec<_>>();
        self.unique(f, columns);
        for (j, input) in d.inputs.iter().enumerate() {
            let ip = format!("{p}.inputs[{j}]");
            self.id_format(f, &format!("{ip}.id"), &input.id, &SNAKE, "snake_case");
            self.expr(f, &format!("{ip}.expression"), &input.expression);
            if input.value_type == ValueType::Enum {
                self.err(
                    f,
                    &ip,
                    "an input is not an `enum`: use `string` and the values in the cells",
                );
            }
        }
        for (j, out) in d.outputs.iter().enumerate() {
            let op = format!("{p}.outputs[{j}]");
            self.id_format(f, &format!("{op}.id"), &out.id, &SNAKE, "snake_case");
            if let Some(n) = &out.name {
                self.text(f, &format!("{op}.name"), n);
            }
            match out.value_type {
                ValueType::Enum if out.values.is_empty() => {
                    self.err(f, &op, "an enum needs `values`")
                }
                ValueType::Enum => {}
                ValueType::Ref => self.err(f, &op, "an output cannot be `ref`"),
                _ if !out.values.is_empty() => {
                    self.err(f, &op, "`values` only goes with `type: enum`")
                }
                _ => {}
            }
        }

        let kinds: Vec<Option<Kind>> = d.inputs.iter().map(|x| Kind::of(x.value_type)).collect();
        // Filas leídas; `None` si alguna celda no se pudo leer.
        let mut parsed: Vec<Option<(Vec<UnaryTests>, Vec<String>)>> = Vec::new();
        for (r, row) in d.rows.iter().enumerate() {
            let rp = format!("{p}.rows[{r}]");
            if let Some(desc) = &row.description {
                self.text(f, &format!("{rp}.description"), desc);
            }
            if row.inputs.len() != d.inputs.len() {
                self.err(
                    f,
                    &rp,
                    format!(
                        "has {} input cells and the table {} inputs",
                        row.inputs.len(),
                        d.inputs.len()
                    ),
                );
                parsed.push(None);
                continue;
            }
            if row.outputs.len() != d.outputs.len() {
                self.err(
                    f,
                    &rp,
                    format!(
                        "has {} output cells and the table {} outputs",
                        row.outputs.len(),
                        d.outputs.len()
                    ),
                );
            }
            let mut cells = Vec::new();
            let mut ok = true;
            for (c, src) in row.inputs.iter().enumerate() {
                let cp = format!("{rp}.inputs[{c}]");
                match feel::parse_unary_tests(src) {
                    Ok(t) => {
                        self.paths(f, &cp, &t.paths());
                        if let (Some(kind), Some(lits)) = (kinds[c], table::literals(&t))
                            && let Some(bad) = lits.iter().find(|v| v.kind() != kind)
                        {
                            self.err(
                                f,
                                &cp,
                                format!(
                                    "value {bad:?} is not of the type of input `{}`",
                                    d.inputs[c].id
                                ),
                            );
                            ok = false;
                        }
                        cells.push(t);
                    }
                    Err(e) => {
                        self.err(f, &cp, format!("invalid cell: {e}"));
                        ok = false;
                    }
                }
            }
            for (c, (src, out)) in row.outputs.iter().zip(&d.outputs).enumerate() {
                let cp = format!("{rp}.outputs[{c}]");
                let Some(e) = self.expr(f, &cp, src) else {
                    continue;
                };
                if let Some(v) = table::literal(&e) {
                    if Kind::of(out.value_type) != Some(v.kind()) {
                        self.err(
                            f,
                            &cp,
                            format!("value {v:?} is not of the type of output `{}`", out.id),
                        );
                    } else if out.value_type == ValueType::Enum
                        && let table::Value::Str(s) = &v
                        && !out.values.contains(s)
                    {
                        self.err(
                            f,
                            &cp,
                            format!("`{s}` is not among the values of `{}`", out.id),
                        );
                    }
                }
            }
            parsed.push(ok.then(|| (cells, row.outputs.clone())));
        }

        if matches!(d.hit_policy, HitPolicy::Unique | HitPolicy::Any) {
            for a in 0..parsed.len() {
                for b in a + 1..parsed.len() {
                    let (Some((ia, oa)), Some((ib, ob))) = (&parsed[a], &parsed[b]) else {
                        continue;
                    };
                    if table::rows_overlap(&kinds, ia, ib) != Some(true) {
                        continue;
                    }
                    match d.hit_policy {
                        HitPolicy::Unique => self.err(
                            f,
                            &format!("{p}.rows[{b}]"),
                            format!("overlaps with row {a} and the table is `unique`: there are inputs that match both"),
                        ),
                        _ if oa != ob => self.err(
                            f,
                            &format!("{p}.rows[{b}]"),
                            format!("overlaps with row {a} with different outputs, and the table is `any`"),
                        ),
                        _ => {}
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------
    // Operaciones

    fn operations(&mut self, ops: &'a Operations) {
        let f = OPERATIONS;
        self.dependencies(ops);
        self.unique(
            f,
            ops.operations
                .iter()
                .enumerate()
                .map(|(i, o)| (format!("operations[{i}]"), o.id.as_str())),
        );
        for (i, o) in ops.operations.iter().enumerate() {
            let p = format!("operations[{i}]");
            self.id_format(f, &format!("{p}.id"), &o.id, &PASCAL, "PascalCase");
            self.text(f, &format!("{p}.description"), &o.description);
            self.provenance(f, &p, &o.trace, o.confidence, o.status);
            for (name, fields) in [("input", &o.input), ("output", &o.output)] {
                self.unique(
                    f,
                    fields
                        .iter()
                        .enumerate()
                        .map(|(j, a)| (format!("{p}.{name}[{j}]"), a.id.as_str())),
                );
                for (j, a) in fields.iter().enumerate() {
                    self.attribute(f, &format!("{p}.{name}[{j}]"), a);
                    if a.column.is_some() {
                        self.err(
                            f,
                            &format!("{p}.{name}[{j}].column"),
                            "`column` only goes in the vocabulary",
                        );
                    }
                }
            }
            if o.exposure == Exposure::Internal
                && let [only] = o.output.as_slice()
                && is_opaque(only)
            {
                self.err(
                    f,
                    &format!("{p}.output"),
                    format!(
                        "`{}` is an opaque text: the .proto does not say what it carries and each \
                         calling module will interpret it its own way. Declare the \
                         output fields (or a `ref` to a term)",
                        only.id
                    ),
                );
            }
            if o.kind == OperationKind::Event && !o.output.is_empty() {
                self.err(
                    f,
                    &format!("{p}.output"),
                    "an event returns nothing: its data goes in `input`",
                );
            }
            self.unique(
                f,
                o.errors
                    .iter()
                    .enumerate()
                    .map(|(j, e)| (format!("{p}.errors[{j}]"), e.id.as_str())),
            );
            for (j, e) in o.errors.iter().enumerate() {
                let ep = format!("{p}.errors[{j}]");
                self.id_format(
                    f,
                    &format!("{ep}.id"),
                    &e.id,
                    &SCREAMING,
                    "SCREAMING_SNAKE_CASE",
                );
                self.text(f, &format!("{ep}.description"), &e.description);
                if let Some(st) = e.status
                    && !(400..500).contains(&st)
                {
                    self.err(
                        f,
                        &format!("{ep}.status"),
                        format!("{st} is not a business error code (400-499)"),
                    );
                }
                for r in &e.rules {
                    if self.set.rule(r).is_none() {
                        self.err(f, &ep, format!("rule `{r}` does not exist"));
                    }
                }
            }
            for r in &o.rules {
                if self.set.rule(r).is_none() {
                    self.err(
                        f,
                        &format!("{p}.rules"),
                        format!("rule `{r}` does not exist"),
                    );
                }
            }
            for d in &o.decisions {
                if self.set.decision(d).is_none() {
                    self.err(
                        f,
                        &format!("{p}.decisions"),
                        format!("decision `{d}` does not exist"),
                    );
                }
            }
            for (name, terms) in [("reads", &o.reads), ("writes", &o.writes)] {
                for t in terms {
                    if self.set.term(t).is_none() {
                        self.err(
                            f,
                            &format!("{p}.{name}"),
                            format!("`{t}` is not a vocabulary term"),
                        );
                    }
                }
            }
            if o.kind == OperationKind::Query && !o.writes.is_empty() {
                self.err(
                    f,
                    &format!("{p}.writes"),
                    "a `query` does not write: it is a `command`",
                );
            }
            self.http(&p, o);
            self.flow(&p, o);
        }
    }

    /// Dependencias: ids únicos, las operaciones que las usan existen y un
    /// módulo lleva su nombre. Que el módulo exista lo sabe el proyecto, no
    /// estas reglas.
    fn dependencies(&mut self, ops: &Operations) {
        let f = OPERATIONS;
        self.unique(
            f,
            ops.dependencies
                .iter()
                .enumerate()
                .map(|(i, d)| (format!("dependencies[{i}]"), d.id.as_str())),
        );
        let ids: BTreeSet<&str> = ops.operations.iter().map(|o| o.id.as_str()).collect();
        for (i, d) in ops.dependencies.iter().enumerate() {
            let p = format!("dependencies[{i}]");
            self.id_format(f, &format!("{p}.id"), &d.id, &SNAKE, "snake_case");
            self.text(f, &format!("{p}.description"), &d.description);
            if d.kind == DependencyKind::Module && d.module.as_deref().is_none_or(str::is_empty) {
                self.err(
                    f,
                    &format!("{p}.module"),
                    "a module dependency says which one",
                );
            }
            for u in &d.used_by {
                if !ids.contains(u.as_str()) {
                    self.warn(
                        f,
                        &format!("{p}.used_by"),
                        format!("operation `{u}` does not exist"),
                    );
                }
            }
        }
    }

    /// Ruta HTTP: solo en operaciones públicas; sus parámetros son campos de
    /// la entrada y, sin cuerpo (GET, DELETE), la entrada son valores sueltos.
    fn http(&mut self, p: &str, o: &Operation) {
        let f = OPERATIONS;
        let Some(h) = &o.http else { return };
        let at = format!("{p}.http");
        if o.exposure != Exposure::Public {
            self.err(
                f,
                &at,
                "only a public operation (of an api module) has an HTTP route",
            );
        }
        if o.kind == OperationKind::Event {
            self.err(f, &at, "an event has no HTTP route");
        }
        if !h.path.starts_with('/') || h.path.contains("//") || h.path.contains(char::is_whitespace)
        {
            self.err(
                f,
                &format!("{at}.path"),
                format!(
                    "invalid route: `{}` (starts with / and has no spaces)",
                    h.path
                ),
            );
        }
        static PARAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^}/]*)\}").unwrap());
        for c in PARAM.captures_iter(&h.path) {
            let name = &c[1];
            match o.input.iter().find(|a| a.id == name) {
                None => self.err(
                    f,
                    &format!("{at}.path"),
                    format!("`{{{name}}}` is not an `input` field"),
                ),
                Some(a) if a.many || a.value_type == ValueType::Ref => self.err(
                    f,
                    &format!("{at}.path"),
                    format!(
                        "`{{{name}}}` goes in the route: it must be a value, not a list or a ref"
                    ),
                ),
                _ => {}
            }
        }
        if !h.method.has_body() {
            for a in &o.input {
                if a.value_type == ValueType::Ref || a.many {
                    self.err(
                        f,
                        &at,
                        format!(
                            "{} has no body: `{}` ({}) fits neither in the route nor in the query; use POST, PUT or PATCH",
                            h.method.as_str(),
                            a.id,
                            if a.many { "a list" } else { "a ref" }
                        ),
                    );
                }
            }
        }
    }

    /// Estructura del flujo de una operación: variables declaradas antes de
    /// usarse, referencias que existen y `return` al final. Los tipos de sus
    /// expresiones los comprueba `myfactory-ir`.
    fn flow(&mut self, p: &str, o: &Operation) {
        let f = OPERATIONS;
        if o.flow.is_empty() {
            return;
        }
        if o.kind == OperationKind::Event {
            self.err(f, &format!("{p}.flow"), "an event has no flow");
            return;
        }
        let errors: BTreeSet<&str> = o.errors.iter().map(|e| e.id.as_str()).collect();
        // Variable → término (las de una decisión, sin término).
        let mut vars: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut calls = BTreeSet::new();
        let last = o.flow.len() - 1;
        for (i, step) in o.flow.iter().enumerate() {
            let sp = format!("{p}.flow[{i}]");
            let error = |v: &mut Self, e: &str| {
                if !errors.contains(e) {
                    v.err(
                        f,
                        &sp,
                        format!("error `{e}` is not in the operation's `errors`"),
                    );
                }
            };
            let expr = |v: &mut Self, at: &str, src: &str| {
                if let Err(e) = feel::parse_expr(src) {
                    v.err(
                        f,
                        &format!("{sp}.{at}"),
                        format!("invalid expression: {e}"),
                    );
                }
            };
            let need_var = |v: &mut Self, vars: &BTreeMap<String, Option<String>>, name: &str| {
                if !vars.contains_key(name) {
                    v.err(
                        f,
                        &sp,
                        format!("variable `{name}` does not exist at this point of the flow"),
                    );
                }
            };
            let declare = |v: &mut Self,
                           vars: &mut BTreeMap<String, Option<String>>,
                           name: &str,
                           term: Option<&str>| {
                if !SNAKE.is_match(name) || name == "input" {
                    v.err(
                        f,
                        &format!("{sp}.as"),
                        format!("`{name}` is not a valid variable: snake_case and not `input`"),
                    );
                } else if vars.contains_key(name) {
                    v.err(
                        f,
                        &format!("{sp}.as"),
                        format!("variable `{name}` already exists"),
                    );
                } else {
                    vars.insert(name.to_owned(), term.map(str::to_owned));
                }
            };
            let term = |v: &mut Self, t: &str| {
                let ok = v.set.term(t).is_some();
                if !ok {
                    v.err(
                        f,
                        &format!("{sp}.term"),
                        format!("`{t}` is not a vocabulary term"),
                    );
                }
                ok
            };
            match step {
                FlowStep::Load {
                    var,
                    term: t,
                    key,
                    filter,
                    error: e,
                } => {
                    if term(self, t) {
                        for (attr, x) in filter {
                            if !self
                                .set
                                .term(t)
                                .is_some_and(|tt| tt.attributes.iter().any(|a| a.id == *attr))
                            {
                                self.err(
                                    f,
                                    &format!("{sp}.where"),
                                    format!("`{t}` has no attribute `{attr}`"),
                                );
                            }
                            expr(self, &format!("where.{attr}"), x);
                        }
                    }
                    if key.is_some() && !filter.is_empty() {
                        self.err(f, &sp, "`key` or `where`, not both");
                    }
                    if let Some(k) = key {
                        expr(self, "key", k);
                    }
                    if let Some(e) = e {
                        error(self, e);
                    }
                    declare(self, &mut vars, var, Some(t));
                }
                FlowStep::List {
                    var,
                    term: t,
                    filter,
                } => {
                    if term(self, t) {
                        for (attr, x) in filter {
                            if !self
                                .set
                                .term(t)
                                .is_some_and(|tt| tt.attributes.iter().any(|a| a.id == *attr))
                            {
                                self.err(
                                    f,
                                    &format!("{sp}.where"),
                                    format!("`{t}` has no attribute `{attr}`"),
                                );
                            }
                            expr(self, &format!("where.{attr}"), x);
                        }
                    }
                    declare(self, &mut vars, var, Some(t));
                }
                FlowStep::Create {
                    var,
                    term: t,
                    values,
                } => {
                    if term(self, t) {
                        for (attr, x) in values {
                            if !self
                                .set
                                .term(t)
                                .is_some_and(|tt| tt.attributes.iter().any(|a| a.id == *attr))
                            {
                                self.err(
                                    f,
                                    &format!("{sp}.values"),
                                    format!("`{t}` has no attribute `{attr}`"),
                                );
                            }
                            expr(self, &format!("values.{attr}"), x);
                        }
                    }
                    declare(self, &mut vars, var, Some(t));
                }
                FlowStep::Check {
                    rule,
                    with,
                    error: e,
                } => {
                    if self.set.rule(rule).is_none() {
                        self.err(f, &sp, format!("rule `{rule}` does not exist"));
                    }
                    for v in with.values() {
                        need_var(self, &vars, v);
                    }
                    error(self, e);
                }
                FlowStep::Fail { when, error: e } => {
                    expr(self, "when", when);
                    error(self, e);
                }
                FlowStep::Derive { rule, with } => {
                    match self.set.rule(rule) {
                        None => self.err(f, &sp, format!("rule `{rule}` does not exist")),
                        Some(r) if r.kind != RuleKind::Derivation => {
                            self.err(f, &sp, format!("`{rule}` is not a derivation"))
                        }
                        _ => {}
                    }
                    for v in with.values() {
                        need_var(self, &vars, v);
                    }
                }
                FlowStep::Decide {
                    decision,
                    var,
                    with,
                    error: e,
                } => {
                    if self.set.decision(decision).is_none() {
                        self.err(f, &sp, format!("decision `{decision}` does not exist"));
                    }
                    for v in with.values() {
                        need_var(self, &vars, v);
                    }
                    if let Some(e) = e {
                        error(self, e);
                    }
                    declare(self, &mut vars, var, None);
                }
                FlowStep::Set { target, value } | FlowStep::Append { target, value } => {
                    match target.split_once('.') {
                        Some((v, attr)) if !attr.contains('.') => {
                            need_var(self, &vars, v);
                            if let Some(Some(t)) = vars.get(v)
                                && !self
                                    .set
                                    .term(t)
                                    .is_some_and(|tt| tt.attributes.iter().any(|a| a.id == attr))
                            {
                                self.err(
                                    f,
                                    &format!("{sp}.target"),
                                    format!("`{t}` has no attribute `{attr}`"),
                                );
                            }
                        }
                        _ => self.err(
                            f,
                            &format!("{sp}.target"),
                            "written as `variable.attribute` (one level)",
                        ),
                    }
                    if let (FlowStep::Append { .. }, Some((v, attr))) =
                        (step, target.split_once('.'))
                        && let Some(Some(t)) = vars.get(v)
                        && self
                            .set
                            .term(t)
                            .is_some_and(|tt| tt.attributes.iter().any(|a| a.id == attr && !a.many))
                    {
                        self.err(
                            f,
                            &format!("{sp}.target"),
                            format!("`{t}.{attr}` is not a list: use `set`"),
                        );
                    }
                    expr(self, "value", value);
                }
                FlowStep::Save { var, key } | FlowStep::Delete { var, key } => {
                    need_var(self, &vars, var);
                    if let Some(k) = key {
                        expr(self, "key", k);
                    } else if let Some(Some(t)) = vars.get(var.as_str())
                        && !self
                            .set
                            .term(t)
                            .is_some_and(|tt| tt.attributes.iter().any(|a| a.id == "id"))
                    {
                        self.err(f, &sp, format!("`{t}` has no `id` attribute: `key` is missing"));
                    }
                }
                FlowStep::Call {
                    name,
                    description,
                    errors: es,
                    var,
                    outputs,
                } => {
                    if !SNAKE.is_match(name) || !calls.insert(name.clone()) {
                        self.err(
                            f,
                            &format!("{sp}.name"),
                            format!("`{name}`: snake_case and not repeated"),
                        );
                    }
                    self.text(f, &format!("{sp}.description"), description);
                    for e in es {
                        error(self, e);
                    }
                    for (j, a) in outputs.iter().enumerate() {
                        self.attribute(f, &format!("{sp}.outputs[{j}]"), a);
                    }
                    match var {
                        Some(v) => declare(self, &mut vars, v, None),
                        None if !outputs.is_empty() => self.err(
                            f,
                            &format!("{sp}.as"),
                            "with `outputs`, `as` is required: the variable that holds them",
                        ),
                        None => {}
                    }
                }
                FlowStep::Return { values } => {
                    if i != last {
                        self.err(f, &sp, "`return` is the last step");
                    }
                    for (field, x) in values {
                        if !o.output.iter().any(|a| a.id == *field) {
                            self.err(
                                f,
                                &format!("{sp}.values"),
                                format!("`{field}` is not in `output`"),
                            );
                        }
                        expr(self, &format!("values.{field}"), x);
                    }
                }
            }
        }
        if !matches!(o.flow.last(), Some(FlowStep::Return { .. })) {
            self.err(f, &format!("{p}.flow"), "the flow ends with `return`");
        }
    }

    // ---------------------------------------------------------------
    // Escenarios

    // Configuración

    /// Un nombre por origen y fichero; los de fichero dicen cuál.
    fn config(&mut self, c: &'a ConfigFile) {
        let mut seen = BTreeSet::new();
        for (i, v) in c.config.iter().enumerate() {
            let p = format!("config[{i}]");
            if v.id.trim().is_empty() {
                self.err(
                    CONFIG,
                    &p,
                    "empty id: what has no name goes in `unresolved`",
                );
            }
            if v.source == ConfigSource::File && v.file.as_deref().unwrap_or("").is_empty() {
                self.err(CONFIG, &p, "`source: file` needs `file`");
            }
            if v.secret && v.default.is_some() {
                self.err(CONFIG, &p, "a secret has no default value");
            }
            if !seen.insert((v.source, v.file.clone(), v.id.clone())) {
                self.err(CONFIG, &p, format!("`{}` is duplicated", v.id));
            }
        }
    }

    /// `endpoints.json`: cada elección nombra una vez un endpoint que existe.
    /// Uno que ya no existe (se quitó de las reglas) es un aviso: la
    /// selección no se pierde por editar las operaciones.
    fn endpoints(&mut self, e: &'a Endpoints) {
        let f = ENDPOINTS;
        self.unique(
            f,
            e.endpoints
                .iter()
                .enumerate()
                .map(|(i, x)| (format!("endpoints[{i}]"), x.operation.as_str())),
        );
        let ops: BTreeMap<&str, bool> = self
            .set
            .operations
            .iter()
            .flat_map(|o| &o.operations)
            .map(|o| (o.id.as_str(), is_endpoint(o)))
            .collect();
        for (i, x) in e.endpoints.iter().enumerate() {
            let p = format!("endpoints[{i}].operation");
            match ops.get(x.operation.as_str()) {
                None => self.warn(
                    f,
                    &p,
                    format!(
                        "operation `{}` does not exist in operations.json",
                        x.operation
                    ),
                ),
                Some(false) => self.warn(
                    f,
                    &p,
                    format!(
                        "`{}` is not an endpoint (it is internal or an event): it is always generated",
                        x.operation
                    ),
                ),
                Some(true) => {}
            }
        }
    }

    fn scenarios(&mut self, s: &'a Scenarios) {
        let f = SCENARIOS;
        self.unique(
            f,
            s.scenarios
                .iter()
                .enumerate()
                .map(|(i, x)| (format!("scenarios[{i}]"), x.id.as_str())),
        );
        let ops: BTreeSet<&str> = self
            .set
            .operations
            .iter()
            .flat_map(|o| &o.operations)
            .map(|o| o.id.as_str())
            .collect();
        for (i, sc) in s.scenarios.iter().enumerate() {
            let p = format!("scenarios[{i}]");
            self.id_format(f, &format!("{p}.id"), &sc.id, &SNAKE, "snake_case");
            if sc.steps.is_empty() {
                self.err(
                    f,
                    &format!("{p}.steps"),
                    "a scenario has at least one step",
                );
            }
            // `uniq` siempre está; lo demás, si lo capturó un paso anterior.
            let mut known: BTreeSet<String> = BTreeSet::from(["uniq".to_owned()]);
            for (j, st) in sc.steps.iter().enumerate() {
                let sp = format!("{p}.steps[{j}]");
                let mut texts: Vec<String> = st.headers.values().cloned().collect();
                if let Some(b) = &st.body {
                    texts.push(b.to_string());
                }
                match (&st.call, &st.sql) {
                    (Some(_), Some(_)) | (None, None) => {
                        self.err(f, &sp, "each step is either `call` or `sql`");
                    }
                    (Some(call), None) => {
                        texts.push(call.clone());
                        if PASCAL.is_match(call) {
                            if !ops.contains(call.as_str()) {
                                self.err(
                                    f,
                                    &format!("{sp}.call"),
                                    format!("operation `{call}` is not in operations.json"),
                                );
                            }
                        } else if !SCENARIO_CALL.is_match(call) {
                            self.err(
                                f,
                                &format!("{sp}.call"),
                                format!(
                                    "`{call}`: expected `METHOD /route` or an operation id"
                                ),
                            );
                        }
                    }
                    (None, Some(sql)) => {
                        texts.extend(sql.args.iter().cloned());
                        if sql.module.trim().is_empty() {
                            self.err(f, &format!("{sp}.sql.module"), "module is missing");
                        }
                        if sql.query.trim().is_empty() {
                            self.err(f, &format!("{sp}.sql.query"), "statement is missing");
                        }
                        if st.expect.is_some() || st.body.is_some() || !st.headers.is_empty() {
                            self.err(
                                f,
                                &sp,
                                "a `sql` step has no `expect`, `body` or `headers`",
                            );
                        }
                    }
                }
                for t in &texts {
                    for c in PLACEHOLDER.captures_iter(t) {
                        if !known.contains(&c[1]) {
                            self.err(
                                f,
                                &sp,
                                format!("`{{{{{}}}}}` is not captured by any previous step", &c[1]),
                            );
                        }
                    }
                }
                for (name, path) in &st.capture {
                    if !SNAKE.is_match(name) {
                        self.err(
                            f,
                            &format!("{sp}.capture.{name}"),
                            "a capture name is in snake_case",
                        );
                    }
                    if !path.starts_with('$') {
                        self.err(
                            f,
                            &format!("{sp}.capture.{name}"),
                            format!("`{path}`: the path starts with `$` (`$.session.access_token`)"),
                        );
                    }
                    known.insert(name.clone());
                }
            }
        }
    }

    // ---------------------------------------------------------------
    // Pantallas

    fn screens(&mut self, screens: &'a Screens) {
        let f = SCREENS;
        self.unique(
            f,
            screens
                .screens
                .iter()
                .enumerate()
                .map(|(i, s)| (format!("screens[{i}]"), s.id.as_str())),
        );
        let ids: BTreeSet<&str> = screens.screens.iter().map(|s| s.id.as_str()).collect();
        for (i, s) in screens.screens.iter().enumerate() {
            let p = format!("screens[{i}]");
            self.id_format(f, &format!("{p}.id"), &s.id, &SNAKE, "snake_case");
            self.text(f, &format!("{p}.name"), &s.name);
            if let Some(d) = &s.description {
                self.text(f, &format!("{p}.description"), d);
            }
            self.provenance(f, &p, &s.trace, s.confidence, s.status);
            let ids_in_screen = s
                .fields
                .iter()
                .enumerate()
                .map(|(j, x)| (format!("{p}.fields[{j}]"), x.id.as_str()))
                .chain(
                    s.actions
                        .iter()
                        .enumerate()
                        .map(|(j, x)| (format!("{p}.actions[{j}]"), x.id.as_str())),
                )
                .collect::<Vec<_>>();
            self.unique(f, ids_in_screen);
            for (j, field) in s.fields.iter().enumerate() {
                let fp = format!("{p}.fields[{j}]");
                self.id_format(f, &format!("{fp}.id"), &field.id, &SNAKE, "snake_case");
                self.text(f, &format!("{fp}.label"), &field.label);
                if let Some(t) = &field.term
                    && let Err(m) = self.resolve_str(t)
                {
                    self.err(f, &format!("{fp}.term"), m);
                }
                for r in &field.rules {
                    if self.set.rule(r).is_none() {
                        self.err(
                            f,
                            &format!("{fp}.rules"),
                            format!("rule `{r}` does not exist"),
                        );
                    }
                }
            }
            for (j, a) in s.actions.iter().enumerate() {
                let ap = format!("{p}.actions[{j}]");
                self.id_format(f, &format!("{ap}.id"), &a.id, &SNAKE, "snake_case");
                self.text(f, &format!("{ap}.label"), &a.label);
                if let Some(op) = &a.operation
                    && !QUALIFIED_OP.is_match(op)
                    && self.set.operation(op).is_none()
                {
                    self.err(
                        f,
                        &format!("{ap}.operation"),
                        format!("operation `{op}` does not exist; if it belongs to another module, write `<module>/{op}`"),
                    );
                }
                if let Some(to) = &a.navigates_to
                    && !ids.contains(to.as_str())
                {
                    self.err(
                        f,
                        &format!("{ap}.navigates_to"),
                        format!("screen `{to}` does not exist"),
                    );
                }
            }
        }
    }

    // ---------------------------------------------------------------
    // Referencias entre ficheros

    fn cross_references(&mut self) {
        let ops: BTreeMap<&str, &Operation> = self
            .set
            .operations
            .iter()
            .flat_map(|o| &o.operations)
            .map(|o| (o.id.as_str(), o))
            .collect();
        let has_ops = self.set.operations.is_some();

        // `applies_to` de reglas y decisiones contra las operaciones.
        let mut applied: Vec<(&str, String, &str, &[String], bool)> = Vec::new();
        for (i, r) in self.set.rules.iter().flat_map(|r| &r.rules).enumerate() {
            applied.push((RULES, format!("rules[{i}]"), &r.id, &r.applies_to, true));
        }
        for (i, d) in self
            .set
            .decisions
            .iter()
            .flat_map(|d| &d.decisions)
            .enumerate()
        {
            applied.push((
                DECISIONS,
                format!("decisions[{i}]"),
                &d.id,
                &d.applies_to,
                false,
            ));
        }
        for (file, path, id, applies_to, is_rule) in applied {
            for op in applies_to {
                match ops.get(op.as_str()) {
                    None if has_ops => self.err(
                        file,
                        &format!("{path}.applies_to"),
                        format!("operation `{op}` does not exist"),
                    ),
                    None => self.err(
                        file,
                        &format!("{path}.applies_to"),
                        format!("applies to `{op}`, but there is no operations.json"),
                    ),
                    Some(o) => {
                        let listed = if is_rule { &o.rules } else { &o.decisions };
                        if !listed.iter().any(|x| x == id) {
                            self.warn(
                                file,
                                &format!("{path}.applies_to"),
                                format!(
                                    "applies to `{op}`, but `{op}` does not list it in `{}`",
                                    if is_rule { "rules" } else { "decisions" }
                                ),
                            );
                        }
                    }
                }
            }
            if has_ops && applies_to.is_empty() && self.set.screens.is_none() {
                self.warn(
                    file,
                    &path,
                    format!("`{id}` is not applied in any operation"),
                );
            }
        }

        // Y al revés: lo que lista una operación debería saber que se aplica en ella.
        let mut missing = Vec::new();
        for (i, o) in self
            .set
            .operations
            .iter()
            .flat_map(|o| &o.operations)
            .enumerate()
        {
            for r in &o.rules {
                if let Some(rule) = self.set.rule(r)
                    && !rule.applies_to.contains(&o.id)
                {
                    missing.push((
                        format!("operations[{i}].rules"),
                        format!("`{r}` does not list `{}` in `applies_to`", o.id),
                    ));
                }
            }
            for d in &o.decisions {
                if let Some(dec) = self.set.decision(d)
                    && !dec.applies_to.contains(&o.id)
                {
                    missing.push((
                        format!("operations[{i}].decisions"),
                        format!("`{d}` does not list `{}` in `applies_to`", o.id),
                    ));
                }
            }
        }
        for (path, msg) in missing {
            self.warn(OPERATIONS, &path, msg);
        }
    }
}
