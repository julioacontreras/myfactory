//! Enlace de la base de datos legacy con las de los servicios (`link.json`):
//! de qué tabla legacy sale cada término (la tabla del servicio) y de qué
//! columna legacy sale cada atributo (su columna).
//!
//! - La base de datos destino de una tabla es la de su módulo dueño en el
//!   reparto; la tabla destino, un término de su vocabulario; la columna
//!   destino, un atributo de ese término.
//! - [`seed`] pone lo que se sabe sin IA (`by: regla`): lo que ya dice el
//!   vocabulario (`table` y `column`) y los nombres que coinciden. La IA
//!   completa el resto (myfactory-analyzer) y la persona lo corrige.
//! - [`check`] valida un enlace guardado contra el schema y los destinos.
//!
//! La migración de datos lo aplica sobre el vocabulario antes de generar el
//! SQL: lo que dice `link.json` manda.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{Schema, Table};
use crate::split::{Confidence, entity_key};

/// Versión del enlace. La 2 añade `legacy_db`: un servicio puede recibir
/// tablas de varias bases de datos legacy.
pub const LINK_VERSION: &str = "2";

/// Quién puso un enlace.
pub const BY_RULE: &str = "regla";
pub const BY_AI: &str = "ia";
pub const BY_USER: &str = "usuario";

/// `link.json`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub version: String,
    /// Tablas legacy enlazadas con un término.
    pub tables: Vec<TableLink>,
    /// Tablas legacy sin término, con el motivo.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unlinked: Vec<Unlinked>,
}

/// Una tabla legacy → un término de un módulo.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TableLink {
    /// La base de datos legacy (`databases/<nombre>`). Vacío: la del
    /// contexto (el enlace de una sola base de datos).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub legacy_db: String,
    /// `public.users`.
    pub legacy_table: String,
    /// El módulo: su base de datos es la destino.
    pub module: String,
    /// El término: su tabla es la destino.
    pub term: String,
    /// `regla`, `ia` o `usuario`.
    pub by: String,
    pub confidence: Confidence,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<ColumnLink>,
}

/// Una columna legacy → un atributo del término.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ColumnLink {
    pub legacy_column: String,
    pub attribute: String,
    pub by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Unlinked {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub legacy_db: String,
    pub legacy_table: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    pub reason: String,
}

/// Lo que hay en un módulo para enlazar: los términos de su vocabulario.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Target {
    pub module: String,
    pub terms: Vec<TargetTerm>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct TargetTerm {
    pub id: String,
    pub name: String,
    /// La tabla legacy que ya dice el vocabulario.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
    pub attributes: Vec<TargetAttribute>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct TargetAttribute {
    pub id: String,
    /// `text`, `integer`, `ref`...
    #[serde(rename = "type")]
    pub value_type: String,
    /// La columna legacy que ya dice el vocabulario.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
}

impl Link {
    pub fn empty() -> Self {
        Self {
            version: LINK_VERSION.into(),
            tables: Vec::new(),
            unlinked: Vec::new(),
        }
    }

    pub fn table(&self, legacy_table: &str) -> Option<&TableLink> {
        self.tables.iter().find(|t| t.legacy_table == legacy_table)
    }
}

impl Target {
    pub fn term(&self, id: &str) -> Option<&TargetTerm> {
        self.terms.iter().find(|t| t.id == id)
    }
}

impl TargetTerm {
    pub fn attribute(&self, id: &str) -> Option<&TargetAttribute> {
        self.attributes.iter().find(|a| a.id == id)
    }
}

/// Para comparar nombres de columna y atributo: `firstName`, `first_name` y
/// `FirstName` dan `firstname`.
fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

/// Las columnas que se enlazan sin IA: la que dice el vocabulario si existe
/// y, si no, la del mismo nombre (`<atributo>_id` para un `ref`).
pub fn seed_columns(table: &Table, term: &TargetTerm) -> Vec<ColumnLink> {
    let mut used = BTreeSet::new();
    let mut out = Vec::new();
    for a in &term.attributes {
        let by_vocabulary = a
            .column
            .as_deref()
            .filter(|c| table.column(c).is_some())
            .map(|c| (c.to_owned(), "lo dice el vocabulario"));
        let by_name = || {
            let wanted: Vec<String> = if a.value_type == "ref" {
                vec![norm(&format!("{}_id", a.id)), norm(&a.id)]
            } else {
                vec![norm(&a.id)]
            };
            wanted.iter().find_map(|w| {
                table
                    .columns
                    .iter()
                    .find(|c| norm(&c.name) == *w)
                    .map(|c| (c.name.clone(), "mismo nombre"))
            })
        };
        let Some((column, reason)) = by_vocabulary.or_else(by_name) else {
            continue;
        };
        if !used.insert(column.clone()) {
            continue;
        }
        out.push(ColumnLink {
            legacy_column: column,
            attribute: a.id.clone(),
            by: BY_RULE.into(),
            reason: reason.into(),
        });
    }
    out
}

/// Lo que se enlaza sin IA. `owner` da el módulo dueño de cada tabla legacy
/// (el del reparto). Las tablas sin término van a `unlinked`: las que
/// pueden tenerlo (su módulo tiene vocabulario) son las que se le
/// preguntan a la IA ([`needs_ai`]).
pub fn seed(schema: &Schema, owner: impl Fn(&str) -> Option<String>, targets: &[Target]) -> Link {
    let mut link = Link::empty();
    for t in &schema.tables {
        let id = t.id();
        let Some(module) = owner(&id) else {
            link.unlinked.push(Unlinked {
                legacy_db: String::new(),
                legacy_table: id,
                module: None,
                reason: "sin módulo dueño en el reparto".into(),
            });
            continue;
        };
        let Some(target) = targets
            .iter()
            .find(|x| x.module == module)
            .filter(|x| !x.terms.is_empty())
        else {
            link.unlinked.push(Unlinked {
                legacy_db: String::new(),
                legacy_table: id,
                reason: format!("{module} no tiene vocabulario: extrae primero sus reglas"),
                module: Some(module),
            });
            continue;
        };
        let by_vocabulary = target
            .terms
            .iter()
            .find(|x| x.table.as_deref() == Some(id.as_str()))
            .map(|x| (x, "lo dice el vocabulario"));
        let by_name = || {
            let k = entity_key(&t.name)?;
            let mut found = target
                .terms
                .iter()
                .filter(|x| entity_key(&x.id).as_deref() == Some(k.as_str()));
            let first = found.next()?;
            found.next().is_none().then_some((first, "mismo nombre"))
        };
        match by_vocabulary.or_else(by_name) {
            Some((term, reason)) => link.tables.push(TableLink {
                legacy_db: String::new(),
                legacy_table: id,
                module,
                term: term.id.clone(),
                by: BY_RULE.into(),
                confidence: Confidence::High,
                reason: reason.into(),
                columns: seed_columns(t, term),
            }),
            None => link.unlinked.push(Unlinked {
                legacy_db: String::new(),
                legacy_table: id,
                module: Some(module),
                reason: "ningún término con ese nombre".into(),
            }),
        }
    }
    link
}

/// Tablas en las que puede ayudar la IA: sin término pero con un módulo con
/// vocabulario, o con término y atributos y columnas sin enlazar.
pub fn needs_ai(schema: &Schema, link: &Link, targets: &[Target]) -> Vec<String> {
    let has_vocabulary = |m: &str| targets.iter().any(|t| t.module == m && !t.terms.is_empty());
    let mut out = Vec::new();
    for u in &link.unlinked {
        if u.module.as_deref().is_some_and(has_vocabulary) {
            out.push(u.legacy_table.clone());
        }
    }
    for l in &link.tables {
        let (Some(table), Some(term)) = (
            schema.table(&l.legacy_table),
            targets
                .iter()
                .find(|t| t.module == l.module)
                .and_then(|t| t.term(&l.term)),
        ) else {
            continue;
        };
        let linked_attrs: BTreeSet<&str> = l.columns.iter().map(|c| c.attribute.as_str()).collect();
        let linked_cols: BTreeSet<&str> =
            l.columns.iter().map(|c| c.legacy_column.as_str()).collect();
        let free_attr = term
            .attributes
            .iter()
            .any(|a| !linked_attrs.contains(a.id.as_str()));
        let free_col = table
            .columns
            .iter()
            .any(|c| !linked_cols.contains(c.name.as_str()));
        if free_attr && free_col {
            out.push(l.legacy_table.clone());
        }
    }
    out.sort();
    out
}

/// Problemas de un enlace guardado: tablas o columnas que no están en el
/// schema, módulos, términos o atributos que no existen, repetidos.
pub fn check(link: &Link, schema: &Schema, targets: &[Target]) -> Vec<String> {
    check_with(link, &|_| Some(schema), targets)
}

/// Como [`check`], con varias bases de datos legacy: cada fila se valida
/// contra el schema de su `legacy_db`.
pub fn check_multi(
    link: &Link,
    schemas: &BTreeMap<String, Schema>,
    targets: &[Target],
) -> Vec<String> {
    check_with(link, &|db| schemas.get(db), targets)
}

/// `db.tabla`, o solo la tabla si no hay base de datos.
fn label(db: &str, table: &str) -> String {
    if db.is_empty() {
        table.to_owned()
    } else {
        format!("{db}.{table}")
    }
}

fn check_with<'a>(
    link: &Link,
    schema_of: &dyn Fn(&str) -> Option<&'a Schema>,
    targets: &[Target],
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut terms: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for l in &link.tables {
        let id = label(&l.legacy_db, &l.legacy_table);
        if !seen.insert((l.legacy_db.clone(), l.legacy_table.clone())) {
            out.push(format!("{id}: repetida"));
        }
        let table = match schema_of(&l.legacy_db) {
            Some(schema) => {
                let t = schema.table(&l.legacy_table);
                if t.is_none() {
                    out.push(format!("{id}: no está en el schema"));
                }
                t
            }
            None => {
                out.push(format!("{id}: la base de datos {} no existe", l.legacy_db));
                None
            }
        };
        let Some(target) = targets.iter().find(|t| t.module == l.module) else {
            out.push(format!("{id}: el módulo {} no existe", l.module));
            continue;
        };
        let Some(term) = target.term(&l.term) else {
            out.push(format!(
                "{id}: el término {} no está en el vocabulario de {}",
                l.term, l.module
            ));
            continue;
        };
        terms
            .entry((l.module.clone(), l.term.clone()))
            .or_default()
            .push(id.clone());
        let mut cols = BTreeSet::new();
        let mut attrs = BTreeSet::new();
        for c in &l.columns {
            if let Some(t) = table
                && t.column(&c.legacy_column).is_none()
            {
                out.push(format!("{id}: la columna {} no existe", c.legacy_column));
            }
            if term.attribute(&c.attribute).is_none() {
                out.push(format!(
                    "{id}: {} no es un atributo de {}",
                    c.attribute, l.term
                ));
            }
            if !cols.insert(&c.legacy_column) {
                out.push(format!(
                    "{id}: la columna {} está dos veces",
                    c.legacy_column
                ));
            }
            if !attrs.insert(&c.attribute) {
                out.push(format!(
                    "{id}: el atributo {}.{} sale de dos columnas",
                    l.term, c.attribute
                ));
            }
        }
    }
    for ((module, term), tables) in terms {
        if tables.len() > 1 {
            out.push(format!(
                "{module}.{term}: sale de varias tablas ({}); solo puede salir de una",
                tables.join(", ")
            ));
        }
    }
    for u in &link.unlinked {
        if !seen.insert((u.legacy_db.clone(), u.legacy_table.clone())) {
            out.push(format!(
                "{}: repetida",
                label(&u.legacy_db, &u.legacy_table)
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DDL: &str = "
        CREATE TABLE users (id int PRIMARY KEY, email text, first_name text);
        CREATE TABLE orders (id int PRIMARY KEY, user_id int REFERENCES users(id), total numeric);
        CREATE TABLE audit (id int PRIMARY KEY, what text);
        CREATE TABLE tbl_clientes (id int PRIMARY KEY, nombre text);
    ";

    fn attr(id: &str, ty: &str) -> TargetAttribute {
        TargetAttribute {
            id: id.into(),
            value_type: ty.into(),
            column: None,
        }
    }

    fn targets() -> Vec<Target> {
        vec![
            Target {
                module: "auth".into(),
                terms: vec![TargetTerm {
                    id: "user".into(),
                    name: "Usuario".into(),
                    table: None,
                    attributes: vec![attr("email", "text"), attr("firstName", "text")],
                }],
            },
            Target {
                module: "shop".into(),
                terms: vec![
                    TargetTerm {
                        id: "order".into(),
                        name: "Pedido".into(),
                        table: None,
                        attributes: vec![attr("user", "ref"), attr("amount", "decimal")],
                    },
                    TargetTerm {
                        id: "customer".into(),
                        name: "Cliente".into(),
                        table: Some("public.tbl_clientes".into()),
                        attributes: vec![TargetAttribute {
                            id: "name".into(),
                            value_type: "text".into(),
                            column: Some("nombre".into()),
                        }],
                    },
                ],
            },
            Target {
                module: "audit".into(),
                terms: vec![],
            },
        ]
    }

    fn owner(id: &str) -> Option<String> {
        match id {
            "public.users" => Some("auth".into()),
            "public.orders" | "public.tbl_clientes" => Some("shop".into()),
            "public.audit" => Some("audit".into()),
            _ => None,
        }
    }

    #[test]
    fn seed_by_vocabulary_and_name() {
        let schema = crate::parse(DDL).schema;
        let link = seed(&schema, owner, &targets());
        let users = link.table("public.users").unwrap();
        assert_eq!(
            (users.module.as_str(), users.term.as_str()),
            ("auth", "user")
        );
        let cols: Vec<(&str, &str)> = users
            .columns
            .iter()
            .map(|c| (c.legacy_column.as_str(), c.attribute.as_str()))
            .collect();
        assert_eq!(cols, [("email", "email"), ("first_name", "firstName")]);

        let orders = link.table("public.orders").unwrap();
        assert_eq!(orders.term, "order");
        // El ref, por `<atributo>_id`; `amount` no tiene columna.
        assert_eq!(orders.columns.len(), 1);
        assert_eq!(orders.columns[0].legacy_column, "user_id");

        let clientes = link.table("public.tbl_clientes").unwrap();
        assert_eq!(clientes.term, "customer");
        assert_eq!(clientes.reason, "lo dice el vocabulario");
        assert_eq!(clientes.columns[0].legacy_column, "nombre");

        let audit = link
            .unlinked
            .iter()
            .find(|u| u.legacy_table == "public.audit")
            .unwrap();
        assert!(audit.reason.contains("extrae primero"), "{}", audit.reason);
        assert!(check(&link, &schema, &targets()).is_empty());
    }

    #[test]
    fn ai_only_where_it_can_help() {
        let schema = crate::parse(DDL).schema;
        let link = seed(&schema, owner, &targets());
        // orders tiene `amount` sin columna y `total` libre; audit no tiene
        // vocabulario; users y tbl_clientes están completas (id no cuenta:
        // no hay atributo libre).
        assert_eq!(needs_ai(&schema, &link, &targets()), ["public.orders"]);
    }

    #[test]
    fn check_finds_problems() {
        let schema = crate::parse(DDL).schema;
        let mut link = seed(&schema, owner, &targets());
        let t = link.tables.iter_mut().find(|t| t.term == "user").unwrap();
        t.columns.push(ColumnLink {
            legacy_column: "nope".into(),
            attribute: "email".into(),
            by: BY_USER.into(),
            reason: String::new(),
        });
        link.tables.push(TableLink {
            legacy_db: String::new(),
            legacy_table: "public.audit".into(),
            module: "shop".into(),
            term: "order".into(),
            by: BY_USER.into(),
            confidence: Confidence::Low,
            reason: String::new(),
            columns: vec![],
        });
        link.tables.push(TableLink {
            legacy_db: String::new(),
            legacy_table: "public.ghost".into(),
            module: "auth".into(),
            term: "nope".into(),
            by: BY_USER.into(),
            confidence: Confidence::Low,
            reason: String::new(),
            columns: vec![],
        });
        let problems = check(&link, &schema, &targets()).join("\n");
        assert!(problems.contains("la columna nope no existe"), "{problems}");
        assert!(
            problems.contains("user.email sale de dos columnas"),
            "{problems}"
        );
        assert!(
            problems.contains("shop.order: sale de varias tablas"),
            "{problems}"
        );
        assert!(
            problems.contains("public.ghost: no está en el schema"),
            "{problems}"
        );
        assert!(problems.contains("el término nope no está"), "{problems}");
        // audit estaba en unlinked y ahora también enlazada.
        assert!(problems.contains("public.audit: repetida"), "{problems}");
    }

    #[test]
    fn check_multi_validates_each_db() {
        let mut schemas = BTreeMap::new();
        schemas.insert("legacy".to_owned(), crate::parse(DDL).schema);
        schemas.insert(
            "legacy2".to_owned(),
            crate::parse("CREATE TABLE clients (id int PRIMARY KEY, mail text);").schema,
        );
        let row = |db: &str, table: &str, term: &str, col: &str| TableLink {
            legacy_db: db.into(),
            legacy_table: table.into(),
            module: if term == "user" { "auth" } else { "shop" }.into(),
            term: term.into(),
            by: BY_USER.into(),
            confidence: Confidence::High,
            reason: String::new(),
            columns: vec![ColumnLink {
                legacy_column: col.into(),
                attribute: if term == "user" { "email" } else { "user" }.into(),
                by: BY_USER.into(),
                reason: String::new(),
            }],
        };
        let mut link = Link::empty();
        link.tables
            .push(row("legacy", "public.users", "user", "email"));
        link.tables
            .push(row("legacy2", "public.clients", "order", "mail"));
        assert!(check_multi(&link, &schemas, &targets()).is_empty());

        // La misma tabla en otra BD no es repetida; una columna de otra BD no vale.
        link.tables
            .push(row("legacy2", "public.users", "customer", "email"));
        link.tables
            .push(row("nope", "public.users", "customer", "email"));
        let problems = check_multi(&link, &schemas, &targets()).join("\n");
        assert!(
            problems.contains("legacy2.public.users: no está en el schema"),
            "{problems}"
        );
        assert!(
            problems.contains("la base de datos nope no existe"),
            "{problems}"
        );
        assert!(!problems.contains("repetida"), "{problems}");
    }
}
