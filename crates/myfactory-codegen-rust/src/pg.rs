//! Persistencia en Postgres: las tablas (`schema.sql`) y cómo se lee y se
//! guarda cada término (`pg.rs`), desde la IR.
//!
//! - Una tabla por término en el esquema del servicio, con su clave (`_key`)
//!   y una columna por atributo: tipos de SQL de verdad, los enums como texto
//!   con `CHECK` y las listas de valores como arrays.
//! - Un `ref` es una clave foránea (`<atributo>_key`) a la entidad a la que
//!   apunta, que vive por su cuenta: si es nueva (sin clave), se guarda antes.
//! - Una lista de `ref` es parte de la entidad (las líneas de un pedido): sus
//!   elementos se guardan con ella y el orden va en una tabla hija
//!   (`<término>__<atributo>`).
//!
//! El SQL es idempotente (`IF NOT EXISTS`): crea las tablas y, si el
//! vocabulario crece, añade las columnas nuevas.

use std::fmt::Write;

use myfactory_ir::*;

use crate::emit::header;
use crate::names::{crate_name, ident};

/// Identificador de SQL entre comillas.
pub(crate) fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Texto de SQL entre comillas simples.
fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

pub(crate) fn sql_type(ty: &IrType) -> &'static str {
    match ty {
        IrType::Integer => "bigint",
        IrType::Decimal => "numeric",
        IrType::Boolean => "boolean",
        IrType::Date => "date",
        IrType::DateTime => "timestamptz",
        IrType::Duration => "interval",
        _ => "text",
    }
}

/// Valor por defecto de una columna obligatoria (para añadirla a una tabla
/// con filas).
pub(crate) fn sql_default(ir: &Ir, ty: &IrType) -> String {
    match ty {
        IrType::Integer | IrType::Decimal => "0".into(),
        IrType::Boolean => "false".into(),
        IrType::Date => "'1970-01-01'".into(),
        IrType::DateTime => "'1970-01-01T00:00:00Z'".into(),
        IrType::Duration => "'0'".into(),
        IrType::Enum(e) => lit(ir
            .enum_def(e)
            .and_then(|d| d.values.first())
            .map(String::as_str)
            .unwrap_or("")),
        _ => "''".into(),
    }
}

/// Columnas de un término que van en su tabla (las listas de `ref` van aparte).
enum Column<'a> {
    Value(&'a FieldDef),
    Ref(&'a FieldDef, String),
}

fn columns(t: &TypeDef) -> Vec<Column<'_>> {
    t.fields
        .iter()
        .filter_map(|f| match &f.ty {
            IrType::Ref(r) => Some(Column::Ref(f, r.clone())),
            IrType::List(e) if matches!(**e, IrType::Ref(_)) => None,
            _ => Some(Column::Value(f)),
        })
        .collect()
}

fn column_name(c: &Column) -> String {
    match c {
        Column::Value(f) => f.name.clone(),
        Column::Ref(f, _) => format!("{}_key", f.name),
    }
}

/// Listas de `ref`: (campo, término de sus elementos).
fn children(t: &TypeDef) -> Vec<(&FieldDef, String)> {
    t.fields
        .iter()
        .filter_map(|f| match &f.ty {
            IrType::List(e) => match &**e {
                IrType::Ref(r) => Some((f, r.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// `src/generated/schema.sql`.
pub fn schema_sql(ir: &Ir) -> String {
    let schema = q(&crate_name(&ir.module));
    let table = |term: &str| format!("{schema}.{}", q(term));
    let mut s = format!(
        "-- Generado por myfactory-codegen desde rules/vocabulary.json. No se edita.\n\
         -- Idempotente: crea las tablas y añade las columnas nuevas.\n\n\
         CREATE SCHEMA IF NOT EXISTS {schema};\n"
    );
    // Primero las tablas, para que las claves foráneas encuentren la suya.
    for t in &ir.types {
        let _ = writeln!(
            s,
            "CREATE TABLE IF NOT EXISTS {} ({} text PRIMARY KEY);",
            table(&t.term),
            q("_key")
        );
    }
    for t in &ir.types {
        s.push('\n');
        for c in columns(t) {
            let def = match &c {
                Column::Value(f) => {
                    let (base, elem) = match &f.ty {
                        IrType::List(e) => (format!("{}[]", sql_type(e)), Some(&**e)),
                        ty => (sql_type(ty).to_owned(), None),
                    };
                    let mut d = base;
                    if elem.is_some() {
                        d.push_str(" NOT NULL DEFAULT '{}'");
                    } else if !f.optional {
                        let _ = write!(d, " NOT NULL DEFAULT {}", sql_default(ir, &f.ty));
                    }
                    if let IrType::Enum(e) = &f.ty
                        && let Some(def) = ir.enum_def(e)
                    {
                        let values: Vec<String> = def.values.iter().map(|v| lit(v)).collect();
                        let _ = write!(d, " CHECK ({} IN ({}))", q(&f.name), values.join(", "));
                    }
                    d
                }
                Column::Ref(_, r) => format!(
                    "text REFERENCES {}({}) ON DELETE SET NULL",
                    table(r),
                    q("_key")
                ),
            };
            let _ = writeln!(
                s,
                "ALTER TABLE {} ADD COLUMN IF NOT EXISTS {} {def};",
                table(&t.term),
                q(&column_name(&c))
            );
        }
        for (f, r) in children(t) {
            let _ = writeln!(
                s,
                "CREATE TABLE IF NOT EXISTS {} (\n  {} text NOT NULL REFERENCES {}({}) ON DELETE CASCADE,\n  {} integer NOT NULL,\n  {} text NOT NULL REFERENCES {}({}) ON DELETE CASCADE,\n  PRIMARY KEY ({}, {})\n);",
                table(&format!("{}__{}", t.term, f.name)),
                q("parent_key"),
                table(&t.term),
                q("_key"),
                q("pos"),
                q("child_key"),
                table(&r),
                q("_key"),
                q("parent_key"),
                q("pos"),
            );
        }
    }
    s
}

/// Lee una columna de valor de la fila (`row`).
fn read_value(f: &FieldDef) -> String {
    let col = crate::names::quoted(&f.name);
    match &f.ty {
        IrType::List(e) => match &**e {
            IrType::Enum(name) => format!(
                "row.try_get::<Vec<String>, _>({col})?.iter().filter_map(|s| {name}::parse(s)).collect()"
            ),
            e => format!(
                "row.try_get::<Vec<{}>, _>({col})?",
                crate::names::rust_type(e)
            ),
        },
        IrType::Enum(name) if f.optional => {
            format!("row.try_get::<Option<String>, _>({col})?.and_then(|s| {name}::parse(&s))")
        }
        IrType::Enum(name) => {
            format!("{name}::parse(&row.try_get::<String, _>({col})?).unwrap_or_default()")
        }
        ty if f.optional => format!(
            "row.try_get::<Option<{}>, _>({col})?",
            crate::names::rust_type(ty)
        ),
        ty => format!("row.try_get::<{}, _>({col})?", crate::names::rust_type(ty)),
    }
}

/// El valor que se guarda en la columna de un campo.
fn bind_value(f: &FieldDef) -> String {
    let v = format!("self.{}", ident(&f.name));
    match &f.ty {
        IrType::List(e) if matches!(**e, IrType::Enum(_)) => {
            format!("{v}.iter().map(|x| x.as_str().to_owned()).collect::<Vec<String>>()")
        }
        IrType::Enum(_) if f.optional => format!("{v}.map(|x| x.as_str())"),
        IrType::Enum(_) => format!("{v}.as_str()"),
        _ => format!("&{v}"),
    }
}

/// `src/generated/pg.rs`.
pub fn pg_rs(ir: &Ir) -> String {
    let schema = q(&crate_name(&ir.module));
    let table = |term: &str| format!("{schema}.{}", q(term));
    let mut s = header();
    s.push_str(
        "//! Cómo se lee y se guarda cada término en Postgres (sus tablas están en\n\
         //! `schema.sql`). Una lista de `ref` se guarda con su entidad; un `ref`\n\
         //! apunta a otra que vive por su cuenta.\n\
         #![allow(unused_imports, unused_variables, unused_mut, dead_code, clippy::all)]\n\n\
         use chrono::{DateTime, NaiveDate, TimeDelta, Utc};\nuse rust_decimal::Decimal;\nuse sqlx::Row;\n\n\
         use super::feel;\nuse super::store::{BoxFuture, Db, Keyed, PgEntity, StoreResult};\nuse super::types::*;\n",
    );
    for t in &ir.types {
        let n = &t.name;
        let cols = columns(t);
        let kids = children(t);
        let tb = table(&t.term);
        let select = format!("SELECT * FROM {tb} WHERE {} = $1", q("_key"));
        let names: Vec<String> = cols.iter().map(|c| q(&column_name(c))).collect();
        let mut insert_cols = vec![q("_key")];
        insert_cols.extend(names.iter().cloned());
        let placeholders: Vec<String> = (1..=insert_cols.len()).map(|i| format!("${i}")).collect();
        let upsert = if names.is_empty() {
            format!(
                "INSERT INTO {tb} ({}) VALUES ($1) ON CONFLICT ({}) DO NOTHING",
                q("_key"),
                q("_key")
            )
        } else {
            format!(
                "INSERT INTO {tb} ({}) VALUES ({}) ON CONFLICT ({}) DO UPDATE SET {}",
                insert_cols.join(", "),
                placeholders.join(", "),
                q("_key"),
                names
                    .iter()
                    .map(|c| format!("{c} = EXCLUDED.{c}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };

        // Leer.
        let _ = write!(
            s,
            "\nimpl PgEntity for {n} {{\n    fn pg_load<'a>(db: &'a Db, key: &'a str, depth: u8) -> BoxFuture<'a, StoreResult<Option<Self>>> {{\n        Box::pin(async move {{\n            let Some(row) = sqlx::query({sel}).bind(key).fetch_optional(db).await? else {{\n                return Ok(None);\n            }};\n            let mut v = {n}::default();\n            v.set_stored_key(key.to_owned());\n",
            sel = crate::names::quoted(&select)
        );
        for c in &cols {
            match c {
                Column::Value(f) => {
                    let _ = writeln!(s, "            v.{} = {};", ident(&f.name), read_value(f));
                }
                Column::Ref(f, r) => {
                    let child = ir.type_def(r).map(|t| t.name.clone()).unwrap_or_default();
                    let _ = writeln!(
                        s,
                        "            if let (Some(k), true) = (row.try_get::<Option<String>, _>({col})?, depth > 0) {{\n                v.{field} = {child}::pg_load(db, &k, depth - 1).await?.map(Box::new);\n            }}",
                        col = crate::names::quoted(&column_name(c)),
                        field = ident(&f.name)
                    );
                }
            }
        }
        for (f, r) in &kids {
            let child = ir.type_def(r).map(|t| t.name.clone()).unwrap_or_default();
            let join = table(&format!("{}__{}", t.term, f.name));
            let _ = writeln!(
                s,
                "            if depth > 0 {{\n                let keys: Vec<String> = sqlx::query_scalar({sql}).bind(key).fetch_all(db).await?;\n                for k in keys {{\n                    if let Some(c) = {child}::pg_load(db, &k, depth - 1).await? {{\n                        v.{field}.push(c);\n                    }}\n                }}\n            }}",
                sql = crate::names::quoted(&format!(
                    "SELECT {} FROM {join} WHERE {} = $1 ORDER BY {}",
                    q("child_key"),
                    q("parent_key"),
                    q("pos")
                )),
                field = ident(&f.name)
            );
        }
        s.push_str("            Ok(Some(v))\n        })\n    }\n\n");

        // Guardar.
        s.push_str("    fn pg_save<'a>(&'a self, db: &'a Db, key: &'a str) -> BoxFuture<'a, StoreResult<()>> {\n        Box::pin(async move {\n");
        for c in &cols {
            if let Column::Ref(f, _) = c {
                let _ = writeln!(
                    s,
                    "            // `{name}`: la clave de la entidad a la que apunta (si es nueva, se guarda antes).\n            let {name}_key: Option<String> = match &self.{field} {{\n                Some(c) => Some(match c.stored_key() {{\n                    Some(k) => k.to_owned(),\n                    None => {{\n                        let k = feel::new_id();\n                        c.pg_save(db, &k).await?;\n                        k\n                    }}\n                }}),\n                None => None,\n            }};",
                    name = f.name,
                    field = ident(&f.name)
                );
            }
        }
        let _ = write!(
            s,
            "            sqlx::query({})\n                .bind(key)\n",
            crate::names::quoted(&upsert)
        );
        for c in &cols {
            match c {
                Column::Value(f) => {
                    let _ = writeln!(s, "                .bind({})", bind_value(f));
                }
                Column::Ref(f, _) => {
                    let _ = writeln!(s, "                .bind(&{}_key)", f.name);
                }
            }
        }
        s.push_str("                .execute(db)\n                .await?;\n");
        for (f, _) in &kids {
            let join = table(&format!("{}__{}", t.term, f.name));
            let _ = writeln!(
                s,
                "            // `{name}`: sus elementos van con la entidad, en orden.\n            sqlx::query({del}).bind(key).execute(db).await?;\n            for (pos, c) in self.{field}.iter().enumerate() {{\n                let k = c.stored_key().map(str::to_owned).unwrap_or_else(|| format!(\"{{key}}/{name}/{{pos}}\"));\n                c.pg_save(db, &k).await?;\n                sqlx::query({ins}).bind(key).bind(pos as i32).bind(&k).execute(db).await?;\n            }}",
                name = f.name,
                field = ident(&f.name),
                del = crate::names::quoted(&format!(
                    "DELETE FROM {join} WHERE {} = $1",
                    q("parent_key")
                )),
                ins = crate::names::quoted(&format!(
                    "INSERT INTO {join} ({}, {}, {}) VALUES ($1, $2, $3)",
                    q("parent_key"),
                    q("pos"),
                    q("child_key")
                )),
            );
        }
        s.push_str("            Ok(())\n        })\n    }\n\n");

        // Claves y borrar.
        let _ = write!(
            s,
            "    fn pg_keys(db: &Db) -> BoxFuture<'_, StoreResult<Vec<String>>> {{\n        Box::pin(async move {{ Ok(sqlx::query_scalar({keys}).fetch_all(db).await?) }})\n    }}\n\n\
             \x20   fn pg_delete<'a>(db: &'a Db, key: &'a str) -> BoxFuture<'a, StoreResult<bool>> {{\n        Box::pin(async move {{\n            let r = sqlx::query({del}).bind(key).execute(db).await?;\n            Ok(r.rows_affected() > 0)\n        }})\n    }}\n}}\n",
            keys = crate::names::quoted(&format!(
                "SELECT {} FROM {tb} ORDER BY {}",
                q("_key"),
                q("_key")
            )),
            del = crate::names::quoted(&format!("DELETE FROM {tb} WHERE {} = $1", q("_key"))),
        );
    }
    s
}
