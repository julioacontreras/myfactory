//! Reglas de los módulos en el grafo, para buscar por regla igual que por
//! símbolo y saber de qué código legacy sale cada una.
//!
//! Modelo (de `<módulo>/rules/`, formato rules/v1):
//! - `(:Term)`, `(:Rule)`, `(:Decision)` y `(:Operation)`, con `id` =
//!   `<módulo>:<id>` (los ids de reglas se repiten entre módulos), su id
//!   propio, `module` y `path = <módulo>/rules`.
//! - `(:File)-[:DEFINES]->(x)` desde su fichero de reglas.
//! - `(:Rule)-[:USES]->(:Term)`, `(:Operation)-[:APPLIES]->(:Rule|:Decision)`,
//!   `(:Operation)-[:READS|WRITES]->(:Term)`, `(:Term)-[:REFERS]->(:Term)`.
//! - `(x)-[:TRACES_TO]->(:File)` hacia el fichero de `legacy/` del que sale.
//! - `Term.table`: la tabla del legacy de la que sale; el enlace
//!   `(:Term)-[:STORED_IN]->(:Table)` lo pone [`crate::dbgraph::link_terms`].
//!
//! Se reescribe entero cada vez que cambia algo de `<módulo>/rules/`.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context;
use myfactory_rules::{RuleSet, Status, Trace};
use mygraph_client::{Client, Value};

use crate::codegraph::{map, params, run_batches, s};

pub const SCHEMA: &[&str] = &[
    "CREATE CONSTRAINT IF NOT EXISTS FOR (x:Term) REQUIRE x.id IS UNIQUE",
    "CREATE CONSTRAINT IF NOT EXISTS FOR (x:Rule) REQUIRE x.id IS UNIQUE",
    "CREATE CONSTRAINT IF NOT EXISTS FOR (x:Decision) REQUIRE x.id IS UNIQUE",
    "CREATE CONSTRAINT IF NOT EXISTS FOR (x:Operation) REQUIRE x.id IS UNIQUE",
    "CREATE INDEX IF NOT EXISTS FOR (x:Term) ON (x.path)",
    "CREATE INDEX IF NOT EXISTS FOR (x:Rule) ON (x.path)",
    "CREATE INDEX IF NOT EXISTS FOR (x:Decision) ON (x.path)",
    "CREATE INDEX IF NOT EXISTS FOR (x:Operation) ON (x.path)",
];

const LABELS: [&str; 4] = ["Term", "Rule", "Decision", "Operation"];

/// Módulos cuyo `rules/` aparece entre `changed`.
pub fn modules_in(changed: &[String]) -> Vec<String> {
    let set: BTreeSet<String> = changed
        .iter()
        .filter_map(|p| {
            let mut parts = p.split('/');
            let m = parts.next()?;
            (parts.next()? == "rules").then(|| m.to_owned())
        })
        .collect();
    set.into_iter().collect()
}

fn status(s: Status) -> &'static str {
    match s {
        Status::Extracted => "extracted",
        Status::NeedsReview => "needs_review",
        Status::Edited => "edited",
    }
}

/// Filas que se escriben para las reglas de un módulo.
#[derive(Default, Debug)]
pub struct RulesPlan {
    pub module: String,
    pub nodes: BTreeMap<&'static str, Vec<Value>>,
    /// (consulta, filas) de cada tipo de relación.
    pub edges: Vec<(&'static str, Vec<Value>)>,
}

impl RulesPlan {
    /// `files`: nombre del fichero (`rules.json`) → contenido. Lo que no se
    /// puede leer se salta: el grafo es una ayuda, no la fuente de verdad.
    pub fn new(module: &str, files: &BTreeMap<String, String>) -> Self {
        let (set, _issues) = RuleSet::parse(files);
        let dir = format!("{module}/rules");
        let id = |x: &str| format!("{module}:{x}");
        let file = |f: &str| format!("{dir}/{f}");
        let mut plan = Self {
            module: module.to_owned(),
            ..Default::default()
        };
        let mut node =
            |label: &'static str, row: Value| plan.nodes.entry(label).or_default().push(row);
        let mut traces: Vec<Value> = Vec::new();
        let mut trace = |label: &str, nid: &str, ts: &[Trace]| {
            for t in ts {
                traces.push(map([
                    ("label", s(label)),
                    ("from", s(nid)),
                    ("file", s(&t.file)),
                ]));
            }
        };
        let mut uses = Vec::new();
        let mut refers = Vec::new();
        let mut applies_rule = Vec::new();
        let mut applies_decision = Vec::new();
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        let term_ids: BTreeSet<&str> = set
            .vocabulary
            .iter()
            .flat_map(|v| &v.terms)
            .map(|t| t.id.as_str())
            .collect();

        for t in set.vocabulary.iter().flat_map(|v| &v.terms) {
            let nid = id(&t.id);
            node(
                "Term",
                map([
                    ("id", s(&nid)),
                    ("key", s(&t.id)),
                    ("name", s(&t.name)),
                    ("module", s(module)),
                    ("path", s(&dir)),
                    ("file", s(file(myfactory_rules::VOCABULARY))),
                    ("status", s(status(t.status))),
                    // Tabla del legacy de la que sale (`public.orders`), para
                    // enlazarlo con ella (ver crate::dbgraph::link_terms).
                    (
                        "table",
                        s(t.table
                            .as_deref()
                            .map(crate::splitcheck::table_id)
                            .unwrap_or_default()),
                    ),
                ]),
            );
            trace("Term", &nid, &t.trace);
            for a in &t.attributes {
                if let Some(r) = a.reference.as_deref().filter(|r| term_ids.contains(r)) {
                    refers.push(map([("from", s(&nid)), ("to", s(id(r)))]));
                }
            }
        }
        for r in set.rules.iter().flat_map(|x| &x.rules) {
            let nid = id(&r.id);
            let expr = r
                .condition
                .clone()
                .or_else(|| {
                    Some(format!(
                        "{} = {}",
                        r.target.as_deref()?,
                        r.value.as_deref()?
                    ))
                })
                .unwrap_or_default();
            node(
                "Rule",
                map([
                    ("id", s(&nid)),
                    ("key", s(&r.id)),
                    ("name", s(&r.statement)),
                    ("kind", s(format!("{:?}", r.kind).to_lowercase())),
                    ("expression", s(expr)),
                    ("module", s(module)),
                    ("path", s(&dir)),
                    ("file", s(file(myfactory_rules::RULES))),
                    ("status", s(status(r.status))),
                ]),
            );
            trace("Rule", &nid, &r.trace);
            let used: BTreeSet<&str> = r
                .terms
                .iter()
                .filter_map(|t| t.split('.').next())
                .filter(|t| term_ids.contains(t))
                .collect();
            for t in used {
                uses.push(map([("from", s(&nid)), ("to", s(id(t)))]));
            }
        }
        for d in set.decisions.iter().flat_map(|x| &x.decisions) {
            let nid = id(&d.id);
            node(
                "Decision",
                map([
                    ("id", s(&nid)),
                    ("key", s(&d.id)),
                    ("name", s(&d.name)),
                    ("module", s(module)),
                    ("path", s(&dir)),
                    ("file", s(file(myfactory_rules::DECISIONS))),
                    ("status", s(status(d.status))),
                ]),
            );
            trace("Decision", &nid, &d.trace);
        }
        for o in set.operations.iter().flat_map(|x| &x.operations) {
            let nid = id(&o.id);
            node(
                "Operation",
                map([
                    ("id", s(&nid)),
                    ("key", s(&o.id)),
                    ("name", s(&o.description)),
                    ("kind", s(format!("{:?}", o.kind).to_lowercase())),
                    // Su ruta HTTP (api), para encontrarla desde una llamada.
                    (
                        "route",
                        s(o.http
                            .as_ref()
                            .map(|h| format!("{} {}", h.method.as_str(), h.path))
                            .unwrap_or_default()),
                    ),
                    ("module", s(module)),
                    ("path", s(&dir)),
                    ("file", s(file(myfactory_rules::OPERATIONS))),
                    ("status", s(status(o.status))),
                ]),
            );
            trace("Operation", &nid, &o.trace);
            for r in &o.rules {
                applies_rule.push(map([("from", s(&nid)), ("to", s(id(r)))]));
            }
            for d in &o.decisions {
                applies_decision.push(map([("from", s(&nid)), ("to", s(id(d)))]));
            }
            for t in o.reads.iter().filter(|t| term_ids.contains(t.as_str())) {
                reads.push(map([("from", s(&nid)), ("to", s(id(t)))]));
            }
            for t in o.writes.iter().filter(|t| term_ids.contains(t.as_str())) {
                writes.push(map([("from", s(&nid)), ("to", s(id(t)))]));
            }
        }
        plan.edges = vec![
            (
                "UNWIND $rows AS r MATCH (a:Rule {id: r.from}) MATCH (b:Term {id: r.to}) MERGE (a)-[:USES]->(b)",
                uses,
            ),
            (
                "UNWIND $rows AS r MATCH (a:Term {id: r.from}) MATCH (b:Term {id: r.to}) MERGE (a)-[:REFERS]->(b)",
                refers,
            ),
            (
                "UNWIND $rows AS r MATCH (a:Operation {id: r.from}) MATCH (b:Rule {id: r.to}) MERGE (a)-[:APPLIES]->(b)",
                applies_rule,
            ),
            (
                "UNWIND $rows AS r MATCH (a:Operation {id: r.from}) MATCH (b:Decision {id: r.to}) MERGE (a)-[:APPLIES]->(b)",
                applies_decision,
            ),
            (
                "UNWIND $rows AS r MATCH (a:Operation {id: r.from}) MATCH (b:Term {id: r.to}) MERGE (a)-[:READS]->(b)",
                reads,
            ),
            (
                "UNWIND $rows AS r MATCH (a:Operation {id: r.from}) MATCH (b:Term {id: r.to}) MERGE (a)-[:WRITES]->(b)",
                writes,
            ),
        ];
        // TRACES_TO, una consulta por etiqueta (MATCH con etiqueta fija).
        for label in LABELS {
            let rows: Vec<Value> = traces
                .iter()
                .filter(|t| matches!(t, Value::Map(m) if m.get("label") == Some(&s(label))))
                .cloned()
                .collect();
            let q: &'static str = match label {
                "Term" => {
                    "UNWIND $rows AS r MATCH (a:Term {id: r.from}) MATCH (f:File {path: r.file}) MERGE (a)-[:TRACES_TO]->(f)"
                }
                "Rule" => {
                    "UNWIND $rows AS r MATCH (a:Rule {id: r.from}) MATCH (f:File {path: r.file}) MERGE (a)-[:TRACES_TO]->(f)"
                }
                "Decision" => {
                    "UNWIND $rows AS r MATCH (a:Decision {id: r.from}) MATCH (f:File {path: r.file}) MERGE (a)-[:TRACES_TO]->(f)"
                }
                _ => {
                    "UNWIND $rows AS r MATCH (a:Operation {id: r.from}) MATCH (f:File {path: r.file}) MERGE (a)-[:TRACES_TO]->(f)"
                }
            };
            plan.edges.push((q, rows));
        }
        plan
    }

    /// Cuántos nodos de reglas escribe.
    pub fn node_count(&self) -> usize {
        self.nodes.values().map(Vec::len).sum()
    }

    /// Borra los nodos de reglas del módulo y escribe los del plan.
    pub fn apply(&self, c: &mut Client) -> anyhow::Result<()> {
        for stmt in SCHEMA {
            c.run(stmt).with_context(|| format!("failed: {stmt}"))?;
        }
        delete(c, &self.module)?;
        for label in LABELS {
            let Some(rows) = self.nodes.get(label) else {
                continue;
            };
            let q = format!(
                "UNWIND $rows AS r MATCH (f:File {{path: r.file}}) MERGE (x:{label} {{id: r.id}}) \
                 SET x.key = r.key, x.name = r.name, x.module = r.module, x.path = r.path, \
                     x.status = r.status, x.kind = r.kind, x.expression = r.expression, \
                     x.table = r.table \
                 MERGE (f)-[:DEFINES]->(x)"
            );
            run_batches(c, &q, rows)?;
        }
        for (q, rows) in &self.edges {
            run_batches(c, q, rows)?;
        }
        Ok(())
    }
}

/// Quita del grafo las reglas de un módulo.
pub fn delete(c: &mut Client, module: &str) -> anyhow::Result<()> {
    let dir = format!("{module}/rules");
    for label in LABELS {
        let q = format!("MATCH (x:{label}) WHERE x.path = $p DETACH DELETE x");
        c.run_with(&q, params([("p", s(&dir))]))
            .with_context(|| format!("failed: {q}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop() -> BTreeMap<String, String> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../myfactory-rules/tests/fixtures/shop/rules");
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    std::fs::read_to_string(e.path()).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn plan_from_rules() {
        let plan = RulesPlan::new("pedidos", &shop());
        assert_eq!(plan.nodes["Term"].len(), 4);
        assert_eq!(plan.nodes["Rule"].len(), 3);
        assert_eq!(plan.nodes["Decision"].len(), 1);
        assert_eq!(plan.nodes["Operation"].len(), 3);
        assert_eq!(plan.node_count(), 11);
        let rows = |q: &str| {
            plan.edges
                .iter()
                .find(|(x, _)| x.contains(q))
                .unwrap()
                .1
                .len()
        };
        // ConfirmOrder aplica R-001..R-003 y D-001; order → customer, order_line.
        assert_eq!(rows("(b:Rule {id: r.to}) MERGE (a)-[:APPLIES]"), 3);
        assert_eq!(rows("(b:Decision {id: r.to}) MERGE (a)-[:APPLIES]"), 1);
        assert_eq!(rows("[:REFERS]"), 2);
        assert!(rows("(a:Rule {id: r.from}) MATCH (f:File") >= 3);
        assert_eq!(
            modules_in(&[
                "pedidos/rules/rules.json".into(),
                "pedidos/src/a.rs".into(),
                "x".into()
            ]),
            ["pedidos"]
        );
    }
}
