//! Nombres y tipos de Rust.

use myfactory_ir::{FieldDef, IrType};
use myfactory_rules::proto::pascal;

/// Palabras reservadas de Rust: como identificador van con `r#`.
const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut",
    "pub", "ref", "return", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
    "where", "while", "abstract", "become", "box", "do", "final", "macro", "override", "priv",
    "typeof", "unsized", "virtual", "yield", "try",
];

/// Identificador válido (`type` → `r#type`).
pub fn ident(name: &str) -> String {
    if matches!(name, "self" | "Self" | "super" | "crate") {
        format!("{name}_")
    } else if KEYWORDS.contains(&name) {
        format!("r#{name}")
    } else {
        name.to_owned()
    }
}

/// Variante de un enum (`in_review` → `InReview`).
pub fn variant(value: &str) -> String {
    let p = pascal(value);
    if p.starts_with(|c: char| c.is_ascii_digit()) {
        format!("V{p}")
    } else {
        p
    }
}

/// Nombre del crate (`order-service` → `order_service`).
pub fn crate_name(module: &str) -> String {
    module.replace('-', "_")
}

/// Tipo de Rust de un valor (sin `Option`).
pub fn rust_type(ty: &IrType) -> String {
    match ty {
        IrType::String => "String".into(),
        IrType::Integer => "i64".into(),
        IrType::Decimal => "Decimal".into(),
        IrType::Boolean => "bool".into(),
        IrType::Date => "NaiveDate".into(),
        IrType::DateTime => "DateTime<Utc>".into(),
        IrType::Duration => "TimeDelta".into(),
        IrType::Enum(name) => name.clone(),
        IrType::Ref(term) => pascal(term),
        IrType::List(t) => format!("Vec<{}>", rust_type(t)),
        IrType::Null => "()".into(),
    }
}

/// Tipo de un campo de un struct: los `ref` van en `Option<Box<_>>` (se
/// pueden cargar a medias y no hay problemas con los ciclos), las listas en
/// `Vec` y lo opcional en `Option`.
pub fn field_type(f: &FieldDef) -> String {
    match &f.ty {
        IrType::List(_) => rust_type(&f.ty),
        IrType::Ref(_) => format!("Option<Box<{}>>", rust_type(&f.ty)),
        t if f.optional => format!("Option<{}>", rust_type(t)),
        t => rust_type(t),
    }
}

/// Comentario de documentación en una línea (`///`).
pub fn doc(indent: &str, text: &str) -> String {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        String::new()
    } else {
        format!("{indent}/// {t}\n")
    }
}

/// Texto de Rust entre comillas, escapado.
pub fn quoted(s: &str) -> String {
    format!("{s:?}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(ident("type"), "r#type");
        assert_eq!(ident("self"), "self_");
        assert_eq!(ident("total"), "total");
        assert_eq!(variant("in_review"), "InReview");
        assert_eq!(variant("2fa"), "V2fa");
        assert_eq!(crate_name("order-service"), "order_service");
        let f = |ty: IrType, optional: bool| FieldDef {
            name: "x".into(),
            ty,
            optional,
            doc: String::new(),
            secret: false,
        };
        assert_eq!(
            field_type(&f(IrType::Ref("order_line".into()), true)),
            "Option<Box<OrderLine>>"
        );
        assert_eq!(
            field_type(&f(
                IrType::List(Box::new(IrType::Ref("order_line".into()))),
                true
            )),
            "Vec<OrderLine>"
        );
        assert_eq!(field_type(&f(IrType::Decimal, true)), "Option<Decimal>");
        assert_eq!(field_type(&f(IrType::DateTime, false)), "DateTime<Utc>");
        assert_eq!(quoted("a\"b"), "\"a\\\"b\"");
    }
}
