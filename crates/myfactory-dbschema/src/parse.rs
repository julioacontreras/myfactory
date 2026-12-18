//! DDL de PostgreSQL → [`Schema`].
//!
//! Va sentencia a sentencia: un `pg_dump --schema-only` trae mucho que no
//! modelamos (`SET`, funciones, triggers, permisos, `OWNER TO`) y que el
//! parser no siempre entiende. Lo que no entiende o no modela se cuenta en
//! [`Parsed::ignored`], con un ejemplo, y se sigue.
//!
//! Se entiende: `CREATE TABLE` (columnas, PK, UNIQUE, FK, CHECK, en línea o
//! como restricción), `ALTER TABLE ... ADD CONSTRAINT` / `ADD COLUMN` (como
//! los escribe `pg_dump`), `CREATE [UNIQUE] INDEX`, `CREATE TYPE ... AS ENUM`,
//! `CREATE [MATERIALIZED] VIEW`, `CREATE SEQUENCE` y `COMMENT ON TABLE/COLUMN`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sqlparser::ast::{
    AlterTableOperation, ColumnOption, CommentObject, CreateIndex, CreateTable, Ident, ObjectName,
    Statement, TableConstraint, UserDefinedTypeRepresentation,
};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};

use crate::model::*;

/// Lo que se ignoró de un tipo de sentencia.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Ignored {
    /// `SET`, `CREATE FUNCTION`, `GRANT`...
    pub kind: String,
    pub count: usize,
    /// La primera, recortada.
    pub sample: String,
    /// Si el parser no la entendió (y no es que no la modelemos).
    pub unparsed: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Parsed {
    pub schema: Schema,
    pub statements: usize,
    pub ignored: Vec<Ignored>,
    /// Problemas que conviene revisar (una FK a una tabla que no está...).
    pub warnings: Vec<String>,
}

/// Lee un DDL de PostgreSQL.
pub fn parse(sql: &str) -> Parsed {
    let mut out = Parsed {
        schema: Schema {
            version: VERSION.into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut ignored: BTreeMap<String, Ignored> = BTreeMap::new();
    let mut ignore = |kind: String, text: &str, unparsed: bool| {
        let e = ignored.entry(kind.clone()).or_insert_with(|| Ignored {
            kind,
            sample: short(text),
            unparsed,
            ..Default::default()
        });
        e.count += 1;
    };
    // En orden: una serie de migraciones crea, cambia y borra. Lo que va
    // dentro de un `DO $$ ... $$` (DDL idempotente con `IF NOT EXISTS`)
    // cuenta como si estuviera fuera.
    let texts: Vec<String> = statements(sql)
        .into_iter()
        .flat_map(|t| match do_block_ddl(&t) {
            Some(inner) => inner,
            None => vec![t],
        })
        .collect();
    for text in texts {
        out.statements += 1;
        let stmt = match Parser::parse_sql(&PostgreSqlDialect {}, &text) {
            Ok(mut v) if v.len() == 1 => v.remove(0),
            Ok(_) => {
                ignore(kind_of(&text), &text, true);
                continue;
            }
            Err(_) => {
                // Lo que pg_dump escribe y el parser no entiende, a mano.
                if let Some(c) = IDENTITY.captures(&text) {
                    let (schema, table) = name_of(&c[1]);
                    let col = c[2].trim_matches('"').to_owned();
                    let how = c[3].to_ascii_uppercase();
                    if let Some(c) = out
                        .schema
                        .table_mut(&schema, &table)
                        .and_then(|t| t.columns.iter_mut().find(|c| c.name == col))
                    {
                        c.nullable = false;
                        c.default = Some(format!("GENERATED {how} AS IDENTITY"));
                    }
                    continue;
                }
                ignore(kind_of(&text), &text, true);
                continue;
            }
        };
        match stmt {
            Statement::CreateTable(ct) => {
                if ct.query.is_some() || ct.like.is_some() {
                    ignore("CREATE TABLE AS/LIKE".into(), &text, false);
                    continue;
                }
                let t = table(&ct);
                match out.schema.tables.iter_mut().find(|x| x.id() == t.id()) {
                    // `IF NOT EXISTS` no la cambia; sin él, es otra tabla.
                    Some(_) if ct.if_not_exists => {}
                    Some(x) => *x = t,
                    None => out.schema.tables.push(t),
                }
            }
            s @ (Statement::AlterTable { .. } | Statement::CreateIndex(_)) => {
                apply(&mut out, s, &mut ignore)
            }
            Statement::Comment {
                object_type,
                object_name,
                comment,
                ..
            } => comment_on(&mut out.schema, object_type, &object_name, comment),
            Statement::Drop {
                object_type, names, ..
            } => drop(&mut out.schema, object_type, &names),
            Statement::AlterType(at) => alter_type(&mut out.schema, at),
            Statement::CreateType {
                name,
                representation: UserDefinedTypeRepresentation::Enum { labels },
            } => {
                let (schema, name) = split_name(&name);
                out.schema
                    .enums
                    .retain(|e| !(e.schema == schema && e.name == name));
                out.schema.enums.push(EnumType {
                    schema,
                    name,
                    values: labels.into_iter().map(|l| l.value).collect(),
                });
            }
            Statement::CreateView {
                name,
                materialized,
                query,
                ..
            } => {
                let (schema, name) = split_name(&name);
                out.schema
                    .views
                    .retain(|v| !(v.schema == schema && v.name == name));
                out.schema.views.push(View {
                    schema,
                    name,
                    materialized,
                    reads: query_tables(&query.to_string()),
                });
            }
            Statement::CreateSequence { name, .. } => {
                let (s, n) = split_name(&name);
                out.schema.sequences.push(format!("{s}.{n}"));
            }
            _ => ignore(kind_of(&text), &text, false),
        }
    }
    // Las FKs deben apuntar a tablas que existen.
    let ids: Vec<String> = out.schema.tables.iter().map(Table::id).collect();
    for t in &out.schema.tables {
        for fk in &t.foreign_keys {
            if !ids.contains(&fk.ref_table) {
                out.warnings.push(format!(
                    "{}: the FK ({}) points to {}, which is not in the DDL",
                    t.id(),
                    fk.columns.join(", "),
                    fk.ref_table
                ));
            }
        }
    }
    out.schema.tables.sort_by_key(Table::id);
    out.ignored = ignored.into_values().collect();
    out.ignored
        .sort_by(|a, b| b.count.cmp(&a.count).then(a.kind.cmp(&b.kind)));
    out
}

/// Parte el SQL en sentencias con el tokenizador de PostgreSQL (respeta
/// comillas, `$$...$$` y comentarios). Quita las órdenes de psql (`\connect`,
/// `\restrict`) que trae `pg_dump`.
pub fn statements(sql: &str) -> Vec<String> {
    let clean: String = sql
        .lines()
        .filter(|l| !l.trim_start().starts_with('\\'))
        .collect::<Vec<_>>()
        .join("\n");
    let dialect = PostgreSqlDialect {};
    let tokens = match Tokenizer::new(&dialect, &clean).tokenize() {
        Ok(t) => t,
        // Si no se puede tokenizar todo, por `;` al final de línea.
        Err(_) => {
            return clean
                .split(";\n")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
        }
    };
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has_code = false;
    for t in tokens {
        match &t {
            Token::SemiColon => {
                if has_code {
                    out.push(cur.trim().to_owned());
                }
                cur.clear();
                has_code = false;
            }
            Token::Whitespace(w) => {
                use sqlparser::tokenizer::Whitespace::*;
                match w {
                    SingleLineComment { .. } | MultiLineComment(_) => cur.push(' '),
                    _ => cur.push_str(&t.to_string()),
                }
            }
            _ => {
                has_code = true;
                cur.push_str(&t.to_string());
            }
        }
    }
    if has_code {
        out.push(cur.trim().to_owned());
    }
    out
}

fn short(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 160 {
        format!("{}…", one.chars().take(160).collect::<String>())
    } else {
        one
    }
}

/// `CREATE FUNCTION`, `ALTER TABLE ... OWNER TO`, `SET`...
fn kind_of(text: &str) -> String {
    let words: Vec<String> = text
        .split_whitespace()
        .take(4)
        .map(|w| w.to_ascii_uppercase())
        .collect();
    let w = |i: usize| words.get(i).map(String::as_str).unwrap_or("");
    match w(0) {
        "CREATE" | "DROP" => {
            // CREATE [OR REPLACE] [UNIQUE|MATERIALIZED|...] <objeto>
            let mut i = 1;
            while matches!(
                w(i),
                "OR" | "REPLACE" | "UNIQUE" | "MATERIALIZED" | "TEMP" | "TEMPORARY" | "UNLOGGED"
            ) {
                i += 1;
            }
            format!("{} {}", w(0), w(i))
        }
        "ALTER" => {
            if text.to_ascii_uppercase().contains(" OWNER TO ") {
                format!("ALTER {} OWNER TO", w(1))
            } else {
                format!("ALTER {}", w(1))
            }
        }
        other => other.to_owned(),
    }
}

fn idents(n: &ObjectName) -> Vec<String> {
    n.0.iter()
        .filter_map(|p| p.as_ident())
        .map(|i| i.value.clone())
        .collect()
}

/// `orders` → (`public`, `orders`); `shop.orders` → (`shop`, `orders`).
fn split_name(n: &ObjectName) -> (String, String) {
    let mut parts = idents(n);
    let name = parts.pop().unwrap_or_default();
    let schema = parts.pop().unwrap_or_else(|| DEFAULT_SCHEMA.to_owned());
    (schema, name)
}

fn qualified(n: &ObjectName) -> String {
    let (s, t) = split_name(n);
    format!("{s}.{t}")
}

fn names(v: &[Ident]) -> Vec<String> {
    v.iter().map(|i| i.value.clone()).collect()
}

fn index_columns(v: &[sqlparser::ast::IndexColumn]) -> Vec<String> {
    v.iter()
        .map(|c| {
            let e = c.column.expr.to_string();
            let e = e.trim_matches('"').to_owned();
            // El orden descendente se guarda en la columna (`starts_at DESC`).
            if c.column.options.asc == Some(false) {
                format!("{e} DESC")
            } else {
                e
            }
        })
        .collect()
}

fn table(ct: &CreateTable) -> Table {
    let (schema, name) = split_name(&ct.name);
    let mut t = Table {
        schema,
        name,
        ..Default::default()
    };
    for c in &ct.columns {
        add_column(&mut t, c);
    }
    for c in &ct.constraints {
        add_constraint(&mut t, c);
    }
    if let Some(c) = &ct.comment {
        t.comment = Some(match c {
            sqlparser::ast::CommentDef::WithEq(s) | sqlparser::ast::CommentDef::WithoutEq(s) => {
                s.clone()
            }
        });
    }
    t
}

/// Una columna y lo que declara en línea (PK, UNIQUE, FK, CHECK...).
fn add_column(t: &mut Table, c: &sqlparser::ast::ColumnDef) {
    let mut col = Column {
        name: c.name.value.clone(),
        data_type: c.data_type.to_string(),
        nullable: true,
        ..Default::default()
    };
    for o in &c.options {
        match &o.option {
            ColumnOption::NotNull => col.nullable = false,
            ColumnOption::Default(e) => col.default = Some(e.to_string()),
            ColumnOption::Unique { is_primary, .. } => {
                if *is_primary {
                    t.primary_key = vec![col.name.clone()];
                    col.nullable = false;
                } else {
                    t.uniques.push(vec![col.name.clone()]);
                }
            }
            ColumnOption::ForeignKey {
                foreign_table,
                referred_columns,
                on_delete,
                ..
            } => t.foreign_keys.push(ForeignKey {
                name: o.name.as_ref().map(|n| n.value.clone()),
                columns: vec![col.name.clone()],
                ref_table: qualified(foreign_table),
                ref_columns: names(referred_columns),
                on_delete: on_delete.map(|a| a.to_string()),
            }),
            ColumnOption::Check(e) => t.checks.push(e.to_string()),
            ColumnOption::Comment(s) => col.comment = Some(s.clone()),
            // `GENERATED ... AS IDENTITY` no admite nulos y se guarda como
            // default (igual que con `ALTER TABLE ... ADD GENERATED`); una
            // columna calculada (`GENERATED ALWAYS AS (...) STORED`), sí
            // admite nulos.
            ColumnOption::Generated {
                generation_expr: None,
                generated_as,
                ..
            } => {
                col.nullable = false;
                let how = match generated_as {
                    sqlparser::ast::GeneratedAs::ByDefault => "BY DEFAULT",
                    _ => "ALWAYS",
                };
                col.default = Some(format!("GENERATED {how} AS IDENTITY"));
            }
            ColumnOption::Identity(_) => col.nullable = false,
            _ => {}
        }
    }
    t.columns.push(col);
}

fn add_constraint(t: &mut Table, c: &TableConstraint) {
    match c {
        TableConstraint::PrimaryKey { columns, .. } => {
            t.primary_key = index_columns(columns);
            for k in &t.primary_key {
                if let Some(col) = t.columns.iter_mut().find(|x| &x.name == k) {
                    col.nullable = false;
                }
            }
        }
        TableConstraint::Unique { columns, .. } => t.uniques.push(index_columns(columns)),
        TableConstraint::ForeignKey {
            name,
            columns,
            foreign_table,
            referred_columns,
            on_delete,
            ..
        } => {
            let fk = ForeignKey {
                name: name.as_ref().map(|n| n.value.clone()),
                columns: names(columns),
                ref_table: qualified(foreign_table),
                ref_columns: names(referred_columns),
                on_delete: on_delete.map(|a| a.to_string()),
            };
            if !t.foreign_keys.contains(&fk) {
                t.foreign_keys.push(fk);
            }
        }
        TableConstraint::Check { expr, .. } => t.checks.push(expr.to_string()),
        TableConstraint::Index { name, columns, .. } => t.indexes.push(Index {
            name: name.as_ref().map(|n| n.value.clone()),
            columns: index_columns(columns),
            unique: false,
        }),
        TableConstraint::FulltextOrSpatial { .. } => {}
    }
}

fn comment_on(
    schema: &mut Schema,
    object_type: CommentObject,
    name: &ObjectName,
    comment: Option<String>,
) {
    let parts = idents(name);
    match object_type {
        CommentObject::Table => {
            let (s, n) = split_name(name);
            if let Some(t) = schema.table_mut(&s, &n) {
                t.comment = comment;
            }
        }
        CommentObject::Column if parts.len() >= 2 => {
            let col = parts[parts.len() - 1].clone();
            let (s, n) = match parts.len() {
                2 => (DEFAULT_SCHEMA.to_owned(), parts[0].clone()),
                _ => (
                    parts[parts.len() - 3].clone(),
                    parts[parts.len() - 2].clone(),
                ),
            };
            if let Some(c) = schema
                .table_mut(&s, &n)
                .and_then(|t| t.columns.iter_mut().find(|c| c.name == col))
            {
                c.comment = comment;
            }
        }
        _ => {}
    }
}

/// `DROP TABLE / INDEX / TYPE / VIEW`.
fn drop(schema: &mut Schema, object_type: sqlparser::ast::ObjectType, names: &[ObjectName]) {
    use sqlparser::ast::ObjectType as O;
    for n in names {
        let (s, name) = split_name(n);
        match object_type {
            O::Table => schema.tables.retain(|t| !(t.schema == s && t.name == name)),
            O::Index => {
                for t in schema.tables.iter_mut().filter(|t| t.schema == s) {
                    if let Some(i) = t
                        .indexes
                        .iter()
                        .position(|i| i.name.as_deref() == Some(name.as_str()))
                    {
                        let idx = t.indexes.remove(i);
                        if idx.unique {
                            t.uniques.retain(|u| *u != idx.columns);
                        }
                    }
                }
            }
            O::Type => schema.enums.retain(|e| !(e.schema == s && e.name == name)),
            O::View | O::MaterializedView => {
                schema.views.retain(|v| !(v.schema == s && v.name == name))
            }
            O::Sequence => schema.sequences.retain(|x| *x != format!("{s}.{name}")),
            _ => {}
        }
    }
}

/// `ALTER TYPE ... ADD VALUE / RENAME VALUE / RENAME TO`.
fn alter_type(schema: &mut Schema, at: sqlparser::ast::AlterType) {
    use sqlparser::ast::{AlterTypeAddValuePosition as P, AlterTypeOperation as Op};
    let (s, name) = split_name(&at.name);
    let Some(e) = schema
        .enums
        .iter_mut()
        .find(|e| e.schema == s && e.name == name)
    else {
        return;
    };
    match at.operation {
        Op::AddValue(v) => {
            let value = v.value.value;
            if e.values.contains(&value) {
                return;
            }
            match v.position {
                Some(P::Before(b)) => {
                    let i = e
                        .values
                        .iter()
                        .position(|x| *x == b.value)
                        .unwrap_or(e.values.len());
                    e.values.insert(i, value);
                }
                Some(P::After(a)) => {
                    let i = e
                        .values
                        .iter()
                        .position(|x| *x == a.value)
                        .map(|i| i + 1)
                        .unwrap_or(e.values.len());
                    e.values.insert(i, value);
                }
                None => e.values.push(value),
            }
        }
        Op::RenameValue(r) => {
            for x in &mut e.values {
                if *x == r.from.value {
                    *x = r.to.value.clone();
                }
            }
        }
        Op::Rename(r) => {
            let old = format!("{s}.{name}");
            e.name = r.new_name.value.clone();
            let new_q = format!("{s}.{}", e.name);
            for t in &mut schema.tables {
                for c in &mut t.columns {
                    let ty = c.data_type.replace('"', "");
                    if ty == old || ty == name {
                        c.data_type = new_q.clone();
                    }
                }
            }
        }
    }
}

/// Renombra una columna en su tabla y donde se cita (PK, únicos, índices y
/// FKs, también las que apuntan a ella).
fn rename_column(schema: &mut Schema, table_id: &str, old: &str, new: &str) {
    let ren = |v: &mut Vec<String>| {
        for c in v.iter_mut() {
            if c == old {
                *c = new.to_owned();
            }
        }
    };
    for t in &mut schema.tables {
        if t.id() == table_id {
            for c in &mut t.columns {
                if c.name == old {
                    c.name = new.to_owned();
                }
            }
            ren(&mut t.primary_key);
            t.uniques.iter_mut().for_each(ren);
            t.indexes.iter_mut().for_each(|i| ren(&mut i.columns));
            t.foreign_keys.iter_mut().for_each(|f| ren(&mut f.columns));
        }
        for f in &mut t.foreign_keys {
            if f.ref_table == table_id {
                ren(&mut f.ref_columns);
            }
        }
    }
}

fn apply(out: &mut Parsed, s: Statement, ignore: &mut impl FnMut(String, &str, bool)) {
    match s {
        Statement::AlterTable {
            name, operations, ..
        } => {
            let (schema, tname) = split_name(&name);
            let id = format!("{schema}.{tname}");
            // Lo que toca a otras tablas (renombrar), después.
            let mut renames: Vec<(String, String)> = Vec::new();
            let mut new_name: Option<String> = None;
            let Some(t) = out.schema.table_mut(&schema, &tname) else {
                out.warnings.push(format!(
                    "ALTER TABLE {schema}.{tname}: the table is not in the DDL"
                ));
                return;
            };
            for op in operations {
                match op {
                    AlterTableOperation::DropColumn { column_names, .. } => {
                        for c in column_names {
                            let c = c.value;
                            t.columns.retain(|x| x.name != c);
                            if t.primary_key.contains(&c) {
                                t.primary_key.clear();
                            }
                            t.uniques.retain(|u| !u.contains(&c));
                            t.indexes.retain(|i| !i.columns.contains(&c));
                            t.foreign_keys.retain(|f| !f.columns.contains(&c));
                        }
                    }
                    AlterTableOperation::RenameColumn {
                        old_column_name,
                        new_column_name,
                    } => renames.push((old_column_name.value, new_column_name.value)),
                    AlterTableOperation::RenameTable { table_name } => {
                        let n = match table_name {
                            sqlparser::ast::RenameTableNameKind::As(n)
                            | sqlparser::ast::RenameTableNameKind::To(n) => n,
                        };
                        new_name = Some(split_name(&n).1);
                    }
                    AlterTableOperation::DropConstraint { name, .. } => {
                        let n = name.value;
                        if n.ends_with("_pkey") {
                            t.primary_key.clear();
                        }
                        t.foreign_keys
                            .retain(|f| f.name.as_deref() != Some(n.as_str()));
                        if let Some(i) = t
                            .indexes
                            .iter()
                            .position(|i| i.name.as_deref() == Some(n.as_str()))
                        {
                            let idx = t.indexes.remove(i);
                            t.uniques.retain(|u| *u != idx.columns);
                        }
                    }
                    AlterTableOperation::AddConstraint { constraint, .. } => {
                        add_constraint(t, &constraint)
                    }
                    AlterTableOperation::AddColumn { column_def, .. } => {
                        if t.column(&column_def.name.value).is_none() {
                            add_column(t, &column_def);
                        }
                    }
                    // ALTER COLUMN ... SET DEFAULT nextval(...), OWNER TO...
                    AlterTableOperation::AlterColumn { column_name, op } => {
                        use sqlparser::ast::AlterColumnOperation as A;
                        if let Some(c) = t.columns.iter_mut().find(|c| c.name == column_name.value)
                        {
                            match op {
                                A::SetDefault { value } => c.default = Some(value.to_string()),
                                A::SetNotNull => c.nullable = false,
                                A::DropNotNull => c.nullable = true,
                                A::DropDefault => c.default = None,
                                A::SetDataType { data_type, .. } => {
                                    c.data_type = data_type.to_string()
                                }
                                _ => {}
                            }
                        }
                    }
                    other => ignore(
                        format!("ALTER TABLE {}", op_kind(&other)),
                        &other.to_string(),
                        false,
                    ),
                }
            }
            for (old, new) in renames {
                rename_column(&mut out.schema, &id, &old, &new);
            }
            if let Some(n) = new_name {
                let new_id = format!("{schema}.{n}");
                for t in &mut out.schema.tables {
                    if t.id() == id {
                        t.name = n.clone();
                    }
                    for f in &mut t.foreign_keys {
                        if f.ref_table == id {
                            f.ref_table = new_id.clone();
                        }
                    }
                }
            }
        }
        Statement::CreateIndex(CreateIndex {
            name,
            table_name,
            columns,
            unique,
            ..
        }) => {
            let (schema, tname) = split_name(&table_name);
            if let Some(t) = out.schema.table_mut(&schema, &tname) {
                let cols = index_columns(&columns);
                if unique {
                    t.uniques.push(
                        cols.iter()
                            .map(|c| c.strip_suffix(" DESC").unwrap_or(c).to_owned())
                            .collect(),
                    );
                }
                t.indexes.push(Index {
                    name: name.map(|n| split_name(&n).1),
                    columns: cols,
                    unique,
                });
            }
        }
        _ => {}
    }
}

fn op_kind(op: &AlterTableOperation) -> String {
    let s = op.to_string();
    s.split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase()
}

static FROM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(?:from|join)\s+((?:"[^"]+"|[A-Za-z_][\w$]*)(?:\.(?:"[^"]+"|[A-Za-z_][\w$]*))?)"#,
    )
    .expect("valid regex")
});

/// Tablas que lee una consulta (`public.orders`).
pub fn query_tables(query: &str) -> Vec<String> {
    let mut out: Vec<String> = FROM
        .captures_iter(query)
        .map(|c| {
            let parts: Vec<String> = c[1]
                .split('.')
                .map(|p| p.trim_matches('"').to_owned())
                .collect();
            match parts.as_slice() {
                [t] => format!("{DEFAULT_SCHEMA}.{t}"),
                [s, t] => format!("{s}.{t}"),
                _ => c[1].to_owned(),
            }
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// `ALTER TABLE [ONLY] t ALTER COLUMN c ADD GENERATED {ALWAYS|BY DEFAULT} AS IDENTITY (...)`.
static IDENTITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?is)^ALTER\s+TABLE\s+(?:ONLY\s+)?(\S+)\s+ALTER\s+COLUMN\s+(\S+)\s+ADD\s+GENERATED\s+(ALWAYS|BY\s+DEFAULT)\s+AS\s+IDENTITY"#,
    )
    .expect("valid regex")
});

/// `logs.log_lines` / `"x"` → (esquema, nombre).
fn name_of(s: &str) -> (String, String) {
    let parts: Vec<String> = s
        .split('.')
        .map(|p| p.trim_matches('"').to_owned())
        .collect();
    match parts.as_slice() {
        [t] => (DEFAULT_SCHEMA.to_owned(), t.clone()),
        [.., s, t] => (s.clone(), t.clone()),
        [] => (DEFAULT_SCHEMA.to_owned(), String::new()),
    }
}

/// El DDL de dentro de un bloque `DO $$ ... $$` (o `$tag$`): cada `CREATE`,
/// `ALTER` o `DROP` de tablas, tipos e índices, sin el `IF ... THEN` que lo
/// rodea. `None` si no es un `DO`.
pub fn do_block_ddl(text: &str) -> Option<Vec<String>> {
    static DO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)^\s*DO\s+(?:LANGUAGE\s+\w+\s+)?(\$[A-Za-z_]*\$)(.*)$")
            .expect("valid regex")
    });
    static DDL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)\b(CREATE\s+(?:UNIQUE\s+)?(?:TYPE|TABLE|INDEX)|ALTER\s+(?:TABLE|TYPE)|DROP\s+(?:TABLE|INDEX|TYPE))\b")
            .expect("valid regex")
    });
    let c = DO.captures(text)?;
    let tag = c.get(1)?.as_str();
    let rest = c.get(2)?.as_str();
    let body = rest.split(tag).next().unwrap_or(rest);
    Some(
        statements(body)
            .into_iter()
            .filter_map(|piece| {
                DDL.find(&piece)
                    .map(|m| piece[m.start()..].trim().to_owned())
            })
            .collect(),
    )
}
