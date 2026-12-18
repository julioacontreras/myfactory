//! Qué tablas van a cada servicio, sin IA.
//!
//! Entrada: el schema y, por módulo, las tablas o modelos que su código lee y
//! escribe (los hechos `DataAccess` del analizador). Salida: una propuesta
//! que la persona revisa y aprueba ([`Split`], `split.json`).
//!
//! - Dueño: el único módulo que escribe la tabla. Si escriben varios, es
//!   `shared` (un conflicto: hay que decidir quién manda y que los demás
//!   pidan por su contrato). Si nadie escribe, el que más la lee (`read_only`,
//!   confianza media).
//! - Una tabla que nadie toca hereda el dueño de la tabla a la que apunta su
//!   FK (o de la que la apunta), si todas las vecinas con dueño son del mismo
//!   módulo (`inherited`). Si no, queda sin dueño (`unowned`).
//! - Las FKs entre tablas de módulos distintos se marcan: en bases de datos
//!   separadas no puede haber FK, solo el id y una llamada al otro servicio.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{Schema, Table};

/// Clave de una tabla o modelo para cruzar el código con el schema:
/// `App\Models\OrderItem`, `order_items`, `public.order_items` y
/// `OrderItems` dan `orderitem`.
pub fn entity_key(raw: &str) -> Option<String> {
    let last = raw
        .rsplit(['\\', '.', '/', ':'])
        .find(|s| !s.trim().is_empty())?;
    let mut s: String = last
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    if s.len() > 4 && s.ends_with("ies") {
        s.truncate(s.len() - 3);
        s.push('y');
    } else if s.len() > 4
        && ["ches", "shes", "sses", "xes"]
            .iter()
            .any(|e| s.ends_with(e))
    {
        s.truncate(s.len() - 2);
    } else if s.len() > 3 && s.ends_with('s') && !s.ends_with("ss") && !s.ends_with("us") {
        s.pop();
    }
    (!s.is_empty() && !s.chars().all(|c| c.is_ascii_digit())).then_some(s)
}

/// Lo que el código de un módulo hace con una tabla o modelo.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Access {
    /// Como lo nombra el código (`orders`, `App\Models\Order`).
    pub entity: String,
    /// `read`, `write`, `delete` o `unknown` (cuenta como lectura y escritura).
    pub operation: String,
    /// Veces.
    pub count: u32,
    /// Un sitio de ejemplo (`app/Order.php:12`).
    #[serde(default)]
    pub example: String,
}

/// Uso de las tablas de un módulo.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ModuleUsage {
    pub module: String,
    pub accesses: Vec<Access>,
}

#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Solo un módulo la escribe.
    Owned,
    /// Nadie la escribe; la lee un módulo (o uno más que los demás).
    ReadOnly,
    /// La escriben varios: hay que decidir.
    Shared,
    /// Nadie la toca; va con sus vecinas por FK.
    Inherited,
    /// Nadie la toca y no hay de quién heredar.
    Unowned,
    /// La puso la persona.
    Manual,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

/// Lecturas y escrituras de un módulo sobre una tabla.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub reads: u32,
    pub writes: u32,
}

/// Una tabla en el reparto.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TableSplit {
    /// `public.orders`.
    pub table: String,
    /// El módulo dueño; `None` si está por decidir.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub status: Status,
    pub confidence: Confidence,
    /// Por qué, para la persona.
    pub reason: String,
    /// Uso por módulo.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub usage: BTreeMap<String, Counts>,
    /// Propuesta de la IA para una tabla dudosa (compartida, sin dueño,
    /// solo leída o heredada). No se aplica sola: la persona la acepta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<Suggestion>,
}

/// Lo que propone la IA para una tabla.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Suggestion {
    /// El módulo que propone como dueño.
    pub owner: String,
    /// Por qué, en una frase.
    pub reason: String,
    /// Quién lo propone (`ia`).
    pub by: String,
}

impl Status {
    /// Tablas en las que la regla fija duda: se le pregunta a la IA.
    pub fn is_doubtful(self) -> bool {
        matches!(
            self,
            Status::Shared | Status::Unowned | Status::ReadOnly | Status::Inherited
        )
    }
}

/// Una FK entre tablas de módulos distintos.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CrossFk {
    pub table: String,
    pub columns: Vec<String>,
    pub ref_table: String,
    pub from_module: String,
    pub to_module: String,
}

/// `split.json`: el reparto de una base de datos.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Split {
    pub version: String,
    pub tables: Vec<TableSplit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cross_fks: Vec<CrossFk>,
    /// Lo que el código nombra y no está en el schema (`módulo: entidad`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmatched: Vec<String>,
}

impl Split {
    pub fn owner_of(&self, table: &str) -> Option<&str> {
        self.tables
            .iter()
            .find(|t| t.table == table)
            .and_then(|t| t.owner.as_deref())
    }

    /// Módulos con alguna tabla, en orden.
    pub fn modules(&self) -> Vec<String> {
        let set: BTreeSet<String> = self.tables.iter().filter_map(|t| t.owner.clone()).collect();
        set.into_iter().collect()
    }
}

/// Las tablas del schema por su clave ([`entity_key`]). Si dos tablas dan la
/// misma clave (`shop.orders` y `billing.orders`), las dos.
fn by_key(schema: &Schema) -> BTreeMap<String, Vec<String>> {
    let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in &schema.tables {
        if let Some(k) = entity_key(&t.name) {
            m.entry(k).or_default().push(t.id());
        }
    }
    m
}

/// Las tablas de la única clave que acaba en `k` con un prefijo de verdad
/// (`authmfaauditevent` para `mfaauditevent`). Si hay varias, ninguna: mejor
/// sin dueño que con uno equivocado.
fn by_suffix(keys: &BTreeMap<String, Vec<String>>, k: &str) -> Option<Vec<String>> {
    if k.len() < 4 {
        return None;
    }
    let mut found = keys
        .iter()
        .filter(|(key, _)| key.len() > k.len() && key.ends_with(k));
    let first = found.next()?;
    found.next().is_none().then(|| first.1.clone())
}

/// La propuesta de reparto.
pub fn split(schema: &Schema, usage: &[ModuleUsage]) -> Split {
    let keys = by_key(schema);
    // Tabla → módulo → lecturas y escrituras.
    let mut uses: BTreeMap<String, BTreeMap<String, Counts>> = BTreeMap::new();
    let mut unmatched = BTreeSet::new();
    for mu in usage {
        for a in &mu.accesses {
            let Some(k) = entity_key(&a.entity) else {
                continue;
            };
            // Si el código dice el esquema (`billing.orders`), esa; si no, todas
            // las que dan la clave.
            let tables: Vec<String> = match keys.get(&k) {
                Some(ts) if a.entity.contains('.') => {
                    let exact: Vec<String> = ts
                        .iter()
                        .filter(|t| t.ends_with(&a.entity) || a.entity.ends_with(*t))
                        .cloned()
                        .collect();
                    if exact.is_empty() { ts.clone() } else { exact }
                }
                Some(ts) => ts.clone(),
                // Sin la misma clave: la única tabla cuyo nombre acaba en ella
                // (un modelo `MfaAuditEvent` con `@@map("auth_mfa_audit_events")`).
                None => match by_suffix(&keys, &k) {
                    Some(ts) => ts,
                    None => {
                        unmatched.insert(format!("{}: {}", mu.module, a.entity));
                        continue;
                    }
                },
            };
            for t in tables {
                let c = uses
                    .entry(t)
                    .or_default()
                    .entry(mu.module.clone())
                    .or_default();
                match a.operation.as_str() {
                    "read" => c.reads += a.count,
                    "write" | "delete" => c.writes += a.count,
                    _ => {
                        c.reads += a.count;
                        c.writes += a.count;
                    }
                }
            }
        }
    }

    // 1. Con uso.
    let mut out: BTreeMap<String, TableSplit> = BTreeMap::new();
    for t in &schema.tables {
        let id = t.id();
        let u = uses.remove(&id).unwrap_or_default();
        let writers: Vec<&String> = u
            .iter()
            .filter(|(_, c)| c.writes > 0)
            .map(|(m, _)| m)
            .collect();
        let ts = if writers.len() == 1 {
            let others: Vec<&String> = u.keys().filter(|m| *m != writers[0]).collect();
            TableSplit {
                table: id.clone(),
                owner: Some(writers[0].clone()),
                status: Status::Owned,
                confidence: if others.is_empty() {
                    Confidence::High
                } else {
                    Confidence::Medium
                },
                reason: if others.is_empty() {
                    format!("only {} uses it", writers[0])
                } else {
                    format!(
                        "only {} writes it; {} also read it",
                        writers[0],
                        join(&others)
                    )
                },
                usage: u,
                suggestion: None,
            }
        } else if writers.len() > 1 {
            // Propone al que más escribe, pero queda como conflicto.
            let top = writers
                .iter()
                .max_by_key(|m| (u[**m].writes, std::cmp::Reverse((**m).clone())))
                .map(|m| (*m).clone());
            TableSplit {
                table: id.clone(),
                reason: format!(
                    "{} write it: decide who owns it and have the others request it through its contract",
                    join(&writers)
                ),
                owner: top,
                status: Status::Shared,
                confidence: Confidence::Low,
                usage: u,
                suggestion: None,
            }
        } else if !u.is_empty() {
            let top = u
                .iter()
                .max_by_key(|(m, c)| (c.reads, std::cmp::Reverse((*m).clone())))
                .map(|(m, _)| m.clone());
            let several = u.len() > 1;
            TableSplit {
                table: id.clone(),
                reason: if several {
                    format!(
                        "nobody writes it in the code; {} read it (mostly {})",
                        join(&u.keys().collect::<Vec<_>>()),
                        top.as_deref().unwrap_or("")
                    )
                } else {
                    format!(
                        "nobody writes it in the code; only {} reads it",
                        top.as_deref().unwrap_or("")
                    )
                },
                owner: top,
                status: Status::ReadOnly,
                confidence: if several {
                    Confidence::Low
                } else {
                    Confidence::Medium
                },
                usage: u,
                suggestion: None,
            }
        } else {
            TableSplit {
                table: id.clone(),
                owner: None,
                status: Status::Unowned,
                confidence: Confidence::Low,
                reason: "no module uses it in the code".into(),
                usage: u,
                suggestion: None,
            }
        };
        out.insert(id, ts);
    }

    // 2. Las que nadie toca, con sus vecinas por FK (hasta que no cambie nada).
    let neighbours = neighbours(schema);
    loop {
        let mut changed = false;
        let pending: Vec<String> = out
            .values()
            .filter(|t| t.status == Status::Unowned)
            .map(|t| t.table.clone())
            .collect();
        for id in pending {
            let owners: BTreeMap<String, Vec<String>> = neighbours
                .get(&id)
                .into_iter()
                .flatten()
                .filter_map(|n| {
                    out.get(n)
                        .and_then(|t| t.owner.clone().map(|o| (o, n.clone())))
                })
                .fold(BTreeMap::new(), |mut m, (o, n)| {
                    m.entry(o).or_insert_with(Vec::new).push(n);
                    m
                });
            if owners.len() == 1 {
                let (owner, via) = owners.into_iter().next().expect("uno");
                let t = out.get_mut(&id).expect("existe");
                t.owner = Some(owner.clone());
                t.status = Status::Inherited;
                t.confidence = Confidence::Medium;
                t.reason = format!(
                    "no module uses it; it goes with {} ({owner}) through its FK",
                    via.join(", ")
                );
                changed = true;
            } else if owners.len() > 1 {
                let t = out.get_mut(&id).expect("existe");
                t.reason = format!(
                    "no module uses it and its FKs tie it to {}: decide",
                    join(&owners.keys().collect::<Vec<_>>())
                );
            }
        }
        if !changed {
            break;
        }
    }

    let tables: Vec<TableSplit> = out.into_values().collect();
    let mut s = Split {
        version: crate::model::VERSION.into(),
        tables,
        cross_fks: Vec::new(),
        unmatched: unmatched.into_iter().collect(),
    };
    s.cross_fks = cross_fks(schema, &s);
    s
}

/// Tablas unidas por FK (en los dos sentidos).
fn neighbours(schema: &Schema) -> BTreeMap<String, BTreeSet<String>> {
    let mut m: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for t in &schema.tables {
        for fk in &t.foreign_keys {
            if fk.ref_table == t.id() {
                continue;
            }
            m.entry(t.id()).or_default().insert(fk.ref_table.clone());
            m.entry(fk.ref_table.clone()).or_default().insert(t.id());
        }
    }
    m
}

/// Las FKs entre tablas de dueños distintos, con un reparto dado (el
/// propuesto o el que guardó la persona).
pub fn cross_fks(schema: &Schema, split: &Split) -> Vec<CrossFk> {
    let mut out = Vec::new();
    for t in &schema.tables {
        let Some(from) = split.owner_of(&t.id()) else {
            continue;
        };
        for fk in &t.foreign_keys {
            let Some(to) = split.owner_of(&fk.ref_table) else {
                continue;
            };
            if from != to {
                out.push(CrossFk {
                    table: t.id(),
                    columns: fk.columns.clone(),
                    ref_table: fk.ref_table.clone(),
                    from_module: from.to_owned(),
                    to_module: to.to_owned(),
                });
            }
        }
    }
    out
}

/// Orden para crear o copiar tablas: cada una después de las que apunta por
/// FK. Los ciclos (raros, pero existen) van juntos, en orden de nombre.
pub fn dependency_order<'a>(
    schema: &Schema,
    tables: impl IntoIterator<Item = &'a Table>,
) -> Vec<String> {
    let set: BTreeSet<String> = tables.into_iter().map(Table::id).collect();
    let deps: BTreeMap<String, BTreeSet<String>> = schema
        .tables
        .iter()
        .filter(|t| set.contains(&t.id()))
        .map(|t| {
            (
                t.id(),
                t.foreign_keys
                    .iter()
                    .map(|f| f.ref_table.clone())
                    .filter(|r| set.contains(r) && *r != t.id())
                    .collect(),
            )
        })
        .collect();
    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    while done.len() < deps.len() {
        let ready: Vec<String> = deps
            .iter()
            .filter(|(t, d)| !done.contains(*t) && d.iter().all(|x| done.contains(x)))
            .map(|(t, _)| t.clone())
            .collect();
        let next = if ready.is_empty() {
            // Ciclo: el primero que falte.
            deps.keys()
                .filter(|t| !done.contains(*t))
                .take(1)
                .cloned()
                .collect()
        } else {
            ready
        };
        for t in next {
            done.insert(t.clone());
            out.push(t);
        }
    }
    out
}

fn join<T: AsRef<str>>(v: &[T]) -> String {
    v.iter().map(|s| s.as_ref()).collect::<Vec<_>>().join(", ")
}

/// Problemas de un reparto guardado por la persona: tablas que no están en el
/// schema, tablas del schema que faltan, módulos que no existen.
pub fn check(schema: &Schema, split: &Split, modules: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let ids: BTreeSet<String> = schema.tables.iter().map(Table::id).collect();
    let mut seen = BTreeSet::new();
    for t in &split.tables {
        if !ids.contains(&t.table) {
            out.push(format!("{}: not in the schema", t.table));
        }
        if !seen.insert(t.table.clone()) {
            out.push(format!("{}: repeated", t.table));
        }
        if let Some(o) = &t.owner
            && !modules.contains(o)
        {
            out.push(format!("{}: module {o} does not exist", t.table));
        }
    }
    for id in ids.difference(&seen) {
        out.push(format!("{id}: missing from the split"));
    }
    out
}
