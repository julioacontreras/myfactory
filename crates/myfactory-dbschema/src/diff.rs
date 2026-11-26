//! Comparar dos schemas y el SQL para pasar del primero al segundo.
//!
//! - [`diff()`]: qué tablas, columnas, claves, índices, enums y vistas
//!   aparecen, desaparecen o cambian. Las FKs, los índices y los UNIQUE se
//!   comparan por su contenido, no por el nombre (dos bases de datos pueden
//!   llamarlos distinto).
//! - [`migration_sql()`]: el SQL de PostgreSQL de `from` a `to`. Lo que
//!   destruye datos (quitar tablas o columnas) va comentado: lo descomenta
//!   una persona después de revisarlo. No se ejecuta nunca desde aquí.

use std::collections::BTreeSet;
use std::fmt::Write;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ddl::{cols, column_def, create_enum, create_index, fk_def, ident, qual, qual_id};
use crate::model::{Column, DEFAULT_SCHEMA, EnumType, ForeignKey, Index, Schema, Table};
use crate::split::dependency_order;

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
pub struct SchemaDiff {
    /// Tablas que solo están en `to` (`public.orders`).
    pub tables_added: Vec<String>,
    /// Tablas que solo están en `from`.
    pub tables_removed: Vec<String>,
    pub tables_changed: Vec<TableDiff>,
    pub enums_added: Vec<String>,
    pub enums_removed: Vec<String>,
    pub enums_changed: Vec<EnumDiff>,
    pub views_added: Vec<String>,
    pub views_removed: Vec<String>,
}

impl SchemaDiff {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
pub struct TableDiff {
    pub table: String,
    pub columns_added: Vec<Column>,
    pub columns_removed: Vec<Column>,
    pub columns_changed: Vec<ColumnChange>,
    /// La clave primaria de antes y la de ahora, si cambia.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_key: Option<KeyChange>,
    pub foreign_keys_added: Vec<ForeignKey>,
    pub foreign_keys_removed: Vec<ForeignKey>,
    pub uniques_added: Vec<Vec<String>>,
    pub uniques_removed: Vec<Vec<String>>,
    pub indexes_added: Vec<Index>,
    pub indexes_removed: Vec<Index>,
    pub checks_added: Vec<String>,
    pub checks_removed: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
pub struct ColumnChange {
    pub name: String,
    pub from: Column,
    pub to: Column,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
pub struct KeyChange {
    pub from: Vec<String>,
    pub to: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
pub struct EnumDiff {
    #[serde(rename = "enum")]
    pub enum_: String,
    pub values_added: Vec<String>,
    pub values_removed: Vec<String>,
}

/// Tipo comparable: minúsculas, espacios juntos y los alias de PostgreSQL
/// (`int4` = `integer`, `varchar(20)` = `character varying(20)`...).
fn norm_type(t: &str) -> String {
    let t = t.trim().to_lowercase();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    // timestamp(3) = timestamp(3) without time zone; timestamptz(3) =
    // timestamp(3) with time zone. Igual con time.
    static TIME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"^(timestamp|time)(tz)? ?(\(\d+\))? ?(with time zone|without time zone)?(\[\])?$",
        )
        .expect("regex")
    });
    if let Some(c) = TIME.captures(&t) {
        let with = c.get(2).is_some() || c.get(4).is_some_and(|z| z.as_str() == "with time zone");
        return format!(
            "{}{} {} time zone{}",
            &c[1],
            c.get(3).map_or("", |m| m.as_str()),
            if with { "with" } else { "without" },
            c.get(5).map_or("", |m| m.as_str()),
        );
    }
    let (base, rest) = match t.find('(') {
        Some(i) => (t[..i].trim_end().to_owned(), t[i..].to_owned()),
        None => match t.strip_suffix("[]") {
            Some(b) => (b.to_owned(), "[]".to_owned()),
            None => (t.clone(), String::new()),
        },
    };
    let base = match base.as_str() {
        "int" | "int4" => "integer",
        "int8" => "bigint",
        "int2" => "smallint",
        "float8" => "double precision",
        "float4" => "real",
        "bool" => "boolean",
        "varchar" => "character varying",
        "char" | "bpchar" => "character",
        "decimal" => "numeric",
        other => other,
    }
    .to_owned();
    // `public.estado` y `estado` son el mismo tipo.
    let base = base
        .strip_prefix(&format!("{DEFAULT_SCHEMA}."))
        .map(str::to_owned)
        .unwrap_or(base);
    format!("{base}{rest}").replace('"', "")
}

/// DEFAULT comparable: sin los `::tipo` que añade pg_dump, con las
/// palabras clave en minúsculas (lo que va entre comillas simples, tal
/// cual) y `nextval(...)` como `nextval`.
fn norm_default(d: &Option<String>) -> Option<String> {
    static CAST: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"::[a-zA-Z_."\s]+(\(\d+(,\s*\d+)?\))?(\[\])?"#).expect("regex")
    });
    let d = d.as_ref()?;
    let d = d.split_whitespace().collect::<Vec<_>>().join(" ");
    if d.to_lowercase().starts_with("nextval(") {
        return Some("nextval".into());
    }
    // Fuera de las comillas simples: sin casts y en minúsculas.
    let mut out = String::new();
    for (i, part) in d.split('\'').enumerate() {
        if i > 0 {
            out.push('\'');
        }
        if i % 2 == 0 {
            out.push_str(&CAST.replace_all(part, "").to_lowercase().replace(' ', ""));
        } else {
            out.push_str(part);
        }
    }
    // `('x')` = `'x'`.
    while out.starts_with('(') && out.ends_with(')') && out.len() > 2 {
        out = out[1..out.len() - 1].to_owned();
    }
    Some(out)
}

/// La columna con los `serial` como lo que son: entero con `nextval`.
fn norm_column(c: &Column) -> (String, bool, Option<String>) {
    let t = c.data_type.trim().to_lowercase();
    let serial = match t.as_str() {
        "serial" | "serial4" => Some("integer"),
        "bigserial" | "serial8" => Some("bigint"),
        "smallserial" | "serial2" => Some("smallint"),
        _ => None,
    };
    match serial {
        Some(base) => (base.to_owned(), c.nullable, Some("nextval".into())),
        None => (
            norm_type(&c.data_type),
            c.nullable,
            norm_default(&c.default),
        ),
    }
}

fn same_column(a: &Column, b: &Column) -> bool {
    norm_column(a) == norm_column(b)
}

/// La FK sin el nombre, para compararla.
fn fk_key(fk: &ForeignKey) -> (Vec<String>, String, Vec<String>, String) {
    (
        fk.columns.clone(),
        fk.ref_table.clone(),
        fk.ref_columns.clone(),
        fk.on_delete
            .clone()
            .unwrap_or_default()
            .to_uppercase()
            .replace("NO ACTION", ""),
    )
}

fn index_key(i: &Index) -> (Vec<String>, bool) {
    (
        i.columns.iter().map(|c| c.replace(' ', "")).collect(),
        i.unique,
    )
}

/// Lo que está en `b` y no en `a` (por `key`).
fn added<T: Clone, K: PartialEq>(a: &[T], b: &[T], key: impl Fn(&T) -> K) -> Vec<T> {
    b.iter()
        .filter(|x| !a.iter().any(|y| key(y) == key(x)))
        .cloned()
        .collect()
}

/// Los UNIQUE que no son ya un índice único (pg_dump puede dar los dos).
fn uniques(t: &Table) -> Vec<Vec<String>> {
    t.uniques
        .iter()
        .filter(|u| {
            !t.indexes
                .iter()
                .any(|i| i.unique && i.plain_columns() == **u)
        })
        .cloned()
        .collect()
}

fn table_diff(from: &Table, to: &Table) -> TableDiff {
    let (uf, ut) = (uniques(from), uniques(to));
    let mut d = TableDiff {
        table: to.id(),
        columns_added: added(&from.columns, &to.columns, |c| c.name.clone()),
        columns_removed: added(&to.columns, &from.columns, |c| c.name.clone()),
        foreign_keys_added: added(&from.foreign_keys, &to.foreign_keys, fk_key),
        foreign_keys_removed: added(&to.foreign_keys, &from.foreign_keys, fk_key),
        uniques_added: added(&uf, &ut, Clone::clone),
        uniques_removed: added(&ut, &uf, Clone::clone),
        indexes_added: added(&from.indexes, &to.indexes, index_key),
        indexes_removed: added(&to.indexes, &from.indexes, index_key),
        checks_added: added(&from.checks, &to.checks, |c| c.replace(' ', "")),
        checks_removed: added(&to.checks, &from.checks, |c| c.replace(' ', "")),
        ..Default::default()
    };
    for b in &to.columns {
        if let Some(a) = from.column(&b.name)
            && !same_column(a, b)
        {
            d.columns_changed.push(ColumnChange {
                name: b.name.clone(),
                from: a.clone(),
                to: b.clone(),
            });
        }
    }
    if from.primary_key != to.primary_key {
        d.primary_key = Some(KeyChange {
            from: from.primary_key.clone(),
            to: to.primary_key.clone(),
        });
    }
    d
}

fn enum_id(e: &EnumType) -> String {
    format!("{}.{}", e.schema, e.name)
}

/// Qué cambia de `from` a `to`.
pub fn diff(from: &Schema, to: &Schema) -> SchemaDiff {
    let ids = |s: &Schema| s.tables.iter().map(Table::id).collect::<BTreeSet<_>>();
    let (a, b) = (ids(from), ids(to));
    let mut d = SchemaDiff {
        tables_added: b.difference(&a).cloned().collect(),
        tables_removed: a.difference(&b).cloned().collect(),
        ..Default::default()
    };
    for id in a.intersection(&b) {
        let (Some(x), Some(y)) = (from.table(id), to.table(id)) else {
            continue;
        };
        let t = table_diff(x, y);
        if t != (TableDiff {
            table: t.table.clone(),
            ..Default::default()
        }) {
            d.tables_changed.push(t);
        }
    }
    for e in &to.enums {
        match from.enums.iter().find(|x| enum_id(x) == enum_id(e)) {
            None => d.enums_added.push(enum_id(e)),
            Some(x) => {
                let values_added = added(&x.values, &e.values, Clone::clone);
                let values_removed = added(&e.values, &x.values, Clone::clone);
                if !values_added.is_empty() || !values_removed.is_empty() {
                    d.enums_changed.push(EnumDiff {
                        enum_: enum_id(e),
                        values_added,
                        values_removed,
                    });
                }
            }
        }
    }
    d.enums_removed = from
        .enums
        .iter()
        .filter(|x| !to.enums.iter().any(|e| enum_id(e) == enum_id(x)))
        .map(enum_id)
        .collect();
    let views = |s: &Schema| {
        s.views
            .iter()
            .map(|v| format!("{}.{}", v.schema, v.name))
            .collect::<BTreeSet<_>>()
    };
    let (va, vb) = (views(from), views(to));
    d.views_added = vb.difference(&va).cloned().collect();
    d.views_removed = va.difference(&vb).cloned().collect();
    d
}

/// Línea comentada de algo que destruye datos.
fn destructive(out: &mut String, sql: &str) {
    let _ = writeln!(out, "-- {sql}");
}

/// El SQL de PostgreSQL para pasar de `from` a `to` (con su `diff`).
pub fn migration_sql(from_name: &str, to_name: &str, to: &Schema, d: &SchemaDiff) -> String {
    let mut out = format!(
        "-- Migración de {from_name} a {to_name}, generada por myfactory.\n\
         -- Revísala antes de aplicarla. Lo que borra datos va comentado.\n\n"
    );
    if d.is_empty() {
        out.push_str("-- Sin cambios: los dos schemas son iguales.\n");
        return out;
    }
    out.push_str("BEGIN;\n\n");

    // Esquemas y enums nuevos, antes que las tablas que los usan.
    let new_schemas: BTreeSet<&str> = d
        .tables_added
        .iter()
        .filter_map(|id| id.split_once('.').map(|(s, _)| s))
        .filter(|s| *s != DEFAULT_SCHEMA)
        .collect();
    for s in &new_schemas {
        let _ = writeln!(out, "CREATE SCHEMA IF NOT EXISTS {};", ident(s));
    }
    for id in &d.enums_added {
        if let Some(e) = to.enums.iter().find(|e| enum_id(e) == *id) {
            let _ = writeln!(out, "{}", create_enum(e));
        }
    }
    for e in &d.enums_changed {
        let q = qual_id(&e.enum_);
        for v in &e.values_added {
            let _ = writeln!(
                out,
                "ALTER TYPE {q} ADD VALUE IF NOT EXISTS '{}';",
                v.replace('\'', "''")
            );
        }
        for v in &e.values_removed {
            let _ = writeln!(
                out,
                "-- {q}: PostgreSQL no puede quitar el valor '{v}' de un enum; hay que recrear el tipo."
            );
        }
    }
    if !new_schemas.is_empty() || !d.enums_added.is_empty() || !d.enums_changed.is_empty() {
        out.push('\n');
    }

    // Tablas nuevas, en orden de dependencias y con sus FKs.
    let new: Vec<&Table> = to
        .tables
        .iter()
        .filter(|t| d.tables_added.contains(&t.id()))
        .collect();
    for id in dependency_order(to, new.iter().copied()) {
        let Some(t) = to.table(&id) else { continue };
        let mut lines: Vec<String> = t
            .columns
            .iter()
            .map(|c| format!("    {}", column_def(c)))
            .collect();
        if !t.primary_key.is_empty() {
            lines.push(format!("    PRIMARY KEY ({})", cols(&t.primary_key)));
        }
        for u in &t.uniques {
            if *u != t.primary_key
                && !t
                    .indexes
                    .iter()
                    .any(|i| i.unique && i.plain_columns() == *u)
            {
                lines.push(format!("    UNIQUE ({})", cols(u)));
            }
        }
        for c in &t.checks {
            lines.push(format!("    CHECK ({c})"));
        }
        for fk in &t.foreign_keys {
            lines.push(format!("    {}", fk_def(fk)));
        }
        let _ = writeln!(
            out,
            "CREATE TABLE {} (\n{}\n);",
            qual(&t.schema, &t.name),
            lines.join(",\n")
        );
        for i in &t.indexes {
            let _ = writeln!(out, "{}", create_index(t, i));
        }
        out.push('\n');
    }

    // Cambios en tablas que ya estaban.
    for t in &d.tables_changed {
        let Some(table) = to.table(&t.table) else {
            continue;
        };
        let q = qual(&table.schema, &table.name);
        let _ = writeln!(out, "-- {}", t.table);
        for fk in &t.foreign_keys_removed {
            match &fk.name {
                Some(n) => {
                    let _ = writeln!(out, "ALTER TABLE {q} DROP CONSTRAINT {};", ident(n));
                }
                None => {
                    let _ = writeln!(
                        out,
                        "-- ALTER TABLE {q} DROP CONSTRAINT <nombre>; -- {}",
                        fk_def(fk)
                    );
                }
            }
        }
        for i in &t.indexes_removed {
            match &i.name {
                Some(n) => {
                    let _ = writeln!(out, "DROP INDEX {};", qual(&table.schema, n));
                }
                None => {
                    let _ = writeln!(out, "-- DROP INDEX <nombre>; -- ({})", i.columns.join(", "));
                }
            }
        }
        for u in &t.uniques_removed {
            let _ = writeln!(
                out,
                "-- ALTER TABLE {q} DROP CONSTRAINT <nombre>; -- UNIQUE ({})",
                cols(u)
            );
        }
        for c in &t.checks_removed {
            let _ = writeln!(
                out,
                "-- ALTER TABLE {q} DROP CONSTRAINT <nombre>; -- CHECK ({c})"
            );
        }
        if let Some(pk) = &t.primary_key
            && !pk.from.is_empty()
        {
            let _ = writeln!(
                out,
                "ALTER TABLE {q} DROP CONSTRAINT {};",
                ident(&format!("{}_pkey", table.name))
            );
        }
        for c in &t.columns_added {
            if !c.nullable && c.default.is_none() {
                let _ = writeln!(
                    out,
                    "-- {}: NOT NULL sin DEFAULT falla si la tabla tiene filas.",
                    c.name
                );
            }
            let _ = writeln!(out, "ALTER TABLE {q} ADD COLUMN {};", column_def(c));
        }
        for c in &t.columns_changed {
            let col = ident(&c.name);
            if norm_type(&c.from.data_type) != norm_type(&c.to.data_type) {
                let _ = writeln!(
                    out,
                    "ALTER TABLE {q} ALTER COLUMN {col} TYPE {} USING {col}::{};",
                    c.to.data_type, c.to.data_type
                );
            }
            if norm_default(&c.from.default) != norm_default(&c.to.default) {
                match &c.to.default {
                    Some(d) if d.starts_with("GENERATED ") => {
                        let _ = writeln!(
                            out,
                            "-- {}: pasa a {d}; revisa cómo convertir la columna.",
                            c.name
                        );
                    }
                    Some(d) => {
                        let _ =
                            writeln!(out, "ALTER TABLE {q} ALTER COLUMN {col} SET DEFAULT {d};");
                    }
                    None => {
                        let _ = writeln!(out, "ALTER TABLE {q} ALTER COLUMN {col} DROP DEFAULT;");
                    }
                }
            }
            if c.from.nullable != c.to.nullable {
                let _ = writeln!(
                    out,
                    "ALTER TABLE {q} ALTER COLUMN {col} {} NOT NULL;",
                    if c.to.nullable { "DROP" } else { "SET" }
                );
            }
        }
        if let Some(pk) = &t.primary_key
            && !pk.to.is_empty()
        {
            let _ = writeln!(out, "ALTER TABLE {q} ADD PRIMARY KEY ({});", cols(&pk.to));
        }
        for u in &t.uniques_added {
            let _ = writeln!(out, "ALTER TABLE {q} ADD UNIQUE ({});", cols(u));
        }
        for c in &t.checks_added {
            let _ = writeln!(out, "ALTER TABLE {q} ADD CHECK ({c});");
        }
        for fk in &t.foreign_keys_added {
            let name = fk
                .name
                .as_deref()
                .map(|n| format!("CONSTRAINT {} ", ident(n)))
                .unwrap_or_default();
            let _ = writeln!(out, "ALTER TABLE {q} ADD {name}{};", fk_def(fk));
        }
        for i in &t.indexes_added {
            let _ = writeln!(out, "{}", create_index(table, i));
        }
        for c in &t.columns_removed {
            destructive(
                &mut out,
                &format!("ALTER TABLE {q} DROP COLUMN {};", ident(&c.name)),
            );
        }
        out.push('\n');
    }

    // Lo que solo estaba en `from`: comentado.
    if !d.tables_removed.is_empty() || !d.enums_removed.is_empty() {
        out.push_str("-- Solo están en el origen (borran datos o tipos; descomenta si procede):\n");
        for id in &d.tables_removed {
            destructive(&mut out, &format!("DROP TABLE {};", qual_id(id)));
        }
        for id in &d.enums_removed {
            destructive(&mut out, &format!("DROP TYPE {};", qual_id(id)));
        }
        out.push('\n');
    }
    if !d.views_added.is_empty() || !d.views_removed.is_empty() {
        out.push_str("-- Vistas: el schema no guarda su definición; créalas o quítalas a mano.\n");
        for v in &d.views_added {
            let _ = writeln!(out, "--   nueva: {v}");
        }
        for v in &d.views_removed {
            let _ = writeln!(out, "--   ya no está: {v}");
        }
        out.push('\n');
    }
    out.push_str("COMMIT;\n");
    out
}

#[cfg(test)]
mod tests {
    use super::{norm_default, norm_type, same_column};
    use crate::model::Column;

    fn col(t: &str, d: Option<&str>) -> Column {
        Column {
            name: "c".into(),
            data_type: t.into(),
            nullable: false,
            default: d.map(Into::into),
            comment: None,
        }
    }

    #[test]
    fn defaults() {
        for (a, b) in [
            ("'main'", "'main'::TEXT"),
            ("'[]'", "'[]'::JSONB"),
            ("'OPEN'", "'OPEN'::public.\"CashSessionStatus\""),
            ("session_user", "SESSION_USER"),
            ("ARRAY[]::TEXT[]", "ARRAY[]::text[]"),
            ("CURRENT_TIMESTAMP", "current_timestamp"),
            ("0", "(0)"),
        ] {
            assert_eq!(
                norm_default(&Some(a.into())),
                norm_default(&Some(b.into())),
                "{a} / {b}"
            );
        }
        // Lo de dentro de las comillas cuenta.
        assert_ne!(
            norm_default(&Some("'Main'".into())),
            norm_default(&Some("'main'".into()))
        );
        assert!(same_column(
            &col("BIGSERIAL", None),
            &col("BIGINT", Some("nextval('public.t_id_seq'::REGCLASS)"))
        ));
        assert!(!same_column(&col("BIGSERIAL", None), &col("BIGINT", None)));
    }

    #[test]
    fn type_aliases() {
        for (a, b) in [
            ("TIMESTAMP(3)", "timestamp(3) without time zone"),
            ("timestamptz", "TIMESTAMP WITH TIME ZONE"),
            ("timestamptz(6)", "timestamp(6) with time zone"),
            ("time", "time without time zone"),
            ("timestamp[]", "timestamp without time zone[]"),
            ("int4", "INTEGER"),
            ("varchar(20)", "CHARACTER VARYING(20)"),
            ("bool", "boolean"),
            ("public.estado", "estado"),
        ] {
            assert_eq!(norm_type(a), norm_type(b), "{a} / {b}");
        }
        assert_ne!(norm_type("timestamp"), norm_type("timestamptz"));
        assert_ne!(norm_type("varchar(20)"), norm_type("varchar(30)"));
    }
}
