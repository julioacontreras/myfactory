//! Expresiones de la IR → Rust.
//!
//! Convenio (la semántica de nulos de FEEL):
//! - un valor es `Option<T>` (`None` es null) y una lista es `Vec<T>`;
//! - una condición es `Option<bool>`: la regla se cumple solo con `Some(true)`;
//! - las operaciones las hace el runtime `gen::feel` (comparar o sumar con
//!   null da null, dividir por cero da null...).
//!
//! Los términos raíz son parámetros por referencia (`order: &Order`).

use std::cell::RefCell;
use std::collections::BTreeMap;

use myfactory_ir::*;

use crate::names::{ident, quoted, variant};

/// Tipo común de dos lados que se comparan o se combinan.
fn unify(a: &TExpr, b: &TExpr) -> IrType {
    let (ta, tb) = (&a.ty, &b.ty);
    if ta == tb {
        return ta.clone();
    }
    match (ta, tb) {
        (IrType::Null, t) | (t, IrType::Null) => t.clone(),
        (x, y) if x.is_numeric() && y.is_numeric() => IrType::Decimal,
        // Un texto literal contra un enum es un valor del enum.
        (IrType::Enum(_), IrType::String) if matches!(b.kind, ExprKind::Lit(_)) => ta.clone(),
        (IrType::String, IrType::Enum(_)) if matches!(a.kind, ExprKind::Lit(_)) => tb.clone(),
        // Un enum contra un texto (no literal): se comparan como texto.
        _ => IrType::String,
    }
}

/// Compila `e` como un valor del tipo `to` (con las conversiones que hagan
/// falta).
pub fn compile_as(e: &TExpr, to: &IrType) -> String {
    // Una lista de valores: cada uno al tipo de los elementos.
    if let (ExprKind::List(items), IrType::List(elem)) = (&e.kind, to) {
        return list(items, elem);
    }
    // Literales: directamente del tipo pedido.
    if let ExprKind::Lit(l) = &e.kind {
        match (l, to) {
            (Lit::String(s), IrType::Enum(name)) => return format!("Some({name}::{})", variant(s)),
            (Lit::Number(n), IrType::Decimal) => return format!("feel::dec({})", quoted(n)),
            _ => {}
        }
    }
    coerce(&compile(e), &e.ty, to)
}

/// Convierte código de tipo `from` a `to`.
pub fn coerce(code: &str, from: &IrType, to: &IrType) -> String {
    match (from, to) {
        (a, b) if a == b => code.to_owned(),
        (IrType::Integer, IrType::Decimal) => format!("{code}.map(Decimal::from)"),
        (IrType::Enum(_), IrType::String) => format!("{code}.map(|v| v.as_str().to_owned())"),
        // Un texto a un enum por su valor (null si no es uno de sus valores).
        (IrType::String, IrType::Enum(to)) => format!("{code}.and_then(|v| {to}::parse(&v))"),
        // De un enum a otro por su valor.
        (IrType::Enum(_), IrType::Enum(to)) => {
            format!("{code}.and_then(|v| {to}::parse(v.as_str()))")
        }
        // Listas: elemento a elemento (lo que no es del enum se queda fuera).
        (IrType::List(a), IrType::List(b)) => match (&**a, &**b) {
            (IrType::String, IrType::Enum(to)) => {
                format!("{code}.into_iter().filter_map(|v| {to}::parse(&v)).collect::<Vec<_>>()")
            }
            (IrType::Enum(_), IrType::Enum(to)) => format!(
                "{code}.into_iter().filter_map(|v| {to}::parse(v.as_str())).collect::<Vec<_>>()"
            ),
            (IrType::Enum(_), IrType::String) => {
                format!("{code}.into_iter().map(|v| v.as_str().to_owned()).collect::<Vec<_>>()")
            }
            (IrType::Integer, IrType::Decimal) => {
                format!("{code}.into_iter().map(Decimal::from).collect::<Vec<_>>()")
            }
            _ => code.to_owned(),
        },
        _ => code.to_owned(),
    }
}

/// Una lista como `Option` (para compararla).
fn as_opt(code: String, ty: &IrType) -> String {
    if ty.is_list() {
        format!("Some({code})")
    } else {
        code
    }
}

fn cmp_op(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "feel::Cmp::Eq",
        CmpOp::Ne => "feel::Cmp::Ne",
        CmpOp::Lt => "feel::Cmp::Lt",
        CmpOp::Le => "feel::Cmp::Le",
        CmpOp::Gt => "feel::Cmp::Gt",
        CmpOp::Ge => "feel::Cmp::Ge",
    }
}

thread_local! {
    /// Código de cada raíz mientras se compila un flujo (`order` →
    /// `flow.order.as_ref()`). Sin él, las raíces son parámetros (`Some(order)`).
    static ROOTS: RefCell<Option<BTreeMap<String, String>>> = const { RefCell::new(None) };
}

/// Compila `f` con estas raíces (el generador es de un solo hilo).
pub fn with_roots<R>(roots: BTreeMap<String, String>, f: impl FnOnce() -> R) -> R {
    let saved = ROOTS.with(|r| r.replace(Some(roots)));
    let out = f();
    ROOTS.with(|r| *r.borrow_mut() = saved);
    out
}

/// Código de una raíz: un `Option<&T>`.
pub fn root(name: &str) -> String {
    ROOTS
        .with(|r| r.borrow().as_ref().and_then(|m| m.get(name).cloned()))
        .unwrap_or_else(|| format!("Some({})", ident(name)))
}

/// Ruta desde un parámetro (`order.customer.tier`).
pub fn path(root_name: &str, steps: &[PathStep]) -> String {
    let mut code = root(root_name);
    let mut list = false;
    for st in steps {
        let f = ident(&st.attr);
        code = match (list, st.field) {
            (false, FieldKind::RefOne) => format!("{code}.and_then(|x| x.{f}.as_deref())"),
            (false, FieldKind::Scalar { optional: false }) => {
                format!("{code}.map(|x| x.{f}.clone())")
            }
            (false, FieldKind::Scalar { optional: true }) => {
                format!("{code}.and_then(|x| x.{f}.clone())")
            }
            (false, FieldKind::RefMany) => {
                list = true;
                format!("{code}.into_iter().flat_map(|x| x.{f}.iter())")
            }
            (false, FieldKind::ScalarMany) => {
                list = true;
                format!("{code}.into_iter().flat_map(|x| x.{f}.iter().cloned())")
            }
            (true, FieldKind::RefOne) => format!("{code}.filter_map(|x| x.{f}.as_deref())"),
            (true, FieldKind::RefMany) => format!("{code}.flat_map(|x| x.{f}.iter())"),
            (true, FieldKind::Scalar { optional: false }) => {
                format!("{code}.map(|x| x.{f}.clone())")
            }
            (true, FieldKind::Scalar { optional: true }) => {
                format!("{code}.filter_map(|x| x.{f}.clone())")
            }
            (true, FieldKind::ScalarMany) => format!("{code}.flat_map(|x| x.{f}.iter().cloned())"),
        };
    }
    if list {
        code.push_str(".collect::<Vec<_>>()");
    }
    code
}

/// Una lista de entidades para guardarla en un campo (`Vec<T>`). Una ruta
/// que pasa por una lista de entidades (`budget.items`) las da por
/// referencia (`Vec<&T>`), que es lo que quieren las reglas y los filtros:
/// aquí se copian.
pub fn owned_list(code: String, value: &TExpr, to: &IrType) -> String {
    let refs = matches!(to, IrType::List(e) if matches!(**e, IrType::Ref(_)))
        && matches!(&value.kind, ExprKind::Path { steps, .. } if !steps.is_empty());
    if !refs {
        return code;
    }
    const COLLECT: &str = ".collect::<Vec<_>>()";
    match code.strip_suffix(COLLECT) {
        Some(iter) => format!("{iter}.cloned(){COLLECT}"),
        None => format!("{code}.into_iter().cloned(){COLLECT}"),
    }
}

/// Compila una expresión a Rust (ver el convenio del módulo).
pub fn compile(e: &TExpr) -> String {
    match &e.kind {
        ExprKind::Lit(l) => match l {
            Lit::Number(n) if e.ty == IrType::Integer => format!("Some({n}i64)"),
            Lit::Number(n) => format!("feel::dec({})", quoted(n)),
            Lit::String(s) => format!("Some(String::from({}))", quoted(s)),
            Lit::Bool(b) => format!("Some({b})"),
            Lit::Null => "None".into(),
            Lit::Temporal(t) if e.ty == IrType::DateTime => {
                format!("feel::datetime({})", quoted(t))
            }
            Lit::Temporal(t) => format!("feel::date({})", quoted(t)),
        },
        ExprKind::Path { root, steps } => path(root, steps),
        ExprKind::Neg(x) => format!("{}.map(|v| -v)", compile(x)),
        ExprKind::Not(x) => format!("feel::not({})", compile(x)),
        ExprKind::Logic(op, a, b) => {
            let f = if *op == LogicOp::And {
                "feel::and"
            } else {
                "feel::or"
            };
            format!("{f}({}, {})", compile(a), compile(b))
        }
        ExprKind::Compare(op, a, b) => {
            // Comparar con null: ¿falta el valor?
            for (x, y) in [(a, b), (b, a)] {
                if matches!(y.kind, ExprKind::Lit(Lit::Null)) {
                    let code = compile(x);
                    let missing = if x.ty.is_list() {
                        format!("{code}.is_empty()")
                    } else {
                        format!("{code}.is_none()")
                    };
                    return match op {
                        CmpOp::Ne => format!("Some(!{missing})"),
                        _ => format!("Some({missing})"),
                    };
                }
            }
            let t = unify(a, b);
            // Dos entidades: la misma o no (por su clave), sin orden.
            if let IrType::Ref(_) = t {
                let same = format!("feel::same({}, {})", compile(a), compile(b));
                return match op {
                    CmpOp::Ne => format!("feel::not({same})"),
                    _ => same,
                };
            }
            format!(
                "feel::cmp({}, {}, {})",
                as_opt(compile_as(a, &t), &t),
                as_opt(compile_as(b, &t), &t),
                cmp_op(*op)
            )
        }
        ExprKind::Arith(op, a, b) => arith(*op, a, b, &e.ty),
        ExprKind::InList(x, items) => {
            let t = items.iter().fold(x.ty.clone(), |acc, i| {
                if acc == IrType::Decimal || i.ty == IrType::Decimal && acc.is_numeric() {
                    IrType::Decimal
                } else {
                    unify(x, i)
                }
            });
            let xs: Vec<String> = items.iter().map(|i| compile_as(i, &t)).collect();
            format!(
                "feel::in_list({}, vec![{}])",
                compile_as(x, &t),
                xs.join(", ")
            )
        }
        ExprKind::InAttr(x, list) => {
            let elem = list.ty.element().cloned().unwrap_or(IrType::Null);
            format!(
                "feel::contains({}, {})",
                compile_as(x, &elem),
                compile(list)
            )
        }
        ExprKind::InRange(x, r) => {
            let t = unify(x, &r.low);
            format!(
                "feel::in_range({}, {}, {}, {}, {})",
                compile_as(x, &t),
                compile_as(&r.low, &t),
                r.low_inclusive,
                compile_as(&r.high, &t),
                r.high_inclusive
            )
        }
        ExprKind::Between(x, lo, hi) => {
            let t = unify(x, lo);
            format!(
                "feel::in_range({}, {}, true, {}, true)",
                compile_as(x, &t),
                compile_as(lo, &t),
                compile_as(hi, &t)
            )
        }
        ExprKind::Call(b, args) => call(*b, args, &e.ty),
        ExprKind::List(items) => list(items, e.ty.element().unwrap_or(&IrType::Null)),
    }
}

/// Una lista de valores: los nulos se quedan fuera.
fn list(items: &[TExpr], elem: &IrType) -> String {
    if items.is_empty() || *elem == IrType::Null {
        return "Vec::new()".into();
    }
    let xs: Vec<String> = items.iter().map(|i| compile_as(i, elem)).collect();
    format!(
        "[{}].into_iter().flatten().collect::<Vec<{}>>()",
        xs.join(", "),
        crate::names::rust_type(elem)
    )
}

fn arith(op: ArithOp, a: &TExpr, b: &TExpr, ty: &IrType) -> String {
    let f = match op {
        ArithOp::Add => "feel::add",
        ArithOp::Sub => "feel::sub",
        ArithOp::Mul => "feel::mul",
        ArithOp::Div => "feel::div",
    };
    match (&a.ty, &b.ty) {
        // Números: los dos lados al tipo del resultado.
        (x, y) if x.is_numeric() && y.is_numeric() => {
            format!("{f}({}, {})", compile_as(a, ty), compile_as(b, ty))
        }
        // Duración por un número (en cualquier orden) y entre un número.
        (IrType::Duration, n) if n.is_numeric() && op == ArithOp::Mul => {
            format!(
                "feel::scale({}, {})",
                compile(a),
                compile_as(b, &IrType::Decimal)
            )
        }
        (n, IrType::Duration) if n.is_numeric() && op == ArithOp::Mul => {
            format!(
                "feel::scale({}, {})",
                compile(b),
                compile_as(a, &IrType::Decimal)
            )
        }
        (IrType::Duration, n) if n.is_numeric() && op == ArithOp::Div => {
            format!(
                "feel::shrink({}, {})",
                compile(a),
                compile_as(b, &IrType::Decimal)
            )
        }
        // Duración + fecha: la fecha delante.
        (IrType::Duration, IrType::Date | IrType::DateTime) if op == ArithOp::Add => {
            format!("feel::add({}, {})", compile(b), compile(a))
        }
        // Fecha ± duración, resta de fechas y duraciones entre sí.
        _ => format!("{f}({}, {})", compile(a), compile(b)),
    }
}

fn call(b: Builtin, args: &[TExpr], ty: &IrType) -> String {
    let arg = |i: usize| compile(&args[i]);
    match b {
        Builtin::Count => format!("Some({}.len() as i64)", arg(0)),
        Builtin::Sum => format!(
            "Some({}.into_iter().sum::<{}>())",
            arg(0),
            crate::names::rust_type(ty)
        ),
        Builtin::Mean => format!(
            "feel::mean({})",
            coerce(
                &arg(0),
                &args[0].ty,
                &IrType::List(Box::new(IrType::Decimal))
            )
        ),
        Builtin::Min | Builtin::Max => {
            if args.len() == 1 {
                let m = if b == Builtin::Min { "min" } else { "max" };
                format!("{}.into_iter().{m}()", arg(0))
            } else {
                let f = if b == Builtin::Min {
                    "feel::min_of"
                } else {
                    "feel::max_of"
                };
                let xs: Vec<String> = args.iter().map(|a| compile_as(a, ty)).collect();
                format!("{f}(vec![{}])", xs.join(", "))
            }
        }
        Builtin::Abs => format!("{}.map(|v| v.abs())", arg(0)),
        Builtin::Floor | Builtin::Ceiling => {
            if args[0].ty == IrType::Integer {
                arg(0)
            } else {
                let m = if b == Builtin::Floor { "floor" } else { "ceil" };
                format!("{}.and_then(|v| v.{m}().to_i64())", arg(0))
            }
        }
        Builtin::Decimal => format!(
            "feel::round({}, {})",
            compile_as(&args[0], &IrType::Decimal),
            arg(1)
        ),
        Builtin::Today => "Some(Utc::now().date_naive())".into(),
        Builtin::Now => "Some(Utc::now())".into(),
        // date() de un texto lo lee; de una fecha-hora se queda con su día
        // y de una fecha no cambia nada.
        Builtin::Date => match &args[0].ty {
            IrType::DateTime => format!("{}.map(|v| v.date_naive())", arg(0)),
            IrType::Date => arg(0),
            _ => format!("{}.and_then(|s| feel::date(&s))", arg(0)),
        },
        Builtin::Duration => match &args[0].kind {
            ExprKind::Lit(Lit::String(s)) => format!("feel::duration({})", quoted(s)),
            _ => format!("{}.and_then(|s| feel::duration(&s))", arg(0)),
        },
    }
}
