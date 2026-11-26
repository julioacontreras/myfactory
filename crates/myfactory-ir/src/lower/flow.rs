//! Flujos de las operaciones: variables con tipo, pasos y comprobación de
//! tipos de sus expresiones.
//!
//! Las expresiones de un flujo no empiezan por un término del vocabulario
//! sino por una variable: `input` (la petición) o una creada con `as`. Cada
//! variable lleva un término (el suyo, o uno sintético para `input` y para
//! las salidas de una decisión), así que las rutas se resuelven igual que en
//! las reglas.

use std::collections::BTreeMap;

use myfactory_rules::proto::pascal;
use myfactory_rules::{
    Attribute, Confidence, FlowStep, OPERATIONS, Operation, OperationKind, Status, Term, ValueType,
};

use super::{Lower, field_def};
use crate::model::*;

/// Contexto mientras se baja un flujo.
struct Cx<'r> {
    p: String,
    op: &'r Operation,
    owner: &'r str,
    types: &'r [TypeDef],
    rules: &'r [RuleIr],
    decisions: &'r [DecisionIr],
    vars: Vec<VarDef>,
    /// Variables que se pueden usar en expresiones (no las listas).
    scope: Vec<(String, Term)>,
}

impl Cx<'_> {
    fn var(&self, name: &str) -> Option<&VarDef> {
        self.vars.iter().find(|v| v.name == name)
    }
}

fn error_name(id: &str) -> String {
    pascal(&id.to_ascii_lowercase())
}

fn synthetic(id: &str, attributes: Vec<Attribute>) -> Term {
    Term {
        id: id.to_owned(),
        name: id.to_owned(),
        description: None,
        attributes,
        table: None,
        trace: Vec::new(),
        confidence: Confidence::High,
        status: Status::Edited,
    }
}

/// `value` se puede guardar en un campo de tipo `ty`.
fn assignable(ty: &IrType, value: &TExpr, enum_values: Option<&[String]>) -> bool {
    match (ty, &value.ty) {
        (_, IrType::Null) => true,
        (a, b) if a == b => match a {
            // Un `ref` se da con una variable entera.
            IrType::Ref(_) => {
                matches!(&value.kind, ExprKind::Path { steps, .. } if steps.is_empty())
            }
            _ => true,
        },
        (IrType::Decimal, IrType::Integer) => true,
        (IrType::String, IrType::Enum(_)) => true,
        (IrType::Enum(_), IrType::String) => match (&value.kind, enum_values) {
            (ExprKind::Lit(Lit::String(s)), Some(values)) => values.contains(s),
            _ => false,
        },
        (IrType::List(a), IrType::List(b)) => {
            a == b || (**a == IrType::Decimal && **b == IrType::Integer)
        }
        _ => false,
    }
}

impl Lower<'_> {
    pub(super) fn flow(
        &mut self,
        op: &Operation,
        owner: &str,
        types: &[TypeDef],
        rules: &[RuleIr],
        decisions: &[DecisionIr],
    ) -> Option<FlowIr> {
        if op.flow.is_empty() || op.kind == OperationKind::Event {
            return None;
        }
        let index = self
            .set
            .operations
            .iter()
            .flat_map(|o| &o.operations)
            .position(|o| o.id == op.id)
            .unwrap_or(0);
        let before = self.issues.len();
        let request = TypeDef {
            term: format!("{owner}_request"),
            name: format!("{}Request", op.id),
            doc: format!("Petición de {}.", op.id),
            fields: op.input.iter().map(|a| field_def(owner, a)).collect(),
        };
        let response = TypeDef {
            term: format!("{owner}_response"),
            name: format!("{}Response", op.id),
            doc: format!("Respuesta de {}.", op.id),
            fields: op.output.iter().map(|a| field_def(owner, a)).collect(),
        };
        let mut cx = Cx {
            p: format!("operations[{index}].flow"),
            op,
            owner,
            types,
            rules,
            decisions,
            vars: Vec::new(),
            scope: vec![("input".to_owned(), synthetic(owner, op.input.clone()))],
        };
        let mut steps = Vec::new();
        let mut hooks = Vec::new();
        for (i, step) in op.flow.iter().enumerate() {
            let at = format!("{}[{i}]", cx.p);
            if let Some(s) = self.step(&mut cx, &at, step, &mut hooks) {
                steps.push(s);
            }
        }
        if self.issues.len() > before {
            return None;
        }
        Some(FlowIr {
            request,
            response,
            vars: cx.vars,
            steps,
            hooks,
        })
    }

    /// Una expresión del flujo, con sus variables a la vista.
    fn flow_expr(&mut self, cx: &Cx, at: &str, src: &str) -> Option<TExpr> {
        let e = self.parse(OPERATIONS, at, src)?;
        let saved = self.scope.replace(cx.scope.clone());
        let x = self.expr(OPERATIONS, at, &e);
        self.scope = saved;
        x
    }

    /// Una ruta `item.<attr>` sobre una entidad de `term` (para `where`).
    fn item_attr(&mut self, at: &str, term: &str, attr: &str) -> Option<TExpr> {
        let t = self.set.term(term)?.clone();
        let saved = self.scope.replace(vec![("item".to_owned(), t)]);
        let x = self.path(OPERATIONS, at, &["item".to_owned(), attr.to_owned()]);
        self.scope = saved;
        x
    }

    fn filter(
        &mut self,
        cx: &Cx,
        at: &str,
        term: &str,
        filter: &BTreeMap<String, String>,
    ) -> Vec<(TExpr, TExpr)> {
        let mut out = Vec::new();
        for (attr, src) in filter {
            let wat = format!("{at}.where.{attr}");
            let (Some(item), Some(value)) = (
                self.item_attr(&wat, term, attr),
                self.flow_expr(cx, &wat, src),
            ) else {
                continue;
            };
            if self
                .check_comparable(OPERATIONS, &wat, &item, &value)
                .is_some()
            {
                out.push((item, value));
            }
        }
        out
    }

    /// La variable que hace de cada término de una regla o decisión.
    fn bind(
        &mut self,
        cx: &Cx,
        at: &str,
        what: &str,
        params: &[String],
        with: &BTreeMap<String, String>,
    ) -> Option<Vec<String>> {
        let mut args = Vec::new();
        for p in params {
            let found = match with.get(p) {
                Some(v) => cx
                    .var(v)
                    .filter(|d| d.kind == VarKind::One(p.clone()))
                    .map(|d| d.name.clone()),
                None => cx
                    .var(p)
                    .filter(|d| d.kind == VarKind::One(p.clone()))
                    .map(|d| d.name.clone())
                    .or_else(|| {
                        let of: Vec<&VarDef> = cx
                            .vars
                            .iter()
                            .filter(|d| d.kind == VarKind::One(p.clone()))
                            .collect();
                        (of.len() == 1).then(|| of[0].name.clone())
                    }),
            };
            match found {
                Some(v) => args.push(v),
                None => {
                    self.issue(
                        OPERATIONS,
                        at,
                        format!(
                            "{what} usa `{p}` y no hay una variable de ese término: cárgala antes con `load` (o dila en `with`)"
                        ),
                    );
                    return None;
                }
            }
        }
        Some(args)
    }

    fn key(&mut self, cx: &Cx, at: &str, src: &str) -> Option<TExpr> {
        let k = self.flow_expr(cx, at, src)?;
        if k.ty != IrType::String {
            self.issue(
                OPERATIONS,
                at,
                format!("una clave es texto, y esta es {}", k.ty.describe()),
            );
            return None;
        }
        Some(k)
    }

    /// Clave por defecto: el atributo `id` de la variable.
    fn default_key(&mut self, cx: &Cx, at: &str, var: &str) -> Option<TExpr> {
        let src = format!("{var}.id");
        self.key(cx, at, &src)
    }

    fn declare(&mut self, cx: &mut Cx, at: &str, name: &str, kind: VarKind) {
        let term = match &kind {
            VarKind::One(t) => self.set.term(t).cloned(),
            VarKind::Many(_) | VarKind::Hook { .. } => None,
            VarKind::Decision { output_type, .. } => {
                // Las salidas de la decisión, como atributos opcionales.
                let d = cx.decisions.iter().find(|d| &d.output_type == output_type);
                d.map(|d| {
                    synthetic(
                        &d.fn_name,
                        d.outputs
                            .iter()
                            .map(|o| Attribute {
                                id: o.name.clone(),
                                name: None,
                                value_type: match &o.ty {
                                    IrType::Integer => ValueType::Integer,
                                    IrType::Decimal => ValueType::Decimal,
                                    IrType::Boolean => ValueType::Boolean,
                                    IrType::Date => ValueType::Date,
                                    IrType::DateTime => ValueType::Datetime,
                                    _ => ValueType::String,
                                },
                                required: false,
                                many: false,
                                values: Vec::new(),
                                reference: None,
                                description: None,
                                column: None,
                                secret: false,
                            })
                            .collect(),
                    )
                })
            }
        };
        if cx.var(name).is_some() {
            self.issue(OPERATIONS, at, format!("la variable `{name}` ya existe"));
            return;
        }
        if let (Some(t), false) = (
            term,
            matches!(kind, VarKind::Decision { collect: true, .. }),
        ) {
            cx.scope.push((name.to_owned(), t));
        }
        cx.vars.push(VarDef {
            name: name.to_owned(),
            kind,
        });
    }

    /// Valores para los campos de un tipo (`create` y `set`).
    fn field_value(
        &mut self,
        cx: &Cx,
        at: &str,
        term: &str,
        field: &FieldDef,
        src: &str,
    ) -> Option<TExpr> {
        let v = self.flow_expr(cx, at, src)?;
        let values = match &field.ty {
            IrType::Enum(name) => self.enum_values(name),
            _ => None,
        };
        // Un enum en otro (de la petición al término): todos sus valores
        // tienen que existir en el de destino. Igual en listas, y una lista
        // de textos se convierte por su valor (literales: tienen que ser del
        // enum; si no, los que no lo son se quedan fuera).
        let (to_elem, from_elem) = match (&field.ty, &v.ty) {
            (IrType::List(a), IrType::List(b)) => (&**a, &**b),
            (a, b) => (a, b),
        };
        let enum_to_enum = match (to_elem, from_elem) {
            (IrType::Enum(a), IrType::Enum(b)) if a != b => {
                let (to, from) = (self.enum_values(a), self.enum_values(b));
                Some(match (to, from) {
                    (Some(to), Some(from)) => from.iter().all(|x| to.contains(x)),
                    _ => false,
                })
            }
            (IrType::Enum(a), IrType::String) if field.ty.is_list() => {
                let to = self.enum_values(a).unwrap_or_default();
                Some(match &v.kind {
                    ExprKind::List(items) => items.iter().all(|i| match &i.kind {
                        ExprKind::Lit(Lit::String(s)) => to.contains(s),
                        _ => true,
                    }),
                    _ => true,
                })
            }
            // Una lista vacía vale para cualquier lista.
            (_, IrType::Null) if field.ty.is_list() => Some(true),
            _ => None,
        };
        let ok = enum_to_enum.unwrap_or_else(|| assignable(&field.ty, &v, values.as_deref()));
        if !ok {
            let hint = if matches!(field.ty, IrType::Ref(_)) {
                ": un `ref` se da con una variable cargada (`customer`)"
            } else {
                ""
            };
            self.issue(
                OPERATIONS,
                at,
                format!(
                    "`{term}.{}` es {} y se le da {}{hint}",
                    field.name,
                    field.ty.describe(),
                    v.ty.describe()
                ),
            );
            return None;
        }
        if v.ty == IrType::Null
            && !field.optional
            && !field.ty.is_list()
            && !matches!(field.ty, IrType::Ref(_))
        {
            self.issue(
                OPERATIONS,
                at,
                format!("`{term}.{}` es obligatorio: no puede ser null", field.name),
            );
            return None;
        }
        Some(v)
    }

    fn type_def<'t>(&mut self, cx: &'t Cx, at: &str, term: &str) -> Option<&'t TypeDef> {
        let t = cx.types.iter().find(|t| t.term == term);
        if t.is_none() {
            self.issue(
                OPERATIONS,
                at,
                format!("`{term}` no es un término del vocabulario"),
            );
        }
        t
    }

    fn step(
        &mut self,
        cx: &mut Cx,
        at: &str,
        step: &FlowStep,
        hooks: &mut Vec<HookDef>,
    ) -> Option<StepIr> {
        match step {
            FlowStep::Load {
                var,
                term,
                key,
                filter,
                error,
            } => {
                self.type_def(cx, at, term)?;
                let by = match key {
                    Some(k) => self.key(cx, &format!("{at}.key"), k).map(LoadBy::Key),
                    None if !filter.is_empty() => {
                        let f = self.filter(cx, at, term, filter);
                        (f.len() == filter.len()).then_some(LoadBy::Filter(f))
                    }
                    None => Some(LoadBy::Single),
                };
                // Se declara aunque falle, para no arrastrar el error.
                self.declare(cx, &format!("{at}.as"), var, VarKind::One(term.clone()));
                Some(StepIr::Load {
                    var: var.clone(),
                    term: term.clone(),
                    by: by?,
                    error: error.as_deref().map(error_name),
                })
            }
            FlowStep::List { var, term, filter } => {
                self.type_def(cx, at, term)?;
                let f = self.filter(cx, at, term, filter);
                self.declare(cx, &format!("{at}.as"), var, VarKind::Many(term.clone()));
                if f.len() != filter.len() {
                    return None;
                }
                Some(StepIr::List {
                    var: var.clone(),
                    term: term.clone(),
                    filter: f,
                })
            }
            FlowStep::Create { var, term, values } => {
                let td = self.type_def(cx, at, term)?.clone();
                let mut out = Vec::new();
                let mut ok = true;
                for (attr, src) in values {
                    let Some(field) = td.field(attr) else {
                        ok = false;
                        continue;
                    };
                    match self.field_value(cx, &format!("{at}.values.{attr}"), term, field, src) {
                        Some(v) => out.push((field.clone(), v)),
                        None => ok = false,
                    }
                }
                let gen_id = td.field("id").is_some_and(|f| f.ty == IrType::String)
                    && !values.contains_key("id");
                // Los obligatorios sin valor quedan con el de por defecto
                // (texto vacío, cero...): se avisa en el código generado.
                self.declare(cx, &format!("{at}.as"), var, VarKind::One(term.clone()));
                ok.then(|| StepIr::Create {
                    var: var.clone(),
                    term: term.clone(),
                    values: out,
                    gen_id,
                })
            }
            FlowStep::Check { rule, with, error } => {
                let r = cx.rules.iter().find(|r| r.id == *rule)?;
                if matches!(r.body, RuleBody::None) {
                    self.issue(
                        OPERATIONS,
                        at,
                        format!("`{rule}` es una definición sin condición: no se puede comprobar"),
                    );
                    return None;
                }
                if matches!(r.body, RuleBody::Derivation { .. }) {
                    self.issue(
                        OPERATIONS,
                        at,
                        format!("`{rule}` es una derivación: se usa con `derive`"),
                    );
                    return None;
                }
                let (fn_name, params) = (r.fn_name.clone(), r.params.clone());
                let args = self.bind(cx, at, &format!("La regla `{rule}`"), &params, with)?;
                Some(StepIr::Check {
                    rule_fn: fn_name,
                    args,
                    error: error_name(error),
                })
            }
            FlowStep::Fail { when, error } => {
                let e = self.parse(OPERATIONS, &format!("{at}.when"), when)?;
                let saved = self.scope.replace(cx.scope.clone());
                let x = self.boolean(OPERATIONS, &format!("{at}.when"), &e);
                self.scope = saved;
                Some(StepIr::Fail {
                    when: x?,
                    error: error_name(error),
                })
            }
            FlowStep::Derive { rule, with } => {
                let r = cx.rules.iter().find(|r| r.id == *rule)?;
                let RuleBody::Derivation { target, .. } = &r.body else {
                    self.issue(OPERATIONS, at, format!("`{rule}` no es una derivación"));
                    return None;
                };
                let ExprKind::Path { root, steps } = &target.kind else {
                    return None;
                };
                if steps.len() != 1 {
                    self.issue(
                        OPERATIONS,
                        at,
                        format!("`{rule}` deriva un atributo anidado: un flujo solo deriva `término.atributo`"),
                    );
                    return None;
                }
                let (root, attr) = (root.clone(), steps[0].attr.clone());
                let (fn_name, params) = (r.fn_name.clone(), r.params.clone());
                let args = self.bind(cx, at, &format!("La regla `{rule}`"), &params, with)?;
                // La variable del término que deriva.
                let var = params
                    .iter()
                    .position(|p| *p == root)
                    .map(|i| args[i].clone())?;
                let field = self.type_def(cx, at, &root)?.field(&attr)?.clone();
                Some(StepIr::Derive {
                    rule_fn: fn_name,
                    args,
                    var,
                    field,
                })
            }
            FlowStep::Decide {
                decision,
                var,
                with,
                error,
            } => {
                let d = cx.decisions.iter().find(|d| d.id == *decision)?;
                let collect = d.hit_policy == myfactory_rules::HitPolicy::Collect;
                let (fn_name, params, output_type) =
                    (d.fn_name.clone(), d.params.clone(), d.output_type.clone());
                let args =
                    self.bind(cx, at, &format!("La decisión `{decision}`"), &params, with)?;
                self.declare(
                    cx,
                    &format!("{at}.as"),
                    var,
                    VarKind::Decision {
                        output_type,
                        collect,
                    },
                );
                Some(StepIr::Decide {
                    decision_fn: fn_name,
                    args,
                    var: var.clone(),
                    collect,
                    error: error.as_deref().map(error_name),
                })
            }
            FlowStep::Set { target, value } => {
                let (var, attr) = target.split_once('.')?;
                let term = match cx.var(var).map(|v| &v.kind) {
                    Some(VarKind::One(t)) => t.clone(),
                    _ => {
                        self.issue(
                            OPERATIONS,
                            &format!("{at}.target"),
                            format!("`{var}` no es una entidad del flujo: solo se cambian las cargadas o creadas"),
                        );
                        return None;
                    }
                };
                let field = self.type_def(cx, at, &term)?.field(attr)?.clone();
                let v = self.field_value(cx, &format!("{at}.value"), &term, &field, value)?;
                Some(StepIr::Set {
                    var: var.to_owned(),
                    field,
                    value: v,
                })
            }
            FlowStep::Append { target, value } => {
                let (var, attr) = target.split_once('.')?;
                let term = match cx.var(var).map(|v| &v.kind) {
                    Some(VarKind::One(t)) => t.clone(),
                    _ => {
                        self.issue(
                            OPERATIONS,
                            &format!("{at}.target"),
                            format!("`{var}` no es una entidad del flujo: solo se cambian las cargadas o creadas"),
                        );
                        return None;
                    }
                };
                let field = self.type_def(cx, at, &term)?.field(attr)?.clone();
                let Some(elem) = field.ty.element().cloned() else {
                    self.issue(
                        OPERATIONS,
                        &format!("{at}.target"),
                        format!("`{term}.{attr}` no es una lista: usa `set`"),
                    );
                    return None;
                };
                // El valor, como un elemento de la lista.
                let item = FieldDef {
                    name: field.name.clone(),
                    ty: elem,
                    optional: true,
                    doc: String::new(),
                    secret: false,
                };
                let v = self.field_value(cx, &format!("{at}.value"), &term, &item, value)?;
                Some(StepIr::Append {
                    var: var.to_owned(),
                    field,
                    value: v,
                })
            }
            FlowStep::Save { var, key } | FlowStep::Delete { var, key } => {
                let term = match cx.var(var).map(|v| &v.kind) {
                    Some(VarKind::One(t)) => t.clone(),
                    _ => {
                        self.issue(
                            OPERATIONS,
                            at,
                            format!("`{var}` no es una entidad del flujo"),
                        );
                        return None;
                    }
                };
                let key = match key {
                    Some(k) => self.key(cx, &format!("{at}.key"), k)?,
                    None => self.default_key(cx, at, var)?,
                };
                Some(match step {
                    FlowStep::Save { .. } => StepIr::Save {
                        var: var.clone(),
                        term,
                        key,
                    },
                    _ => StepIr::Delete {
                        var: var.clone(),
                        term,
                        key,
                    },
                })
            }
            FlowStep::Call {
                name,
                description,
                errors,
                var,
                outputs,
            } => {
                // Lo que produce: un tipo con sus campos (los enum, como
                // texto) y una variable de ese tipo.
                let as_text = |a: &Attribute| Attribute {
                    value_type: if a.value_type == ValueType::Enum {
                        ValueType::String
                    } else {
                        a.value_type
                    },
                    values: Vec::new(),
                    ..a.clone()
                };
                let outputs: Vec<Attribute> = outputs.iter().map(as_text).collect();
                let output = var.as_ref().map(|v| {
                    let def = TypeDef {
                        term: format!("{}_{name}", cx.owner),
                        name: format!("{}{}Output", cx.op.id, pascal(name)),
                        doc: format!("Lo que deja el paso `{name}` de {}.", cx.op.id),
                        fields: outputs.iter().map(|a| field_def(cx.owner, a)).collect(),
                    };
                    (v.clone(), def)
                });
                if let Some((v, def)) = &output {
                    if cx.var(v).is_some() {
                        self.issue(
                            OPERATIONS,
                            &format!("{at}.as"),
                            format!("la variable `{v}` ya existe"),
                        );
                        return None;
                    }
                    cx.scope
                        .push((v.clone(), synthetic(&def.term, outputs.clone())));
                    cx.vars.push(VarDef {
                        name: v.clone(),
                        kind: VarKind::Hook {
                            type_name: def.name.clone(),
                        },
                    });
                }
                hooks.push(HookDef {
                    name: name.clone(),
                    description: description.clone(),
                    errors: errors.iter().map(|e| error_name(e)).collect(),
                    output,
                });
                Some(StepIr::Call { name: name.clone() })
            }
            FlowStep::Return { values } => {
                let mut fields = Vec::new();
                let mut ok = true;
                for a in &cx.op.output {
                    let field = field_def(cx.owner, a);
                    let fat = format!("{at}.values.{}", a.id);
                    // Un `ref` o una lista de `ref` se da con una variable entera.
                    let whole = match &field.ty {
                        IrType::Ref(t) => Some(VarKind::One(t.clone())),
                        IrType::List(e) => match &**e {
                            IrType::Ref(t) => Some(VarKind::Many(t.clone())),
                            _ => None,
                        },
                        _ => None,
                    };
                    let value = match (values.get(&a.id), whole) {
                        (src, Some(want)) => {
                            let name = src.map(String::as_str).unwrap_or(&a.id);
                            match cx.var(name) {
                                Some(v) if v.kind == want => ReturnValue::Var(name.to_owned()),
                                _ if src.is_none() && !a.required => ReturnValue::Null,
                                _ => {
                                    let what = match want {
                                        VarKind::One(t) => format!("con un `{t}`"),
                                        VarKind::Many(t) => {
                                            format!("con la lista de `{t}` (`list`)")
                                        }
                                        VarKind::Decision { .. } | VarKind::Hook { .. } => {
                                            String::new()
                                        }
                                    };
                                    self.issue(
                                        OPERATIONS,
                                        &fat,
                                        format!(
                                            "`{}` necesita una variable {what} (`{name}` no lo es)",
                                            a.id
                                        ),
                                    );
                                    ok = false;
                                    continue;
                                }
                            }
                        }
                        (Some(src), _) => {
                            match self.field_value(
                                cx,
                                &fat,
                                &format!("{}Response", cx.op.id),
                                &field,
                                src,
                            ) {
                                Some(v) => ReturnValue::Expr(v),
                                None => {
                                    ok = false;
                                    continue;
                                }
                            }
                        }
                        (None, _) => {
                            // Una variable que se llama igual, si es de ese tipo.
                            let src = a.id.clone();
                            if cx.scope.iter().any(|(n, _)| *n == src) {
                                match self.field_value(
                                    cx,
                                    &fat,
                                    &format!("{}Response", cx.op.id),
                                    &field,
                                    &src,
                                ) {
                                    Some(v) => ReturnValue::Expr(v),
                                    None => {
                                        ok = false;
                                        continue;
                                    }
                                }
                            } else if !a.required {
                                ReturnValue::Null
                            } else {
                                self.issue(
                                    OPERATIONS,
                                    &fat,
                                    format!("falta el valor de `{}` en `return`", a.id),
                                );
                                ok = false;
                                continue;
                            }
                        }
                    };
                    fields.push((field, value));
                }
                ok.then_some(StepIr::Return { fields })
            }
        }
    }
}
