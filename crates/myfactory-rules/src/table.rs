//! Solapes entre filas de una tabla de decisión.
//!
//! Dos filas se solapan si existe una entrada que encaja en las dos, es decir,
//! si en cada columna sus celdas comparten algún valor. Solo se puede
//! comprobar cuando las celdas usan literales; si una celda compara con un
//! atributo (`< order.limit`), el resultado es "no se sabe" y no se avisa.
//!
//! Cada celda es una unión de puntos e intervalos cuyos extremos son sus
//! literales. Por eso basta con probar unos pocos candidatos: los propios
//! literales, los puntos intermedios entre ellos y uno por encima y otro por
//! debajo de todos. Si ningún candidato encaja en las dos celdas, no
//! comparten ningún valor. Así funciona también con `not(...)`.

use std::cmp::Ordering;

use crate::feel::{CmpOp, Expr, Range, Test, UnaryTests};
use crate::model::ValueType;

/// Valor literal de una celda.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Num(f64),
    Str(String),
    Bool(bool),
    /// Fecha u hora en ISO 8601: se ordena como texto.
    Temporal(String),
}

/// Clase de valores de una columna, según su tipo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Num,
    Str,
    Bool,
    Temporal,
}

impl Kind {
    pub fn of(t: ValueType) -> Option<Kind> {
        match t {
            ValueType::Integer | ValueType::Decimal => Some(Kind::Num),
            ValueType::String | ValueType::Enum => Some(Kind::Str),
            ValueType::Boolean => Some(Kind::Bool),
            ValueType::Date | ValueType::Datetime => Some(Kind::Temporal),
            ValueType::Ref => None,
        }
    }
}

impl Value {
    pub fn kind(&self) -> Kind {
        match self {
            Value::Num(_) => Kind::Num,
            Value::Str(_) => Kind::Str,
            Value::Bool(_) => Kind::Bool,
            Value::Temporal(_) => Kind::Temporal,
        }
    }

    /// Orden entre valores de la misma clase.
    fn cmp(&self, other: &Value) -> Option<Ordering> {
        match (self, other) {
            (Value::Num(a), Value::Num(b)) => a.partial_cmp(b),
            (Value::Str(a), Value::Str(b)) | (Value::Temporal(a), Value::Temporal(b)) => {
                Some(a.cmp(b))
            }
            (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }
}

/// El valor de una expresión si es un literal; `None` si depende de algo.
pub fn literal(e: &Expr) -> Option<Value> {
    match e {
        Expr::Number(n) => Some(Value::Num(*n)),
        Expr::String(s) => Some(Value::Str(s.clone())),
        Expr::Bool(b) => Some(Value::Bool(*b)),
        Expr::Temporal(s) => Some(Value::Temporal(s.clone())),
        _ => None,
    }
}

/// Literales de una celda. `None` si alguna parte no es literal.
pub fn literals(cell: &UnaryTests) -> Option<Vec<Value>> {
    let UnaryTests::Tests { tests, .. } = cell else {
        return Some(Vec::new());
    };
    let mut out = Vec::new();
    for t in tests {
        match t {
            Test::Cmp(_, e) | Test::Eq(e) => out.push(literal(e)?),
            Test::Range(r) => {
                out.push(literal(&r.low)?);
                out.push(literal(&r.high)?);
            }
        }
    }
    Some(out)
}

fn in_range(r: &Range, v: &Value) -> bool {
    let (Some(lo), Some(hi)) = (literal(&r.low), literal(&r.high)) else {
        return false;
    };
    let above = match v.cmp(&lo) {
        Some(Ordering::Greater) => true,
        Some(Ordering::Equal) => r.low_inclusive,
        _ => false,
    };
    let below = match v.cmp(&hi) {
        Some(Ordering::Less) => true,
        Some(Ordering::Equal) => r.high_inclusive,
        _ => false,
    };
    above && below
}

fn test_matches(t: &Test, v: &Value) -> bool {
    match t {
        Test::Eq(e) => literal(e).is_some_and(|l| v.cmp(&l) == Some(Ordering::Equal)),
        Test::Cmp(op, e) => {
            let Some(ord) = literal(e).and_then(|l| v.cmp(&l)) else {
                return false;
            };
            match op {
                CmpOp::Eq => ord == Ordering::Equal,
                CmpOp::Ne => ord != Ordering::Equal,
                CmpOp::Lt => ord == Ordering::Less,
                CmpOp::Le => ord != Ordering::Greater,
                CmpOp::Gt => ord == Ordering::Greater,
                CmpOp::Ge => ord != Ordering::Less,
            }
        }
        Test::Range(r) => in_range(r, v),
    }
}

/// Si el valor encaja en la celda. Supone que la celda solo tiene literales.
pub fn matches(cell: &UnaryTests, v: &Value) -> bool {
    match cell {
        UnaryTests::Any => true,
        UnaryTests::Tests { negated, tests } => {
            tests.iter().any(|t| test_matches(t, v)) != *negated
        }
    }
}

/// Valores que hay que probar para saber si dos celdas comparten alguno.
pub fn candidates(kind: Kind, lits: &[Value]) -> Vec<Value> {
    match kind {
        Kind::Bool => vec![Value::Bool(false), Value::Bool(true)],
        Kind::Num => {
            let mut ns: Vec<f64> = lits
                .iter()
                .filter_map(|v| match v {
                    Value::Num(n) => Some(*n),
                    _ => None,
                })
                .collect();
            ns.sort_by(f64::total_cmp);
            ns.dedup();
            let mut out: Vec<f64> = ns.clone();
            out.extend(ns.windows(2).map(|w| (w[0] + w[1]) / 2.0));
            out.push(ns.first().copied().unwrap_or(0.0) - 1.0);
            out.push(ns.last().copied().unwrap_or(0.0) + 1.0);
            out.into_iter().map(Value::Num).collect()
        }
        Kind::Str | Kind::Temporal => {
            let wrap = |s: String| match kind {
                Kind::Str => Value::Str(s),
                _ => Value::Temporal(s),
            };
            let mut ss: Vec<String> = lits
                .iter()
                .filter_map(|v| match v {
                    Value::Str(s) | Value::Temporal(s) => Some(s.clone()),
                    _ => None,
                })
                .collect();
            ss.sort();
            ss.dedup();
            let mut out = Vec::new();
            // Por debajo de todo: el texto vacío (si no es ya un literal, lo
            // será `\0`, que solo tiene por debajo el vacío).
            out.push(String::new());
            out.push("\u{0}".to_owned());
            for s in &ss {
                out.push(s.clone());
                // Justo por encima de `s` y por debajo del siguiente.
                out.push(format!("{s}\u{0}"));
            }
            // Por encima de todo.
            out.push(
                "\u{10FFFF}".repeat(ss.iter().map(|s| s.chars().count()).max().unwrap_or(0) + 1),
            );
            out.into_iter().map(wrap).collect()
        }
    }
}

/// Si dos celdas de una columna de clase `kind` comparten algún valor.
/// `None` si alguna no es solo de literales.
pub fn cells_overlap(kind: Kind, a: &UnaryTests, b: &UnaryTests) -> Option<bool> {
    let mut lits = literals(a)?;
    lits.extend(literals(b)?);
    Some(
        candidates(kind, &lits)
            .iter()
            .any(|v| matches(a, v) && matches(b, v)),
    )
}

/// Si dos filas se solapan: `Some(true)` solo si se puede demostrar.
pub fn rows_overlap(kinds: &[Option<Kind>], a: &[UnaryTests], b: &[UnaryTests]) -> Option<bool> {
    let mut unknown = false;
    for ((kind, ca), cb) in kinds.iter().zip(a).zip(b) {
        let r = match kind {
            Some(k) => cells_overlap(*k, ca, cb),
            // Columnas `ref`: solo se sabe si alguna es `-`.
            None if matches!(ca, UnaryTests::Any) || matches!(cb, UnaryTests::Any) => Some(true),
            None => None,
        };
        match r {
            Some(false) => return Some(false),
            Some(true) => {}
            None => unknown = true,
        }
    }
    if unknown { None } else { Some(true) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feel::parse_unary_tests;

    fn overlap(kind: Kind, a: &str, b: &str) -> Option<bool> {
        cells_overlap(
            kind,
            &parse_unary_tests(a).unwrap(),
            &parse_unary_tests(b).unwrap(),
        )
    }

    #[test]
    fn numeric_cells() {
        assert_eq!(overlap(Kind::Num, "< 100", ">= 100"), Some(false));
        assert_eq!(overlap(Kind::Num, "<= 100", ">= 100"), Some(true));
        assert_eq!(overlap(Kind::Num, "[0..10)", "[10..20]"), Some(false));
        assert_eq!(overlap(Kind::Num, "[0..10]", "(9..20]"), Some(true));
        assert_eq!(overlap(Kind::Num, "-", "5"), Some(true));
        assert_eq!(overlap(Kind::Num, "not(5)", "5"), Some(false));
        assert_eq!(overlap(Kind::Num, "not(5)", "[5..6]"), Some(true));
        assert_eq!(overlap(Kind::Num, "< order.limit", "5"), None);
    }

    #[test]
    fn string_cells() {
        assert_eq!(
            overlap(Kind::Str, r#""gold", "vip""#, r#""basic""#),
            Some(false)
        );
        assert_eq!(
            overlap(Kind::Str, r#""gold", "vip""#, r#"not("gold")"#),
            Some(true)
        );
        assert_eq!(
            overlap(Kind::Str, r#"not("gold")"#, r#"not("vip")"#),
            Some(true)
        );
        assert_eq!(
            overlap(Kind::Str, r#""a""#, r#"not("a", "b")"#),
            Some(false)
        );
    }

    #[test]
    fn dates_and_booleans() {
        assert_eq!(
            overlap(
                Kind::Temporal,
                r#"< @"2024-01-01""#,
                r#">= date("2024-01-01")"#
            ),
            Some(false)
        );
        assert_eq!(overlap(Kind::Bool, "true", "false"), Some(false));
        assert_eq!(overlap(Kind::Bool, "-", "false"), Some(true));
    }

    #[test]
    fn rows() {
        let row = |cells: &[&str]| -> Vec<UnaryTests> {
            cells
                .iter()
                .map(|c| parse_unary_tests(c).unwrap())
                .collect()
        };
        let kinds = [Some(Kind::Str), Some(Kind::Num)];
        assert_eq!(
            rows_overlap(
                &kinds,
                &row(&[r#""gold""#, "< 100"]),
                &row(&[r#""gold""#, ">= 100"])
            ),
            Some(false)
        );
        assert_eq!(
            rows_overlap(&kinds, &row(&[r#""gold""#, "-"]), &row(&["-", ">= 100"])),
            Some(true)
        );
    }
}
