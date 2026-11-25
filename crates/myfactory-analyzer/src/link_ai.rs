//! Propuesta de la IA para el enlace de la base de datos legacy con las de
//! los servicios (`myfactory_dbschema::link`): para cada tabla legacy, el
//! término de su módulo del que es la tabla y, por columna, el atributo.
//!
//! Lo que se sabe sin IA ([`myfactory_dbschema::seed`]) no se toca: la IA
//! solo completa las tablas sin término y las columnas sin atributo, y solo
//! con términos y atributos que existen (el esquema de la respuesta los
//! cierra con `enum`). La persona revisa y guarda el enlace.
//!
//! Al modelo solo le llega la estructura (columnas, tipos, FKs) y el
//! vocabulario; nunca datos.

use std::collections::BTreeSet;
use std::sync::Arc;

use myfactory_dbschema::link::{BY_AI, Link, TableLink, Target, seed_columns};
use myfactory_dbschema::{ColumnLink, Confidence, Schema};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::Ctx;
use crate::ai_call::Caller;

/// Propósito de estas llamadas en los perfiles de IA.
pub const PURPOSE: &str = "link_tables";
/// Tablas por pregunta (con sus columnas: menos que en el reparto).
const BATCH: usize = 15;

const SYSTEM: &str = "Eres un ingeniero de datos que migra una base de datos monolítica a servicios. \
Cada servicio guarda una tabla por término de su vocabulario y una columna por atributo. \
Te paso tablas de la base de datos legacy que van a un servicio, con sus columnas, y el vocabulario de ese servicio. \
Para cada tabla, di de qué término es la tabla (o null si no es de ninguno: de unión, de log, técnica) \
y, para cada columna que guarda un atributo de ese término, qué atributo es. \
Un atributo de tipo ref es la columna de la FK. No enlaces la clave primaria técnica si no hay un atributo para ella. \
Usa solo los términos y atributos de la lista. Si una tabla ya tiene término, respétalo y completa solo las columnas. \
El motivo, en español y en una frase.";

/// Esquema de la respuesta, cerrado a los términos y atributos del módulo.
pub fn answer_schema(target: &Target) -> Value {
    let mut terms: Vec<Value> = target.terms.iter().map(|t| json!(t.id)).collect();
    terms.push(Value::Null);
    let attrs: BTreeSet<&str> = target
        .terms
        .iter()
        .flat_map(|t| t.attributes.iter().map(|a| a.id.as_str()))
        .collect();
    let attrs: Vec<Value> = attrs.into_iter().map(|a| json!(a)).collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["tables"],
        "properties": {
            "tables": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["table", "term", "confidence", "reason", "columns"],
                    "properties": {
                        "table": {"type": "string"},
                        "term": {"enum": terms},
                        "confidence": {"enum": ["high", "medium", "low"]},
                        "reason": {"type": "string"},
                        "columns": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["column", "attribute"],
                                "properties": {
                                    "column": {"type": "string"},
                                    "attribute": {"enum": attrs}
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

/// La pregunta para unas tablas de un módulo.
pub fn prompt(schema: &Schema, link: &Link, target: &Target, tables: &[String]) -> String {
    let mut out = format!("Servicio: {}\n\nVocabulario:\n", target.module);
    for t in &target.terms {
        let attrs: Vec<String> = t
            .attributes
            .iter()
            .map(|a| format!("{} ({})", a.id, a.value_type))
            .collect();
        out.push_str(&format!("- {} «{}»: {}\n", t.id, t.name, attrs.join(", ")));
    }
    let taken: Vec<String> = link
        .tables
        .iter()
        .filter(|l| l.module == target.module && !tables.contains(&l.legacy_table))
        .map(|l| format!("{} ← {}", l.term, l.legacy_table))
        .collect();
    if !taken.is_empty() {
        out.push_str(&format!(
            "\nYa enlazados (no los repitas): {}\n",
            taken.join(", ")
        ));
    }
    out.push_str("\nTablas legacy:\n");
    for id in tables {
        let Some(tab) = schema.table(id) else {
            continue;
        };
        out.push_str(&format!("\n## {id}\n"));
        let current = link.table(id);
        if let Some(l) = current {
            out.push_str(&format!("Término (ya decidido): {}\n", l.term));
        }
        let cols: Vec<String> = tab
            .columns
            .iter()
            .map(|c| {
                let pk = if tab.primary_key.contains(&c.name) {
                    " PK"
                } else {
                    ""
                };
                let done = current
                    .and_then(|l| l.columns.iter().find(|x| x.legacy_column == c.name))
                    .map(|x| format!(" → {}", x.attribute))
                    .unwrap_or_default();
                format!("{} {}{pk}{done}", c.name, c.data_type)
            })
            .collect();
        out.push_str(&format!("Columnas: {}\n", cols.join(", ")));
        for fk in &tab.foreign_keys {
            out.push_str(&format!(
                "FK: ({}) → {}\n",
                fk.columns.join(", "),
                fk.ref_table
            ));
        }
        if let Some(c) = &tab.comment {
            out.push_str(&format!("Comentario: {c}\n"));
        }
    }
    out.push_str(
        "\nResponde solo con el JSON: {\"tables\": [{\"table\", \"term\", \"confidence\", \"reason\", \"columns\": [{\"column\", \"attribute\"}]}]}.\n",
    );
    out
}

fn confidence(v: Option<&str>) -> Confidence {
    match v {
        Some("high") => Confidence::High,
        Some("low") => Confidence::Low,
        _ => Confidence::Medium,
    }
}

/// Deja en el enlace lo que propone la IA para `tables` de `target`. No
/// cambia lo que ya está; descarta términos, atributos y columnas que no
/// existen y términos que ya salen de otra tabla. Devuelve cuántos enlaces
/// (de tabla y de columna) dejó.
pub fn apply(
    link: &mut Link,
    schema: &Schema,
    target: &Target,
    tables: &[String],
    answer: &Value,
) -> usize {
    let Some(items) = answer.get("tables").and_then(Value::as_array) else {
        return 0;
    };
    let mut n = 0;
    for item in items {
        let Some(id) = item.get("table").and_then(Value::as_str) else {
            continue;
        };
        if !tables.iter().any(|t| t == id) {
            continue;
        }
        let Some(tab) = schema.table(id) else {
            continue;
        };
        let reason: String = item
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .chars()
            .take(400)
            .collect();
        // La tabla: la que ya está o la que propone la IA.
        let pos = match link.tables.iter().position(|l| l.legacy_table == id) {
            Some(p) => p,
            None => {
                let Some(term) = item
                    .get("term")
                    .and_then(Value::as_str)
                    .and_then(|t| target.term(t))
                else {
                    if let Some(u) = link.unlinked.iter_mut().find(|u| u.legacy_table == id)
                        && !reason.is_empty()
                    {
                        u.reason = format!("IA: {reason}");
                    }
                    continue;
                };
                let taken = link
                    .tables
                    .iter()
                    .any(|l| l.module == target.module && l.term == term.id);
                if taken {
                    continue;
                }
                link.unlinked.retain(|u| u.legacy_table != id);
                link.tables.push(TableLink {
                    legacy_db: String::new(),
                    legacy_table: id.to_owned(),
                    module: target.module.clone(),
                    term: term.id.clone(),
                    by: BY_AI.into(),
                    confidence: confidence(item.get("confidence").and_then(Value::as_str)),
                    reason: reason.clone(),
                    columns: seed_columns(tab, term),
                });
                n += 1;
                link.tables.len() - 1
            }
        };
        let l = &mut link.tables[pos];
        let Some(term) = target.term(&l.term) else {
            continue;
        };
        for c in item
            .get("columns")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let (Some(column), Some(attribute)) = (
                c.get("column").and_then(Value::as_str),
                c.get("attribute").and_then(Value::as_str),
            ) else {
                continue;
            };
            if tab.column(column).is_none()
                || term.attribute(attribute).is_none()
                || l.columns
                    .iter()
                    .any(|x| x.legacy_column == column || x.attribute == attribute)
            {
                continue;
            }
            l.columns.push(ColumnLink {
                legacy_column: column.to_owned(),
                attribute: attribute.to_owned(),
                by: BY_AI.into(),
                reason: String::new(),
            });
            n += 1;
        }
    }
    n
}

/// Pregunta a la IA por las tablas `pending` (de [`myfactory_dbschema::needs_ai`])
/// y deja sus propuestas en `link`. Devuelve cuántos enlaces dejó; `Err` es
/// el aviso para el informe (lo que ya hay se queda).
pub async fn suggest(
    ctx: &Arc<Ctx>,
    project_id: Uuid,
    job_id: Uuid,
    schema: &Schema,
    link: &mut Link,
    targets: &[Target],
    pending: &[String],
) -> Result<usize, String> {
    // El módulo de cada tabla pendiente, antes de que el enlace cambie.
    let module_of: Vec<(String, Option<String>)> = pending
        .iter()
        .map(|id| {
            let m = link.table(id).map(|l| l.module.clone()).or_else(|| {
                link.unlinked
                    .iter()
                    .find(|u| &u.legacy_table == id)
                    .and_then(|u| u.module.clone())
            });
            (id.clone(), m)
        })
        .collect();
    let mut total = 0;
    for target in targets.iter().filter(|t| !t.terms.is_empty()) {
        let mine: Vec<String> = module_of
            .iter()
            .filter(|(_, m)| m.as_deref() == Some(target.module.as_str()))
            .map(|(id, _)| id.clone())
            .collect();
        if mine.is_empty() {
            continue;
        }
        let mut caller = Caller::new(
            ctx,
            project_id,
            job_id,
            PURPOSE,
            SYSTEM,
            answer_schema(target),
            "Enlace de tablas",
        )
        .await?;
        for chunk in mine.chunks(BATCH) {
            let answer = caller
                .ask(prompt(schema, link, target, chunk))
                .await
                .map_err(|w| format!("{w}: {total} enlaces de la IA"))?;
            if let Some(v) = answer {
                total += apply(link, schema, target, chunk, &v);
            }
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myfactory_dbschema::{TargetAttribute, TargetTerm, needs_ai, seed};

    const DDL: &str = "
        CREATE TABLE tbl_ped (id int PRIMARY KEY, cli int, importe numeric, nota text);
        CREATE TABLE orders_log (id int PRIMARY KEY, what text);
    ";

    fn target() -> Target {
        let a = |id: &str, ty: &str| TargetAttribute {
            id: id.into(),
            value_type: ty.into(),
            column: None,
        };
        Target {
            module: "shop".into(),
            terms: vec![
                TargetTerm {
                    id: "order".into(),
                    name: "Pedido".into(),
                    table: None,
                    attributes: vec![a("customer", "ref"), a("amount", "decimal")],
                },
                TargetTerm {
                    id: "invoice".into(),
                    name: "Factura".into(),
                    table: None,
                    attributes: vec![a("amount", "decimal")],
                },
            ],
        }
    }

    fn fixture() -> (Schema, Link, Vec<Target>) {
        let schema = myfactory_dbschema::parse(DDL).schema;
        let targets = vec![target()];
        let link = seed(&schema, |_| Some("shop".into()), &targets);
        (schema, link, targets)
    }

    #[test]
    fn prompt_and_schema() {
        let (schema, link, targets) = fixture();
        let pending = needs_ai(&schema, &link, &targets);
        assert_eq!(pending, ["public.orders_log", "public.tbl_ped"]);
        let p = prompt(&schema, &link, &targets[0], &pending);
        assert!(
            p.contains("- order «Pedido»: customer (ref), amount (decimal)"),
            "{p}"
        );
        assert!(p.contains("## public.tbl_ped"));
        assert!(p.to_lowercase().contains("importe numeric"), "{p}");
        let s = answer_schema(&targets[0]);
        let item = &s["properties"]["tables"]["items"]["properties"];
        assert_eq!(item["term"]["enum"], json!(["order", "invoice", null]));
        assert_eq!(
            item["columns"]["items"]["properties"]["attribute"]["enum"],
            json!(["amount", "customer"])
        );
    }

    #[test]
    fn apply_keeps_only_valid_links() {
        let (schema, mut link, targets) = fixture();
        let pending = needs_ai(&schema, &link, &targets);
        let answer = json!({"tables": [
            {"table": "public.tbl_ped", "term": "order", "confidence": "high", "reason": "pedidos",
             "columns": [
                {"column": "cli", "attribute": "customer"},
                {"column": "importe", "attribute": "amount"},
                {"column": "nope", "attribute": "amount"},
                {"column": "nota", "attribute": "amount"}
             ]},
            {"table": "public.orders_log", "term": null, "confidence": "high", "reason": "es un log", "columns": []},
            {"table": "public.otra", "term": "invoice", "confidence": "high", "reason": "no preguntada", "columns": []}
        ]});
        assert_eq!(apply(&mut link, &schema, &targets[0], &pending, &answer), 3);
        let l = link.table("public.tbl_ped").unwrap();
        assert_eq!((l.term.as_str(), l.by.as_str()), ("order", "ia"));
        let cols: Vec<(&str, &str)> = l
            .columns
            .iter()
            .map(|c| (c.legacy_column.as_str(), c.attribute.as_str()))
            .collect();
        assert_eq!(cols, [("cli", "customer"), ("importe", "amount")]);
        let log = link
            .unlinked
            .iter()
            .find(|u| u.legacy_table == "public.orders_log")
            .unwrap();
        assert_eq!(log.reason, "IA: es un log");
        assert!(
            link.unlinked
                .iter()
                .all(|u| u.legacy_table != "public.tbl_ped")
        );
        assert!(myfactory_dbschema::link::check(&link, &schema, &targets).is_empty());

        // Un término que ya sale de otra tabla no se repite.
        let again = json!({"tables": [
            {"table": "public.orders_log", "term": "order", "confidence": "low", "reason": "x", "columns": []}
        ]});
        assert_eq!(apply(&mut link, &schema, &targets[0], &pending, &again), 0);
    }
}
