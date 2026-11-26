//! Lo que necesita el editor visual del schema (pestaña Edit).
//!
//! - [`Renames`]: los renombres que hizo la persona (tablas, columnas,
//!   enums). Sin ellos, [`diff()`](crate::diff()) vería un renombre como
//!   quitar una cosa y crear otra, y la migración perdería los datos.
//! - [`plan()`]: qué cambia del schema guardado al editado, el SQL de la
//!   migración (renombres primero) y lo que está mal en el editado.
//! - [`editor_ddl()`]: el `schema.sql` del schema editado. Vuelve a dar el
//!   mismo [`Schema`] con [`parse()`](crate::parse()) y conserva, del
//!   `schema.sql` de antes, lo que el modelo no representa (vistas,
//!   secuencias, funciones...).

use std::collections::BTreeSet;
use std::fmt::Write;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlparser::ast::{Statement, UserDefinedTypeRepresentation};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

use crate::ddl::{cols, column_def, create_enum, create_index, fk_def, ident, qual, qual_id};
use crate::diff::{SchemaDiff, diff, migration_sql};
use crate::model::{DEFAULT_SCHEMA, Schema, Table};
use crate::parse::{do_block_ddl, statements};
use crate::validate::{Issue, Level, validate};

/// Un objeto que cambia de nombre: `public.orders` → `public.pedidos`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rename {
    pub from: String,
    pub to: String,
}

/// Una columna que cambia de nombre. `table` es el id de la tabla ya con su
/// nombre nuevo, si también cambió.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ColumnRename {
    pub table: String,
    pub from: String,
    pub to: String,
}

/// Los renombres, del schema guardado al editado. Se aplican en orden:
/// tablas, columnas y enums.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct Renames {
    #[serde(default)]
    pub tables: Vec<Rename>,
    #[serde(default)]
    pub columns: Vec<ColumnRename>,
    #[serde(default)]
    pub enums: Vec<Rename>,
}

impl Renames {
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty() && self.columns.is_empty() && self.enums.is_empty()
    }
}

/// `public.orders` → (`public`, `orders`).
fn split_id(id: &str) -> (String, String) {
    match id.split_once('.') {
        Some((s, n)) => (s.to_owned(), n.to_owned()),
        None => (DEFAULT_SCHEMA.to_owned(), id.to_owned()),
    }
}

/// Si `data_type` es el enum `id` (`estado`, `public.estado`,
/// `"public"."estado"`, `estado[]`), el tipo con el nombre nuevo.
fn retype(data_type: &str, id: &str, new_id: &str) -> Option<String> {
    let t = data_type.trim();
    let (base, array) = match t.strip_suffix("[]") {
        Some(b) => (b.trim(), "[]"),
        None => (t, ""),
    };
    let plain = base.replace('"', "");
    let (s, n) = split_id(id);
    let same = plain == id || (s == DEFAULT_SCHEMA && plain == n);
    same.then(|| format!("{}{array}", qual_id(new_id)))
}

/// `from` con los renombres aplicados: lo que se compara con el editado.
pub fn apply_renames(from: &Schema, r: &Renames) -> Schema {
    let mut s = from.clone();
    for t in &r.tables {
        let (schema, name) = split_id(&t.to);
        for x in &mut s.tables {
            if x.id() == t.from {
                x.schema = schema.clone();
                x.name = name.clone();
            }
            for fk in &mut x.foreign_keys {
                if fk.ref_table == t.from {
                    fk.ref_table = t.to.clone();
                }
            }
        }
        for v in &mut s.views {
            for read in &mut v.reads {
                if *read == t.from {
                    *read = t.to.clone();
                }
            }
        }
    }
    for c in &r.columns {
        let ren = |v: &mut Vec<String>| {
            for x in v.iter_mut() {
                if *x == c.from {
                    *x = c.to.clone();
                } else if let Some(rest) = x.strip_prefix(&format!("{} ", c.from)) {
                    // `starts_at DESC`.
                    *x = format!("{} {rest}", c.to);
                }
            }
        };
        for x in &mut s.tables {
            if x.id() == c.table {
                for col in &mut x.columns {
                    if col.name == c.from {
                        col.name = c.to.clone();
                    }
                }
                ren(&mut x.primary_key);
                x.uniques.iter_mut().for_each(ren);
                for i in &mut x.indexes {
                    ren(&mut i.columns);
                }
                for fk in &mut x.foreign_keys {
                    ren(&mut fk.columns);
                }
            }
            for fk in &mut x.foreign_keys {
                if fk.ref_table == c.table {
                    if fk.ref_columns.is_empty() {
                        // Apuntaba a la PK: queda igual si la PK se renombra.
                        continue;
                    }
                    ren(&mut fk.ref_columns);
                }
            }
        }
    }
    for e in &r.enums {
        let (schema, name) = split_id(&e.to);
        for x in &mut s.enums {
            if format!("{}.{}", x.schema, x.name) == e.from {
                x.schema = schema.clone();
                x.name = name.clone();
            }
        }
        for t in &mut s.tables {
            for c in &mut t.columns {
                if let Some(n) = retype(&c.data_type, &e.from, &e.to) {
                    c.data_type = n;
                }
            }
        }
    }
    s
}

/// Los `ALTER ... RENAME` (y `SET SCHEMA`), en el orden de [`Renames`].
fn rename_sql(r: &Renames) -> String {
    let mut out = String::new();
    for t in &r.tables {
        let (fs, fname) = split_id(&t.from);
        let (ts, tname) = split_id(&t.to);
        let mut cur = qual(&fs, &fname);
        if fs != ts {
            let _ = writeln!(out, "ALTER TABLE {cur} SET SCHEMA {};", ident(&ts));
            cur = qual(&ts, &fname);
        }
        if fname != tname {
            let _ = writeln!(out, "ALTER TABLE {cur} RENAME TO {};", ident(&tname));
        }
    }
    for c in &r.columns {
        let _ = writeln!(
            out,
            "ALTER TABLE {} RENAME COLUMN {} TO {};",
            qual_id(&c.table),
            ident(&c.from),
            ident(&c.to)
        );
    }
    for e in &r.enums {
        let (fs, fname) = split_id(&e.from);
        let (ts, tname) = split_id(&e.to);
        let mut cur = qual(&fs, &fname);
        if fs != ts {
            let _ = writeln!(out, "ALTER TYPE {cur} SET SCHEMA {};", ident(&ts));
            cur = qual(&ts, &fname);
        }
        if fname != tname {
            let _ = writeln!(out, "ALTER TYPE {cur} RENAME TO {};", ident(&tname));
        }
    }
    out
}

fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn comment_value(c: &Option<String>) -> String {
    c.as_deref().map(literal).unwrap_or_else(|| "NULL".into())
}

/// Los `COMMENT ON` de `t`, solo los que cambian respecto a `before`.
fn comments(t: &Table, before: Option<&Table>, out: &mut String) {
    let q = qual(&t.schema, &t.name);
    if t.comment != before.and_then(|b| b.comment.clone()) {
        let _ = writeln!(
            out,
            "COMMENT ON TABLE {q} IS {};",
            comment_value(&t.comment)
        );
    }
    for c in &t.columns {
        let old = before
            .and_then(|b| b.column(&c.name))
            .and_then(|c| c.comment.clone());
        if c.comment != old {
            let _ = writeln!(
                out,
                "COMMENT ON COLUMN {q}.{} IS {};",
                ident(&c.name),
                comment_value(&c.comment)
            );
        }
    }
}

/// El resultado de comparar el schema guardado con el editado.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Plan {
    pub diff: SchemaDiff,
    pub renames: Renames,
    /// El SQL para pasar del guardado al editado.
    pub migration_sql: String,
    /// Lo que está mal en el editado (con errores no se guarda).
    pub issues: Vec<Issue>,
    /// Si quita tablas, columnas, enums o valores, o cambia tipos.
    pub destructive: bool,
    /// Si no cambia nada.
    pub empty: bool,
}

/// Compara `from` (el guardado) con `to` (el editado) teniendo en cuenta los
/// renombres. `name` es el de la base de datos.
pub fn plan(name: &str, from: &Schema, to: &Schema, renames: &Renames) -> Plan {
    let renamed = apply_renames(from, renames);
    let d = diff(&renamed, to);
    let mut issues = validate(to);
    issues.extend(rename_issues(from, renames));
    // Columnas de un enum que ya no está.
    for t in &to.tables {
        for c in &t.columns {
            for e in &renamed.enums {
                let id = format!("{}.{}", e.schema, e.name);
                if retype(&c.data_type, &id, &id).is_some()
                    && !to
                        .enums
                        .iter()
                        .any(|x| x.schema == e.schema && x.name == e.name)
                {
                    issues.push(Issue {
                        level: Level::Error,
                        at: format!("{}.{}", t.id(), c.name),
                        message: format!("usa el enum {id}, que se quita"),
                    });
                }
            }
        }
    }

    let mut comment_sql = String::new();
    for t in &to.tables {
        comments(t, renamed.table(&t.id()), &mut comment_sql);
    }

    let destructive = !d.tables_removed.is_empty()
        || !d.enums_removed.is_empty()
        || d.enums_changed.iter().any(|e| !e.values_removed.is_empty())
        || d.tables_changed.iter().any(|t| {
            !t.columns_removed.is_empty()
                || t.columns_changed
                    .iter()
                    .any(|c| c.from.data_type != c.to.data_type)
        });

    let empty = d.is_empty() && renames.is_empty() && comment_sql.is_empty();
    let migration_sql = if empty {
        format!(
            "-- Cambios en {name}, hechos en el editor de myfactory.\n\
             -- Sin cambios: el schema editado es igual al guardado.\n"
        )
    } else {
        let mut out = format!(
            "-- Cambios en {name}, hechos en el editor de myfactory.\n\
             -- Revísalos antes de aplicarlos. Lo que borra datos va comentado.\n\n\
             BEGIN;\n\n"
        );
        let r = rename_sql(renames);
        if !r.is_empty() {
            out.push_str("-- Renombres\n");
            out.push_str(&r);
            out.push('\n');
        }
        if !d.is_empty() {
            let body = migration_sql(name, name, to, &d);
            let start = body
                .find("BEGIN;\n")
                .map(|i| i + "BEGIN;\n".len())
                .unwrap_or(0);
            let end = body.rfind("COMMIT;").unwrap_or(body.len());
            out.push_str(body[start..end].trim_start_matches('\n'));
        }
        if !comment_sql.is_empty() {
            out.push_str("-- Comentarios\n");
            out.push_str(&comment_sql);
            out.push('\n');
        }
        out.push_str("COMMIT;\n");
        out
    };
    Plan {
        diff: d,
        renames: renames.clone(),
        migration_sql,
        issues,
        destructive,
        empty,
    }
}

/// Renombres de cosas que no están en el schema guardado.
fn rename_issues(from: &Schema, r: &Renames) -> Vec<Issue> {
    let mut out = Vec::new();
    for t in &r.tables {
        if from.table(&t.from).is_none() {
            out.push(Issue {
                level: Level::Error,
                at: t.from.clone(),
                message: "se renombra, pero no está en el schema guardado".into(),
            });
        }
    }
    let after_tables = apply_renames(
        from,
        &Renames {
            tables: r.tables.clone(),
            ..Default::default()
        },
    );
    let mut renamed: BTreeSet<(String, String)> = BTreeSet::new();
    for c in &r.columns {
        let exists = after_tables
            .table(&c.table)
            .is_some_and(|t| t.column(&c.from).is_some())
            || renamed.contains(&(c.table.clone(), c.from.clone()));
        if !exists {
            out.push(Issue {
                level: Level::Error,
                at: format!("{}.{}", c.table, c.from),
                message: "se renombra, pero no está en el schema guardado".into(),
            });
        }
        renamed.insert((c.table.clone(), c.to.clone()));
    }
    for e in &r.enums {
        if !from
            .enums
            .iter()
            .any(|x| format!("{}.{}", x.schema, x.name) == e.from)
        {
            out.push(Issue {
                level: Level::Error,
                at: e.from.clone(),
                message: "se renombra, pero no está en el schema guardado".into(),
            });
        }
    }
    out
}

/// Qué hacer con una sentencia del `schema.sql` de antes.
enum Keep {
    /// La modela [`Schema`]: se escribe de nuevo desde él.
    No,
    /// Va antes de las tablas (extensiones, secuencias, funciones...).
    Before,
    /// Va después (vistas, triggers, permisos...).
    After,
}

fn keep(text: &str) -> Keep {
    let upper = text.trim_start().to_ascii_uppercase();
    let words: Vec<&str> = upper.split_whitespace().take(5).collect();
    let starts = |prefix: &[&str]| words.len() >= prefix.len() && words[..prefix.len()] == *prefix;
    if do_block_ddl(text).is_some() || starts(&["CREATE", "SCHEMA"]) {
        return Keep::No;
    }
    match Parser::parse_sql(&PostgreSqlDialect {}, text) {
        Ok(v) if v.len() == 1 => match &v[0] {
            Statement::CreateTable(ct) if ct.query.is_none() && ct.like.is_none() => {
                return Keep::No;
            }
            Statement::AlterTable { .. }
            | Statement::CreateIndex(_)
            | Statement::Comment { .. }
            | Statement::AlterType(_)
            | Statement::Drop { .. }
            | Statement::CreateType {
                representation: UserDefinedTypeRepresentation::Enum { .. },
                ..
            } => return Keep::No,
            _ => {}
        },
        // `ALTER TABLE ... ADD GENERATED ... AS IDENTITY` y otros ALTER TABLE
        // que el parser no entiende: los modela la columna.
        _ if starts(&["ALTER", "TABLE"]) => return Keep::No,
        _ => {}
    }
    let before: &[&[&str]] = &[
        &["SET"],
        &["SELECT"],
        &["CREATE", "EXTENSION"],
        &["CREATE", "SEQUENCE"],
        &["CREATE", "FUNCTION"],
        &["CREATE", "OR", "REPLACE", "FUNCTION"],
        &["CREATE", "PROCEDURE"],
        &["CREATE", "OR", "REPLACE", "PROCEDURE"],
        &["CREATE", "COLLATION"],
        &["CREATE", "DOMAIN"],
        &["CREATE", "TYPE"],
    ];
    if before.iter().any(|p| starts(p)) {
        Keep::Before
    } else {
        Keep::After
    }
}

/// El `schema.sql` de `schema`. `previous` es el `schema.sql` de antes: de él
/// se conserva, tal cual, lo que el modelo no representa.
pub fn editor_ddl(schema: &Schema, previous: &str) -> String {
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for s in statements(previous) {
        match keep(&s) {
            Keep::No => {}
            Keep::Before => before.push(s),
            Keep::After => after.push(s),
        }
    }

    let mut out = format!(
        "-- Generado por myfactory desde el editor del schema.\n-- {} tablas.\n\n",
        schema.tables.len()
    );
    for s in &before {
        let _ = writeln!(out, "{s};\n");
    }

    let schemas: BTreeSet<&str> = schema
        .tables
        .iter()
        .map(|t| t.schema.as_str())
        .chain(schema.enums.iter().map(|e| e.schema.as_str()))
        .filter(|s| *s != DEFAULT_SCHEMA)
        .collect();
    for s in &schemas {
        let _ = writeln!(out, "CREATE SCHEMA IF NOT EXISTS {};", ident(s));
    }
    if !schemas.is_empty() {
        out.push('\n');
    }

    for e in &schema.enums {
        let _ = writeln!(out, "{}\n", create_enum(e));
    }

    // Las tablas sin FKs; las FKs al final, para que dé igual el orden (y
    // los ciclos).
    for t in &schema.tables {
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
        let _ = writeln!(
            out,
            "CREATE TABLE {} (\n{}\n);\n",
            qual(&t.schema, &t.name),
            lines.join(",\n")
        );
    }

    let mut fks = String::new();
    for t in &schema.tables {
        for fk in &t.foreign_keys {
            let name = fk
                .name
                .as_deref()
                .map(|n| format!("CONSTRAINT {} ", ident(n)))
                .unwrap_or_default();
            let _ = writeln!(
                fks,
                "ALTER TABLE ONLY {} ADD {name}{};",
                qual(&t.schema, &t.name),
                fk_def(fk)
            );
        }
    }
    if !fks.is_empty() {
        out.push_str(&fks);
        out.push('\n');
    }

    let mut indexes = String::new();
    for t in &schema.tables {
        for i in &t.indexes {
            let _ = writeln!(indexes, "{}", create_index(t, i));
        }
    }
    if !indexes.is_empty() {
        out.push_str(&indexes);
        out.push('\n');
    }

    let mut notes = String::new();
    for t in &schema.tables {
        comments(t, None, &mut notes);
    }
    // Sin comentario, `IS NULL`: no hace falta escribirlo.
    let notes: String = notes
        .lines()
        .filter(|l| !l.ends_with(" IS NULL;"))
        .map(|l| format!("{l}\n"))
        .collect();
    if !notes.is_empty() {
        out.push_str(&notes);
        out.push('\n');
    }

    for s in &after {
        let _ = writeln!(out, "{s};\n");
    }
    out
}
