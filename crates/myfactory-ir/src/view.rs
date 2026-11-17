//! Vista de la IR para personas: el modelo genérico de un módulo, ya tipado,
//! en JSON y con texto legible (las expresiones en la notación de las reglas,
//! FEEL, y los tipos con su nombre). Cada elemento lleva su origen en el
//! legacy, si lo tiene (`file:line`), para seguir la conversión de punta a
//! punta: legacy → reglas → IR → código.

use std::collections::BTreeMap;

use myfactory_rules::{RuleSet, Trace};
use serde_json::{Value, json};

use crate::model::*;

/// El nombre de un tipo, como se lee en la IR (`decimal`, `OrderStatus`,
/// `Customer`, `[OrderLine]`).
pub fn type_text(ir: &Ir, t: &IrType) -> String {
    match t {
        IrType::String => "texto".into(),
        IrType::Integer => "entero".into(),
        IrType::Decimal => "decimal".into(),
        IrType::Boolean => "booleano".into(),
        IrType::Date => "fecha".into(),
        IrType::DateTime => "fecha y hora".into(),
        IrType::Duration => "duración".into(),
        IrType::Enum(n) => n.clone(),
        IrType::Ref(term) => ir
            .type_def(term)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| term.clone()),
        IrType::List(inner) => format!("[{}]", type_text(ir, inner)),
        IrType::Null => "null".into(),
    }
}

fn lit_text(l: &Lit) -> String {
    match l {
        Lit::Number(n) => n.clone(),
        Lit::String(s) => format!("{s:?}"),
        Lit::Bool(b) => b.to_string(),
        Lit::Null => "null".into(),
        Lit::Temporal(t) => format!("@{t:?}"),
    }
}

fn cmp_text(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "=",
        CmpOp::Ne => "!=",
        CmpOp::Lt => "<",
        CmpOp::Le => "<=",
        CmpOp::Gt => ">",
        CmpOp::Ge => ">=",
    }
}

fn builtin_text(b: Builtin) -> &'static str {
    match b {
        Builtin::Count => "count",
        Builtin::Sum => "sum",
        Builtin::Min => "min",
        Builtin::Max => "max",
        Builtin::Mean => "mean",
        Builtin::Abs => "abs",
        Builtin::Floor => "floor",
        Builtin::Ceiling => "ceiling",
        Builtin::Decimal => "decimal",
        Builtin::Today => "today",
        Builtin::Now => "now",
        Builtin::Date => "date",
        Builtin::Duration => "duration",
    }
}

fn range_text(r: &TRange) -> String {
    format!(
        "{}{}..{}{}",
        if r.low_inclusive { "[" } else { "(" },
        expr_text(&r.low),
        expr_text(&r.high),
        if r.high_inclusive { "]" } else { ")" }
    )
}

/// Una expresión tipada en la notación de las reglas (FEEL).
pub fn expr_text(e: &TExpr) -> String {
    let paren = |x: &TExpr| match x.kind {
        ExprKind::Arith(..) | ExprKind::Logic(..) | ExprKind::Compare(..) => {
            format!("({})", expr_text(x))
        }
        _ => expr_text(x),
    };
    match &e.kind {
        ExprKind::Lit(l) => lit_text(l),
        ExprKind::Path { root, steps } => {
            let mut s = root.clone();
            for st in steps {
                s.push('.');
                s.push_str(&st.attr);
            }
            s
        }
        ExprKind::Neg(x) => format!("-{}", paren(x)),
        ExprKind::Not(x) => format!("not({})", expr_text(x)),
        ExprKind::Arith(op, a, b) => {
            let o = match op {
                ArithOp::Add => "+",
                ArithOp::Sub => "-",
                ArithOp::Mul => "*",
                ArithOp::Div => "/",
            };
            format!("{} {o} {}", paren(a), paren(b))
        }
        ExprKind::Compare(op, a, b) => format!("{} {} {}", paren(a), cmp_text(*op), paren(b)),
        ExprKind::Logic(op, a, b) => format!(
            "{} {} {}",
            paren(a),
            if *op == LogicOp::And { "and" } else { "or" },
            paren(b)
        ),
        ExprKind::InList(a, xs) => format!(
            "{} in [{}]",
            paren(a),
            xs.iter().map(expr_text).collect::<Vec<_>>().join(", ")
        ),
        ExprKind::InAttr(a, b) => format!("{} in {}", paren(a), expr_text(b)),
        ExprKind::InRange(a, r) => format!("{} in {}", paren(a), range_text(r)),
        ExprKind::Between(a, b, c) => {
            format!("{} between {} and {}", paren(a), expr_text(b), expr_text(c))
        }
        ExprKind::Call(f, xs) => format!(
            "{}({})",
            builtin_text(*f),
            xs.iter().map(expr_text).collect::<Vec<_>>().join(", ")
        ),
        ExprKind::List(xs) => format!(
            "[{}]",
            xs.iter().map(expr_text).collect::<Vec<_>>().join(", ")
        ),
    }
}

fn field(ir: &Ir, f: &FieldDef) -> Value {
    json!({"name": f.name, "type": type_text(ir, &f.ty), "optional": f.optional})
}

fn origin(trace: &[Trace]) -> Value {
    trace
        .first()
        .map(|t| json!(format!("{}:{}", t.file, t.line)))
        .unwrap_or(Value::Null)
}

fn args(a: &[String]) -> String {
    a.join(", ")
}

/// Un paso del flujo en pseudocódigo neutro.
fn step_text(s: &StepIr) -> String {
    let filter = |f: &[(TExpr, TExpr)]| {
        f.iter()
            .map(|(a, v)| format!("{} = {}", expr_text(a), expr_text(v)))
            .collect::<Vec<_>>()
            .join(" and ")
    };
    let or_fail = |e: &Option<String>| {
        e.as_ref()
            .map(|e| format!(" (si no: {e})"))
            .unwrap_or_default()
    };
    match s {
        StepIr::Load {
            var,
            term,
            by,
            error,
        } => match by {
            LoadBy::Key(k) => format!(
                "{var} ← cargar {term} por clave {}{}",
                expr_text(k),
                or_fail(error)
            ),
            LoadBy::Filter(f) => format!(
                "{var} ← cargar {term} donde {}{}",
                filter(f),
                or_fail(error)
            ),
            LoadBy::Single => format!("{var} ← cargar {term}{}", or_fail(error)),
        },
        StepIr::List {
            var,
            term,
            filter: f,
        } => {
            if f.is_empty() {
                format!("{var} ← listar {term}")
            } else {
                format!("{var} ← listar {term} donde {}", filter(f))
            }
        }
        StepIr::Create {
            var,
            term,
            values,
            gen_id,
        } => format!(
            "{var} ← crear {term} {{{}}}{}",
            values
                .iter()
                .map(|(f, v)| format!("{}: {}", f.name, expr_text(v)))
                .collect::<Vec<_>>()
                .join(", "),
            if *gen_id { " (id nuevo)" } else { "" }
        ),
        StepIr::Check {
            rule_fn,
            args: a,
            error,
        } => {
            format!("comprobar {rule_fn}({}) (si no: {error})", args(a))
        }
        StepIr::Fail { when, error } => format!("fallar con {error} si {}", expr_text(when)),
        StepIr::Derive {
            rule_fn,
            args: a,
            var,
            field,
        } => {
            format!("{var}.{} ← {rule_fn}({})", field.name, args(a))
        }
        StepIr::Decide {
            decision_fn,
            args: a,
            var,
            collect,
            error,
        } => format!(
            "{var} ← {decision_fn}({}){}{}",
            args(a),
            if *collect { " (todas las filas)" } else { "" },
            or_fail(error)
        ),
        StepIr::Set { var, field, value } => format!("{var}.{} ← {}", field.name, expr_text(value)),
        StepIr::Append { var, field, value } => {
            format!("añadir {} a {var}.{}", expr_text(value), field.name)
        }
        StepIr::Save { var, term, key } => {
            format!("guardar {var} ({term}) con clave {}", expr_text(key))
        }
        StepIr::Delete { var, term, key } => {
            format!("borrar {var} ({term}) con clave {}", expr_text(key))
        }
        StepIr::Call { name } => format!("llamar {name} (lo escribe el programador)"),
        StepIr::Return { fields } => format!(
            "responder {{{}}}",
            fields
                .iter()
                .map(|(f, v)| match v {
                    ReturnValue::Var(x) => format!("{}: {x}", f.name),
                    ReturnValue::Expr(e) => format!("{}: {}", f.name, expr_text(e)),
                    ReturnValue::Null => format!("{}: null", f.name),
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// La IR de un módulo en JSON, con el origen en el legacy de cada elemento
/// (de `set`, las reglas de las que sale).
pub fn view(ir: &Ir, set: &RuleSet) -> Value {
    let traces: BTreeMap<&str, &[Trace]> = set
        .vocabulary
        .iter()
        .flat_map(|v| v.terms.iter().map(|t| (t.id.as_str(), t.trace.as_slice())))
        .chain(
            set.rules
                .iter()
                .flat_map(|r| r.rules.iter().map(|x| (x.id.as_str(), x.trace.as_slice()))),
        )
        .chain(set.decisions.iter().flat_map(|d| {
            d.decisions
                .iter()
                .map(|x| (x.id.as_str(), x.trace.as_slice()))
        }))
        .chain(set.operations.iter().flat_map(|o| {
            o.operations
                .iter()
                .map(|x| (x.id.as_str(), x.trace.as_slice()))
        }))
        .collect();
    let from = |id: &str| origin(traces.get(id).copied().unwrap_or_default());
    let str_of = |v: &dyn std::fmt::Debug| format!("{v:?}").to_ascii_lowercase();

    let types: Vec<Value> = ir
        .types
        .iter()
        .map(|t| {
            json!({
                "name": t.name, "term": t.term, "doc": t.doc,
                "fields": t.fields.iter().map(|f| field(ir, f)).collect::<Vec<_>>(),
                "origin": from(&t.term),
            })
        })
        .collect();
    let enums: Vec<Value> = ir
        .enums
        .iter()
        .map(|e| json!({"name": e.name, "values": e.values}))
        .collect();
    let rules: Vec<Value> = ir
        .rules
        .iter()
        .map(|r| {
            let (expr, ty) = match &r.body {
                RuleBody::Condition(c) => (expr_text(c), type_text(ir, &c.ty)),
                RuleBody::Derivation {
                    target,
                    value,
                    guard,
                } => (
                    format!(
                        "{} ← {}{}",
                        expr_text(target),
                        expr_text(value),
                        guard
                            .as_ref()
                            .map(|g| format!(" si {}", expr_text(g)))
                            .unwrap_or_default()
                    ),
                    type_text(ir, &value.ty),
                ),
                RuleBody::None => (String::new(), String::new()),
            };
            json!({
                "id": r.id, "function": r.fn_name, "kind": str_of(&r.kind),
                "statement": r.statement, "params": r.params,
                "expr": expr, "type": ty, "origin": from(&r.id),
            })
        })
        .collect();
    let decisions: Vec<Value> = ir
        .decisions
        .iter()
        .map(|d| {
            json!({
                "id": d.id, "function": d.fn_name, "name": d.name,
                "hit_policy": str_of(&d.hit_policy),
                "inputs": d.inputs.iter().map(|(id, e)| json!({"id": id, "expr": expr_text(e), "type": type_text(ir, &e.ty)})).collect::<Vec<_>>(),
                "outputs": d.outputs.iter().map(|f| field(ir, f)).collect::<Vec<_>>(),
                "rows": d.rows.len(), "origin": from(&d.id),
            })
        })
        .collect();
    let status_of = |id: &str| ir.errors.iter().find(|e| e.id == id).and_then(|e| e.status);
    let operations: Vec<Value> = ir
        .operations
        .iter()
        .map(|o| {
            let flow = o.flow.as_ref().map(|f| {
                json!({
                    "steps": f.steps.iter().map(step_text).collect::<Vec<_>>(),
                    "hooks": f.hooks.iter().map(|h| json!({"name": h.name, "description": h.description})).collect::<Vec<_>>(),
                })
            });
            json!({
                "id": o.id, "function": o.fn_name, "kind": str_of(&o.kind),
                "exposure": str_of(&o.exposure), "description": o.description,
                "http": o.http.as_ref().map(|(m, p)| format!("{m} {p}")),
                "input": o.input.iter().map(|f| field(ir, f)).collect::<Vec<_>>(),
                "output": o.output.iter().map(|f| field(ir, f)).collect::<Vec<_>>(),
                "errors": o.errors.iter().map(|e| json!({"id": e, "status": status_of(e)})).collect::<Vec<_>>(),
                "rules": o.rules, "decisions": o.decisions,
                "reads": o.reads, "writes": o.writes,
                "flow": flow,
                // Su código sale entero de la IR (con flujo y sin pasos call).
                "generated": o.flow.as_ref().is_some_and(|f| f.hooks.is_empty()),
                "origin": from(&o.id),
            })
        })
        .collect();
    json!({
        "module": ir.module,
        "service": ir.service,
        "types": types,
        "enums": enums,
        "rules": rules,
        "decisions": decisions,
        "operations": operations,
        "errors": ir.errors.iter().map(|e| json!({"id": e.id, "name": e.name, "description": e.description, "status": e.status})).collect::<Vec<_>>(),
        "tests": ir.cases.len(),
    })
}
