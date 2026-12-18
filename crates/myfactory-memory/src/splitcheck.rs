//! Verificar el reparto de una base de datos con la IR de cada servicio.
//!
//! El vocabulario de cada módulo dice de qué tabla sale cada término
//! (`table`) y de qué columna cada atributo (`column`); los pasos de sus
//! flujos (IR) dicen qué términos lee (`load`, `list`) y cuáles escribe
//! (`create`, `save`, `delete`). Con eso se contrasta el reparto:
//!
//! - Un servicio escribe en una tabla que el reparto da a otro: error.
//! - Un servicio lee una tabla de otro: aviso (debe pedirla por su contrato
//!   o cambiar el reparto).
//! - Columnas del vocabulario que no están en la tabla, tipos que no
//!   encajan y columnas `NOT NULL` sin `DEFAULT` que un `create` no rellena.
//! - Tablas que el reparto da a un servicio y su IR no usa, y FKs que cruzan
//!   de un servicio a otro.
//!
//! Sin IA ni red: solo el schema, el reparto y las reglas de cada módulo.

use std::collections::{BTreeMap, BTreeSet};

use myfactory_dbschema::{DEFAULT_SCHEMA, Schema, Split, Table};
use myfactory_ir::{Ir, StepIr};
use myfactory_rules::{ValueType, Vocabulary};
use serde::Serialize;

/// Lo que se sabe de un módulo.
pub struct ModuleInput {
    pub module: String,
    pub vocabulary: Option<Vocabulary>,
    /// `None` si sus reglas tienen problemas o no se pudieron bajar a IR.
    pub ir: Option<Ir>,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Issue {
    pub severity: Severity,
    /// `foreign_write`, `foreign_read`, `unknown_column`...
    pub kind: &'static str,
    pub module: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub term: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    pub message: String,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct ModuleReport {
    pub module: String,
    /// Tablas que el reparto le da.
    pub owned: Vec<String>,
    /// Tablas de esta base de datos que su IR lee y escribe.
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    /// Términos de su vocabulario con tabla en esta base de datos.
    pub terms: usize,
    /// Tiene IR (sus reglas se pueden bajar a IR).
    pub has_ir: bool,
    pub errors: usize,
    pub warnings: usize,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Report {
    pub modules: Vec<ModuleReport>,
    pub issues: Vec<Issue>,
    pub errors: usize,
    pub warnings: usize,
}

/// `auth_users` o `"public"."auth_users"` → `public.auth_users`.
pub(crate) fn table_id(raw: &str) -> String {
    let raw = raw.replace('"', "");
    if raw.contains('.') {
        raw
    } else {
        format!("{DEFAULT_SCHEMA}.{raw}")
    }
}

/// Términos que la IR lee y escribe: los que declara cada operación
/// (`reads`, `writes`) y los de los pasos de su flujo.
pub(crate) fn usage(ir: &Ir) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut reads, mut writes) = (BTreeSet::new(), BTreeSet::new());
    for op in &ir.operations {
        reads.extend(op.reads.iter().cloned());
        writes.extend(op.writes.iter().cloned());
        let Some(flow) = &op.flow else { continue };
        for s in &flow.steps {
            match s {
                StepIr::Load { term, .. } | StepIr::List { term, .. } => {
                    reads.insert(term.clone());
                }
                StepIr::Create { term, .. }
                | StepIr::Save { term, .. }
                | StepIr::Delete { term, .. } => {
                    writes.insert(term.clone());
                }
                _ => {}
            }
        }
    }
    (reads, writes)
}

/// ¿Encaja el tipo del atributo con el de la columna? `None` si no se sabe
/// (arrays, JSON, tipos raros): entonces no se avisa.
fn type_fits(vt: ValueType, column_type: &str, enums: &BTreeSet<String>) -> Option<bool> {
    let t = column_type.trim().to_lowercase().replace('"', "");
    if t.ends_with("[]") || t.starts_with("json") || t == "bytea" {
        return None;
    }
    let base = t.split('(').next().unwrap_or("").trim().to_owned();
    let bare = base.rsplit('.').next().unwrap_or(&base).to_owned();
    let text = matches!(
        base.as_str(),
        "text"
            | "character varying"
            | "varchar"
            | "character"
            | "char"
            | "bpchar"
            | "citext"
            | "uuid"
            | "inet"
            | "name"
    );
    let int = matches!(
        base.as_str(),
        "integer"
            | "int"
            | "int2"
            | "int4"
            | "int8"
            | "bigint"
            | "smallint"
            | "serial"
            | "bigserial"
            | "smallserial"
    );
    let dec = matches!(
        base.as_str(),
        "numeric" | "decimal" | "real" | "double precision" | "float4" | "float8" | "money"
    );
    let is_enum = enums.contains(&bare);
    Some(match vt {
        ValueType::String => text || is_enum,
        ValueType::Integer => int,
        ValueType::Decimal => dec || int,
        ValueType::Boolean => base == "boolean" || base == "bool",
        ValueType::Date => base == "date",
        ValueType::Datetime => base.starts_with("timestamp"),
        ValueType::Enum => is_enum || text,
        // Un `ref` guarda el id del otro término: cualquier tipo de clave.
        ValueType::Ref => return None,
    })
}

fn vt_name(vt: ValueType) -> &'static str {
    match vt {
        ValueType::String => "string",
        ValueType::Integer => "integer",
        ValueType::Decimal => "decimal",
        ValueType::Boolean => "boolean",
        ValueType::Date => "date",
        ValueType::Datetime => "datetime",
        ValueType::Enum => "enum",
        ValueType::Ref => "ref",
    }
}

/// Verifica `split` con la IR de cada módulo.
pub fn verify(schema: &Schema, split: &Split, modules: &[ModuleInput]) -> Report {
    let tables: BTreeMap<String, &Table> = schema.tables.iter().map(|t| (t.id(), t)).collect();
    let enums: BTreeSet<String> = schema.enums.iter().map(|e| e.name.to_lowercase()).collect();
    let mut issues = Vec::new();
    let mut reports = Vec::new();

    for m in modules {
        let owned: Vec<String> = split
            .tables
            .iter()
            .filter(|t| t.owner.as_deref() == Some(m.module.as_str()))
            .map(|t| t.table.clone())
            .collect();
        let terms: Vec<_> = m
            .vocabulary
            .iter()
            .flat_map(|v| v.terms.iter())
            .filter_map(|t| t.table.as_deref().map(|tb| (t, table_id(tb))))
            .collect();
        // Términos con tabla en esta base de datos. Una tabla que no está
        // puede ser de otra base de datos del proyecto: solo se avisa si el
        // módulo tiene algo en esta.
        let here: Vec<_> = terms
            .iter()
            .filter(|(_, id)| tables.contains_key(id))
            .collect();
        if owned.is_empty() && here.is_empty() {
            continue;
        }
        let issue = |severity,
                     kind,
                     table: Option<&str>,
                     term: Option<&str>,
                     column: Option<&str>,
                     message: String| Issue {
            severity,
            kind,
            module: m.module.clone(),
            table: table.map(str::to_owned),
            term: term.map(str::to_owned),
            column: column.map(str::to_owned),
            message,
        };
        let mut mine = Vec::new();
        for (term, id) in &terms {
            if !tables.contains_key(id) {
                mine.push(issue(
                    Severity::Warning,
                    "unknown_table",
                    Some(id),
                    Some(&term.id),
                    None,
                    format!(
                        "term {} comes from {id}, which is not in this database",
                        term.id
                    ),
                ));
            }
        }
        let (read_terms, write_terms) = match &m.ir {
            Some(ir) => usage(ir),
            None => {
                mine.push(issue(
                    Severity::Info,
                    "no_ir",
                    None,
                    None,
                    None,
                    "its rules cannot be lowered to IR (they have problems or are incomplete): \
                     only the vocabulary is verified and it is unknown what it reads and writes"
                        .into(),
                ));
                // Sin IR: todo lo del vocabulario cuenta como leído.
                (
                    terms.iter().map(|(t, _)| t.id.clone()).collect(),
                    BTreeSet::new(),
                )
            }
        };
        let (mut reads, mut writes) = (BTreeSet::new(), BTreeSet::new());
        for (term, id) in &here {
            let Some(table) = tables.get(id.as_str()) else {
                continue;
            };
            let writes_it = write_terms.contains(&term.id);
            let reads_it = read_terms.contains(&term.id);
            if writes_it {
                writes.insert(id.clone());
            } else if reads_it {
                reads.insert(id.clone());
            }
            match split.owner_of(id) {
                Some(o) if o == m.module => {}
                Some(o) if writes_it => mine.push(issue(
                    Severity::Error,
                    "foreign_write",
                    Some(id),
                    Some(&term.id),
                    None,
                    format!(
                        "it writes {} in {id}, which the split gives to {o}: give it the table or have {o} write it through its contract",
                        term.id
                    ),
                )),
                Some(o) if reads_it => mine.push(issue(
                    Severity::Warning,
                    "foreign_read",
                    Some(id),
                    Some(&term.id),
                    None,
                    format!("it reads {} from {id}, which belongs to {o}: request it through the contract of {o}", term.id),
                )),
                Some(_) => {}
                None => mine.push(issue(
                    Severity::Warning,
                    "unowned_table",
                    Some(id),
                    Some(&term.id),
                    None,
                    format!("it uses {id}, which has no owner in the split"),
                )),
            }
            // Columnas.
            let mut mapped = BTreeSet::new();
            for a in &term.attributes {
                let Some(col) = &a.column else { continue };
                let col = col.replace('"', "");
                mapped.insert(col.clone());
                let Some(c) = table.column(&col) else {
                    mine.push(issue(
                        Severity::Error,
                        "unknown_column",
                        Some(id),
                        Some(&term.id),
                        Some(&col),
                        format!(
                            "{}.{} comes from column {col}, which is not in {id}",
                            term.id, a.id
                        ),
                    ));
                    continue;
                };
                if !a.many
                    && let Some(false) = type_fits(a.value_type, &c.data_type, &enums)
                {
                    mine.push(issue(
                        Severity::Warning,
                        "type_mismatch",
                        Some(id),
                        Some(&term.id),
                        Some(&col),
                        format!(
                            "{}.{} is {} and column {col} is {}",
                            term.id,
                            a.id,
                            vt_name(a.value_type),
                            c.data_type
                        ),
                    ));
                }
            }
            // Al crear, las columnas NOT NULL sin DEFAULT que no rellena.
            if writes_it && split.owner_of(id) == Some(m.module.as_str()) {
                for c in &table.columns {
                    if !c.nullable
                        && c.default.is_none()
                        && !mapped.contains(&c.name)
                        && !table.primary_key.contains(&c.name)
                    {
                        mine.push(issue(
                            Severity::Error,
                            "missing_required_column",
                            Some(id),
                            Some(&term.id),
                            Some(&c.name),
                            format!(
                                "{} writes to {id}, but no attribute of {} comes from {} (NOT NULL and no DEFAULT)",
                                m.module, term.id, c.name
                            ),
                        ));
                    }
                }
            }
        }
        // Tablas que le da el reparto y no usa.
        let used: BTreeSet<&String> = here.iter().map(|(_, id)| id).collect();
        if !owned.is_empty() && here.is_empty() {
            mine.push(issue(
                Severity::Warning,
                "no_vocabulary_tables",
                None,
                None,
                None,
                format!(
                    "the split gives it {} tables, but its vocabulary does not say which table any term comes from: \
                     extract its rules again with the split",
                    owned.len()
                ),
            ));
        } else {
            for t in owned.iter().filter(|t| !used.contains(t)) {
                mine.push(issue(
                    Severity::Info,
                    "unused_owned",
                    Some(t),
                    None,
                    None,
                    format!(
                        "the split gives it {t}, but no term of its vocabulary comes from it"
                    ),
                ));
            }
        }
        for fk in split.cross_fks.iter().filter(|f| f.from_module == m.module) {
            mine.push(issue(
                Severity::Info,
                "cross_fk",
                Some(&fk.table),
                None,
                Some(&fk.columns.join(", ")),
                format!(
                    "{} ({}) points to {} of {}: only the id is stored here and it is requested through its contract",
                    fk.table,
                    fk.columns.join(", "),
                    fk.ref_table,
                    fk.to_module
                ),
            ));
        }
        let count = |s| mine.iter().filter(|i| i.severity == s).count();
        reports.push(ModuleReport {
            module: m.module.clone(),
            owned,
            reads: reads.into_iter().collect(),
            writes: writes.into_iter().collect(),
            terms: here.len(),
            has_ir: m.ir.is_some(),
            errors: count(Severity::Error),
            warnings: count(Severity::Warning),
        });
        issues.extend(mine);
    }
    // Tablas sin dueño que nadie usa: no son un problema de la IR, ya las
    // marca el reparto.
    issues.sort_by(|a, b| (a.severity, &a.module).cmp(&(b.severity, &b.module)));
    Report {
        errors: issues
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .count(),
        warnings: issues
            .iter()
            .filter(|i| i.severity == Severity::Warning)
            .count(),
        modules: reports,
        issues,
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
    total text,
    status text NOT NULL DEFAULT 'draft',
    created_at timestamp without time zone,
    channel text NOT NULL
);
CREATE TABLE public.audit_log (id bigint PRIMARY KEY);
";

    /// Las reglas de la tienda de myfactory-rules, con tablas y columnas.
    fn shop() -> ModuleInput {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../myfactory-rules/tests/fixtures/shop/rules");
        let (mut set, issues) = myfactory_rules::RuleSet::load_dir(&dir).unwrap();
        assert!(issues.is_empty(), "{issues:?}");
        let voc = set.vocabulary.as_mut().unwrap();
        for t in &mut voc.terms {
            match t.id.as_str() {
                "customer" => {
                    t.table = Some("customers".into());
                    for a in &mut t.attributes {
                        a.column = Some(a.id.clone());
                    }
                }
                "order" => {
                    t.table = Some("public.orders".into());
                    for a in &mut t.attributes {
                        a.column = match a.id.as_str() {
                            "total" => Some("total".into()),
                            "status" => Some("status".into()),
                            "created_at" => Some("created_at".into()),
                            "discount" => Some("discount_pct".into()),
                            _ => None,
                        };
                    }
                }
                _ => {}
            }
        }
        let ir = myfactory_ir::lower("pedidos", &set).ok();
        assert!(ir.is_some(), "las reglas de la tienda bajan a IR");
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
            "cross_fks": [{
                "table": "public.orders", "columns": ["customer_id"],
                "ref_table": "public.customers", "from_module": "pedidos", "to_module": "clientes"
            }],
        }))
        .unwrap()
    }

    fn kinds(r: &Report, s: Severity) -> Vec<&'static str> {
        r.issues
            .iter()
            .filter(|i| i.severity == s)
            .map(|i| i.kind)
            .collect()
    }

    #[test]
    fn checks_the_split_with_the_ir() {
        let schema = myfactory_dbschema::parse(DDL).schema;
        let s = split(&[
            ("public.orders", "pedidos"),
            ("public.customers", "clientes"),
            ("public.audit_log", "pedidos"),
        ]);
        let r = verify(&schema, &s, &[shop()]);
        let m = &r.modules[0];
        assert_eq!(m.writes, ["public.orders"]);
        assert_eq!(m.reads, ["public.customers"]);
        // discount_pct no existe; channel es NOT NULL sin DEFAULT y no se rellena.
        let mut errors = kinds(&r, Severity::Error);
        errors.sort();
        assert_eq!(
            errors,
            ["missing_required_column", "unknown_column"],
            "{:#?}",
            r.issues
        );
        let warnings = kinds(&r, Severity::Warning);
        assert!(warnings.contains(&"foreign_read"), "{warnings:?}");
        // order.total es decimal y la columna es text.
        assert!(warnings.contains(&"type_mismatch"), "{warnings:?}");
        let info = kinds(&r, Severity::Info);
        assert!(
            info.contains(&"unused_owned") && info.contains(&"cross_fk"),
            "{info:?}"
        );
        assert_eq!(r.errors, 2);
    }

    #[test]
    fn writing_a_table_of_another_service_is_an_error() {
        let schema = myfactory_dbschema::parse(DDL).schema;
        let s = split(&[
            ("public.orders", "clientes"),
            ("public.customers", "clientes"),
        ]);
        let r = verify(&schema, &s, &[shop()]);
        let fw: Vec<_> = r
            .issues
            .iter()
            .filter(|i| i.kind == "foreign_write")
            .collect();
        assert_eq!(fw.len(), 1);
        assert_eq!(fw[0].table.as_deref(), Some("public.orders"));
        assert!(fw[0].message.contains("clientes"));
    }

    #[test]
    fn modules_without_anything_here_are_skipped() {
        let schema =
            myfactory_dbschema::parse("CREATE TABLE public.x (id int PRIMARY KEY);").schema;
        let s = split(&[("public.x", "otro")]);
        let r = verify(&schema, &s, &[shop()]);
        assert!(r.modules.is_empty());
    }

    #[test]
    fn types() {
        let enums: BTreeSet<String> = ["estado".to_owned()].into();
        assert_eq!(
            type_fits(ValueType::String, "CHARACTER VARYING(255)", &enums),
            Some(true)
        );
        assert_eq!(type_fits(ValueType::Integer, "text", &enums), Some(false));
        assert_eq!(
            type_fits(ValueType::Decimal, "NUMERIC(10,2)", &enums),
            Some(true)
        );
        assert_eq!(
            type_fits(
                ValueType::Datetime,
                "TIMESTAMP(3) WITHOUT TIME ZONE",
                &enums
            ),
            Some(true)
        );
        assert_eq!(
            type_fits(ValueType::Enum, "public.\"Estado\"", &enums),
            Some(true)
        );
        assert_eq!(type_fits(ValueType::String, "JSONB", &enums), None);
    }
}
