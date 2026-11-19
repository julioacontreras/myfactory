//! El DDL de un servicio con su parte del reparto.
//!
//! - Sus tablas, en orden de dependencias, en su mismo esquema.
//! - Los enums que usan sus columnas.
//! - Las FKs entre sus tablas, como restricciones; las que apuntan a una
//!   tabla de otro servicio se quitan (en bases de datos separadas no puede
//!   haber FK) y quedan como comentario: se guarda el id y se pide por el
//!   contrato del otro servicio.
//! - Sus índices.

use std::collections::BTreeSet;
use std::fmt::Write;

use crate::model::{DEFAULT_SCHEMA, Schema, Table};
use crate::split::{Split, dependency_order};

/// Identificador entre comillas si hace falta.
fn ident(s: &str) -> String {
    let plain = s
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !RESERVED.contains(&s);
    if plain {
        s.to_owned()
    } else {
        format!("\"{}\"", s.replace('"', "\"\""))
    }
}

const RESERVED: &[&str] = &[
    "user",
    "order",
    "group",
    "table",
    "select",
    "from",
    "where",
    "limit",
    "offset",
    "default",
    "check",
    "primary",
    "references",
    "column",
    "end",
    "desc",
    "asc",
    "all",
    "and",
    "or",
];

fn qual(schema: &str, name: &str) -> String {
    format!("{}.{}", ident(schema), ident(name))
}

fn qual_id(id: &str) -> String {
    match id.split_once('.') {
        Some((s, n)) => qual(s, n),
        None => qual(DEFAULT_SCHEMA, id),
    }
}

fn cols(v: &[String]) -> String {
    v.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", ")
}

/// El DDL de `module`.
pub fn ddl_for(schema: &Schema, split: &Split, module: &str) -> String {
    let mine: Vec<&Table> = schema
        .tables
        .iter()
        .filter(|t| split.owner_of(&t.id()) == Some(module))
        .collect();
    let order = dependency_order(schema, mine.iter().copied());
    let mut out = String::new();
    let _ = writeln!(
        out,
        "-- Generado por myfactory-analyzer desde el reparto de la base de datos.\n-- Servicio {module}: {} tablas.\n",
        mine.len()
    );
    let schemas: BTreeSet<&str> = mine
        .iter()
        .map(|t| t.schema.as_str())
        .filter(|s| *s != DEFAULT_SCHEMA)
        .collect();
    for s in &schemas {
        let _ = writeln!(out, "CREATE SCHEMA IF NOT EXISTS {};", ident(s));
    }
    if !schemas.is_empty() {
        out.push('\n');
    }
    // Enums que usan sus columnas.
    for e in &schema.enums {
        let q = qual(&e.schema, &e.name);
        let used = mine.iter().any(|t| {
            t.columns.iter().any(|c| {
                let ty = c.data_type.trim_matches('"');
                ty == e.name || ty == format!("{}.{}", e.schema, e.name) || c.data_type == q
            })
        });
        if used {
            let values: Vec<String> = e
                .values
                .iter()
                .map(|v| format!("'{}'", v.replace('\'', "''")))
                .collect();
            let _ = writeln!(out, "CREATE TYPE {q} AS ENUM ({});\n", values.join(", "));
        }
    }
    for id in &order {
        let Some(t) = schema.table(id) else { continue };
        let mut lines: Vec<String> = t
            .columns
            .iter()
            .map(|c| {
                let mut l = format!("    {} {}", ident(&c.name), c.data_type);
                if let Some(d) = &c.default {
                    if d.starts_with("GENERATED ") {
                        l.push(' ');
                        l.push_str(d);
                    } else {
                        let _ = write!(l, " DEFAULT {d}");
                    }
                }
                if !c.nullable {
                    l.push_str(" NOT NULL");
                }
                l
            })
            .collect();
        if !t.primary_key.is_empty() {
            lines.push(format!("    PRIMARY KEY ({})", cols(&t.primary_key)));
        }
        for u in &t.uniques {
            if *u != t.primary_key && !t.indexes.iter().any(|i| i.unique && i.columns == *u) {
                lines.push(format!("    UNIQUE ({})", cols(u)));
            }
        }
        for c in &t.checks {
            lines.push(format!("    CHECK ({c})"));
        }
        let mut crossing = Vec::new();
        for fk in &t.foreign_keys {
            match split.owner_of(&fk.ref_table) {
                Some(o) if o == module => {
                    let mut l = format!(
                        "    FOREIGN KEY ({}) REFERENCES {}",
                        cols(&fk.columns),
                        qual_id(&fk.ref_table)
                    );
                    if !fk.ref_columns.is_empty() {
                        let _ = write!(l, " ({})", cols(&fk.ref_columns));
                    }
                    if let Some(d) = &fk.on_delete {
                        let _ = write!(l, " ON DELETE {d}");
                    }
                    lines.push(l);
                }
                other => crossing.push(format!(
                    "-- {} ({}): antes FK a {}{}; aquí solo se guarda el id y se pide por su contrato.",
                    t.id(),
                    fk.columns.join(", "),
                    fk.ref_table,
                    match other {
                        Some(o) => format!(" (servicio {o})"),
                        None => " (sin dueño en el reparto)".to_owned(),
                    }
                )),
            }
        }
        if let Some(c) = &t.comment {
            let _ = writeln!(out, "-- {}", c.replace('\n', " "));
        }
        for c in &crossing {
            let _ = writeln!(out, "{c}");
        }
        let _ = writeln!(
            out,
            "CREATE TABLE {} (\n{}\n);\n",
            qual(&t.schema, &t.name),
            lines.join(",\n")
        );
        for i in &t.indexes {
            let name = i
                .name
                .as_deref()
                .map(|n| format!("{} ", ident(n)))
                .unwrap_or_default();
            let cols: Vec<String> = i
                .columns
                .iter()
                .map(|c| {
                    // Una expresión (`lower(email)`) va tal cual.
                    if c.contains('(') { c.clone() } else { ident(c) }
                })
                .collect();
            let _ = writeln!(
                out,
                "CREATE {}INDEX {name}ON {} ({});",
                if i.unique { "UNIQUE " } else { "" },
                qual(&t.schema, &t.name),
                cols.join(", ")
            );
        }
        if !t.indexes.is_empty() {
            out.push('\n');
        }
    }
    out
}

/// El DDL de todo el schema (para guardar como `schema.sql` lo que se leyó
/// de otra fuente: `schema.prisma`, migraciones o la BD).
pub fn schema_ddl(schema: &Schema, origin: &str) -> String {
    const ALL: &str = "_";
    let split = Split {
        version: crate::model::VERSION.into(),
        tables: schema
            .tables
            .iter()
            .map(|t| crate::split::TableSplit {
                table: t.id(),
                owner: Some(ALL.into()),
                status: crate::split::Status::Manual,
                confidence: crate::split::Confidence::High,
                reason: String::new(),
                usage: Default::default(),
            })
            .collect(),
        cross_fks: Vec::new(),
        unmatched: Vec::new(),
    };
    let body = ddl_for(schema, &split, ALL);
    // Sin la cabecera del reparto.
    let body: String = body.lines().skip(3).collect::<Vec<_>>().join("\n");
    let mut out = format!(
        "-- Generado por myfactory desde {origin}.\n-- {} tablas.\n\n",
        schema.tables.len()
    );
    // Los enums que no usa ninguna columna también.
    for e in &schema.enums {
        let q = qual(&e.schema, &e.name);
        if !body.contains(&format!("CREATE TYPE {q} ")) {
            let values: Vec<String> = e
                .values
                .iter()
                .map(|v| format!("'{}'", v.replace('\'', "''")))
                .collect();
            let _ = writeln!(out, "CREATE TYPE {q} AS ENUM ({});\n", values.join(", "));
        }
    }
    out.push_str(body.trim_start());
    out.push('\n');
    out
}
