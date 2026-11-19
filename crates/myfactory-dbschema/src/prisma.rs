//! `schema.prisma` → [`Schema`], con las tablas tal como las crea Prisma en
//! PostgreSQL (`prisma migrate`):
//!
//! - `model` → tabla (`@@map` / `@@schema`); cada campo escalar, una columna
//!   (`@map`), con el tipo de Prisma o el de `@db.*`; `?` = admite nulos.
//! - `@id` / `@@id`, `@unique` / `@@unique`, `@@index`.
//! - Un campo de relación con `@relation(fields: [...], references: [...])`
//!   es la FK (con `onDelete`); los de la otra punta no son columnas.
//! - `enum` → tipo enum (`@map` en sus valores, `@@map`, `@@schema`).
//! - `@default(...)`: `autoincrement()` (SERIAL), `now()`, literales, valores
//!   de enum y `dbgenerated("...")`. `uuid()` y `cuid()` los pone el cliente
//!   de Prisma, no la base de datos.

use std::collections::BTreeMap;

use crate::model::*;

#[derive(Debug, Clone, Default)]
struct Attr {
    name: String,
    /// Lo de dentro de los paréntesis, tal cual.
    args: String,
}

#[derive(Debug, Clone, Default)]
struct Field {
    name: String,
    ty: String,
    optional: bool,
    list: bool,
    attrs: Vec<Attr>,
}

#[derive(Debug, Clone, Default)]
struct Block {
    kind: String,
    name: String,
    fields: Vec<Field>,
    /// `@@...`.
    attrs: Vec<Attr>,
    /// Valores de un enum: (nombre, `@map`).
    values: Vec<(String, Option<String>)>,
}

/// Quita los comentarios `//` (fuera de las comillas).
fn strip_comment(line: &str) -> &str {
    let mut in_str = false;
    let b = line.as_bytes();
    for i in 0..b.len() {
        match b[i] {
            b'"' if i == 0 || b[i - 1] != b'\\' => in_str = !in_str,
            b'/' if !in_str && i + 1 < b.len() && b[i + 1] == b'/' => return &line[..i],
            _ => {}
        }
    }
    line
}

/// Los atributos de un trozo de línea: `@id @default(now()) @map("x")`.
fn attrs(s: &str, prefix: &str) -> Vec<Attr> {
    let mut out = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' && (prefix == "@" || (i + 1 < chars.len() && chars[i + 1] == '@')) {
            let start = i + prefix.len();
            let mut j = start;
            while j < chars.len()
                && (chars[j].is_alphanumeric() || chars[j] == '.' || chars[j] == '_')
            {
                j += 1;
            }
            let name: String = chars[start..j].iter().collect();
            let mut args = String::new();
            if j < chars.len() && chars[j] == '(' {
                let mut depth = 0;
                let mut in_str = false;
                let mut k = j;
                while k < chars.len() {
                    let c = chars[k];
                    if c == '"' && chars[k - 1] != '\\' {
                        in_str = !in_str;
                    }
                    if !in_str {
                        if c == '(' {
                            depth += 1;
                        } else if c == ')' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                    k += 1;
                }
                args = chars[j + 1..k.min(chars.len())].iter().collect();
                j = k + 1;
            }
            if !name.is_empty() {
                out.push(Attr { name, args });
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut cur: Option<Block> = None;
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if cur.is_none() {
            let mut w = line.split_whitespace();
            let (Some(kind), Some(name)) = (w.next(), w.next()) else {
                continue;
            };
            if line.ends_with('{') {
                cur = Some(Block {
                    kind: kind.to_owned(),
                    name: name.trim_end_matches('{').to_owned(),
                    ..Default::default()
                });
            }
            continue;
        }
        let b = cur.as_mut().expect("abierto");
        if line == "}" {
            out.push(cur.take().expect("abierto"));
            continue;
        }
        if line.starts_with("@@") {
            b.attrs.extend(attrs(line, "@@"));
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or_default().to_owned();
        let rest = parts.next().unwrap_or_default().trim();
        if b.kind == "enum" {
            let map = attrs(rest, "@")
                .into_iter()
                .find(|a| a.name == "map")
                .map(|a| unquote(&a.args));
            b.values.push((name, map));
            continue;
        }
        if b.kind != "model" && b.kind != "view" {
            continue;
        }
        let ty_token = rest.split_whitespace().next().unwrap_or_default();
        let optional = ty_token.ends_with('?');
        let list = ty_token.ends_with("[]");
        let ty = ty_token
            .trim_end_matches('?')
            .trim_end_matches("[]")
            .to_owned();
        b.fields.push(Field {
            name,
            ty,
            optional,
            list,
            attrs: attrs(&rest[ty_token.len()..], "@"),
        });
    }
    out
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    // `"x"` o `name: "x"`.
    let s = s
        .rsplit_once(':')
        .map(|(_, v)| v.trim())
        .filter(|_| !s.starts_with('"'))
        .unwrap_or(s);
    s.trim_matches('"').to_owned()
}

/// `[a, b]` → `["a", "b"]`.
fn list(s: &str) -> Vec<String> {
    s.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|x| {
            // `name(sort: Desc)` → `name`.
            x.trim()
                .split('(')
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned()
        })
        .filter(|x| !x.is_empty())
        .collect()
}

/// Argumento con nombre de un atributo: `fields: [a]`, `onDelete: Cascade`.
fn named<'a>(args: &'a str, key: &str) -> Option<&'a str> {
    let i = args.find(&format!("{key}:"))?;
    let rest = args[i + key.len() + 1..].trim_start();
    if rest.starts_with('[') {
        let end = rest.find(']')?;
        Some(&rest[..=end])
    } else {
        let end = rest.find(',').unwrap_or(rest.len());
        Some(rest[..end].trim())
    }
}

/// El primer argumento sin nombre (`@@id([a, b])`, `@@map("x")`).
fn positional(args: &str) -> &str {
    let a = args.trim();
    if a.starts_with('[') {
        a.find(']').map(|e| &a[..=e]).unwrap_or(a)
    } else {
        a.split(',').next().unwrap_or(a).trim()
    }
}

fn attr<'a>(attrs: &'a [Attr], name: &str) -> Option<&'a Attr> {
    attrs.iter().find(|a| a.name == name)
}

/// El tipo de PostgreSQL de un campo escalar.
fn pg_type(f: &Field, enums: &BTreeMap<String, (String, String)>, autoincrement: bool) -> String {
    if let Some(db) = f.attrs.iter().find(|a| a.name.starts_with("db.")) {
        let base = match &db.name[3..] {
            "VarChar" => "VARCHAR",
            "Char" => "CHAR",
            "Text" => "TEXT",
            "Uuid" => "UUID",
            "Timestamptz" => "TIMESTAMPTZ",
            "Timestamp" => "TIMESTAMP",
            "Date" => "DATE",
            "Time" => "TIME",
            "Timetz" => "TIMETZ",
            "Decimal" => "DECIMAL",
            "Money" => "MONEY",
            "Integer" => "INTEGER",
            "SmallInt" => "SMALLINT",
            "BigInt" => "BIGINT",
            "Real" => "REAL",
            "DoublePrecision" => "DOUBLE PRECISION",
            "Boolean" => "BOOLEAN",
            "JsonB" => "JSONB",
            "Json" => "JSON",
            "ByteA" => "BYTEA",
            "Inet" => "INET",
            "Citext" => "CITEXT",
            "Xml" => "XML",
            other => return format!("{}{}", other.to_uppercase(), if f.list { "[]" } else { "" }),
        };
        let args = if db.args.trim().is_empty() {
            String::new()
        } else {
            format!("({})", db.args.trim())
        };
        return format!("{base}{args}{}", if f.list { "[]" } else { "" });
    }
    let base = match f.ty.as_str() {
        "String" => "TEXT".to_owned(),
        "Int" if autoincrement => "SERIAL".to_owned(),
        "BigInt" if autoincrement => "BIGSERIAL".to_owned(),
        "Int" => "INTEGER".to_owned(),
        "BigInt" => "BIGINT".to_owned(),
        "Float" => "DOUBLE PRECISION".to_owned(),
        "Decimal" => "DECIMAL(65,30)".to_owned(),
        "Boolean" => "BOOLEAN".to_owned(),
        "DateTime" => "TIMESTAMP(3)".to_owned(),
        "Json" => "JSONB".to_owned(),
        "Bytes" => "BYTEA".to_owned(),
        other => match enums.get(other) {
            Some((schema, name)) => format!("\"{schema}\".\"{name}\""),
            None => "TEXT".to_owned(),
        },
    };
    format!("{base}{}", if f.list { "[]" } else { "" })
}

/// El `@default(...)` como expresión de SQL (None: no lo pone la BD).
fn pg_default(args: &str, f: &Field, enums: &BTreeMap<String, (String, String)>) -> Option<String> {
    let a = args.trim();
    if a.starts_with("autoincrement(")
        || a.starts_with("uuid(")
        || a.starts_with("cuid(")
        || a.starts_with("nanoid(")
        || a.starts_with("ulid(")
    {
        return None;
    }
    if a.starts_with("now(") {
        return Some("CURRENT_TIMESTAMP".into());
    }
    if let Some(inner) = a.strip_prefix("dbgenerated(") {
        let inner = inner.trim_end_matches(')').trim();
        return Some(unquote(inner).replace("\\\"", "\""));
    }
    if a.starts_with('"') {
        return Some(format!("'{}'", unquote(a).replace('\'', "''")));
    }
    // Una lista: Prisma solo admite `[]` y valores literales.
    if a.starts_with('[') {
        let inner = a.trim_start_matches('[').trim_end_matches(']').trim();
        let elem = pg_type(
            &Field {
                list: false,
                ..f.clone()
            },
            enums,
            false,
        );
        if inner.is_empty() {
            return Some(format!("ARRAY[]::{elem}[]"));
        }
        let items: Vec<String> = inner
            .split(',')
            .map(|x| {
                let x = x.trim();
                if x.starts_with('"') || enums.contains_key(&f.ty) {
                    format!("'{}'", unquote(x).replace('\'', "''"))
                } else {
                    x.to_owned()
                }
            })
            .collect();
        return Some(format!("ARRAY[{}]::{elem}[]", items.join(", ")));
    }
    if a == "true" || a == "false" || a.parse::<f64>().is_ok() {
        return Some(a.to_owned());
    }
    // Un valor de enum.
    if enums.contains_key(&f.ty) {
        return Some(format!("'{a}'"));
    }
    None
}

/// Lee un `schema.prisma`. Los avisos van en `Parsed::warnings`.
pub fn from_prisma(text: &str) -> crate::parse::Parsed {
    let blocks = blocks(text);
    let mut out = crate::parse::Parsed {
        schema: Schema {
            version: VERSION.into(),
            ..Default::default()
        },
        ..Default::default()
    };
    // El `provider` del bloque `datasource` (no el del `generator`).
    let provider = regex::Regex::new(r"(?s)datasource\s+\w+\s*\{([^}]*)\}")
        .expect("regex válida")
        .captures(text)
        .and_then(|c| {
            c[1].lines()
                .find(|l| l.trim_start().starts_with("provider"))
                .map(|l| unquote(l.split_once('=').map(|(_, v)| v).unwrap_or("")))
        })
        .unwrap_or_default();
    if !provider.is_empty() && provider != "postgresql" && provider != "postgres" {
        out.warnings.push(format!(
            "el datasource es {provider}: se leen los tipos como en PostgreSQL"
        ));
    }
    let schema_of = |attrs: &[Attr]| {
        attr(attrs, "schema")
            .map(|a| unquote(&a.args))
            .unwrap_or_else(|| DEFAULT_SCHEMA.to_owned())
    };
    // Enums: nombre de Prisma → (esquema, nombre en la BD).
    let mut enums: BTreeMap<String, (String, String)> = BTreeMap::new();
    for b in blocks.iter().filter(|b| b.kind == "enum") {
        let name = attr(&b.attrs, "map")
            .map(|a| unquote(&a.args))
            .unwrap_or_else(|| b.name.clone());
        let schema = schema_of(&b.attrs);
        enums.insert(b.name.clone(), (schema.clone(), name.clone()));
        out.schema.enums.push(EnumType {
            schema,
            name,
            values: b
                .values
                .iter()
                .map(|(v, m)| m.clone().unwrap_or_else(|| v.clone()))
                .collect(),
        });
    }
    let models: Vec<&Block> = blocks.iter().filter(|b| b.kind == "model").collect();
    // Modelo → (esquema, tabla) y campo → columna.
    let table_of: BTreeMap<&str, (String, String)> = models
        .iter()
        .map(|m| {
            (
                m.name.as_str(),
                (
                    schema_of(&m.attrs),
                    attr(&m.attrs, "map")
                        .map(|a| unquote(&a.args))
                        .unwrap_or_else(|| m.name.clone()),
                ),
            )
        })
        .collect();
    let column_of = |model: &Block, field: &str| -> String {
        model
            .fields
            .iter()
            .find(|f| f.name == field)
            .and_then(|f| attr(&f.attrs, "map"))
            .map(|a| unquote(&a.args))
            .unwrap_or_else(|| field.to_owned())
    };
    for m in &models {
        let (schema, name) = table_of[m.name.as_str()].clone();
        let mut t = Table {
            schema,
            name,
            ..Default::default()
        };
        for f in &m.fields {
            // Un campo de relación no es una columna (su FK, sí).
            if table_of.contains_key(f.ty.as_str()) {
                if let Some(rel) = attr(&f.attrs, "relation")
                    && let Some(fields) = named(&rel.args, "fields")
                {
                    let target = models.iter().find(|x| x.name == f.ty).expect("existe");
                    let (rs, rt) = &table_of[f.ty.as_str()];
                    t.foreign_keys.push(ForeignKey {
                        name: None,
                        columns: list(fields).iter().map(|c| column_of(m, c)).collect(),
                        ref_table: format!("{rs}.{rt}"),
                        ref_columns: named(&rel.args, "references")
                            .map(list)
                            .unwrap_or_default()
                            .iter()
                            .map(|c| column_of(target, c))
                            .collect(),
                        on_delete: named(&rel.args, "onDelete").map(|a| match a.trim() {
                            "Cascade" => "CASCADE".to_owned(),
                            "SetNull" => "SET NULL".to_owned(),
                            "Restrict" => "RESTRICT".to_owned(),
                            "NoAction" => "NO ACTION".to_owned(),
                            "SetDefault" => "SET DEFAULT".to_owned(),
                            other => other.to_uppercase(),
                        }),
                    });
                }
                continue;
            }
            if f.ty == "Unsupported" || f.ty.starts_with("Unsupported(") {
                out.warnings.push(format!(
                    "{}.{}: tipo Unsupported, como TEXT",
                    m.name, f.name
                ));
            }
            let column = column_of(m, &f.name);
            let default = attr(&f.attrs, "default");
            let autoincrement =
                default.is_some_and(|d| d.args.trim().starts_with("autoincrement("));
            if attr(&f.attrs, "id").is_some() {
                t.primary_key = vec![column.clone()];
            }
            if attr(&f.attrs, "unique").is_some() {
                t.uniques.push(vec![column.clone()]);
                t.indexes.push(Index {
                    name: Some(format!("{}_{}_key", t.name, column)),
                    columns: vec![column.clone()],
                    unique: true,
                });
            }
            t.columns.push(Column {
                name: column,
                data_type: pg_type(f, &enums, autoincrement),
                // Prisma crea las listas escalares sin NOT NULL.
                nullable: f.optional || f.list,
                default: default.and_then(|d| pg_default(&d.args, f, &enums)),
                comment: None,
            });
        }
        for a in &m.attrs {
            let cols = || -> Vec<String> {
                list(named(&a.args, "fields").unwrap_or_else(|| positional(&a.args)))
                    .iter()
                    .map(|c| column_of(m, c))
                    .collect()
            };
            match a.name.as_str() {
                "id" => t.primary_key = cols(),
                "unique" => {
                    let c = cols();
                    t.indexes.push(Index {
                        name: Some(format!("{}_{}_key", t.name, c.join("_"))),
                        columns: c.clone(),
                        unique: true,
                    });
                    t.uniques.push(c);
                }
                "index" => {
                    let c = cols();
                    t.indexes.push(Index {
                        name: Some(format!("{}_{}_idx", t.name, c.join("_"))),
                        columns: c,
                        unique: false,
                    });
                }
                _ => {}
            }
        }
        out.schema.tables.push(t);
    }
    for b in blocks.iter().filter(|b| b.kind == "view") {
        out.schema.views.push(View {
            schema: schema_of(&b.attrs),
            name: attr(&b.attrs, "map")
                .map(|a| unquote(&a.args))
                .unwrap_or_else(|| b.name.clone()),
            materialized: false,
            reads: Vec::new(),
        });
    }
    out.statements = models.len() + out.schema.enums.len();
    out.schema.tables.sort_by_key(Table::id);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = r#"
generator client {
  provider = "prisma-client-js"
}

datasource db {
  provider = "postgresql"
  url      = env("DATABASE_URL")
}

enum Role {
  ADMIN
  USER  @map("user")
  @@map("roles")
}

/// Un usuario.
model User {
  id        String   @id @default(uuid()) @db.Uuid
  email     String   @unique // en minúsculas
  role      Role     @default(USER)
  createdAt DateTime @default(now()) @map("created_at") @db.Timestamptz(6)
  posts     Post[]
  tags      String[]
  scopes    Role[]   @default([ADMIN])
  @@map("auth_users")
}

model Post {
  id       Int     @id @default(autoincrement())
  title    String? @db.VarChar(200)
  authorId String  @map("author_id") @db.Uuid
  author   User    @relation(fields: [authorId], references: [id], onDelete: Cascade)
  meta     Json    @default("{}")
  @@unique([authorId, title])
  @@index([title(sort: Desc)])
}

model Tag {
  postId Int
  name   String
  @@id([postId, name])
}
"#;

    #[test]
    fn reads_models_relations_and_enums() {
        let p = from_prisma(SCHEMA);
        let s = &p.schema;
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        let ids: Vec<String> = s.tables.iter().map(Table::id).collect();
        assert_eq!(ids, ["public.Post", "public.Tag", "public.auth_users"]);
        let u = s.table("public.auth_users").unwrap();
        assert_eq!(u.primary_key, ["id"]);
        assert_eq!(u.column("id").unwrap().data_type, "UUID");
        assert_eq!(u.column("id").unwrap().default, None);
        assert_eq!(u.column("created_at").unwrap().data_type, "TIMESTAMPTZ(6)");
        assert_eq!(
            u.column("created_at").unwrap().default.as_deref(),
            Some("CURRENT_TIMESTAMP")
        );
        assert_eq!(u.column("role").unwrap().data_type, "\"public\".\"roles\"");
        assert_eq!(u.column("role").unwrap().default.as_deref(), Some("'USER'"));
        assert_eq!(u.column("tags").unwrap().data_type, "TEXT[]");
        assert!(u.column("tags").unwrap().nullable);
        assert!(u.column("posts").is_none());
        assert_eq!(
            u.column("scopes").unwrap().default.as_deref(),
            Some("ARRAY['ADMIN']::\"public\".\"roles\"[]")
        );
        assert!(u.uniques.contains(&vec!["email".to_owned()]));
        let post = s.table("public.Post").unwrap();
        assert_eq!(post.column("id").unwrap().data_type, "SERIAL");
        assert!(post.column("title").unwrap().nullable);
        assert_eq!(post.column("title").unwrap().data_type, "VARCHAR(200)");
        assert_eq!(post.foreign_keys.len(), 1);
        let fk = &post.foreign_keys[0];
        assert_eq!(fk.columns, ["author_id"]);
        assert_eq!(fk.ref_table, "public.auth_users");
        assert_eq!(fk.ref_columns, ["id"]);
        assert_eq!(fk.on_delete.as_deref(), Some("CASCADE"));
        assert_eq!(
            post.column("meta").unwrap().default.as_deref(),
            Some("'{}'")
        );
        assert!(
            post.uniques
                .contains(&vec!["author_id".to_owned(), "title".to_owned()])
        );
        assert!(
            post.indexes
                .iter()
                .any(|i| i.columns == ["title"] && !i.unique)
        );
        assert_eq!(
            s.table("public.Tag").unwrap().primary_key,
            ["postId", "name"]
        );
        assert_eq!(s.enums[0].name, "roles");
        assert_eq!(s.enums[0].values, ["ADMIN", "user"]);
    }

    #[test]
    fn rendered_ddl_is_valid_sql() {
        let s = from_prisma(SCHEMA).schema;
        let ddl = crate::schema_ddl(&s, "schema.prisma");
        let again = crate::parse(&ddl);
        assert!(again.warnings.is_empty(), "{:?}\n{ddl}", again.warnings);
        assert_eq!(again.schema.tables.len(), 3, "{ddl}");
        assert_eq!(
            again.schema.table("public.Post").unwrap().foreign_keys[0].ref_table,
            "public.auth_users"
        );
        assert!(
            again.ignored.iter().all(|i| !i.unparsed),
            "{:?}\n{ddl}",
            again.ignored
        );
    }
}
