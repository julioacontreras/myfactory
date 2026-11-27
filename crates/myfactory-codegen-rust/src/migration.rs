//! Migración de datos de la base de datos legacy a la de un servicio
//! generado: un `INSERT ... SELECT` por término con tabla legacy.
//!
//! - El origen es la tabla del término (`table` en el vocabulario) y cada
//!   atributo sale de su `column`. La BD legacy `<bd>` se lee como el
//!   esquema `legacy__<bd>` (las tablas de `public`) o `legacy__<bd>__<esquema>`
//!   (las de otro), por ejemplo con `postgres_fdw` e `IMPORT FOREIGN SCHEMA`:
//!   un servicio puede recibir datos de varias BD legacy a la vez.
//! - `_key` es la clave primaria legacy como texto (las compuestas, unidas
//!   con `:`), así los `ref` (`<atributo>_key`) son la FK legacy como texto.
//! - Los valores se convierten al tipo de la columna generada; los enums, a
//!   minúsculas (rules/v1 los escribe en snake_case); un valor obligatorio
//!   que llega nulo toma el valor por defecto de la columna.
//! - En orden de dependencias (los `ref` primero) y repetible: lo que ya
//!   está (`_key`) no se vuelve a copiar.
//! - Los `ref` no van en el `INSERT`: al final, un `UPDATE` por `ref` los
//!   rellena solo donde llevan a una fila del servicio y siguen vacíos. Una
//!   fila legacy que apunta a algo que no está (o a un término que se ignoró)
//!   se migra sin la referencia en vez de hacer fallar el script; `refs`
//!   cuenta esas filas y sabe quitarlas, si se pide.
//!
//! Lo que no se puede sacar solo (un término sin tabla, un atributo sin
//! columna, una lista de `ref`, una FK compuesta) va en `pending`.
//!
//! `checks`: por cada término migrado, una consulta que cuenta las filas de
//! su tabla legacy y las del servicio, para comprobar después de migrar que
//! no se ha perdido ninguna (las usa la validación con los datos reales).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use myfactory_ir::{Ir, IrType, TypeDef};
use myfactory_rules::Vocabulary;

use crate::names::crate_name;
use crate::pg::{q, sql_default, sql_type};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Migration {
    pub sql: String,
    /// `término ← esquema.tabla (n columnas)`.
    pub mapped: Vec<String>,
    /// Lo que hay que migrar a mano.
    pub pending: Vec<String>,
    /// Recuentos que deben coincidir después de migrar.
    pub checks: Vec<RowCheck>,
    /// Las referencias que rellena el script, para contar las filas que se
    /// quedaron sin ella.
    pub refs: Vec<RefCheck>,
}

/// Las filas de una tabla legacy y las de su término en el servicio.
#[derive(Debug, Clone, PartialEq)]
pub struct RowCheck {
    pub term: String,
    /// `public.orders`.
    pub legacy_table: String,
    /// Devuelve una fila con `legacy` y `service` (bigint).
    pub query: String,
}

impl Migration {
    /// `migration/<módulo>.checks.json`: `{"checks": [{term, legacy_table,
    /// query}], "refs": [RefCheck]}`.
    pub fn checks_json(&self) -> String {
        let checks: Vec<serde_json::Value> = self
            .checks
            .iter()
            .map(|c| {
                serde_json::json!({
                    "term": c.term,
                    "legacy_table": c.legacy_table,
                    "query": c.query,
                })
            })
            .collect();
        let mut s = serde_json::to_string_pretty(
            &serde_json::json!({ "checks": checks, "refs": self.refs }),
        )
        .expect("JSON válido");
        s.push('\n');
        s
    }
}

/// Esquema en el que se lee el esquema `schema` de la BD legacy `db` (está
/// en dbschema, que también migra).
pub use myfactory_dbschema::migrate::legacy_schema;
use myfactory_dbschema::migrate::{ORPHAN_SAMPLE, RefCheck};

fn cast(ty: &IrType) -> String {
    match ty {
        IrType::List(e) => format!("{}[]", sql_type(e)),
        ty => sql_type(ty).to_owned(),
    }
}

/// Términos con tabla en orden: cada uno después de los que referencia.
fn order<'a>(types: &[&'a TypeDef]) -> Vec<&'a TypeDef> {
    let names: BTreeSet<&str> = types.iter().map(|t| t.term.as_str()).collect();
    let deps: BTreeMap<&str, BTreeSet<&str>> = types
        .iter()
        .map(|t| {
            let d = t
                .fields
                .iter()
                .filter_map(|f| match &f.ty {
                    IrType::Ref(r) if names.contains(r.as_str()) && *r != t.term => {
                        Some(r.as_str())
                    }
                    _ => None,
                })
                .collect();
            (t.term.as_str(), d)
        })
        .collect();
    let mut done: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::new();
    while out.len() < types.len() {
        let ready: Vec<&TypeDef> = types
            .iter()
            .copied()
            .filter(|t| {
                !done.contains(t.term.as_str())
                    && deps[t.term.as_str()].iter().all(|d| done.contains(d))
            })
            .collect();
        let next = if ready.is_empty() {
            // Ciclo: el primero que falte (sus `ref` a los demás quedan nulos
            // si aún no están: ON DELETE SET NULL no ayuda aquí).
            types
                .iter()
                .copied()
                .filter(|t| !done.contains(t.term.as_str()))
                .take(1)
                .collect()
        } else {
            ready
        };
        for t in next {
            done.insert(t.term.as_str());
            out.push(t);
        }
    }
    out
}

/// La migración del módulo `ir` desde la BD legacy `db` (su schema,
/// `legacy`). Vacío `db`: el esquema `legacy`, como con una sola BD.
pub fn migration_sql(
    ir: &Ir,
    vocabulary: &Vocabulary,
    legacy: &myfactory_dbschema::Schema,
    db: &str,
) -> Migration {
    let public = q(&legacy_schema(db, "public"));
    let from = if db.is_empty() { "legacy" } else { db };
    let schema = q(&crate_name(&ir.module));
    let mut m = Migration::default();
    let mut fixups: Vec<String> = Vec::new();
    let mut with_table: Vec<&TypeDef> = Vec::new();
    for t in &ir.types {
        let Some(term) = vocabulary.terms.iter().find(|x| x.id == t.term) else {
            continue;
        };
        match &term.table {
            Some(id) if legacy.table(id).is_some() => with_table.push(t),
            Some(id) => m.pending.push(format!(
                "{}: la tabla {id} no está en el schema legacy",
                t.term
            )),
            None => m.pending.push(format!(
                "{}: sin tabla legacy (sus datos, a mano o nuevos)",
                t.term
            )),
        }
    }
    let _ = writeln!(
        m.sql,
        "-- Generado por myfactory desde el vocabulario de {module} y el schema legacy {from}.\n\
         -- Copia los datos de la base de datos legacy {from} a la del servicio {module}.\n\
         -- La BD legacy se lee como el esquema {public} (sus tablas de public), por ejemplo:\n\
         --   CREATE EXTENSION IF NOT EXISTS postgres_fdw;\n\
         --   CREATE SERVER {public} FOREIGN DATA WRAPPER postgres_fdw OPTIONS (host '...', dbname '...');\n\
         --   CREATE USER MAPPING FOR CURRENT_USER SERVER {public} OPTIONS (user '...', password '...');\n\
         --   CREATE SCHEMA {public}; IMPORT FOREIGN SCHEMA public FROM SERVER {public} INTO {public};\n\
         -- Antes: el servicio ha creado sus tablas (src/generated/schema.sql). Se puede repetir.\n\n\
         BEGIN;\n",
        module = ir.module
    );
    for t in order(&with_table) {
        let term = vocabulary
            .terms
            .iter()
            .find(|x| x.id == t.term)
            .expect("está");
        let lt = legacy
            .table(term.table.as_deref().unwrap_or_default())
            .expect("comprobada");
        let src = format!("{}.{}", q(&legacy_schema(db, &lt.schema)), q(&lt.name));
        let key = match lt.primary_key.as_slice() {
            [] => {
                m.pending.push(format!(
                    "{}: {} no tiene clave primaria; no se sabe qué fila es cuál",
                    t.term,
                    lt.id()
                ));
                continue;
            }
            [one] => format!("l.{}::text", q(one)),
            many => format!(
                "concat_ws(':', {})",
                many.iter()
                    .map(|c| format!("l.{}::text", q(c)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let mut cols = vec![q("_key")];
        let mut vals = vec![key];
        for f in &t.fields {
            let attr = term.attributes.iter().find(|a| a.id == f.name);
            let column = attr.and_then(|a| a.column.as_deref());
            let list_of_refs = matches!(&f.ty, IrType::List(e) if matches!(**e, IrType::Ref(_)));
            if list_of_refs {
                m.pending.push(format!(
                    "{}.{}: lista de referencias (tabla {}__{}): a mano",
                    t.term, f.name, t.term, f.name
                ));
                continue;
            }
            let Some(column) = column else {
                // El `id` sin columna es la clave legacy, como `_key`.
                if f.name == myfactory_rules::ID_ATTRIBUTE && f.ty == IrType::String {
                    cols.push(q(&f.name));
                    vals.push(vals[0].clone());
                    continue;
                }
                if !f.optional {
                    m.pending.push(format!(
                        "{}.{}: sin columna legacy; toma el valor por defecto",
                        t.term, f.name
                    ));
                }
                continue;
            };
            if lt.column(column).is_none() {
                m.pending.push(format!(
                    "{}.{}: la columna {column} no está en {}",
                    t.term,
                    f.name,
                    lt.id()
                ));
                continue;
            }
            let src_col = format!("l.{}", q(column));
            if let IrType::Ref(to) = &f.ty {
                let (fixup, check) = reference(RefSql {
                    schema: &schema,
                    term: &t.term,
                    attribute: &f.name,
                    target: to,
                    src: &src,
                    key: &vals[0],
                    legacy_table: lt.id(),
                    column,
                });
                fixups.push(fixup);
                m.refs.push(check);
                continue;
            }
            let (target, value) = match &f.ty {
                IrType::Enum(_) => (f.name.clone(), format!("lower({src_col}::text)")),
                ty => (f.name.clone(), format!("{src_col}::{}", cast(ty))),
            };
            let value = if !f.optional && !matches!(f.ty, IrType::List(_)) {
                format!("COALESCE({value}, {})", sql_default(ir, &f.ty))
            } else {
                value
            };
            cols.push(q(&target));
            vals.push(value);
        }
        m.mapped.push(format!(
            "{} ← {} ({} columnas)",
            t.term,
            lt.id(),
            cols.len() - 1
        ));
        m.checks.push(RowCheck {
            term: t.term.clone(),
            legacy_table: lt.id(),
            query: format!(
                "SELECT (SELECT count(*) FROM {src}) AS legacy, \
                 (SELECT count(*) FROM {schema}.{}) AS service",
                q(&t.term)
            ),
        });
        let _ = writeln!(
            m.sql,
            "\n-- {} ← {}\nINSERT INTO {schema}.{} ({})\nSELECT {}\nFROM {src} AS l\nON CONFLICT ({}) DO NOTHING;",
            t.term,
            lt.id(),
            q(&t.term),
            cols.join(", "),
            vals.join(",\n       "),
            q("_key")
        );
    }
    if !fixups.is_empty() {
        m.sql.push_str(
            "\n-- Referencias: solo las que llevan a una fila del servicio. Las demás se quedan\n\
             -- vacías; Migrar dice cuántas son y puede quitar esas filas.\n",
        );
        for f in &fixups {
            m.sql.push_str(f);
        }
    }
    m.sql.push_str("\nCOMMIT;\n");
    m
}

/// Lo que hace falta para el SQL de un `ref`.
struct RefSql<'a> {
    /// El esquema del servicio, ya entre comillas.
    schema: &'a str,
    term: &'a str,
    attribute: &'a str,
    target: &'a str,
    /// La tabla legacy, ya entre comillas (se lee como `l`).
    src: &'a str,
    /// El `_key` de la fila, de `l`.
    key: &'a str,
    legacy_table: String,
    column: &'a str,
}

/// El `UPDATE` que rellena un `ref` y su [`RefCheck`].
fn reference(r: RefSql<'_>) -> (String, RefCheck) {
    let RefSql {
        schema,
        term,
        attribute,
        target,
        src,
        key,
        ..
    } = r;
    let col = format!("l.{}", q(r.column));
    let svc_col = q(&format!("{attribute}_key"));
    let table = format!("{schema}.{}", q(term));
    let target_table = format!("{schema}.{}", q(target));
    let exists = format!(
        "SELECT 1 FROM {target_table} AS r WHERE r.{} = {col}::text",
        q("_key")
    );
    let fixup = format!(
        "\n-- {term}.{attribute} → {target}\nUPDATE {table} AS s\nSET {svc_col} = {col}::text\n\
         FROM {src} AS l\nWHERE s.{k} = {key} AND s.{svc_col} IS NULL AND {col} IS NOT NULL\n  \
         AND EXISTS ({exists});\n",
        k = q("_key"),
    );
    let query = format!(
        "SELECT count(*) AS orphans, \
         (array_agg({key} ORDER BY {key}))[1:{ORPHAN_SAMPLE}] AS keys, \
         (array_agg({col}::text ORDER BY {key}))[1:{ORPHAN_SAMPLE}] AS refs \
         FROM {src} AS l WHERE {col} IS NOT NULL AND NOT EXISTS ({exists})"
    );
    let delete = format!(
        "DELETE FROM {table} AS s USING {src} AS l \
         WHERE s.{k} = {key} AND s.{svc_col} IS NULL AND {col} IS NOT NULL \
         AND NOT EXISTS ({exists})",
        k = q("_key"),
    );
    (
        fixup,
        RefCheck {
            term: term.to_owned(),
            attribute: attribute.to_owned(),
            target: target.to_owned(),
            legacy_table: r.legacy_table,
            legacy_column: r.column.to_owned(),
            query,
            delete,
        },
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn set(vocabulary: serde_json::Value) -> myfactory_rules::RuleSet {
        let files = BTreeMap::from([("vocabulary.json".to_owned(), vocabulary.to_string())]);
        let (s, issues) = myfactory_rules::RuleSet::parse(&files);
        assert!(issues.is_empty(), "{issues:?}");
        s
    }

    #[test]
    fn inserts_in_order_with_casts_and_defaults() {
        let legacy = myfactory_dbschema::parse(
            "CREATE TYPE public.order_status AS ENUM ('DRAFT', 'CONFIRMED');
             CREATE TABLE public.customers (id bigint PRIMARY KEY, email text);
             CREATE TABLE public.orders (id bigint PRIMARY KEY, customer_id bigint REFERENCES public.customers(id),
               total numeric(12,2), status public.order_status NOT NULL);
             CREATE TABLE public.lines (order_id bigint, pos int, PRIMARY KEY (order_id, pos));",
        )
        .schema;
        let tr = serde_json::json!([{"file": "legacy/x", "line": 1}]);
        let s = set(serde_json::json!({"version": "rules/v1", "terms": [
            {"id": "order", "name": "Pedido", "table": "public.orders", "attributes": [
                {"id": "customer", "type": "ref", "ref": "customer", "column": "customer_id"},
                {"id": "total", "type": "decimal", "required": true, "column": "total"},
                {"id": "status", "type": "enum", "values": ["draft", "confirmed"], "required": true, "column": "status"},
                {"id": "notes", "type": "string", "required": true}
            ], "trace": tr, "confidence": "high", "status": "extracted"},
            {"id": "customer", "name": "Cliente", "table": "public.customers", "attributes": [
                {"id": "email", "type": "string", "column": "email"}
            ], "trace": tr, "confidence": "high", "status": "extracted"},
            {"id": "line", "name": "Línea", "table": "public.lines", "attributes": [
                {"id": "pos", "type": "integer", "column": "pos"}
            ], "trace": tr, "confidence": "high", "status": "extracted"},
            {"id": "coupon", "name": "Cupón", "attributes": [], "trace": tr, "confidence": "high", "status": "extracted"}
        ]}));
        let ir = myfactory_ir::lower("tienda-pedidos", &s).unwrap();
        let m = migration_sql(&ir, s.vocabulary.as_ref().unwrap(), &legacy, "");
        let sql = &m.sql;
        // Con nombre de BD, sus tablas en su propio esquema.
        let named = migration_sql(&ir, s.vocabulary.as_ref().unwrap(), &legacy, "erp");
        assert!(
            named.sql.contains("FROM \"legacy__erp\".\"orders\" AS l"),
            "{}",
            named.sql
        );
        // Los clientes antes que los pedidos (el pedido los referencia).
        assert!(
            sql.find("INSERT INTO \"tienda_pedidos\".\"customer\"")
                .unwrap()
                < sql
                    .find("INSERT INTO \"tienda_pedidos\".\"order\"")
                    .unwrap(),
            "{sql}"
        );
        // El ref no va en el INSERT: se rellena al final, si lleva a algo.
        assert!(
            sql.contains(
                "INSERT INTO \"tienda_pedidos\".\"order\" (\"_key\", \"total\", \"status\")"
            ),
            "{sql}"
        );
        assert!(sql.contains("SELECT l.\"id\"::text"), "{sql}");
        let update = sql
            .find("UPDATE \"tienda_pedidos\".\"order\" AS s\nSET \"customer_key\" = l.\"customer_id\"::text")
            .expect(sql);
        assert!(update > sql.rfind("INSERT INTO").unwrap(), "{sql}");
        assert!(
            sql.contains("AND EXISTS (SELECT 1 FROM \"tienda_pedidos\".\"customer\" AS r WHERE r.\"_key\" = l.\"customer_id\"::text)"),
            "{sql}"
        );
        assert_eq!(m.refs.len(), 1, "{:?}", m.refs);
        let r = &m.refs[0];
        assert_eq!(r.id(), "order.customer");
        assert_eq!(
            (r.target.as_str(), r.legacy_column.as_str()),
            ("customer", "customer_id")
        );
        assert!(r.query.contains("NOT EXISTS"), "{}", r.query);
        assert!(
            r.delete
                .starts_with("DELETE FROM \"tienda_pedidos\".\"order\" AS s"),
            "{}",
            r.delete
        );
        assert!(sql.contains("COALESCE(l.\"total\"::numeric, 0)"), "{sql}");
        assert!(
            sql.contains("COALESCE(lower(l.\"status\"::text), 'draft')"),
            "{sql}"
        );
        assert!(sql.contains("FROM \"legacy\".\"orders\" AS l"), "{sql}");
        assert!(
            sql.contains("concat_ws(':', l.\"order_id\"::text, l.\"pos\"::text)"),
            "{sql}"
        );
        assert!(sql.contains("ON CONFLICT (\"_key\") DO NOTHING;"), "{sql}");
        assert!(sql.trim_end().ends_with("COMMIT;"));
        assert_eq!(m.mapped.len(), 3, "{:?}", m.mapped);
        // Un recuento por término migrado, legacy contra servicio.
        assert_eq!(m.checks.len(), 3);
        let order = m.checks.iter().find(|c| c.term == "order").unwrap();
        assert_eq!(order.legacy_table, "public.orders");
        assert_eq!(
            order.query,
            "SELECT (SELECT count(*) FROM \"legacy\".\"orders\") AS legacy, \
             (SELECT count(*) FROM \"tienda_pedidos\".\"order\") AS service"
        );
        let json: serde_json::Value = serde_json::from_str(&m.checks_json()).unwrap();
        assert_eq!(json["checks"].as_array().unwrap().len(), 3);
        assert_eq!(json["refs"][0]["term"], "order");
        assert!(
            m.pending
                .iter()
                .any(|p| p.starts_with("order.notes: sin columna")),
            "{:?}",
            m.pending
        );
        assert!(
            m.pending.iter().any(|p| p.starts_with("coupon: sin tabla")),
            "{:?}",
            m.pending
        );
    }

    #[test]
    fn legacy_schema_per_database() {
        assert_eq!(legacy_schema("", "public"), "legacy");
        assert_eq!(legacy_schema("", "billing"), "legacy_billing");
        assert_eq!(legacy_schema("erp", "public"), "legacy__erp");
        assert_eq!(legacy_schema("erp", "billing"), "legacy__erp__billing");
    }
}
