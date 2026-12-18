//! Bases de datos del legacy en el grafo, para que los agentes sepan qué
//! tablas hay, de qué servicio es cada una y qué FKs cruzan de un servicio a
//! otro sin leer ni parsear el DDL.
//!
//! Modelo (de `databases/<nombre>/`, ver [`crate::databases`]):
//! - `(:Database {id = <nombre>, name, path = databases/<nombre>})`.
//! - `(:Table {id = <nombre>:<schema>.<tabla>, key = <schema>.<tabla>, name,
//!   schema, db, path, columns, primary_key, references, owner, status,
//!   confidence, reason})`. `owner`, `status`, `confidence` y `reason` salen
//!   del reparto (`split.json`); sin reparto, vacíos. `columns` y
//!   `references` son listas de texto para leerlas de un vistazo.
//! - `(:Database)-[:HAS]->(:Table)` y `(:File)-[:DEFINES]->(:Table)` desde
//!   `schema.sql`.
//! - `(:Table)-[:REFERENCES {columns, ref_columns, on_delete, cross}]->(:Table)`
//!   por cada FK; `cross` si las dos tablas son de servicios distintos.
//! - `(:Module {name})-[:OWNS]->(:Table)` y
//!   `(:Module)-[:READS|WRITES {count}]->(:Table)` según el reparto (lo que
//!   el código legacy de cada módulo hace con la tabla).
//! - `(:Term)-[:STORED_IN]->(:Table)` desde el `table` de cada término del
//!   vocabulario ([`link_terms`]).
//! - `(:Table)-[:LINKED_TO {by}]->(:Term)` desde el enlace revisado (en
//!   Postgres, ver [`crate::links`]): de qué término de qué módulo es la
//!   tabla legacy. Va en `linked_module`, `linked_term` y `linked_by` de la
//!   tabla, y [`link_terms`] pone la relación (así sobrevive a que se rehagan
//!   las reglas).
//!
//! Se reescribe entero cada vez que cambia `schema.sql` o `split.json` (git
//! es la fuente de verdad: lo que no se puede leer se salta). Al guardar el
//! enlace, que no pasa por git, solo se rehace lo enlazado ([`set_links`]).

use std::collections::BTreeSet;

use anyhow::Context;
use myfactory_dbschema::{Schema, Split};
use mygraph_client::{Client, Value};

use crate::codegraph::{map, params, run_batches, s};
use crate::databases::{DATABASES_DIR, SCHEMA_FILE, SPLIT_FILE};

pub const SCHEMA: &[&str] = &[
    "CREATE CONSTRAINT IF NOT EXISTS FOR (x:Database) REQUIRE x.id IS UNIQUE",
    "CREATE CONSTRAINT IF NOT EXISTS FOR (x:Table) REQUIRE x.id IS UNIQUE",
    "CREATE CONSTRAINT IF NOT EXISTS FOR (x:Module) REQUIRE x.name IS UNIQUE",
    "CREATE INDEX IF NOT EXISTS FOR (x:Table) ON (x.path)",
    "CREATE INDEX IF NOT EXISTS FOR (x:Table) ON (x.key)",
    "CREATE INDEX IF NOT EXISTS FOR (x:Term) ON (x.table)",
];

/// Bases de datos cuyo `schema.sql` o `split.json` aparece entre `changed`.
pub fn databases_in(changed: &[String]) -> Vec<String> {
    let set: BTreeSet<String> = changed
        .iter()
        .filter_map(|p| {
            let mut parts = p.split('/');
            (parts.next()? == DATABASES_DIR).then_some(())?;
            let name = parts.next()?;
            let file = parts.next()?;
            (parts.next().is_none() && [SCHEMA_FILE, SPLIT_FILE].contains(&file))
                .then(|| name.to_owned())
        })
        .collect();
    set.into_iter().collect()
}

/// Como lo escribe `split.json` (`read_only`, `high`).
fn json_name(v: impl serde::Serialize) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Filas que se escriben para una base de datos.
#[derive(Default, Debug)]
pub struct DbPlan {
    pub name: String,
    /// `None`: no hay `schema.sql` (se borró); el plan solo borra.
    pub database: Option<Value>,
    pub tables: Vec<Value>,
    pub modules: Vec<Value>,
    /// (consulta, filas) de cada tipo de relación.
    pub edges: Vec<(&'static str, Vec<Value>)>,
}

impl DbPlan {
    /// `schema_sql`: el contenido de `schema.sql` (`None` si no está);
    /// `split_json`: el de `split.json`, si lo hay y se puede leer; `link`: el
    /// enlace guardado de la base de datos.
    pub fn new(
        name: &str,
        schema_sql: Option<&str>,
        split_json: Option<&str>,
        link: Option<&myfactory_dbschema::Link>,
    ) -> Self {
        let mut plan = Self {
            name: name.to_owned(),
            ..Default::default()
        };
        let Some(sql) = schema_sql else {
            return plan;
        };
        let schema: Schema = myfactory_dbschema::parse(sql).schema;
        let split: Option<Split> = split_json.and_then(|t| serde_json::from_str(t).ok());
        let path = format!("{DATABASES_DIR}/{name}");
        let file = format!("{path}/{SCHEMA_FILE}");
        let id = |table: &str| format!("{name}:{table}");
        let known: BTreeSet<String> = schema.tables.iter().map(|t| t.id()).collect();
        let owner = |table: &str| {
            split
                .as_ref()
                .and_then(|sp| sp.owner_of(table))
                .unwrap_or_default()
                .to_owned()
        };

        plan.database = Some(map([
            ("id", s(name)),
            ("name", s(name)),
            ("path", s(&path)),
            ("file", s(&file)),
        ]));

        let mut references = Vec::new();
        for t in &schema.tables {
            let key = t.id();
            let from = owner(&key);
            let split_row = split
                .as_ref()
                .and_then(|sp| sp.tables.iter().find(|x| x.table == key));
            let linked = link.and_then(|l| l.table(&key));
            let columns: Vec<Value> = t
                .columns
                .iter()
                .map(|c| {
                    let null = if c.nullable { "" } else { " NOT NULL" };
                    s(format!("{} {}{null}", c.name, c.data_type))
                })
                .collect();
            let mut refs_text = Vec::new();
            for fk in &t.foreign_keys {
                let to = owner(&fk.ref_table);
                let cross = !from.is_empty() && !to.is_empty() && from != to;
                let svc = if to.is_empty() {
                    String::new()
                } else if cross {
                    format!(" [{to}, otro servicio]")
                } else {
                    format!(" [{to}]")
                };
                refs_text.push(s(format!(
                    "{} → {}{svc}",
                    fk.columns.join(", "),
                    fk.ref_table
                )));
                if known.contains(&fk.ref_table) {
                    references.push(map([
                        ("from", s(id(&key))),
                        ("to", s(id(&fk.ref_table))),
                        ("columns", s(fk.columns.join(","))),
                        ("ref_columns", s(fk.ref_columns.join(","))),
                        ("on_delete", s(fk.on_delete.clone().unwrap_or_default())),
                        ("cross", Value::Boolean(cross)),
                    ]));
                }
            }
            plan.tables.push(map([
                ("id", s(id(&key))),
                ("key", s(&key)),
                ("name", s(&t.name)),
                ("schema", s(&t.schema)),
                ("db", s(name)),
                ("path", s(&path)),
                ("file", s(&file)),
                ("columns", Value::List(columns)),
                (
                    "primary_key",
                    Value::List(t.primary_key.iter().map(s).collect()),
                ),
                ("references", Value::List(refs_text)),
                ("comment", s(t.comment.clone().unwrap_or_default())),
                ("owner", s(&from)),
                (
                    "status",
                    s(split_row.map(|r| json_name(r.status)).unwrap_or_default()),
                ),
                (
                    "confidence",
                    s(split_row
                        .map(|r| json_name(r.confidence))
                        .unwrap_or_default()),
                ),
                (
                    "reason",
                    s(split_row.map(|r| r.reason.clone()).unwrap_or_default()),
                ),
                (
                    "linked_module",
                    s(linked.map(|l| l.module.clone()).unwrap_or_default()),
                ),
                (
                    "linked_term",
                    s(linked.map(|l| l.term.clone()).unwrap_or_default()),
                ),
                (
                    "linked_by",
                    s(linked.map(|l| l.by.clone()).unwrap_or_default()),
                ),
            ]));
        }

        let mut owns = Vec::new();
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        let mut modules = BTreeSet::new();
        for row in split.iter().flat_map(|sp| &sp.tables) {
            if !known.contains(&row.table) {
                continue;
            }
            let to = s(id(&row.table));
            if let Some(o) = &row.owner {
                modules.insert(o.clone());
                owns.push(map([("from", s(o)), ("to", to.clone())]));
            }
            for (m, counts) in &row.usage {
                modules.insert(m.clone());
                if counts.reads > 0 {
                    reads.push(map([
                        ("from", s(m)),
                        ("to", to.clone()),
                        ("count", Value::Integer(counts.reads.into())),
                    ]));
                }
                if counts.writes > 0 {
                    writes.push(map([
                        ("from", s(m)),
                        ("to", to.clone()),
                        ("count", Value::Integer(counts.writes.into())),
                    ]));
                }
            }
        }
        plan.modules = modules.into_iter().map(|m| map([("name", s(m))])).collect();
        plan.edges = vec![
            (
                "UNWIND $rows AS r MATCH (a:Table {id: r.from}) MATCH (b:Table {id: r.to}) \
                 MERGE (a)-[x:REFERENCES]->(b) \
                 SET x.columns = r.columns, x.ref_columns = r.ref_columns, \
                     x.on_delete = r.on_delete, x.cross = r.cross",
                references,
            ),
            (
                "UNWIND $rows AS r MATCH (a:Module {name: r.from}) MATCH (b:Table {id: r.to}) \
                 MERGE (a)-[:OWNS]->(b)",
                owns,
            ),
            (
                "UNWIND $rows AS r MATCH (a:Module {name: r.from}) MATCH (b:Table {id: r.to}) \
                 MERGE (a)-[x:READS]->(b) SET x.count = r.count",
                reads,
            ),
            (
                "UNWIND $rows AS r MATCH (a:Module {name: r.from}) MATCH (b:Table {id: r.to}) \
                 MERGE (a)-[x:WRITES]->(b) SET x.count = r.count",
                writes,
            ),
        ];
        plan
    }

    /// Borra los nodos de la base de datos y escribe los del plan.
    pub fn apply(&self, c: &mut Client) -> anyhow::Result<()> {
        ensure_schema(c)?;
        delete(c, &self.name)?;
        let Some(db) = &self.database else {
            return Ok(());
        };
        run_batches(
            c,
            "UNWIND $rows AS r MERGE (d:Database {id: r.id}) SET d.name = r.name, d.path = r.path \
             WITH d, r MATCH (f:File {path: r.file}) MERGE (f)-[:DEFINES]->(d)",
            std::slice::from_ref(db),
        )?;
        run_batches(
            c,
            "UNWIND $rows AS r MATCH (d:Database {id: r.db}) MERGE (x:Table {id: r.id}) \
             SET x.key = r.key, x.name = r.name, x.schema = r.schema, x.db = r.db, \
                 x.path = r.path, x.columns = r.columns, x.primary_key = r.primary_key, \
                 x.references = r.references, x.comment = r.comment, x.owner = r.owner, \
                 x.status = r.status, x.confidence = r.confidence, x.reason = r.reason, \
                 x.linked_module = r.linked_module, x.linked_term = r.linked_term, \
                 x.linked_by = r.linked_by \
             MERGE (d)-[:HAS]->(x)",
            &self.tables,
        )?;
        run_batches(
            c,
            "UNWIND $rows AS r MATCH (f:File {path: r.file}) MATCH (x:Table {id: r.id}) \
             MERGE (f)-[:DEFINES]->(x)",
            &self.tables,
        )?;
        run_batches(
            c,
            "UNWIND $rows AS r MERGE (:Module {name: r.name})",
            &self.modules,
        )?;
        for (q, rows) in &self.edges {
            run_batches(c, q, rows)?;
        }
        Ok(())
    }
}

pub fn ensure_schema(c: &mut Client) -> anyhow::Result<()> {
    for stmt in SCHEMA {
        c.run(stmt).with_context(|| format!("failed: {stmt}"))?;
    }
    Ok(())
}

/// Quita del grafo una base de datos, y los módulos que se quedan sin tablas.
pub fn delete(c: &mut Client, name: &str) -> anyhow::Result<()> {
    let path = format!("{DATABASES_DIR}/{name}");
    for q in [
        "MATCH (x:Table) WHERE x.path = $p DETACH DELETE x",
        "MATCH (x:Database) WHERE x.path = $p DETACH DELETE x",
    ] {
        c.run_with(q, params([("p", s(&path))]))
            .with_context(|| format!("failed: {q}"))?;
    }
    let q = "MATCH (m:Module) OPTIONAL MATCH (m)-[r]-() WITH m, count(r) AS n WHERE n = 0 DELETE m";
    c.run(q).with_context(|| format!("failed: {q}"))?;
    Ok(())
}

/// Rehace lo enlazado de las tablas de la base de datos `name` con `link`
/// (sus `linked_*` y sus `LINKED_TO`), sin tocar lo demás.
pub fn set_links(
    c: &mut Client,
    name: &str,
    link: &myfactory_dbschema::Link,
) -> anyhow::Result<()> {
    for q in [
        "MATCH (x:Table {db: $db})-[r:LINKED_TO]->() DELETE r",
        "MATCH (x:Table {db: $db}) SET x.linked_module = '', x.linked_term = '', x.linked_by = ''",
    ] {
        c.run_with(q, params([("db", s(name))]))
            .with_context(|| format!("failed: {q}"))?;
    }
    let rows: Vec<Value> = link
        .tables
        .iter()
        .map(|l| {
            map([
                ("id", s(format!("{name}:{}", l.legacy_table))),
                ("module", s(&l.module)),
                ("term", s(&l.term)),
                ("by", s(&l.by)),
            ])
        })
        .collect();
    run_batches(
        c,
        "UNWIND $rows AS r MATCH (x:Table {id: r.id}) \
         SET x.linked_module = r.module, x.linked_term = r.term, x.linked_by = r.by",
        &rows,
    )?;
    link_terms(c)
}

/// `(:Term)-[:STORED_IN]->(:Table)` para todos los términos con `table` y
/// `(:Table)-[:LINKED_TO]->(:Term)` para las tablas del enlace revisado.
/// Va después de escribir reglas o bases de datos, en el orden que sea.
pub fn link_terms(c: &mut Client) -> anyhow::Result<()> {
    for q in [
        "MATCH (t:Term) WHERE t.table IS NOT NULL AND t.table <> '' \
         MATCH (b:Table {key: t.table}) MERGE (t)-[:STORED_IN]->(b)",
        "MATCH (b:Table) WHERE b.linked_term IS NOT NULL AND b.linked_term <> '' \
         MATCH (t:Term {key: b.linked_term, module: b.linked_module}) \
         MERGE (b)-[x:LINKED_TO]->(t) SET x.by = b.linked_by",
    ] {
        c.run(q).with_context(|| format!("failed: {q}"))?;
    }
    Ok(())
}

/// Lo que sabe el grafo de las tablas, en una línea por tabla, para las
/// búsquedas de los agentes.
pub fn describe(owner: &str, status: &str, references: &[String]) -> String {
    let mut out = if owner.is_empty() {
        "sin dueño".to_owned()
    } else {
        format!("de {owner}")
    };
    if !status.is_empty() {
        out.push_str(&format!(" ({status})"));
    }
    if !references.is_empty() {
        out.push_str(&format!("; FK: {}", references.join("; ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const SQL: &str = "
        CREATE TABLE public.customers (id integer NOT NULL, email text NOT NULL, PRIMARY KEY (id));
        CREATE TABLE public.orders (
            id integer NOT NULL,
            customer_id integer NOT NULL REFERENCES public.customers(id) ON DELETE CASCADE,
            total numeric,
            PRIMARY KEY (id)
        );
        CREATE TABLE public.order_lines (
            id integer NOT NULL,
            order_id integer NOT NULL REFERENCES public.orders(id),
            PRIMARY KEY (id)
        );
    ";

    const SPLIT: &str = r#"{
        "version": "dbschema/v1",
        "tables": [
            {"table": "public.customers", "owner": "clientes", "status": "owned", "confidence": "high",
             "reason": "solo clientes la escribe", "usage": {"clientes": {"reads": 2, "writes": 1}, "pedidos": {"reads": 3, "writes": 0}}},
            {"table": "public.orders", "owner": "pedidos", "status": "owned", "confidence": "high",
             "reason": "solo pedidos la escribe", "usage": {"pedidos": {"reads": 1, "writes": 4}}},
            {"table": "public.order_lines", "owner": "pedidos", "status": "inherited", "confidence": "medium",
             "reason": "FK a orders"}
        ]
    }"#;

    /// Módulo → tablas que posee, según el plan.
    fn owned(plan: &DbPlan) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (q, rows) in &plan.edges {
            if !q.contains("[:OWNS]") {
                continue;
            }
            for r in rows {
                if let Value::Map(m) = r
                    && let (Some(Value::String(from)), Some(Value::String(to))) =
                        (m.get("from"), m.get("to"))
                {
                    out.entry(from.clone()).or_default().push(to.clone());
                }
            }
        }
        out
    }

    fn rows<'a>(plan: &'a DbPlan, q: &str) -> &'a Vec<Value> {
        &plan.edges.iter().find(|(x, _)| x.contains(q)).unwrap().1
    }

    fn get<'a>(v: &'a Value, k: &str) -> &'a Value {
        match v {
            Value::Map(m) => &m[k],
            _ => panic!("no es un mapa"),
        }
    }

    #[test]
    fn plan_from_schema_and_split() {
        let plan = DbPlan::new("tienda", Some(SQL), Some(SPLIT), None);
        assert!(plan.database.is_some());
        assert_eq!(plan.tables.len(), 3);
        assert_eq!(plan.modules.len(), 2);
        let refs = rows(&plan, "[x:REFERENCES]");
        assert_eq!(refs.len(), 2);
        // orders → customers cruza de pedidos a clientes; order_lines → orders no.
        let cross: Vec<bool> = refs
            .iter()
            .map(|r| matches!(get(r, "cross"), Value::Boolean(true)))
            .collect();
        assert_eq!(cross.iter().filter(|c| **c).count(), 1);
        let orders = plan
            .tables
            .iter()
            .find(|t| get(t, "key") == &s("public.orders"))
            .unwrap();
        assert_eq!(get(orders, "owner"), &s("pedidos"));
        assert_eq!(get(orders, "status"), &s("owned"));
        assert_eq!(
            get(orders, "references"),
            &Value::List(vec![s(
                "customer_id → public.customers [clientes, otro servicio]"
            )])
        );
        let lines = plan
            .tables
            .iter()
            .find(|t| get(t, "key") == &s("public.order_lines"))
            .unwrap();
        assert_eq!(get(lines, "status"), &s("inherited"));
        assert_eq!(rows(&plan, "[x:READS]").len(), 3);
        assert_eq!(rows(&plan, "[x:WRITES]").len(), 2);
        assert_eq!(
            owned(&plan)["pedidos"],
            ["tienda:public.orders", "tienda:public.order_lines"]
        );
    }

    #[test]
    fn without_split_or_schema() {
        let plan = DbPlan::new("tienda", Some(SQL), None, None);
        assert_eq!(plan.tables.len(), 3);
        assert!(plan.modules.is_empty());
        assert!(owned(&plan).is_empty());
        assert!(
            rows(&plan, "[x:REFERENCES]")
                .iter()
                .all(|r| get(r, "cross") == &Value::Boolean(false))
        );
        let gone = DbPlan::new("tienda", None, Some(SPLIT), None);
        assert!(gone.database.is_none() && gone.tables.is_empty());
    }

    #[test]
    fn which_databases_changed() {
        assert_eq!(
            databases_in(&[
                "databases/tienda/schema.sql".into(),
                "databases/tienda/split.json".into(),
                "databases/enlazada/link.json".into(),
                "databases/otra/split/pedidos.sql".into(),
                "databases/otra/migration/README.md".into(),
                "pedidos/rules/rules.json".into(),
            ]),
            ["tienda"]
        );
    }

    #[test]
    fn one_line_description() {
        assert_eq!(describe("", "", &[]), "sin dueño");
        assert_eq!(
            describe("pedidos", "owned", &["a → b".into()]),
            "de pedidos (owned); FK: a → b"
        );
    }
}
