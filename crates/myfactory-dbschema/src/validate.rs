//! Comprobar que un [`Schema`] editado a mano es coherente antes de
//! guardarlo: nombres repetidos o vacíos, claves e índices con columnas que
//! no existen, FKs que apuntan a donde no hay nada...

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{Schema, Table};

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// No se puede guardar.
    Error,
    /// Se puede guardar, pero conviene revisarlo.
    Warning,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Issue {
    pub level: Level,
    /// Dónde: `public.orders`, `public.orders.customer_id`...
    pub at: String,
    pub message: String,
}

impl Issue {
    fn error(at: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            level: Level::Error,
            at: at.into(),
            message: message.into(),
        }
    }

    fn warning(at: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            level: Level::Warning,
            at: at.into(),
            message: message.into(),
        }
    }
}

/// Si hay algún error (no solo avisos).
pub fn has_errors(issues: &[Issue]) -> bool {
    issues.iter().any(|i| i.level == Level::Error)
}

/// Lo que está mal en `schema`.
pub fn validate(schema: &Schema) -> Vec<Issue> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for t in &schema.tables {
        let id = t.id();
        if t.name.trim().is_empty() || t.schema.trim().is_empty() {
            out.push(Issue::error(&id, "la tabla no tiene nombre"));
        }
        if !seen.insert(id.clone()) {
            out.push(Issue::error(&id, "hay dos tablas con este nombre"));
        }
        table(schema, t, &mut out);
    }
    let mut enums = BTreeSet::new();
    for e in &schema.enums {
        let id = format!("{}.{}", e.schema, e.name);
        if e.name.trim().is_empty() {
            out.push(Issue::error(&id, "el enum no tiene nombre"));
        }
        if !enums.insert(id.clone()) {
            out.push(Issue::error(&id, "hay dos enums con este nombre"));
        }
        if e.values.is_empty() {
            out.push(Issue::error(&id, "el enum no tiene valores"));
        }
        let mut values = BTreeSet::new();
        for v in &e.values {
            if !values.insert(v) {
                out.push(Issue::error(&id, format!("el valor '{v}' está repetido")));
            }
        }
    }
    for v in &schema.views {
        for r in &v.reads {
            if schema.table(r).is_none() && !schema.views.iter().any(|w| &w.id() == r) {
                out.push(Issue::warning(
                    v.id(),
                    format!("la vista lee {r}, que ya no está; habrá que cambiarla a mano"),
                ));
            }
        }
    }
    out
}

fn table(schema: &Schema, t: &Table, out: &mut Vec<Issue>) {
    let id = t.id();
    if t.columns.is_empty() {
        out.push(Issue::error(&id, "la tabla no tiene columnas"));
    }
    let mut names = BTreeSet::new();
    for c in &t.columns {
        let at = format!("{id}.{}", c.name);
        if c.name.trim().is_empty() {
            out.push(Issue::error(&id, "hay una columna sin nombre"));
        } else if !names.insert(c.name.as_str()) {
            out.push(Issue::error(&at, "hay dos columnas con este nombre"));
        }
        if c.data_type.trim().is_empty() {
            out.push(Issue::error(&at, "la columna no tiene tipo"));
        }
    }
    let missing = |cols: &[String], what: &str, out: &mut Vec<Issue>| {
        for c in cols {
            if !names.contains(c.as_str()) {
                out.push(Issue::error(
                    &id,
                    format!("{what}: la columna {c} no existe"),
                ));
            }
        }
    };
    missing(&t.primary_key, "clave primaria", out);
    for c in &t.primary_key {
        if t.column(c).is_some_and(|c| c.nullable) {
            out.push(Issue::warning(
                format!("{id}.{c}"),
                "está en la clave primaria: será NOT NULL",
            ));
        }
    }
    for u in &t.uniques {
        if u.is_empty() {
            out.push(Issue::error(&id, "hay un UNIQUE sin columnas"));
        }
        missing(u, "UNIQUE", out);
    }
    let mut index_names = BTreeSet::new();
    for i in &t.indexes {
        let label = i.name.clone().unwrap_or_else(|| "índice".into());
        if i.columns.is_empty() {
            out.push(Issue::error(&id, format!("{label}: no tiene columnas")));
        }
        // Las expresiones (`lower(email)`) no se comprueban.
        let plain: Vec<String> = i
            .columns
            .iter()
            .filter(|c| !c.contains('('))
            .map(|c| index_column(c).to_owned())
            .collect();
        missing(&plain, &label, out);
        if let Some(n) = &i.name
            && !index_names.insert(n)
        {
            out.push(Issue::error(&id, format!("hay dos índices llamados {n}")));
        }
    }
    for c in &t.checks {
        if c.trim().is_empty() {
            out.push(Issue::error(&id, "hay un CHECK vacío"));
        }
    }
    for fk in &t.foreign_keys {
        let label = format!("FK ({})", fk.columns.join(", "));
        if fk.columns.is_empty() {
            out.push(Issue::error(&id, "hay una FK sin columnas"));
        }
        missing(&fk.columns, &label, out);
        let Some(target) = schema.table(&fk.ref_table) else {
            out.push(Issue::error(
                &id,
                format!("{label}: la tabla {} no existe", fk.ref_table),
            ));
            continue;
        };
        let refs = if fk.ref_columns.is_empty() {
            &target.primary_key
        } else {
            &fk.ref_columns
        };
        if refs.is_empty() {
            out.push(Issue::error(
                &id,
                format!(
                    "{label}: {} no tiene clave primaria; di a qué columnas apunta",
                    fk.ref_table
                ),
            ));
            continue;
        }
        if refs.len() != fk.columns.len() {
            out.push(Issue::error(
                &id,
                format!(
                    "{label}: tiene {} columnas y apunta a {}",
                    fk.columns.len(),
                    refs.len()
                ),
            ));
        }
        for r in refs {
            if target.column(r).is_none() {
                out.push(Issue::error(
                    &id,
                    format!("{label}: {}.{r} no existe", fk.ref_table),
                ));
            }
        }
    }
}

/// `starts_at DESC` → `starts_at`.
pub(crate) fn index_column(c: &str) -> &str {
    let t = c.trim();
    for suffix in [" DESC", " ASC", " desc", " asc"] {
        if let Some(s) = t.strip_suffix(suffix) {
            return s.trim().trim_matches('"');
        }
    }
    t.trim_matches('"')
}
