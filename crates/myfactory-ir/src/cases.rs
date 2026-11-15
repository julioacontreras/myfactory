//! Casos de prueba que salen de las reglas, sin LLM.
//!
//! - Decisiones: por cada fila, unas entradas que la cumplen (con los
//!   candidatos de `myfactory_rules::table`) y la salida que se espera según
//!   la política de la tabla.
//! - Reglas que comparan una ruta con un valor (u otra ruta): los valores
//!   frontera (`total < 20`: 19, 20 y 21).
//!
//! Solo se generan casos cuando las entradas se pueden montar sin ambigüedad
//! (rutas sin listas, o `sum` de una lista con un elemento). Lo demás lo
//! cubren los tests que escribe el programador.

use myfactory_rules::table::{self, Kind, Value};
use myfactory_rules::{HitPolicy, RuleKind, RuleSet, feel};

use crate::model::*;

/// Una entrada que se puede fijar en un test: la ruta (`order.total`) y el
/// tipo de su valor.
fn settable(x: &TExpr) -> Option<(String, IrType)> {
    match &x.kind {
        ExprKind::Path { root, steps } if !steps.is_empty() => {
            let scalar = steps.iter().all(|s| s.field != FieldKind::RefMany)
                && matches!(steps.last()?.field, FieldKind::Scalar { .. });
            scalar.then(|| (path_text(root, steps), x.ty.clone()))
        }
        // sum(order.lines.amount) con una sola línea: el valor de esa línea.
        ExprKind::Call(Builtin::Sum, args) => match &args[0].kind {
            ExprKind::Path { root, steps } => {
                let elem = args[0].ty.element()?.clone();
                Some((path_text(root, steps), elem))
            }
            _ => None,
        },
        _ => None,
    }
}

fn path_text(root: &str, steps: &[PathStep]) -> String {
    let mut s = root.to_owned();
    for st in steps {
        s.push('.');
        s.push_str(&st.attr);
    }
    s
}

fn kind_of(ty: &IrType) -> Option<Kind> {
    match ty {
        IrType::Integer | IrType::Decimal => Some(Kind::Num),
        IrType::String | IrType::Enum(_) => Some(Kind::Str),
        IrType::Boolean => Some(Kind::Bool),
        IrType::Date | IrType::DateTime => Some(Kind::Temporal),
        _ => None,
    }
}

/// Un valor de la tabla como literal de la IR, del tipo `ty`.
fn to_lit(v: &Value, ty: &IrType) -> Option<Lit> {
    Some(match v {
        Value::Num(n) => {
            if *ty == IrType::Integer {
                if n.fract() != 0.0 {
                    return None;
                }
                Lit::Number(format!("{}", *n as i64))
            } else {
                Lit::Number(format!("{n}"))
            }
        }
        Value::Str(s) => Lit::String(s.clone()),
        Value::Bool(b) => Lit::Bool(*b),
        Value::Temporal(s) => Lit::Temporal(s.clone()),
    })
}

fn lit_of(x: &TExpr) -> Option<Lit> {
    match &x.kind {
        ExprKind::Lit(l) => Some(l.clone()),
        _ => None,
    }
}

/// Valores que se pueden probar en una columna: los de su enum si es un
/// enum (un texto inventado no sería válido), o los candidatos de la tabla.
fn column_candidates(ir: &Ir, ty: &IrType, lits: &[Value]) -> Vec<Value> {
    match ty {
        IrType::Enum(name) => ir
            .enum_def(name)
            .map(|e| e.values.iter().map(|v| Value::Str(v.clone())).collect())
            .unwrap_or_default(),
        _ => {
            let Some(k) = kind_of(ty) else {
                return Vec::new();
            };
            let mut c = table::candidates(k, lits);
            // Primero los literales de la tabla: casos más legibles.
            c.sort_by_key(|v| !lits.contains(v));
            // Sin textos raros (`\0`, caracteres fuera de rango).
            c.retain(|v| !matches!(v, Value::Str(s) | Value::Temporal(s) if s.chars().any(|ch| ch.is_control() || ch > '\u{FFFF}') || s.is_empty()));
            if *ty == IrType::Integer {
                c.retain(|v| matches!(v, Value::Num(n) if n.fract() == 0.0));
            }
            c
        }
    }
}

pub fn cases(ir: &Ir, set: &RuleSet) -> Vec<TestCase> {
    let mut out = Vec::new();
    for d in &ir.decisions {
        out.extend(decision_cases(ir, set, d));
    }
    for r in &ir.rules {
        out.extend(rule_cases(ir, r));
    }
    out
}

fn decision_cases(ir: &Ir, set: &RuleSet, d: &DecisionIr) -> Vec<TestCase> {
    if d.hit_policy == HitPolicy::Collect {
        return Vec::new();
    }
    let Some(raw) = set.decision(&d.id) else {
        return Vec::new();
    };
    let Some(inputs) = d
        .inputs
        .iter()
        .map(|(_, x)| settable(x))
        .collect::<Option<Vec<_>>>()
    else {
        return Vec::new();
    };
    // Celdas de cada fila, tal como están escritas (para evaluar con table).
    let cells: Option<Vec<Vec<feel::UnaryTests>>> = raw
        .rows
        .iter()
        .map(|r| {
            r.inputs
                .iter()
                .map(|c| feel::parse_unary_tests(c).ok())
                .collect()
        })
        .collect();
    let Some(cells) = cells else {
        return Vec::new();
    };
    // Literales de cada columna, en todas las filas.
    let mut col_lits: Vec<Vec<Value>> = vec![Vec::new(); inputs.len()];
    for row in &cells {
        for (c, cell) in row.iter().enumerate() {
            match table::literals(cell) {
                Some(ls) => col_lits[c].extend(ls),
                None => return Vec::new(),
            }
        }
    }
    let outputs: Option<Vec<Vec<Lit>>> = d
        .rows
        .iter()
        .map(|r| r.outputs.iter().map(lit_of).collect())
        .collect();
    let Some(outputs) = outputs else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for (r, row) in cells.iter().enumerate() {
        // Un valor por columna que cumpla la celda de esta fila.
        let mut values = Vec::new();
        for (c, cell) in row.iter().enumerate() {
            let cands = column_candidates(ir, &inputs[c].1, &col_lits[c]);
            match cands.into_iter().find(|v| table::matches(cell, v)) {
                Some(v) => values.push(v),
                None => break,
            }
        }
        if values.len() != inputs.len() {
            continue;
        }
        // La fila que gana con esos valores (la primera que encaja).
        let winner = cells.iter().position(|cs| {
            cs.iter()
                .zip(&values)
                .all(|(cell, v)| table::matches(cell, v))
        });
        let lits: Option<Vec<(String, Lit)>> = inputs
            .iter()
            .zip(&values)
            .map(|((path, ty), v)| Some((path.clone(), to_lit(v, ty)?)))
            .collect();
        let Some(lits) = lits else { continue };
        out.push(TestCase {
            subject: d.id.clone(),
            name: format!("{}_row_{}", d.fn_name, r + 1),
            inputs: lits,
            expected: Expected::Row(winner.map(|w| outputs[w].clone())),
        });
    }
    out
}

/// Compara dos valores de la misma clase.
fn compare(op: CmpOp, a: &Value, b: &Value) -> Option<bool> {
    let ord = match (a, b) {
        (Value::Num(x), Value::Num(y)) => x.partial_cmp(y)?,
        (Value::Str(x), Value::Str(y)) | (Value::Temporal(x), Value::Temporal(y)) => x.cmp(y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        _ => return None,
    };
    use std::cmp::Ordering::*;
    Some(match op {
        CmpOp::Eq => ord == Equal,
        CmpOp::Ne => ord != Equal,
        CmpOp::Lt => ord == Less,
        CmpOp::Le => ord != Greater,
        CmpOp::Gt => ord == Greater,
        CmpOp::Ge => ord != Less,
    })
}

fn flip(op: CmpOp) -> CmpOp {
    match op {
        CmpOp::Lt => CmpOp::Gt,
        CmpOp::Le => CmpOp::Ge,
        CmpOp::Gt => CmpOp::Lt,
        CmpOp::Ge => CmpOp::Le,
        other => other,
    }
}

fn lit_value(l: &Lit) -> Option<Value> {
    Some(match l {
        Lit::Number(n) => Value::Num(n.parse().ok()?),
        Lit::String(s) => Value::Str(s.clone()),
        Lit::Bool(b) => Value::Bool(*b),
        Lit::Temporal(t) => Value::Temporal(t.clone()),
        Lit::Null => return None,
    })
}

/// Valores frontera alrededor de `pivot` para un tipo.
fn around(ir: &Ir, ty: &IrType, pivot: &Value) -> Vec<Value> {
    match (ty, pivot) {
        (IrType::Integer | IrType::Decimal, Value::Num(n)) => {
            vec![Value::Num(n - 1.0), Value::Num(*n), Value::Num(n + 1.0)]
        }
        (IrType::Boolean, Value::Bool(b)) => vec![Value::Bool(*b), Value::Bool(!b)],
        (IrType::Enum(name), Value::Str(s)) => {
            let mut v = vec![Value::Str(s.clone())];
            if let Some(other) = ir
                .enum_def(name)
                .and_then(|e| e.values.iter().find(|x| *x != s))
            {
                v.push(Value::Str(other.clone()));
            }
            v
        }
        (IrType::String, Value::Str(s)) => {
            vec![Value::Str(s.clone()), Value::Str(format!("{s}_otro"))]
        }
        _ => Vec::new(),
    }
}

fn rule_cases(ir: &Ir, r: &RuleIr) -> Vec<TestCase> {
    let RuleBody::Condition(x) = &r.body else {
        return Vec::new();
    };
    let ExprKind::Compare(op, a, b) = &x.kind else {
        return Vec::new();
    };
    // Normaliza a `ruta op (literal | ruta)`.
    let (op, path, other) = match (settable(a), settable(b)) {
        (Some(p), _) => (*op, p, b.as_ref()),
        (None, Some(p)) => (flip(*op), p, a.as_ref()),
        (None, None) => return Vec::new(),
    };
    if path.0.split('.').count() < 2 {
        return Vec::new();
    }
    // El valor contra el que se compara: un literal, o un valor fijo para
    // la otra ruta (20 en números).
    let (pivot, fixed): (Value, Option<(String, Lit)>) = match (&other.kind, settable(other)) {
        (ExprKind::Lit(l), _) => match lit_value(l) {
            Some(v) => (v, None),
            None => return Vec::new(),
        },
        (_, Some((p2, ty2))) => {
            let v = match ty2 {
                IrType::Integer | IrType::Decimal => Value::Num(20.0),
                IrType::Boolean => Value::Bool(true),
                IrType::Enum(ref n) => match ir.enum_def(n).and_then(|e| e.values.first()) {
                    Some(v) => Value::Str(v.clone()),
                    None => return Vec::new(),
                },
                IrType::String => Value::Str("x".into()),
                _ => return Vec::new(),
            };
            let Some(l) = to_lit(&v, &ty2) else {
                return Vec::new();
            };
            (v, Some((p2, l)))
        }
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for (i, v) in around(ir, &path.1, &pivot).iter().enumerate() {
        let Some(cond) = compare(op, v, &pivot) else {
            continue;
        };
        let holds = match r.kind {
            RuleKind::Prohibition => !cond,
            _ => cond,
        };
        let Some(l) = to_lit(v, &path.1) else {
            continue;
        };
        let mut inputs = vec![(path.0.clone(), l)];
        inputs.extend(fixed.clone());
        out.push(TestCase {
            subject: r.id.clone(),
            name: format!("{}_case_{}", r.fn_name, i + 1),
            inputs,
            expected: Expected::Holds(holds),
        });
    }
    out
}
