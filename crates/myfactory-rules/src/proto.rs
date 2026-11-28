//! `.proto` de un módulo `service` a partir de sus reglas.
//!
//! El contrato sale de `operations.json` con código determinista, no con el
//! LLM: así las tareas de `myfactory-code` y los `api` que llaman al servicio
//! programan contra algo que no cambia entre generaciones.
//!
//! - Cada operación `internal` que no es un evento es un `rpc` con su
//!   `<Operación>Request` y su `<Operación>Response`.
//! - Los eventos `internal` son mensajes (`<Evento>`): cómo se publican lo
//!   decide el plan.
//! - Cada término que alcanzan los campos (por `ref`) es un mensaje, y cada
//!   atributo `enum` un enum dentro de su mensaje.
//! - Los errores de negocio de todas las operaciones forman el enum
//!   `ErrorReason`, para `google.rpc.ErrorInfo.reason`.
//!
//! Los números de campo siguen el orden de los atributos. Cambiar ese orden
//! en las reglas cambia el contrato: mientras el servicio no se haya
//! publicado no importa; después, hay que añadir al final.

use std::collections::{BTreeSet, VecDeque};
use std::fmt::Write;

use crate::RuleSet;
use crate::model::*;
use crate::validate::{Options, Report, validate};

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("las reglas no son válidas:\n{0}")]
    Invalid(Report),
    #[error("no hay ninguna operación `internal`: un `service` expone sus operaciones por gRPC")]
    NoOperations,
    #[error("nombre de módulo no válido: {0}")]
    BadModuleName(String),
    #[error("el nombre `{0}` sale dos veces en el .proto (un término y una operación o evento)")]
    NameClash(String),
}

/// `order-service` → `OrderService`; `order_line` → `OrderLine`.
pub fn pascal(s: &str) -> String {
    s.split(['-', '_'])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            c.next()
                .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// `OrderStatus` → `ORDER_STATUS`; `order_line` → `ORDER_LINE`.
pub fn screaming(s: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if c == '-' || c == '_' {
            out.push('_');
            prev_lower = false;
        } else if c.is_ascii_uppercase() {
            if prev_lower {
                out.push('_');
            }
            out.push(c);
            prev_lower = false;
        } else {
            out.push(c.to_ascii_uppercase());
            prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        }
    }
    out
}

/// Comentario de una línea.
fn comment(out: &mut String, indent: &str, text: &str) {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !text.is_empty() {
        let _ = writeln!(out, "{indent}// {text}");
    }
}

/// Genera el `.proto` del módulo `module` (su nombre de carpeta).
pub fn generate(module: &str, set: &RuleSet) -> Result<String, ProtoError> {
    if module.is_empty()
        || !module
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        || !module.starts_with(|c: char| c.is_ascii_lowercase())
    {
        return Err(ProtoError::BadModuleName(module.to_owned()));
    }
    let report = validate(set, &Options::default());
    if !report.is_valid() {
        return Err(ProtoError::Invalid(report));
    }
    let ops: Vec<&Operation> = set
        .operations
        .iter()
        .flat_map(|o| &o.operations)
        .filter(|o| o.exposure == Exposure::Internal)
        .collect();
    if ops.is_empty() {
        return Err(ProtoError::NoOperations);
    }
    let rpcs: Vec<&Operation> = ops
        .iter()
        .copied()
        .filter(|o| o.kind != OperationKind::Event)
        .collect();
    let events: Vec<&Operation> = ops
        .iter()
        .copied()
        .filter(|o| o.kind == OperationKind::Event)
        .collect();

    // Términos que alcanzan los campos, en orden de aparición.
    let mut terms: Vec<&Term> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut queue: VecDeque<&str> = ops
        .iter()
        .flat_map(|o| o.input.iter().chain(&o.output))
        .filter_map(|a| a.reference.as_deref())
        .collect();
    while let Some(id) = queue.pop_front() {
        if !seen.insert(id) {
            continue;
        }
        let term = set.term(id).expect("validado: los ref existen");
        queue.extend(
            term.attributes
                .iter()
                .filter(|a| !a.secret)
                .filter_map(|a| a.reference.as_deref()),
        );
        terms.push(term);
    }

    // Nombres de mensaje únicos.
    let mut names = BTreeSet::new();
    for name in rpcs
        .iter()
        .flat_map(|o| [format!("{}Request", o.id), format!("{}Response", o.id)])
        .chain(events.iter().map(|o| o.id.clone()))
        .chain(terms.iter().map(|t| pascal(&t.id)))
        .chain(["ErrorReason".to_owned()])
    {
        if !names.insert(name.clone()) {
            return Err(ProtoError::NameClash(name));
        }
    }

    let uses_timestamp = ops
        .iter()
        .flat_map(|o| o.input.iter().chain(&o.output))
        .chain(terms.iter().flat_map(|t| &t.attributes))
        .any(|a| a.value_type == ValueType::Datetime && !a.secret);

    let package = format!("{}.v1", module.replace('-', "_"));
    let service = {
        let p = pascal(module);
        if p.ends_with("Service") {
            p
        } else {
            format!("{p}Service")
        }
    };

    let mut out = String::new();
    out.push_str("// Generado por myfactory-rules desde rules/operations.json.\n");
    out.push_str("// No se edita a mano: se cambian las reglas y se vuelve a generar.\n\n");
    out.push_str("syntax = \"proto3\";\n\n");
    let _ = writeln!(out, "package {package};\n");
    if uses_timestamp {
        out.push_str("import \"google/protobuf/timestamp.proto\";\n\n");
    }

    // Dentro de `service { }` un nombre resuelve antes a una rpc que a un
    // mensaje: con las operaciones `CreateReschedule` y
    // `CreateRescheduleRequest`, el mensaje `CreateRescheduleRequest` de la
    // primera se llama como la rpc de la segunda y protoc lo rechaza («is not
    // a message type»). Solo esos mensajes van con su nombre completo, para
    // que el .proto de los demás módulos no cambie.
    let rpc_ids: BTreeSet<&str> = rpcs.iter().map(|o| o.id.as_str()).collect();
    let message_ref = |name: String| {
        if rpc_ids.contains(name.as_str()) {
            format!(".{package}.{name}")
        } else {
            name
        }
    };

    if !rpcs.is_empty() {
        let _ = writeln!(out, "service {service} {{");
        for (i, o) in rpcs.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            comment(&mut out, "  ", &o.description);
            let mut refs = Vec::new();
            if !o.rules.is_empty() {
                refs.push(format!("Reglas: {}.", o.rules.join(", ")));
            }
            if !o.decisions.is_empty() {
                refs.push(format!("Decisiones: {}.", o.decisions.join(", ")));
            }
            if !o.errors.is_empty() {
                let errs: Vec<&str> = o.errors.iter().map(|e| e.id.as_str()).collect();
                refs.push(format!("Errores: {}.", errs.join(", ")));
            }
            comment(&mut out, "  ", &refs.join(" "));
            let _ = writeln!(
                out,
                "  rpc {id}({}) returns ({});",
                message_ref(format!("{}Request", o.id)),
                message_ref(format!("{}Response", o.id)),
                id = o.id
            );
        }
        out.push_str("}\n");
    }

    for o in &rpcs {
        out.push('\n');
        message(&mut out, &format!("{}Request", o.id), None, &o.input);
        out.push('\n');
        message(&mut out, &format!("{}Response", o.id), None, &o.output);
    }
    for o in &events {
        out.push('\n');
        message(
            &mut out,
            &o.id,
            Some(&format!("Evento. {}", o.description)),
            &o.input,
        );
    }
    for t in &terms {
        out.push('\n');
        let doc = match &t.description {
            Some(d) => format!("{}. {d}", t.name),
            None => t.name.clone(),
        };
        message(&mut out, &pascal(&t.id), Some(&doc), &t.attributes);
    }

    // Errores de negocio, sin repetir (el mismo id en dos operaciones es el
    // mismo error).
    let mut errors: Vec<&OperationError> = Vec::new();
    for e in ops.iter().flat_map(|o| &o.errors) {
        if !errors.iter().any(|x| x.id == e.id) {
            errors.push(e);
        }
    }
    out.push('\n');
    out.push_str("// Errores de negocio. Van en google.rpc.ErrorInfo.reason.\n");
    out.push_str("enum ErrorReason {\n  ERROR_REASON_UNSPECIFIED = 0;\n");
    for (i, e) in errors.iter().enumerate() {
        comment(&mut out, "  ", &e.description);
        let _ = writeln!(out, "  {} = {};", e.id, i + 1);
    }
    out.push_str("}\n");
    Ok(out)
}

fn message(out: &mut String, name: &str, doc: Option<&str>, fields: &[Attribute]) {
    if let Some(doc) = doc {
        comment(out, "", doc);
    }
    let _ = writeln!(out, "message {name} {{");
    let mut first = true;
    // Los secretos no salen en el contrato; los demás conservan su número.
    for a in fields
        .iter()
        .filter(|a| a.value_type == ValueType::Enum && !a.secret)
    {
        if !first {
            out.push('\n');
        }
        first = false;
        let enum_name = pascal(&a.id);
        let prefix = screaming(&enum_name);
        let _ = writeln!(out, "  enum {enum_name} {{");
        let _ = writeln!(out, "    {prefix}_UNSPECIFIED = 0;");
        for (i, v) in a.values.iter().enumerate() {
            let _ = writeln!(out, "    {prefix}_{} = {};", screaming(v), i + 1);
        }
        out.push_str("  }\n");
    }
    for (i, a) in fields.iter().enumerate().filter(|(_, a)| !a.secret) {
        if !first {
            out.push('\n');
        }
        first = false;
        let mut doc = a.name.clone().unwrap_or_default();
        if let Some(d) = &a.description {
            doc = if doc.is_empty() {
                d.clone()
            } else {
                format!("{doc}. {d}")
            };
        }
        match a.value_type {
            ValueType::Decimal => doc.push_str(" (decimal exacto, en texto: \"12.50\")"),
            ValueType::Date => doc.push_str(" (fecha ISO 8601: \"2024-01-31\")"),
            _ => {}
        }
        comment(out, "  ", doc.trim());
        let (ty, scalar) = match a.value_type {
            ValueType::String | ValueType::Decimal | ValueType::Date => ("string".to_owned(), true),
            ValueType::Integer => ("int64".to_owned(), true),
            ValueType::Boolean => ("bool".to_owned(), true),
            ValueType::Datetime => ("google.protobuf.Timestamp".to_owned(), false),
            ValueType::Enum => (pascal(&a.id), true),
            ValueType::Ref => (pascal(a.reference.as_deref().unwrap_or_default()), false),
        };
        let label = if a.many {
            "repeated "
        } else if scalar && !a.required {
            "optional "
        } else {
            ""
        };
        let _ = writeln!(out, "  {label}{ty} {} = {};", a.id, i + 1);
    }
    out.push_str("}\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(pascal("order-service"), "OrderService");
        assert_eq!(pascal("order_line"), "OrderLine");
        assert_eq!(screaming("OrderStatus"), "ORDER_STATUS");
        assert_eq!(screaming("in_review"), "IN_REVIEW");
        assert_eq!(screaming("Tier2"), "TIER2");
    }
}
