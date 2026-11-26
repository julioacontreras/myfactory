//! De rules/v1 a la IR: resolución de rutas, comprobación de tipos y
//! compilación de reglas, decisiones y operaciones.
//!
//! Parte de un `RuleSet` que ya pasó `myfactory_rules::validate` (ids,
//! referencias y sintaxis FEEL correctos). Aquí se añade lo que el
//! validador no mira: los tipos. Una comparación entre un importe y un
//! texto, o `sum` sobre algo que no es una lista, es un problema que se
//! devuelve con su fichero y su ruta, como los del validador.

use myfactory_rules::feel::{self, BinOp, Expr, Range, Test, UnaryTests};
use myfactory_rules::proto::{pascal, screaming};
use myfactory_rules::{
    Attribute, DECISIONS, Exposure, Issue, OperationKind, RULES, RuleKind, RuleSet, ValueType,
};

use crate::model::*;

mod flow;

/// Contexto de la conversión: el vocabulario y los problemas encontrados.
struct Lower<'a> {
    set: &'a RuleSet,
    issues: Vec<Issue>,
    /// Dentro de un flujo: sus variables (nombre → término, propio o
    /// sintético). Las rutas empiezan por una de ellas, no por un término.
    scope: Option<Vec<(String, myfactory_rules::Term)>>,
}

/// Nombre del enum de un atributo: `order` + `status` → `OrderStatus`.
pub fn enum_name(term: &str, attr: &str) -> String {
    format!("{}{}", pascal(term), pascal(attr))
}

/// `R-014` → `r_014`.
pub fn fn_name(id: &str) -> String {
    id.to_ascii_lowercase().replace('-', "_")
}

/// `ConfirmOrder` → `confirm_order`.
pub fn snake(s: &str) -> String {
    screaming(s).to_ascii_lowercase()
}

/// Convierte las reglas de `module` en la IR. Si hay problemas de tipos,
/// los devuelve todos (no hay IR a medias).
pub fn lower(module: &str, set: &RuleSet) -> Result<Ir, Vec<Issue>> {
    let mut l = Lower {
        set,
        issues: Vec::new(),
        scope: None,
    };
    let (types, enums) = l.types();
    let rules = l.rules();
    let decisions = l.decisions();
    let (operations, errors, op_enums) = l.operations(&types, &rules, &decisions);
    if !l.issues.is_empty() {
        return Err(l.issues);
    }
    let service = {
        let p = pascal(module);
        if p.ends_with("Service") {
            p
        } else {
            format!("{p}Service")
        }
    };
    let mut ir = Ir {
        module: module.to_owned(),
        service,
        proto_package: format!("{}.v1", module.replace('-', "_")),
        types,
        enums: enums.into_iter().chain(op_enums).collect(),
        rules,
        decisions,
        operations,
        errors,
        cases: Vec::new(),
    };
    ir.cases = crate::cases::cases(&ir, set);
    Ok(ir)
}

/// Tipo de un atributo.
fn attr_type(term: &str, a: &Attribute) -> IrType {
    let base = match a.value_type {
        ValueType::String => IrType::String,
        ValueType::Integer => IrType::Integer,
        ValueType::Decimal => IrType::Decimal,
        ValueType::Boolean => IrType::Boolean,
        ValueType::Date => IrType::Date,
        ValueType::Datetime => IrType::DateTime,
        ValueType::Enum => IrType::Enum(enum_name(term, &a.id)),
        ValueType::Ref => IrType::Ref(a.reference.clone().unwrap_or_default()),
    };
    if a.many {
        IrType::List(Box::new(base))
    } else {
        base
    }
}

fn field_def(term: &str, a: &Attribute) -> FieldDef {
    let doc = match (&a.name, &a.description) {
        (Some(n), Some(d)) => format!("{n}. {d}"),
        (Some(n), None) => n.clone(),
        (None, Some(d)) => d.clone(),
        (None, None) => String::new(),
    };
    FieldDef {
        name: a.id.clone(),
        ty: attr_type(term, a),
        optional: !a.required || a.value_type == ValueType::Ref,
        doc,
        secret: a.secret,
    }
}

/// Los tipos de dos lados se pueden comparar (con promoción numérica y
/// `null`).
fn comparable(a: &IrType, b: &IrType) -> bool {
    a == b
        || (a.is_numeric() && b.is_numeric())
        || *a == IrType::Null
        || *b == IrType::Null
        || matches!(
            (a, b),
            (IrType::Enum(_), IrType::String)
                | (IrType::String, IrType::Enum(_))
                // Dos enums distintos (el de la petición y el del término):
                // se comparan por su valor.
                | (IrType::Enum(_), IrType::Enum(_))
        )
}

/// Tipo del resultado de `a op b`, como en FEEL; `None` si no se puede.
/// Números entre sí; fechas más o menos una duración; la resta de dos
/// fechas es una duración; las duraciones se suman y se multiplican o
/// dividen por un número.
fn arith_type(op: ArithOp, a: &IrType, b: &IrType) -> Option<IrType> {
    use IrType::*;
    Some(match (op, a, b) {
        (ArithOp::Div, x, y) if x.is_numeric() && y.is_numeric() => Decimal,
        (_, x, y) if x.is_numeric() && y.is_numeric() => promote(x, y),
        (ArithOp::Add | ArithOp::Sub, Date | DateTime, Duration) => a.clone(),
        (ArithOp::Add, Duration, Date | DateTime) => b.clone(),
        (ArithOp::Sub, Date, Date) | (ArithOp::Sub, DateTime, DateTime) => Duration,
        (ArithOp::Add | ArithOp::Sub, Duration, Duration) => Duration,
        (ArithOp::Mul, x, Duration) | (ArithOp::Mul, Duration, x) if x.is_numeric() => Duration,
        (ArithOp::Div, Duration, x) if x.is_numeric() => Duration,
        _ => return None,
    })
}

/// El tipo resultado de una operación numérica.
fn promote(a: &IrType, b: &IrType) -> IrType {
    if *a == IrType::Decimal || *b == IrType::Decimal {
        IrType::Decimal
    } else {
        IrType::Integer
    }
}

impl Lower<'_> {
    fn issue(&mut self, file: &str, path: &str, msg: impl Into<String>) {
        self.issues.push(Issue::error(file, path, msg));
    }

    fn types(&mut self) -> (Vec<TypeDef>, Vec<EnumDef>) {
        let mut types = Vec::new();
        let mut enums = Vec::new();
        for t in self.set.vocabulary.iter().flat_map(|v| &v.terms) {
            for a in t
                .attributes
                .iter()
                .filter(|a| a.value_type == ValueType::Enum)
            {
                enums.push(EnumDef {
                    name: enum_name(&t.id, &a.id),
                    values: a.values.clone(),
                });
            }
            types.push(TypeDef {
                term: t.id.clone(),
                name: pascal(&t.id),
                doc: match &t.description {
                    Some(d) => format!("{}. {d}", t.name),
                    None => t.name.clone(),
                },
                fields: t.attributes.iter().map(|a| field_def(&t.id, a)).collect(),
            });
        }
        (types, enums)
    }

    /// Resuelve `order.customer.tier` con el tipo de cada tramo.
    fn path(&mut self, file: &str, at: &str, parts: &[String]) -> Option<TExpr> {
        let voc = self.set.vocabulary.as_ref()?;
        let find = |id: &str| voc.terms.iter().find(|t| t.id == id).cloned();
        let root = match &self.scope {
            Some(scope) => scope
                .iter()
                .find(|(n, _)| *n == parts[0])
                .map(|(_, t)| t.clone()),
            None => find(&parts[0]),
        };
        let Some(mut term) = root else {
            let msg = if self.scope.is_some() {
                format!(
                    "`{}` no es una variable del flujo: usa `input` o una creada antes con `as`",
                    parts[0]
                )
            } else {
                format!("`{}` no es un término", parts[0])
            };
            self.issue(file, at, msg);
            return None;
        };
        let mut steps = Vec::new();
        let mut through_list = false;
        let mut nullable = false;
        let mut ty = IrType::Ref(term.id.clone());
        for (i, seg) in parts.iter().enumerate().skip(1) {
            if i > 1 {
                // El tramo anterior tiene que ser un `ref`.
                let IrType::Ref(next) = &ty else {
                    self.issue(
                        file,
                        at,
                        format!("`{}` es un valor: no tiene atributos", parts[..i].join(".")),
                    );
                    return None;
                };
                let next = next.clone();
                term = find(&next)?;
            }
            let Some(a) = term.attributes.iter().find(|a| a.id == *seg) else {
                self.issue(
                    file,
                    at,
                    format!("`{}` no tiene el atributo `{seg}`", term.id),
                );
                return None;
            };
            let field = match (a.value_type, a.many) {
                (ValueType::Ref, true) => FieldKind::RefMany,
                (ValueType::Ref, false) => FieldKind::RefOne,
                (_, true) => FieldKind::ScalarMany,
                _ => FieldKind::Scalar {
                    optional: !a.required,
                },
            };
            let a_ty = attr_type(&term.id, a);
            // El tipo de un tramo, quitando la lista (se lleva aparte).
            let elem = a_ty.element().cloned().unwrap_or(a_ty.clone());
            if a.many {
                through_list = true;
            }
            if !a.required || a.value_type == ValueType::Ref {
                nullable = true;
            }
            steps.push(PathStep {
                attr: seg.clone(),
                field,
                ty: elem.clone(),
            });
            ty = elem;
        }
        let ty = if through_list {
            IrType::List(Box::new(ty))
        } else {
            ty
        };
        Some(TExpr {
            kind: ExprKind::Path {
                root: parts[0].clone(),
                steps,
            },
            nullable: nullable && !through_list,
            ty,
        })
    }

    fn lit(&self, l: Lit, ty: IrType) -> TExpr {
        TExpr {
            nullable: l == Lit::Null,
            kind: ExprKind::Lit(l),
            ty,
        }
    }

    /// Convierte y tipa una expresión de FEEL.
    fn expr(&mut self, file: &str, at: &str, e: &Expr) -> Option<TExpr> {
        Some(match e {
            Expr::Number(n) => {
                let text = format!("{n}");
                let ty = if text.contains('.') || text.contains('e') {
                    IrType::Decimal
                } else {
                    IrType::Integer
                };
                self.lit(Lit::Number(text), ty)
            }
            Expr::String(s) => self.lit(Lit::String(s.clone()), IrType::String),
            Expr::Bool(b) => self.lit(Lit::Bool(*b), IrType::Boolean),
            Expr::Null => self.lit(Lit::Null, IrType::Null),
            Expr::Temporal(s) => {
                let ty = if s.contains('T') {
                    IrType::DateTime
                } else {
                    IrType::Date
                };
                self.lit(Lit::Temporal(s.clone()), ty)
            }
            Expr::Path(parts) => self.path(file, at, parts)?,
            Expr::Neg(inner) => {
                let x = self.expr(file, at, inner)?;
                if !x.ty.is_numeric() {
                    self.issue(
                        file,
                        at,
                        format!("`-` sobre {}: solo números", x.ty.describe()),
                    );
                    return None;
                }
                TExpr {
                    ty: x.ty.clone(),
                    nullable: x.nullable,
                    kind: ExprKind::Neg(Box::new(x)),
                }
            }
            Expr::Not(inner) => {
                let x = self.boolean(file, at, inner)?;
                TExpr {
                    ty: IrType::Boolean,
                    nullable: x.nullable,
                    kind: ExprKind::Not(Box::new(x)),
                }
            }
            Expr::Binary(op, a, b) => {
                let (a, b) = (self.expr(file, at, a)?, self.expr(file, at, b)?);
                let nullable = a.nullable || b.nullable;
                match op {
                    BinOp::And | BinOp::Or => {
                        for x in [&a, &b] {
                            if x.ty != IrType::Boolean {
                                self.issue(
                                    file,
                                    at,
                                    format!(
                                        "`and`/`or` sobre {}: solo condiciones",
                                        x.ty.describe()
                                    ),
                                );
                                return None;
                            }
                        }
                        let lop = if *op == BinOp::And {
                            LogicOp::And
                        } else {
                            LogicOp::Or
                        };
                        TExpr {
                            kind: ExprKind::Logic(lop, Box::new(a), Box::new(b)),
                            ty: IrType::Boolean,
                            nullable,
                        }
                    }
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                        let aop = match op {
                            BinOp::Add => ArithOp::Add,
                            BinOp::Sub => ArithOp::Sub,
                            BinOp::Mul => ArithOp::Mul,
                            _ => ArithOp::Div,
                        };
                        let ty = if let Some(t) = arith_type(aop, &a.ty, &b.ty) {
                            t
                        } else {
                            self.issue(
                                file,
                                at,
                                format!(
                                    "operación entre {} y {}: solo números, fechas con duraciones o duraciones",
                                    a.ty.describe(),
                                    b.ty.describe()
                                ),
                            );
                            return None;
                        };
                        TExpr {
                            kind: ExprKind::Arith(aop, Box::new(a), Box::new(b)),
                            ty,
                            nullable,
                        }
                    }
                    _ => {
                        let cop = match op {
                            BinOp::Eq => CmpOp::Eq,
                            BinOp::Ne => CmpOp::Ne,
                            BinOp::Lt => CmpOp::Lt,
                            BinOp::Le => CmpOp::Le,
                            BinOp::Gt => CmpOp::Gt,
                            _ => CmpOp::Ge,
                        };
                        self.check_comparable(file, at, &a, &b)?;
                        if !matches!(cop, CmpOp::Eq | CmpOp::Ne)
                            && matches!(a.ty, IrType::Boolean | IrType::Enum(_) | IrType::Ref(_))
                        {
                            self.issue(
                                file,
                                at,
                                format!("`<`/`>` sobre {}: no tiene orden", a.ty.describe()),
                            );
                            return None;
                        }
                        TExpr {
                            kind: ExprKind::Compare(cop, Box::new(a), Box::new(b)),
                            ty: IrType::Boolean,
                            nullable,
                        }
                    }
                }
            }
            Expr::In(x, set) => {
                let x = self.expr(file, at, x)?;
                match set.as_ref() {
                    Expr::List(items) => {
                        let mut out = Vec::new();
                        for i in items {
                            let i = self.expr(file, at, i)?;
                            self.check_comparable(file, at, &x, &i)?;
                            out.push(i);
                        }
                        TExpr {
                            nullable: x.nullable,
                            kind: ExprKind::InList(Box::new(x), out),
                            ty: IrType::Boolean,
                        }
                    }
                    Expr::Range(r) => {
                        let r = self.range(file, at, r)?;
                        self.check_comparable(file, at, &x, &r.low)?;
                        TExpr {
                            nullable: x.nullable,
                            kind: ExprKind::InRange(Box::new(x), r),
                            ty: IrType::Boolean,
                        }
                    }
                    // `x in order.tags`: la lista es un atributo.
                    Expr::Path(parts) => {
                        let list = self.expr(file, at, set)?;
                        let Some(elem) = list.ty.element() else {
                            self.issue(
                                file,
                                at,
                                format!(
                                    "`{}` no es una lista ({}): si guarda varios valores, márcalo `many: true` en el vocabulario",
                                    parts.join("."),
                                    list.ty.describe()
                                ),
                            );
                            return None;
                        };
                        if !comparable(&x.ty, elem) {
                            self.issue(
                                file,
                                at,
                                format!("`in` de {} en {}", x.ty.describe(), list.ty.describe()),
                            );
                            return None;
                        }
                        TExpr {
                            nullable: x.nullable,
                            kind: ExprKind::InAttr(Box::new(x), Box::new(list)),
                            ty: IrType::Boolean,
                        }
                    }
                    _ => {
                        self.issue(file, at, "después de `in` va una lista o un rango");
                        return None;
                    }
                }
            }
            Expr::Between(x, lo, hi) => {
                let (x, lo, hi) = (
                    self.expr(file, at, x)?,
                    self.expr(file, at, lo)?,
                    self.expr(file, at, hi)?,
                );
                self.check_comparable(file, at, &x, &lo)?;
                self.check_comparable(file, at, &x, &hi)?;
                TExpr {
                    nullable: x.nullable || lo.nullable || hi.nullable,
                    kind: ExprKind::Between(Box::new(x), Box::new(lo), Box::new(hi)),
                    ty: IrType::Boolean,
                }
            }
            // Una lista de valores del mismo tipo (los números, decimales si
            // se mezclan).
            Expr::List(items) => {
                let mut out = Vec::new();
                for i in items {
                    out.push(self.expr(file, at, i)?);
                }
                let mut elem = IrType::Null;
                for x in &out {
                    elem = match (&elem, &x.ty) {
                        (IrType::Null, t) => t.clone(),
                        (a, b) if a == b => a.clone(),
                        (a, b) if a.is_numeric() && b.is_numeric() => IrType::Decimal,
                        (a, b) => {
                            self.issue(
                                file,
                                at,
                                format!(
                                    "una lista lleva valores del mismo tipo, y mezcla {} y {}",
                                    a.describe(),
                                    b.describe()
                                ),
                            );
                            return None;
                        }
                    };
                }
                TExpr {
                    kind: ExprKind::List(out),
                    ty: IrType::List(Box::new(elem)),
                    nullable: false,
                }
            }
            Expr::Range(_) => {
                self.issue(file, at, "un rango solo va después de `in`");
                return None;
            }
            Expr::Call(name, args) => self.call(file, at, name, args)?,
        })
    }

    fn range(&mut self, file: &str, at: &str, r: &Range) -> Option<TRange> {
        let low = self.expr(file, at, &r.low)?;
        let high = self.expr(file, at, &r.high)?;
        self.check_comparable(file, at, &low, &high)?;
        Some(TRange {
            low: Box::new(low),
            low_inclusive: r.low_inclusive,
            high: Box::new(high),
            high_inclusive: r.high_inclusive,
        })
    }

    fn check_comparable(&mut self, file: &str, at: &str, a: &TExpr, b: &TExpr) -> Option<()> {
        if !comparable(&a.ty, &b.ty) {
            self.issue(
                file,
                at,
                format!("compara {} con {}", a.ty.describe(), b.ty.describe()),
            );
            return None;
        }
        // Un texto contra un enum tiene que ser uno de sus valores.
        for (x, y) in [(a, b), (b, a)] {
            if let (IrType::Enum(name), ExprKind::Lit(Lit::String(v))) = (&x.ty, &y.kind) {
                let ok = self.enum_values(name).is_some_and(|vs| vs.contains(v));
                if !ok {
                    self.issue(file, at, format!("`{v}` no es un valor de {name}"));
                    return None;
                }
            }
        }
        Some(())
    }

    /// Valores de un enum: de un atributo del vocabulario o de un campo de
    /// una operación.
    fn enum_values(&self, name: &str) -> Option<Vec<String>> {
        let terms = self
            .set
            .vocabulary
            .iter()
            .flat_map(|v| &v.terms)
            .flat_map(|t| t.attributes.iter().map(move |a| (t.id.clone(), a)));
        let ops = self
            .set
            .operations
            .iter()
            .flat_map(|o| &o.operations)
            .flat_map(|o| {
                o.input
                    .iter()
                    .chain(&o.output)
                    .map(move |a| (snake(&o.id), a))
            });
        terms
            .chain(ops)
            .find(|(owner, a)| a.value_type == ValueType::Enum && enum_name(owner, &a.id) == name)
            .map(|(_, a)| a.values.clone())
    }

    fn call(&mut self, file: &str, at: &str, name: &str, args: &[Expr]) -> Option<TExpr> {
        let mut xs = Vec::new();
        for a in args {
            xs.push(self.expr(file, at, a)?);
        }
        let list_of = |x: &TExpr| x.ty.element().cloned();
        let (b, ty) = match name {
            "count" => match list_of(&xs[0]) {
                Some(_) => (Builtin::Count, IrType::Integer),
                None => {
                    self.issue(file, at, "count() necesita una lista");
                    return None;
                }
            },
            "sum" | "mean" => match list_of(&xs[0]) {
                Some(e) if e.is_numeric() => {
                    if name == "sum" {
                        (Builtin::Sum, e)
                    } else {
                        (Builtin::Mean, IrType::Decimal)
                    }
                }
                _ => {
                    self.issue(file, at, format!("{name}() necesita una lista de números"));
                    return None;
                }
            },
            "min" | "max" => {
                let b = if name == "min" {
                    Builtin::Min
                } else {
                    Builtin::Max
                };
                let ty = if xs.len() == 1 {
                    match list_of(&xs[0]) {
                        Some(e) => e,
                        None => {
                            self.issue(
                                file,
                                at,
                                format!("{name}() de un solo valor necesita una lista"),
                            );
                            return None;
                        }
                    }
                } else {
                    let first = xs[0].ty.clone();
                    if xs.iter().any(|x| !comparable(&first, &x.ty)) {
                        self.issue(file, at, format!("{name}() con tipos distintos"));
                        return None;
                    }
                    if xs.iter().any(|x| x.ty == IrType::Decimal) {
                        IrType::Decimal
                    } else {
                        first
                    }
                };
                (b, ty)
            }
            "abs" | "floor" | "ceiling" => {
                if !xs[0].ty.is_numeric() {
                    self.issue(file, at, format!("{name}() necesita un número"));
                    return None;
                }
                match name {
                    "abs" => (Builtin::Abs, xs[0].ty.clone()),
                    "floor" => (Builtin::Floor, IrType::Integer),
                    _ => (Builtin::Ceiling, IrType::Integer),
                }
            }
            "decimal" => {
                if !xs[0].ty.is_numeric() || xs[1].ty != IrType::Integer {
                    self.issue(file, at, "decimal(número, escala entera)");
                    return None;
                }
                (Builtin::Decimal, IrType::Decimal)
            }
            "today" => (Builtin::Today, IrType::Date),
            "now" => (Builtin::Now, IrType::DateTime),
            "date" => (Builtin::Date, IrType::Date),
            "duration" => (Builtin::Duration, IrType::Duration),
            other => {
                self.issue(file, at, format!("función no permitida: {other}"));
                return None;
            }
        };
        let nullable = xs.iter().any(|x| x.nullable) && !matches!(b, Builtin::Count);
        Some(TExpr {
            kind: ExprKind::Call(b, xs),
            ty,
            nullable,
        })
    }

    /// Expresión que tiene que ser una condición.
    fn boolean(&mut self, file: &str, at: &str, e: &Expr) -> Option<TExpr> {
        let x = self.expr(file, at, e)?;
        if x.ty != IrType::Boolean {
            self.issue(
                file,
                at,
                format!("una condición es booleana, y esta es {}", x.ty.describe()),
            );
            return None;
        }
        Some(x)
    }

    fn parse(&mut self, file: &str, at: &str, src: &str) -> Option<Expr> {
        match feel::parse_expr(src) {
            Ok(e) => Some(e),
            Err(e) => {
                self.issue(file, at, format!("expresión no válida: {e}"));
                None
            }
        }
    }

    fn rules(&mut self) -> Vec<RuleIr> {
        let mut out = Vec::new();
        let rules = self
            .set
            .rules
            .iter()
            .flat_map(|r| &r.rules)
            .collect::<Vec<_>>();
        for (i, r) in rules.into_iter().enumerate() {
            let at = format!("rules[{i}]");
            let body = match r.kind {
                RuleKind::Derivation => {
                    let (Some(t), Some(v)) = (&r.target, &r.value) else {
                        continue;
                    };
                    let target = self
                        .parse(RULES, &at, t)
                        .and_then(|e| self.expr(RULES, &format!("{at}.target"), &e));
                    let value = self
                        .parse(RULES, &at, v)
                        .and_then(|e| self.expr(RULES, &format!("{at}.value"), &e));
                    let guard = match &r.condition {
                        Some(c) => self
                            .parse(RULES, &at, c)
                            .and_then(|e| self.boolean(RULES, &format!("{at}.condition"), &e)),
                        None => None,
                    };
                    let (Some(target), Some(value)) = (target, value) else {
                        continue;
                    };
                    let target_ty = target.ty.clone();
                    // Un texto literal vale para un enum si es uno de sus valores
                    // (`order.status = "confirmed"`).
                    let enum_literal = match (&target_ty, &value.kind) {
                        (IrType::Enum(name), ExprKind::Lit(Lit::String(v))) => self
                            .enum_values(name)
                            .is_some_and(|values| values.contains(v)),
                        _ => false,
                    };
                    let ok = target_ty == value.ty
                        || (target_ty == IrType::Decimal && value.ty == IrType::Integer)
                        || enum_literal;
                    if !ok {
                        self.issue(
                            RULES,
                            &format!("{at}.value"),
                            format!(
                                "calcula {} para un atributo {}",
                                value.ty.describe(),
                                target_ty.describe()
                            ),
                        );
                        continue;
                    }
                    RuleBody::Derivation {
                        target,
                        value,
                        guard,
                    }
                }
                _ => match &r.condition {
                    Some(c) => {
                        let Some(e) = self.parse(RULES, &at, c) else {
                            continue;
                        };
                        let Some(x) = self.boolean(RULES, &format!("{at}.condition"), &e) else {
                            continue;
                        };
                        RuleBody::Condition(x)
                    }
                    None => RuleBody::None,
                },
            };
            let mut params = Vec::new();
            match &body {
                RuleBody::Condition(x) => x.collect_roots(&mut params),
                RuleBody::Derivation {
                    target,
                    value,
                    guard,
                } => {
                    value.collect_roots(&mut params);
                    if let Some(g) = guard {
                        g.collect_roots(&mut params);
                    }
                    target.collect_roots(&mut params);
                }
                RuleBody::None => {}
            }
            out.push(RuleIr {
                id: r.id.clone(),
                fn_name: fn_name(&r.id),
                kind: r.kind,
                statement: r.statement.clone(),
                params,
                body,
            });
        }
        out
    }

    fn cell(&mut self, at: &str, input: &TExpr, src: &str) -> Option<TCell> {
        let cell = match feel::parse_unary_tests(src) {
            Ok(c) => c,
            Err(e) => {
                self.issue(DECISIONS, at, format!("celda no válida: {e}"));
                return None;
            }
        };
        Some(match cell {
            UnaryTests::Any => TCell::Any,
            UnaryTests::Tests { negated, tests } => {
                let mut out = Vec::new();
                for t in &tests {
                    out.push(match t {
                        Test::Cmp(op, e) => {
                            let x = self.expr(DECISIONS, at, e)?;
                            self.check_comparable(DECISIONS, at, input, &x)?;
                            let op = match op {
                                feel::CmpOp::Eq => CmpOp::Eq,
                                feel::CmpOp::Ne => CmpOp::Ne,
                                feel::CmpOp::Lt => CmpOp::Lt,
                                feel::CmpOp::Le => CmpOp::Le,
                                feel::CmpOp::Gt => CmpOp::Gt,
                                feel::CmpOp::Ge => CmpOp::Ge,
                            };
                            TTest::Cmp(op, x)
                        }
                        Test::Range(r) => {
                            let r = self.range(DECISIONS, at, r)?;
                            self.check_comparable(DECISIONS, at, input, &r.low)?;
                            TTest::Range(r)
                        }
                        Test::Eq(e) => {
                            let x = self.expr(DECISIONS, at, e)?;
                            self.check_comparable(DECISIONS, at, input, &x)?;
                            TTest::Eq(x)
                        }
                    });
                }
                TCell::Tests {
                    negated,
                    tests: out,
                }
            }
        })
    }

    fn decisions(&mut self) -> Vec<DecisionIr> {
        let mut out = Vec::new();
        let decisions = self
            .set
            .decisions
            .iter()
            .flat_map(|d| &d.decisions)
            .collect::<Vec<_>>();
        for (i, d) in decisions.into_iter().enumerate() {
            let at = format!("decisions[{i}]");
            let mut inputs = Vec::new();
            for (j, input) in d.inputs.iter().enumerate() {
                let ip = format!("{at}.inputs[{j}]");
                let Some(e) = self.parse(DECISIONS, &ip, &input.expression) else {
                    continue;
                };
                if let Some(x) = self.expr(DECISIONS, &ip, &e) {
                    inputs.push((input.id.clone(), x));
                }
            }
            if inputs.len() != d.inputs.len() {
                continue;
            }
            let outputs: Vec<FieldDef> = d
                .outputs
                .iter()
                .map(|o| FieldDef {
                    name: o.id.clone(),
                    ty: match o.value_type {
                        ValueType::String => IrType::String,
                        ValueType::Integer => IrType::Integer,
                        ValueType::Decimal => IrType::Decimal,
                        ValueType::Boolean => IrType::Boolean,
                        ValueType::Date => IrType::Date,
                        ValueType::Datetime => IrType::DateTime,
                        // Las salidas enum son texto (sus valores están en la tabla).
                        ValueType::Enum | ValueType::Ref => IrType::String,
                    },
                    optional: false,
                    doc: o.name.clone().unwrap_or_default(),
                    secret: false,
                })
                .collect();
            let mut rows = Vec::new();
            for (r, row) in d.rows.iter().enumerate() {
                let rp = format!("{at}.rows[{r}]");
                let mut cells = Vec::new();
                for (c, src) in row.inputs.iter().enumerate() {
                    if let Some(cell) = self.cell(&format!("{rp}.inputs[{c}]"), &inputs[c].1, src) {
                        cells.push(cell);
                    }
                }
                let mut outs = Vec::new();
                for (c, src) in row.outputs.iter().enumerate() {
                    let op = format!("{rp}.outputs[{c}]");
                    let Some(e) = self.parse(DECISIONS, &op, src) else {
                        continue;
                    };
                    if let Some(x) = self.expr(DECISIONS, &op, &e) {
                        let want = &outputs[c].ty;
                        let ok = x.ty == *want
                            || (want.is_numeric() && x.ty.is_numeric())
                            || x.ty == IrType::Null;
                        if !ok {
                            self.issue(
                                DECISIONS,
                                &op,
                                format!(
                                    "da {} y la salida es {}",
                                    x.ty.describe(),
                                    want.describe()
                                ),
                            );
                            continue;
                        }
                        outs.push(x);
                    }
                }
                if cells.len() == inputs.len() && outs.len() == outputs.len() {
                    rows.push(RowIr {
                        cells,
                        outputs: outs,
                        description: row.description.clone(),
                    });
                }
            }
            let mut params = Vec::new();
            for (_, x) in &inputs {
                x.collect_roots(&mut params);
            }
            for row in &rows {
                for x in &row.outputs {
                    x.collect_roots(&mut params);
                }
            }
            out.push(DecisionIr {
                id: d.id.clone(),
                fn_name: fn_name(&d.id),
                output_type: format!("{}Output", pascal(&fn_name(&d.id))),
                name: d.name.clone(),
                hit_policy: d.hit_policy,
                params,
                inputs,
                outputs,
                rows,
            });
        }
        out
    }

    /// Operaciones, errores de negocio y enums de sus campos.
    fn operations(
        &mut self,
        types: &[TypeDef],
        rules: &[RuleIr],
        decisions: &[DecisionIr],
    ) -> (Vec<OperationIr>, Vec<ErrorDef>, Vec<EnumDef>) {
        let mut ops = Vec::new();
        let mut errors: Vec<ErrorDef> = Vec::new();
        let mut enums: Vec<EnumDef> = Vec::new();
        for o in self.set.operations.iter().flat_map(|o| &o.operations) {
            // Los campos de la operación: su "término" es la operación.
            let owner = snake(&o.id);
            for a in o
                .input
                .iter()
                .chain(&o.output)
                .filter(|a| a.value_type == ValueType::Enum)
            {
                let name = enum_name(&owner, &a.id);
                if !enums.iter().any(|e| e.name == name) {
                    enums.push(EnumDef {
                        name,
                        values: a.values.clone(),
                    });
                }
            }
            for e in &o.errors {
                match errors.iter_mut().find(|x| x.id == e.id) {
                    Some(x) => {
                        x.status = x.status.or(e.status);
                        for r in &e.rules {
                            if !x.rules.contains(r) {
                                x.rules.push(r.clone());
                            }
                        }
                    }
                    None => errors.push(ErrorDef {
                        id: e.id.clone(),
                        name: pascal(&e.id.to_ascii_lowercase()),
                        description: e.description.clone(),
                        rules: e.rules.clone(),
                        status: e.status,
                    }),
                }
            }
            ops.push(OperationIr {
                id: o.id.clone(),
                fn_name: snake(&o.id),
                kind: o.kind,
                exposure: o.exposure,
                description: o.description.clone(),
                input: o.input.iter().map(|a| field_def(&owner, a)).collect(),
                output: o.output.iter().map(|a| field_def(&owner, a)).collect(),
                errors: o.errors.iter().map(|e| e.id.clone()).collect(),
                rules: o.rules.clone(),
                decisions: o.decisions.clone(),
                reads: o.reads.clone(),
                writes: o.writes.clone(),
                flow: self.flow(o, &owner, types, rules, decisions),
                http: (o.exposure == Exposure::Public && o.kind != OperationKind::Event).then(
                    || match &o.http {
                        Some(h) => (h.method.as_str().to_owned(), h.path.clone()),
                        None => ("POST".to_owned(), format!("/{}", owner.replace('_', "-"))),
                    },
                ),
            });
        }
        (ops, errors, enums)
    }
}

/// Problemas de tipos de unas reglas, para validar antes de aprobar o
/// guardar. Vacío si se pueden convertir a la IR.
pub fn type_issues(module: &str, set: &RuleSet) -> Vec<Issue> {
    match lower(module, set) {
        Ok(_) => Vec::new(),
        Err(issues) => issues,
    }
}
