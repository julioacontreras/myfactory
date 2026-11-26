//! El schema de la base de datos de un servicio como [`Schema`] de
//! myfactory-dbschema, para verlo y editarlo en el editor visual (pestaña
//! Edit de Database), y el camino de vuelta: el schema editado como
//! vocabulario.
//!
//! Las tablas de un servicio salen de su vocabulario, igual que en
//! `src/generated/schema.sql` (ver `pg.rs`):
//! - una tabla por término en el esquema del servicio, con su clave `_key`
//!   (`text`, la clave primaria) y una columna por atributo;
//! - un `ref` es la columna `<atributo>_key` con su FK a la tabla del término
//!   al que apunta;
//! - una lista de `ref` es la tabla hija `<término>__<atributo>`
//!   (`parent_key`, `pos`, `child_key`);
//! - un `enum` es un tipo enum del schema (`<término>_<atributo>`): en
//!   Postgres va como `text` con `CHECK`, pero así se editan sus valores;
//! - una lista de valores es un array (`text[]`).
//!
//! Lo que el vocabulario no puede decir (índices, `UNIQUE`, `CHECK`, claves
//! compuestas, FKs a otras columnas, tipos que no son de un atributo...) sale
//! como error en [`to_vocabulary`].

use std::collections::{BTreeMap, BTreeSet};

use myfactory_dbschema::{
    Column, EnumType, ForeignKey, Issue, Level, Renames, Schema, Table, VERSION,
};
use myfactory_rules::{Attribute, Confidence, ID_ATTRIBUTE, Status, Term, ValueType, Vocabulary};

use crate::names::crate_name;

/// La clave de cada tabla.
pub const KEY: &str = "_key";
/// Sufijo de la columna de un `ref`.
const REF_SUFFIX: &str = "_key";
/// Separador de la tabla hija de una lista de `ref`.
const CHILD_SEP: &str = "__";
const PARENT_KEY: &str = "parent_key";
const POS: &str = "pos";
const CHILD_KEY: &str = "child_key";

/// Tipos de columna que caben en un atributo.
pub const TYPES: [&str; 6] = [
    "text",
    "bigint",
    "numeric",
    "boolean",
    "date",
    "timestamptz",
];

/// El esquema de Postgres del servicio (`order_service`).
pub fn schema_name(module: &str) -> String {
    crate_name(module)
}

fn sql_type(t: ValueType) -> &'static str {
    match t {
        ValueType::Integer => "bigint",
        ValueType::Decimal => "numeric",
        ValueType::Boolean => "boolean",
        ValueType::Date => "date",
        ValueType::Datetime => "timestamptz",
        ValueType::String | ValueType::Enum | ValueType::Ref => "text",
    }
}

fn enum_type_name(term: &str, attr: &str) -> String {
    format!("{term}_{attr}")
}

fn key_column() -> Column {
    Column {
        name: KEY.into(),
        data_type: "text".into(),
        nullable: false,
        default: None,
        comment: None,
    }
}

/// Las tablas del servicio según su vocabulario.
pub fn to_schema(module: &str, vocabulary: &Vocabulary) -> Schema {
    let schema = schema_name(module);
    let id = |term: &str| format!("{schema}.{term}");
    let mut out = Schema {
        version: VERSION.into(),
        ..Default::default()
    };
    for t in &vocabulary.terms {
        let mut table = Table {
            schema: schema.clone(),
            name: t.id.clone(),
            columns: vec![key_column()],
            primary_key: vec![KEY.into()],
            comment: t.description.clone(),
            ..Default::default()
        };
        for a in &t.attributes {
            let target = a.reference.clone().unwrap_or_default();
            match (a.value_type, a.many) {
                (ValueType::Ref, false) => {
                    let col = format!("{}{REF_SUFFIX}", a.id);
                    table.columns.push(Column {
                        name: col.clone(),
                        data_type: "text".into(),
                        nullable: true,
                        default: None,
                        comment: a.description.clone(),
                    });
                    table.foreign_keys.push(ForeignKey {
                        name: None,
                        columns: vec![col],
                        ref_table: id(&target),
                        ref_columns: vec![KEY.into()],
                        on_delete: Some("SET NULL".into()),
                    });
                }
                (ValueType::Ref, true) => {
                    let text = |name: &str| Column {
                        name: name.into(),
                        data_type: "text".into(),
                        nullable: false,
                        default: None,
                        comment: None,
                    };
                    out.tables.push(Table {
                        schema: schema.clone(),
                        name: format!("{}{CHILD_SEP}{}", t.id, a.id),
                        columns: vec![
                            text(PARENT_KEY),
                            Column {
                                name: POS.into(),
                                data_type: "integer".into(),
                                nullable: false,
                                default: None,
                                comment: None,
                            },
                            text(CHILD_KEY),
                        ],
                        primary_key: vec![PARENT_KEY.into(), POS.into()],
                        foreign_keys: vec![
                            ForeignKey {
                                name: None,
                                columns: vec![PARENT_KEY.into()],
                                ref_table: id(&t.id),
                                ref_columns: vec![KEY.into()],
                                on_delete: Some("CASCADE".into()),
                            },
                            ForeignKey {
                                name: None,
                                columns: vec![CHILD_KEY.into()],
                                ref_table: id(&target),
                                ref_columns: vec![KEY.into()],
                                on_delete: Some("CASCADE".into()),
                            },
                        ],
                        comment: a.description.clone(),
                        ..Default::default()
                    });
                }
                (vt, many) => {
                    let base = if vt == ValueType::Enum {
                        let name = enum_type_name(&t.id, &a.id);
                        out.enums.push(EnumType {
                            schema: schema.clone(),
                            name: name.clone(),
                            values: a.values.clone(),
                        });
                        format!("{schema}.{name}")
                    } else {
                        sql_type(vt).to_owned()
                    };
                    table.columns.push(Column {
                        name: a.id.clone(),
                        data_type: if many { format!("{base}[]") } else { base },
                        nullable: !many && !a.required,
                        default: None,
                        comment: a.description.clone(),
                    });
                }
            }
        }
        out.tables.push(table);
    }
    out.tables.sort_by_key(Table::id);
    out.enums.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// El vocabulario que dice un schema editado, y lo que no cabe en él.
#[derive(Debug, Clone, PartialEq)]
pub struct Applied {
    pub vocabulary: Vocabulary,
    pub issues: Vec<Issue>,
}

fn error(at: impl Into<String>, message: impl Into<String>) -> Issue {
    Issue {
        level: Level::Error,
        at: at.into(),
        message: message.into(),
    }
}

fn warning(at: impl Into<String>, message: impl Into<String>) -> Issue {
    Issue {
        level: Level::Warning,
        at: at.into(),
        message: message.into(),
    }
}

/// `public.orders` → `orders` si es del esquema `schema`.
fn local<'a>(id: &'a str, schema: &str) -> Option<&'a str> {
    id.strip_prefix(schema)?.strip_prefix('.')
}

/// Tipo de la columna como atributo: (tipo, si es lista, valores del enum).
/// `Err` con el motivo si no cabe; el `bool` dice si era un sinónimo (se
/// guardará con el tipo de siempre).
fn attribute_type(
    data_type: &str,
    enums: &[EnumType],
    schema: &str,
) -> Result<(ValueType, bool, Vec<String>, bool), String> {
    let t = data_type.trim();
    let (base, many) = match t.strip_suffix("[]") {
        Some(b) => (b.trim(), true),
        None => (t, false),
    };
    let plain = base.replace('"', "");
    let found = enums.iter().find(|e| {
        plain == format!("{}.{}", e.schema, e.name) || (e.schema == schema && plain == e.name)
    });
    if let Some(e) = found {
        return Ok((ValueType::Enum, many, e.values.clone(), true));
    }
    let lower = plain.to_ascii_lowercase();
    let head = lower.split('(').next().unwrap_or_default().trim();
    let (vt, exact) = match head {
        "text" => (ValueType::String, true),
        "varchar" | "character varying" | "character" | "char" | "citext" => {
            (ValueType::String, false)
        }
        "bigint" => (ValueType::Integer, true),
        "integer" | "int" | "int4" | "int8" | "smallint" | "int2" => (ValueType::Integer, false),
        "numeric" if lower == "numeric" => (ValueType::Decimal, true),
        "numeric" | "decimal" => (ValueType::Decimal, false),
        "boolean" => (ValueType::Boolean, true),
        "bool" => (ValueType::Boolean, false),
        "date" => (ValueType::Date, true),
        "timestamptz" => (ValueType::Datetime, true),
        "timestamp with time zone" | "timestamp" | "timestamp without time zone" => {
            (ValueType::Datetime, false)
        }
        _ => {
            return Err(format!(
                "el tipo {t} no cabe en un atributo: usa {}, un enum o un array de uno de ellos",
                TYPES.join(", ")
            ));
        }
    };
    Ok((vt, many, Vec::new(), exact))
}

/// El vocabulario `old` con los renombres del editor (términos y atributos).
/// Los términos que cambian de id con estos renombres (tablas que no son
/// hijas): id viejo → id nuevo.
pub fn term_renames(module: &str, renames: &Renames) -> BTreeMap<String, String> {
    term_renames_in(renames, &schema_name(module))
}

fn term_renames_in(renames: &Renames, schema: &str) -> BTreeMap<String, String> {
    let mut terms = BTreeMap::new();
    for r in &renames.tables {
        if let (Some(from), Some(to)) = (local(&r.from, schema), local(&r.to, schema))
            && !from.contains(CHILD_SEP)
            && !to.contains(CHILD_SEP)
        {
            terms.insert(from.to_owned(), to.to_owned());
        }
    }
    terms
}

fn renamed(old: &Vocabulary, renames: &Renames, schema: &str) -> Vocabulary {
    let mut voc = old.clone();
    // Términos: tablas que no son hijas.
    let terms = term_renames_in(renames, schema);
    for t in &mut voc.terms {
        if let Some(to) = terms.get(&t.id) {
            t.id = to.clone();
        }
        for a in &mut t.attributes {
            if let Some(r) = a.reference.as_mut()
                && let Some(to) = terms.get(r)
            {
                *r = to.clone();
            }
        }
    }
    let rename_attr = |voc: &mut Vocabulary, term: &str, from: &str, to: &str| {
        if let Some(t) = voc.terms.iter_mut().find(|t| t.id == term)
            && let Some(a) = t.attributes.iter_mut().find(|a| a.id == from)
        {
            a.id = to.to_owned();
        }
    };
    // Listas de ref: la tabla hija cambia de nombre.
    for r in &renames.tables {
        let (Some(from), Some(to)) = (local(&r.from, schema), local(&r.to, schema)) else {
            continue;
        };
        if let (Some((fp, fa)), Some((tp, ta))) =
            (from.split_once(CHILD_SEP), to.split_once(CHILD_SEP))
        {
            let parent = terms.get(fp).map(String::as_str).unwrap_or(fp);
            if parent == tp {
                rename_attr(&mut voc, tp, fa, ta);
            }
        }
    }
    // Columnas: el atributo de la columna (`customer_key` → `customer`).
    for c in &renames.columns {
        let Some(term) = local(&c.table, schema) else {
            continue;
        };
        let Some(t) = voc.terms.iter().find(|t| t.id == term) else {
            continue;
        };
        let is_ref = |id: &str| {
            t.attributes
                .iter()
                .any(|a| a.id == id && a.value_type == ValueType::Ref && !a.many)
        };
        let (from, to) = match (
            c.from.strip_suffix(REF_SUFFIX),
            c.to.strip_suffix(REF_SUFFIX),
        ) {
            (Some(f), Some(to)) if is_ref(f) => (f.to_owned(), to.to_owned()),
            _ => (c.from.clone(), c.to.clone()),
        };
        rename_attr(&mut voc, term, &from, &to);
    }
    voc
}

/// El vocabulario que dice `edited`, partiendo de `old` (lo que el schema
/// no dice, como el nombre de cada término, su traza o la columna del
/// legacy, se conserva). `renames` son los del editor.
pub fn to_vocabulary(
    module: &str,
    old: &Vocabulary,
    edited: &Schema,
    renames: &Renames,
) -> Applied {
    let schema = schema_name(module);
    let mut issues = Vec::new();
    let base = renamed(old, renames, &schema);

    let mut mine: Vec<&Table> = Vec::new();
    for t in &edited.tables {
        if t.schema == schema {
            mine.push(t);
        } else {
            issues.push(error(
                t.id(),
                format!("las tablas de un servicio van en su esquema, {schema}"),
            ));
        }
    }
    for v in &edited.views {
        issues.push(error(v.id(), "un servicio no tiene vistas"));
    }
    let terms: BTreeSet<&str> = mine
        .iter()
        .map(|t| t.name.as_str())
        .filter(|n| !n.contains(CHILD_SEP))
        .collect();
    let target = |fk: &ForeignKey| -> Option<String> {
        let name = local(&fk.ref_table, &schema)?;
        let to_key = fk.ref_columns.is_empty() || fk.ref_columns == [KEY];
        (terms.contains(name) && to_key).then(|| name.to_owned())
    };

    let mut used_enums: BTreeSet<String> = BTreeSet::new();
    let mut built: Vec<Term> = Vec::new();
    for t in mine.iter().filter(|t| !t.name.contains(CHILD_SEP)) {
        let at = t.id();
        let old_term = base.terms.iter().find(|x| x.id == t.name);
        match t.column(KEY) {
            Some(k) if k.data_type.trim() == "text" => {}
            Some(_) => issues.push(error(format!("{at}.{KEY}"), "la clave _key es text")),
            None => issues.push(error(&at, "le falta la clave _key (text)")),
        }
        if t.primary_key != [KEY] {
            issues.push(error(&at, "la clave primaria de un término es solo _key"));
        }
        if !t.uniques.is_empty() {
            issues.push(error(&at, "el vocabulario no tiene UNIQUE"));
        }
        if !t.indexes.is_empty() {
            issues.push(error(
                &at,
                "el vocabulario no tiene índices: los pone el generador",
            ));
        }
        if !t.checks.is_empty() {
            issues.push(error(
                &at,
                "el vocabulario no tiene CHECK: una lista de valores es un enum, y lo demás va en una regla",
            ));
        }
        let mut fk_of: BTreeMap<&str, &ForeignKey> = BTreeMap::new();
        for fk in &t.foreign_keys {
            match fk.columns.as_slice() {
                [c] => {
                    fk_of.insert(c.as_str(), fk);
                }
                _ => issues.push(error(
                    &at,
                    format!(
                        "la FK ({}) tiene varias columnas: un ref es una sola, <atributo>_key",
                        fk.columns.join(", ")
                    ),
                )),
            }
        }
        let mut attributes: Vec<Attribute> = Vec::new();
        for c in t.columns.iter().filter(|c| c.name != KEY) {
            let cat = format!("{at}.{}", c.name);
            if c.default.is_some() {
                issues.push(warning(
                    &cat,
                    "el valor por defecto no se guarda: lo pone el generador",
                ));
            }
            let a = if let Some(fk) = fk_of.get(c.name.as_str()) {
                let Some(id) = c.name.strip_suffix(REF_SUFFIX).filter(|s| !s.is_empty()) else {
                    issues.push(error(&cat, "la columna de un ref se llama <atributo>_key"));
                    continue;
                };
                let Some(to) = target(fk) else {
                    issues.push(error(
                        &cat,
                        format!(
                            "la FK apunta a {}: un ref apunta al _key de otro término del servicio",
                            fk.ref_table
                        ),
                    ));
                    continue;
                };
                if c.data_type.trim() != "text" {
                    issues.push(error(&cat, "la columna de un ref es text"));
                }
                let mut a = old_attr(old_term, id);
                // `required` de un ref no sale en el schema (su columna
                // siempre admite nulos): se conserva el del vocabulario.
                a.value_type = ValueType::Ref;
                a.many = false;
                a.values.clear();
                a.reference = Some(to);
                a.description = c.comment.clone();
                a
            } else {
                let (vt, many, values, exact) =
                    match attribute_type(&c.data_type, &edited.enums, &schema) {
                        Ok(x) => x,
                        Err(e) => {
                            issues.push(error(&cat, e));
                            continue;
                        }
                    };
                if !exact {
                    issues.push(warning(
                        &cat,
                        format!("{} se guarda como {}", c.data_type, sql_type(vt)),
                    ));
                }
                if vt == ValueType::Enum {
                    used_enums.insert(c.data_type.trim().trim_end_matches("[]").replace('"', ""));
                }
                let mut a = old_attr(old_term, &c.name);
                a.value_type = vt;
                a.many = many;
                // Una lista nunca es nula: conserva lo que dijera el vocabulario.
                if !many {
                    a.required = !c.nullable;
                }
                a.values = values;
                a.reference = None;
                a.description = c.comment.clone();
                a
            };
            if attributes.iter().any(|x| x.id == a.id) {
                issues.push(error(&cat, format!("el atributo {} sale dos veces", a.id)));
                continue;
            }
            attributes.push(a);
        }
        // Una tabla nueva lleva siempre su `id`; quitárselo a una que lo
        // tenía se avisa.
        if !attributes.iter().any(|a| a.id == ID_ATTRIBUTE) {
            match old_term {
                None => attributes.insert(0, Attribute::id(None)),
                Some(o) if o.has_id() => issues.push(warning(
                    &at,
                    "sin la columna id, guardar y borrar necesitan una clave",
                )),
                Some(_) => {}
            }
        }
        built.push(Term {
            id: t.name.clone(),
            name: old_term.map_or_else(|| t.name.clone(), |o| o.name.clone()),
            description: t.comment.clone(),
            attributes,
            table: old_term.and_then(|o| o.table.clone()),
            trace: old_term.map(|o| o.trace.clone()).unwrap_or_default(),
            confidence: old_term.map_or(Confidence::High, |o| o.confidence),
            status: old_term.map_or(Status::Edited, |o| o.status),
        });
    }

    // Tablas hijas: las listas de ref.
    for t in mine.iter().filter(|t| t.name.contains(CHILD_SEP)) {
        let at = t.id();
        let (parent, attr) = t.name.split_once(CHILD_SEP).unwrap_or_default();
        let Some(pi) = built.iter().position(|x| x.id == parent) else {
            issues.push(error(
                &at,
                format!(
                    "una tabla <término>__<atributo> es una lista de ref, y no hay término {parent}"
                ),
            ));
            continue;
        };
        let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
        if names != [PARENT_KEY, POS, CHILD_KEY] {
            issues.push(error(
                &at,
                "una lista de ref tiene solo parent_key, pos y child_key",
            ));
            continue;
        }
        let child = t
            .foreign_keys
            .iter()
            .find(|f| f.columns == [CHILD_KEY])
            .and_then(target);
        let Some(to) = child else {
            issues.push(error(
                format!("{at}.{CHILD_KEY}"),
                "child_key lleva una FK al _key del término de los elementos",
            ));
            continue;
        };
        if !t.indexes.is_empty() || !t.uniques.is_empty() || !t.checks.is_empty() {
            issues.push(error(
                &at,
                "una lista de ref no tiene índices, UNIQUE ni CHECK",
            ));
        }
        let old_term = base.terms.iter().find(|x| x.id == parent);
        let mut a = old_attr(old_term, attr);
        a.value_type = ValueType::Ref;
        a.many = true;
        a.values.clear();
        a.reference = Some(to);
        a.description = t.comment.clone();
        let term = &mut built[pi];
        if term.attributes.iter().any(|x| x.id == a.id) {
            issues.push(error(&at, format!("{parent} ya tiene un atributo {attr}")));
            continue;
        }
        term.attributes.push(a);
    }

    for e in &edited.enums {
        let id = format!("{}.{}", e.schema, e.name);
        if !used_enums.contains(&id) && !used_enums.contains(&e.name) {
            issues.push(warning(id, "ninguna columna usa este enum: no se guarda"));
        }
    }

    // Orden: el del vocabulario de antes; lo nuevo al final.
    let order = |id: &str| base.terms.iter().position(|t| t.id == id);
    built.sort_by_key(|t| order(&t.id).unwrap_or(usize::MAX));
    for t in &mut built {
        // `base` es `old` con los renombres: mismas posiciones.
        let Some(i) = order(&t.id) else {
            continue;
        };
        let o = &base.terms[i];
        let pos = |id: &str| o.attributes.iter().position(|a| a.id == id);
        t.attributes
            .sort_by_key(|a| pos(&a.id).unwrap_or(usize::MAX));
        // Lo que cambia una persona queda como editado.
        if old.terms[i] != *t {
            t.status = Status::Edited;
        }
    }
    Applied {
        vocabulary: Vocabulary {
            version: old.version.clone(),
            terms: built,
        },
        issues,
    }
}

/// El atributo `id` del término de antes, o uno nuevo.
fn old_attr(term: Option<&Term>, id: &str) -> Attribute {
    term.and_then(|t| t.attributes.iter().find(|a| a.id == id))
        .cloned()
        .unwrap_or_else(|| Attribute {
            id: id.to_owned(),
            name: None,
            value_type: ValueType::String,
            required: false,
            many: false,
            values: Vec::new(),
            reference: None,
            description: None,
            column: None,
            secret: false,
        })
}
