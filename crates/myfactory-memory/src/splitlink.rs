//! Qué tablas del legacy necesita un servicio, según su IR («Linkar tablas»).
//!
//! Un servicio interno nuevo no tiene código en el legacy, así que el reparto
//! que sale del análisis no le da ninguna tabla. Aquí se buscan a partir de
//! sus reglas:
//!
//! - Los términos que su IR lee y escribe (sin IR, todo su vocabulario como
//!   leído). Un término al que apunta una lista (`ref` con `many`) de un
//!   término que escribe también lo escribe: son sus líneas.
//! - La tabla de cada término: la de `Term.table` si la tiene; si no, la
//!   que se llama igual ([`entity_key`]), desempatando por columnas; si
//!   ninguna se llama igual, la única que tiene la mayoría de sus columnas.
//! - Las tablas que ningún término nombra y cuyas FKs apuntan todas a tablas
//!   que escribe (tablas pivote y de detalle) van con ellas.
//!
//! No decide nada: devuelve una propuesta que la persona acepta en el
//! reparto. Sin IA ni red.

use std::collections::{BTreeMap, BTreeSet};

use myfactory_dbschema::{Schema, Split, Table, entity_key};
use myfactory_rules::{Term, ValueType};
use serde::Serialize;

use crate::splitcheck::{ModuleInput, table_id, usage};

/// Parte de los atributos de un término que debe estar en una tabla para
/// enlazarla solo por columnas.
const MIN_COLUMN_SHARE: f64 = 0.6;

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// El servicio escribe el término: la tabla es suya.
    Own,
    /// Solo lo lee y nadie más es dueño de la tabla.
    Read,
    /// Nadie la nombra; sus FKs apuntan a tablas que escribe el servicio.
    Child,
}

/// Una tabla que el servicio necesita.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct TableLink {
    pub table: String,
    pub role: Role,
    /// Términos que salen de ella.
    pub terms: Vec<String>,
    /// Por qué, para la persona.
    pub reason: String,
    /// Su dueño en el reparto, si tiene.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_owner: Option<String>,
}

/// Una tabla que el servicio solo lee y es de otro servicio: no se propone,
/// se pide por el contrato del dueño.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct CrossRead {
    pub table: String,
    pub owner: String,
    pub terms: Vec<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct LinkReport {
    pub module: String,
    /// `false` si sus reglas no bajan a IR: entonces todo cuenta como leído.
    pub has_ir: bool,
    pub tables: Vec<TableLink>,
    /// Términos sin tabla en esta base de datos.
    pub unmatched_terms: Vec<String>,
    pub cross_reads: Vec<CrossRead>,
}

/// Columnas en las que puede estar un atributo: la anotada, su id y, si es
/// un `ref`, `<id>_id` y `<id>_key`.
fn column_names(term: &Term) -> Vec<Vec<String>> {
    term.attributes
        .iter()
        .filter(|a| !a.many)
        .map(|a| {
            if let Some(c) = &a.column {
                return vec![c.to_lowercase()];
            }
            let id = a.id.to_lowercase();
            if a.value_type == ValueType::Ref {
                vec![format!("{id}_id"), format!("{id}_key"), id]
            } else {
                vec![id]
            }
        })
        .collect()
}

/// Cuántos atributos del término tienen columna en la tabla.
fn shared_columns(term: &Term, table: &Table) -> usize {
    let cols: BTreeSet<String> = table
        .columns
        .iter()
        .map(|c| c.name.to_lowercase())
        .collect();
    column_names(term)
        .iter()
        .filter(|names| names.iter().any(|n| cols.contains(n)))
        .count()
}

/// La tabla de un término, y por qué.
fn table_for<'a>(
    term: &Term,
    tables: &'a BTreeMap<String, &'a Table>,
    by_key: &BTreeMap<String, Vec<&'a Table>>,
) -> Option<(String, String)> {
    if let Some(t) = &term.table {
        let id = table_id(t);
        return tables
            .contains_key(&id)
            .then(|| (id, "el vocabulario dice que sale de esta tabla".into()));
    }
    let mut named: Vec<&Table> = Vec::new();
    for raw in [term.id.as_str(), term.name.as_str()] {
        if let Some(found) = entity_key(raw).and_then(|k| by_key.get(&k)) {
            for t in found {
                if !named.iter().any(|n| n.id() == t.id()) {
                    named.push(t);
                }
            }
        }
    }
    if let Some(best) = named
        .iter()
        .max_by_key(|t| (shared_columns(term, t), std::cmp::Reverse(t.id())))
    {
        let why = if named.len() > 1 {
            format!(
                "se llama como el término {} (de {} tablas con ese nombre, la que más columnas comparte)",
                term.id,
                named.len()
            )
        } else {
            format!("se llama como el término {}", term.id)
        };
        return Some((best.id(), why));
    }
    // Solo por columnas: la única con más, si cubre la mayoría.
    let attrs = column_names(term).len();
    if attrs == 0 {
        return None;
    }
    let mut scored: Vec<(usize, &Table)> = tables
        .values()
        .map(|t| (shared_columns(term, t), *t))
        .filter(|(n, _)| *n > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    let (n, best) = *scored.first()?;
    let tie = scored.get(1).is_some_and(|(m, _)| *m == n);
    (!tie && n as f64 / attrs as f64 >= MIN_COLUMN_SHARE).then(|| {
        (
            best.id(),
            format!("tiene {n} de las {attrs} columnas del término {}", term.id),
        )
    })
}

/// Las tablas del legacy que necesita `input.module`, con `split` para saber
/// de quién son hoy.
pub fn link(schema: &Schema, split: &Split, input: &ModuleInput) -> LinkReport {
    let tables: BTreeMap<String, &Table> = schema.tables.iter().map(|t| (t.id(), t)).collect();
    let mut by_key: BTreeMap<String, Vec<&Table>> = BTreeMap::new();
    for t in &schema.tables {
        if let Some(k) = entity_key(&t.name) {
            by_key.entry(k).or_default().push(t);
        }
    }
    let terms: Vec<&Term> = input
        .vocabulary
        .iter()
        .flat_map(|v| v.terms.iter())
        .collect();
    // Sin IR, nada se escribe: todo cuenta como leído.
    let mut writes = match &input.ir {
        Some(ir) => usage(ir).1,
        None => BTreeSet::new(),
    };
    // Las listas de un término que se escribe se escriben con él.
    let mut changed = true;
    while changed {
        changed = false;
        for t in &terms {
            if !writes.contains(&t.id) {
                continue;
            }
            for a in &t.attributes {
                if a.many
                    && let Some(r) = &a.reference
                    && writes.insert(r.clone())
                {
                    changed = true;
                }
            }
        }
    }
    let module = input.module.as_str();
    let mut found: BTreeMap<String, (Role, Vec<String>, Vec<String>)> = BTreeMap::new();
    let mut cross: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    let mut unmatched = Vec::new();
    for term in &terms {
        // Lo que está en su vocabulario y ninguna operación usa también es
        // de sus datos, como lectura.
        let role = if writes.contains(&term.id) {
            Role::Own
        } else {
            Role::Read
        };
        let Some((id, why)) = table_for(term, &tables, &by_key) else {
            unmatched.push(term.id.clone());
            continue;
        };
        let owner = split.owner_of(&id).filter(|o| *o != module);
        if role == Role::Read
            && let Some(o) = owner
            && !found.contains_key(&id)
        {
            let e = cross
                .entry(id)
                .or_insert_with(|| (o.to_owned(), Vec::new()));
            e.1.push(term.id.clone());
            continue;
        }
        cross.remove(&id);
        let e = found.entry(id).or_insert((role, Vec::new(), Vec::new()));
        e.0 = e.0.min(role);
        e.1.push(term.id.clone());
        e.2.push(why);
    }
    // Tablas pivote y de detalle: sin término, con FKs solo hacia las que
    // escribe (no hacia las que solo lee: esas son de otro).
    // Una que se llama como un término enlazado a otra tabla (`public.orders`
    // si `order` sale de `billing.orders`) no es suya.
    let term_keys: BTreeSet<String> = terms.iter().filter_map(|t| entity_key(&t.id)).collect();
    let mut children = Vec::new();
    for (id, t) in &tables {
        if found.contains_key(id)
            || cross.contains_key(id)
            || t.foreign_keys.is_empty()
            || entity_key(&t.name).is_some_and(|k| term_keys.contains(&k))
        {
            continue;
        }
        let refs: BTreeSet<String> = t
            .foreign_keys
            .iter()
            .map(|f| table_id(&f.ref_table))
            .collect();
        if refs
            .iter()
            .all(|r| r != id && found.get(r).is_some_and(|f| f.0 == Role::Own))
        {
            children.push((id.clone(), refs));
        }
    }
    let mut out: Vec<TableLink> = found
        .into_iter()
        .map(|(table, (role, terms, why))| {
            let reason = match role {
                Role::Own => format!("escribe {}: {}", terms.join(", "), why.join("; ")),
                _ => format!("lee {}: {}", terms.join(", "), why.join("; ")),
            };
            TableLink {
                current_owner: split.owner_of(&table).map(str::to_owned),
                table,
                role,
                terms,
                reason,
            }
        })
        .collect();
    for (table, refs) in children {
        out.push(TableLink {
            current_owner: split.owner_of(&table).map(str::to_owned),
            reason: format!(
                "ningún término sale de ella y sus FKs apuntan a {}",
                refs.into_iter().collect::<Vec<_>>().join(", ")
            ),
            table,
            role: Role::Child,
            terms: Vec::new(),
        });
    }
    out.sort_by(|a, b| a.table.cmp(&b.table));
    LinkReport {
        module: input.module.clone(),
        has_ir: input.ir.is_some(),
        tables: out,
        unmatched_terms: unmatched,
        cross_reads: cross
            .into_iter()
            .map(|(table, (owner, terms))| CrossRead {
                table,
                owner,
                terms,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DDL: &str = "
CREATE TABLE public.customers (id text PRIMARY KEY, email text NOT NULL, tier text);
CREATE TABLE public.orders (
    id text PRIMARY KEY,
    customer_id text REFERENCES public.customers(id),
    total numeric, discount numeric, status text, created_at timestamp
);
CREATE TABLE public.order_lines (
    id text PRIMARY KEY, order_id text REFERENCES public.orders(id),
    product_code text, quantity integer, amount numeric
);
CREATE TABLE public.order_tags (
    order_id text REFERENCES public.orders(id), tag text
);
CREATE TABLE public.shop_config (id int PRIMARY KEY, min_order_amount numeric, extra text);
CREATE TABLE public.audit_log (id bigint PRIMARY KEY);
CREATE TABLE public.customer_notes (id text PRIMARY KEY, customer_id text REFERENCES public.customers(id));
CREATE TABLE billing.orders (id text PRIMARY KEY, invoice text);
";

    /// Las reglas de la tienda de myfactory-rules, sin tablas anotadas.
    fn shop(with_ir: bool) -> ModuleInput {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../myfactory-rules/tests/fixtures/shop/rules");
        let (set, issues) = myfactory_rules::RuleSet::load_dir(&dir).unwrap();
        assert!(issues.is_empty(), "{issues:?}");
        let ir = if with_ir {
            myfactory_ir::lower("pedidos", &set).ok()
        } else {
            None
        };
        ModuleInput {
            module: "pedidos".into(),
            vocabulary: set.vocabulary,
            ir,
        }
    }

    fn split(owners: &[(&str, &str)]) -> Split {
        serde_json::from_value(serde_json::json!({
            "version": "dbschema/v1",
            "tables": owners.iter().map(|(t, o)| serde_json::json!({
                "table": t, "owner": o, "status": "manual", "confidence": "high", "reason": ""
            })).collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    fn get<'a>(r: &'a LinkReport, table: &str) -> Option<&'a TableLink> {
        r.tables.iter().find(|t| t.table == table)
    }

    #[test]
    fn links_the_tables_of_the_terms_it_uses() {
        let schema = myfactory_dbschema::parse(DDL).schema;
        let r = link(&schema, &split(&[]), &shop(true));
        assert!(r.has_ir);
        // Por nombre; billing.orders también se llama así, pero comparte
        // menos columnas.
        let orders = get(&r, "public.orders").expect("orders");
        assert_eq!(orders.role, Role::Own);
        assert_eq!(orders.terms, ["order"]);
        assert!(get(&r, "billing.orders").is_none());
        // Las líneas se escriben con el pedido.
        assert_eq!(get(&r, "public.order_lines").unwrap().role, Role::Own);
        assert!(get(&r, "public.customers").is_some());
        // settings no se llama como ninguna tabla: llega por columnas
        // (shop_config tiene min_order_amount, 1 de 1).
        assert_eq!(
            get(&r, "public.shop_config").map(|t| t.terms.clone()),
            Some(vec!["settings".to_string()])
        );
        // order_tags: sin término y su FK apunta a orders.
        assert_eq!(get(&r, "public.order_tags").unwrap().role, Role::Child);
        assert!(get(&r, "public.audit_log").is_none());
        // customer solo se lee: lo que cuelga de customers no es suyo.
        assert!(get(&r, "public.customer_notes").is_none());
        assert!(r.unmatched_terms.is_empty(), "{:?}", r.unmatched_terms);
    }

    #[test]
    fn a_read_table_of_another_service_is_a_cross_read() {
        let schema = myfactory_dbschema::parse(DDL).schema;
        let input = shop(true);
        let (reads, writes) = usage(input.ir.as_ref().unwrap());
        assert!(reads.contains("customer") && !writes.contains("customer"));
        let s = split(&[("public.customers", "clientes"), ("public.orders", "otro")]);
        let r = link(&schema, &s, &input);
        assert!(get(&r, "public.customers").is_none());
        assert_eq!(r.cross_reads[0].table, "public.customers");
        assert_eq!(r.cross_reads[0].owner, "clientes");
        // Lo que escribe se propone aunque hoy sea de otro.
        let orders = get(&r, "public.orders").unwrap();
        assert_eq!(orders.current_owner.as_deref(), Some("otro"));
    }

    #[test]
    fn without_ir_everything_is_read_and_unknown_terms_are_listed() {
        let schema = myfactory_dbschema::parse(
            "CREATE TABLE public.orders (id text PRIMARY KEY, total numeric, status text);",
        )
        .schema;
        let r = link(&schema, &split(&[]), &shop(false));
        assert!(!r.has_ir);
        assert_eq!(get(&r, "public.orders").unwrap().role, Role::Read);
        let mut un = r.unmatched_terms.clone();
        un.sort();
        assert_eq!(un, ["customer", "order_line", "settings"]);
    }

    #[test]
    fn the_annotated_table_wins() {
        let schema = myfactory_dbschema::parse(DDL).schema;
        let mut input = shop(true);
        for t in &mut input.vocabulary.as_mut().unwrap().terms {
            if t.id == "order" {
                t.table = Some("billing.orders".into());
            }
        }
        let r = link(&schema, &split(&[]), &input);
        assert_eq!(get(&r, "billing.orders").unwrap().terms, ["order"]);
        assert!(get(&r, "public.orders").is_none());
    }
}
