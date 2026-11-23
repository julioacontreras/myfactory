//! Propuesta de la IA para las tablas en las que duda la regla fija del
//! reparto (`myfactory_dbschema::split`): compartidas, sin dueño, solo
//! leídas o heredadas.
//!
//! La regla fija sigue mandando: la IA solo deja una [`Suggestion`] en esas
//! tablas, con su motivo, y la persona la acepta o no en la página de bases
//! de datos. Si la IA falla o se agota el presupuesto, el análisis sigue sin
//! propuestas (lo dice en sus avisos).
//!
//! Al modelo solo le llega la estructura (columnas, FKs) y cuántas veces lee
//! y escribe cada módulo cada tabla, con un ejemplo del código; nunca datos.

use std::collections::BTreeSet;
use std::sync::Arc;

use myfactory_dbschema::{ModuleUsage, Schema, Split, Suggestion};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::Ctx;
use crate::ai_call::Caller;

/// Propósito de estas llamadas en los perfiles de IA. Si el proyecto no lo
/// tiene, se usa el de las extracciones ligeras y, si no, el de extraer.
pub const PURPOSE: &str = "split_tables";
/// Tablas por pregunta.
const BATCH: usize = 40;
/// Ejemplos de código por módulo y tabla.
const MAX_EXAMPLES: usize = 2;

const SYSTEM: &str = "Eres un arquitecto que parte una base de datos monolítica en servicios. \
Cada tabla debe tener un único servicio dueño, el que la escribe; los demás la piden por su contrato. \
Te paso tablas en las que una regla fija duda, con su estructura y qué módulos la leen o escriben en el código del legacy. \
Para cada una, elige el módulo que debería ser su dueño, o null si no hay base para elegir. \
Usa solo nombres de la lista de módulos. Razona por el dominio de la tabla, sus FKs y quién la escribe más. \
El motivo, en español y en una frase.";

/// Índices de las tablas dudosas del reparto.
pub fn doubtful(split: &Split) -> Vec<usize> {
    split
        .tables
        .iter()
        .enumerate()
        .filter(|(_, t)| t.status.is_doubtful())
        .map(|(i, _)| i)
        .collect()
}

/// Esquema de la respuesta: un dueño (o `null`) y un motivo por tabla.
pub fn answer_schema(modules: &[String]) -> Value {
    let mut owner: Vec<Value> = modules.iter().map(|m| json!(m)).collect();
    owner.push(Value::Null);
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
                    "required": ["table", "owner", "reason"],
                    "properties": {
                        "table": {"type": "string"},
                        "owner": {"enum": owner},
                        "reason": {"type": "string"}
                    }
                }
            }
        }
    })
}

/// La pregunta para unas tablas del reparto.
pub fn prompt(schema: &Schema, split: &Split, idx: &[usize], usage: &[ModuleUsage]) -> String {
    let modules: Vec<&str> = usage.iter().map(|u| u.module.as_str()).collect();
    let mut out = format!("Módulos: {}\n\nTablas:\n", modules.join(", "));
    for &i in idx {
        let t = &split.tables[i];
        out.push_str(&format!(
            "\n## {} (regla fija: {:?}, {})\n",
            t.table, t.status, t.reason
        ));
        if let Some(tab) = schema.tables.iter().find(|x| x.id() == t.table) {
            let cols: Vec<String> = tab
                .columns
                .iter()
                .map(|c| {
                    let pk = if tab.primary_key.contains(&c.name) {
                        " PK"
                    } else {
                        ""
                    };
                    format!("{} {}{pk}", c.name, c.data_type)
                })
                .collect();
            out.push_str(&format!("Columnas: {}\n", cols.join(", ")));
            for fk in &tab.foreign_keys {
                let owner = split
                    .owner_of(&fk.ref_table)
                    .map(|o| format!(" (de {o})"))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "FK: ({}) → {}{owner}\n",
                    fk.columns.join(", "),
                    fk.ref_table
                ));
            }
            let referenced: BTreeSet<String> = schema
                .tables
                .iter()
                .filter(|o| o.foreign_keys.iter().any(|fk| fk.ref_table == t.table))
                .map(|o| match split.owner_of(&o.id()) {
                    Some(m) => format!("{} (de {m})", o.id()),
                    None => o.id(),
                })
                .collect();
            if !referenced.is_empty() {
                out.push_str(&format!(
                    "La referencian: {}\n",
                    referenced.into_iter().collect::<Vec<_>>().join(", ")
                ));
            }
        }
        for (m, c) in &t.usage {
            out.push_str(&format!(
                "Uso de {m}: {} lecturas, {} escrituras\n",
                c.reads, c.writes
            ));
        }
        let name = t.table.rsplit('.').next().unwrap_or(&t.table);
        for u in usage {
            for a in u
                .accesses
                .iter()
                .filter(|a| {
                    myfactory_dbschema::entity_key(&a.entity)
                        == myfactory_dbschema::entity_key(name)
                })
                .filter(|a| !a.example.is_empty())
                .take(MAX_EXAMPLES)
            {
                out.push_str(&format!(
                    "Ejemplo de {} ({}): {}\n",
                    u.module, a.operation, a.example
                ));
            }
        }
    }
    out.push_str(
        "\nResponde solo con el JSON: {\"tables\": [{\"table\", \"owner\", \"reason\"}]}.\n",
    );
    out
}

/// Deja en el reparto las propuestas de la respuesta. Solo en tablas dudosas
/// de `idx` y con un dueño que esté en `modules`; lo demás se descarta.
/// Devuelve cuántas dejó.
pub fn apply(split: &mut Split, idx: &[usize], answer: &Value, modules: &[String]) -> usize {
    let Some(items) = answer.get("tables").and_then(Value::as_array) else {
        return 0;
    };
    let mut n = 0;
    for item in items {
        let (Some(table), Some(owner)) = (
            item.get("table").and_then(Value::as_str),
            item.get("owner").and_then(Value::as_str),
        ) else {
            continue;
        };
        if !modules.iter().any(|m| m == owner) {
            continue;
        }
        let reason = item
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let Some(&i) = idx.iter().find(|&&i| split.tables[i].table == table) else {
            continue;
        };
        let t = &mut split.tables[i];
        if t.suggestion.is_some() {
            continue;
        }
        t.suggestion = Some(Suggestion {
            owner: owner.to_owned(),
            reason: reason.chars().take(400).collect(),
            by: "ia".into(),
        });
        n += 1;
    }
    n
}

/// Pregunta a la IA por las tablas dudosas y deja sus propuestas en
/// `split`. Devuelve cuántas dejó; `Err` es el aviso para el informe (el
/// análisis sigue igual).
pub async fn suggest(
    ctx: &Arc<Ctx>,
    project_id: Uuid,
    job_id: Uuid,
    schema: &Schema,
    split: &mut Split,
    usage: &[ModuleUsage],
) -> Result<usize, String> {
    let idx = doubtful(split);
    let modules: Vec<String> = usage.iter().map(|u| u.module.clone()).collect();
    if idx.is_empty() || modules.is_empty() {
        return Ok(0);
    }
    let mut caller = Caller::new(
        ctx,
        project_id,
        job_id,
        PURPOSE,
        SYSTEM,
        answer_schema(&modules),
        "Reparto de tablas",
    )
    .await?;
    let mut total = 0;
    for chunk in idx.chunks(BATCH) {
        let answer = caller
            .ask(prompt(schema, split, chunk, usage))
            .await
            .map_err(|w| format!("{w}: {total} propuestas de la IA"))?;
        if let Some(v) = answer {
            total += apply(split, chunk, &v, &modules);
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myfactory_dbschema::{Access, ModuleUsage};

    const DDL: &str = "
        CREATE TABLE clientes (id int PRIMARY KEY, nombre text);
        CREATE TABLE pedidos (id int PRIMARY KEY, cliente_id int REFERENCES clientes(id));
        CREATE TABLE auditoria (id int PRIMARY KEY, que text);
    ";

    fn usage() -> Vec<ModuleUsage> {
        let acc = |entity: &str, op: &str| Access {
            entity: entity.into(),
            operation: op.into(),
            count: 1,
            example: format!("db.{entity}.{op}()"),
        };
        vec![
            ModuleUsage {
                module: "pedidos".into(),
                accesses: vec![acc("pedidos", "write"), acc("clientes", "write")],
            },
            ModuleUsage {
                module: "clientes".into(),
                accesses: vec![acc("clientes", "write")],
            },
        ]
    }

    fn fixture() -> (Schema, Split, Vec<ModuleUsage>) {
        let schema = myfactory_dbschema::parse(DDL).schema;
        let u = usage();
        let split = myfactory_dbschema::split(&schema, &u);
        (schema, split, u)
    }

    #[test]
    fn only_doubtful_tables_are_asked() {
        let (schema, split, u) = fixture();
        let idx = doubtful(&split);
        let asked: Vec<&str> = idx
            .iter()
            .map(|&i| split.tables[i].table.as_str())
            .collect();
        assert!(asked.contains(&"public.clientes"), "{asked:?}");
        assert!(!asked.contains(&"public.pedidos"), "{asked:?}");
        let p = prompt(&schema, &split, &idx, &u);
        assert!(p.contains("## public.clientes"));
        assert!(p.contains("Módulos: pedidos, clientes"));
        assert!(!p.contains("## public.pedidos"));
    }

    #[test]
    fn unknown_owner_and_not_doubtful_tables_are_dropped() {
        let (_, mut split, u) = fixture();
        let modules: Vec<String> = u.iter().map(|m| m.module.clone()).collect();
        let idx = doubtful(&split);
        let answer = json!({"tables": [
            {"table": "public.clientes", "owner": "clientes", "reason": "es su dominio"},
            {"table": "public.pedidos", "owner": "clientes", "reason": "no es dudosa"},
            {"table": "public.auditoria", "owner": "facturas", "reason": "no existe"},
            {"table": "public.auditoria", "owner": null, "reason": "sin base"}
        ]});
        assert_eq!(apply(&mut split, &idx, &answer, &modules), 1);
        let get = |n: &str| split.tables.iter().find(|t| t.table == n).unwrap();
        let s = get("public.clientes").suggestion.as_ref().unwrap();
        assert_eq!((s.owner.as_str(), s.by.as_str()), ("clientes", "ia"));
        assert!(get("public.pedidos").suggestion.is_none());
        assert!(get("public.auditoria").suggestion.is_none());
        // El dueño de la regla fija no cambia.
        assert_ne!(get("public.clientes").owner.as_deref(), Some("x"));
    }

    #[test]
    fn schema_only_allows_known_modules() {
        let s = answer_schema(&["a".into(), "b".into()]);
        let owner = &s["properties"]["tables"]["items"]["properties"]["owner"]["enum"];
        assert_eq!(owner, &json!(["a", "b", null]));
    }
}
