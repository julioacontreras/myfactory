//! Flujos de las operaciones → Rust: una función async por operación, que
//! hace sus pasos en orden sobre una estructura con sus variables.
//!
//! Convenio: cada variable de entidad es `Option<T>` (puede no estar), una
//! lista es `Vec<T>` y el resultado de una decisión es `Option<Salida>`
//! (`Vec` con `collect`). Las expresiones se compilan como en las reglas
//! (semántica de nulos de FEEL), con las raíces apuntando a esas variables.

use std::collections::BTreeMap;
use std::fmt::Write;

use myfactory_ir::*;

use crate::emit::{PRELUDE, header};
use crate::expr::{compile, compile_as, owned_list, root, with_roots};
use crate::names::{doc, field_type, ident, quoted};

/// Código de cada raíz: `input` y las variables que se pueden usar en
/// expresiones.
fn roots(flow: &FlowIr) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    m.insert("input".to_owned(), "Some(&flow.input)".to_owned());
    for v in &flow.vars {
        match &v.kind {
            VarKind::One(_) | VarKind::Decision { collect: false, .. } | VarKind::Hook { .. } => {
                m.insert(v.name.clone(), format!("flow.{}.as_ref()", ident(&v.name)));
            }
            _ => {}
        }
    }
    m
}

fn flow_type(op: &OperationIr) -> String {
    format!("{}Flow", op.id)
}

/// Valor de un campo de un struct del dominio (`create`, `return`): del
/// `Option` o la lista que da la expresión al tipo del campo.
fn field_value(f: &FieldDef, value: &TExpr) -> String {
    if let (IrType::Ref(_), ExprKind::Path { root: r, steps }) = (&f.ty, &value.kind)
        && steps.is_empty()
    {
        return format!("{}.cloned().map(Box::new)", root(r));
    }
    if value.ty == IrType::Null {
        return "Default::default()".into();
    }
    let code = owned_list(compile_as(value, &f.ty), value, &f.ty);
    match &f.ty {
        IrType::List(_) => code,
        _ if f.optional => code,
        _ => format!("{code}.unwrap_or_default()"),
    }
}

/// Asigna `value` (ya calculado en la variable `value`) al campo `f` de
/// `target`.
fn assign(target: &str, f: &FieldDef) -> String {
    let name = ident(&f.name);
    match &f.ty {
        IrType::List(_) => format!("{target}.{name} = value;"),
        IrType::Ref(_) => format!("{target}.{name} = value;"),
        _ if f.optional => format!("{target}.{name} = value;"),
        // Obligatorio: null no lo cambia.
        _ => format!("if let Some(value) = value {{ {target}.{name} = value; }}"),
    }
}

/// Código de un valor para `set`: `Option<T>` o `Vec<T>` (o
/// `Option<Box<T>>` para un `ref`).
fn set_value(f: &FieldDef, value: &TExpr) -> String {
    if let (IrType::Ref(_), ExprKind::Path { root: r, steps }) = (&f.ty, &value.kind)
        && steps.is_empty()
    {
        return format!("{}.cloned().map(Box::new)", root(r));
    }
    if value.ty == IrType::Null {
        return if f.ty.is_list() {
            "Vec::new()".into()
        } else {
            "None".into()
        };
    }
    owned_list(compile_as(value, &f.ty), value, &f.ty)
}

fn fail(error: &str) -> String {
    format!("return Err(BusinessError::{error}.into());")
}

/// Llamada a una regla o decisión con sus variables (todas tienen que estar).
fn call_args(args: &[String]) -> String {
    args.iter()
        .map(|a| format!("flow.{}.as_ref()?", ident(a)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn step(ir: &Ir, op: &OperationIr, s: &StepIr) -> String {
    match s {
        StepIr::Load {
            var,
            term,
            by,
            error,
        } => {
            let v = ident(var);
            let repo = format!("state.{}", ident(term));
            let mut out = match by {
                LoadBy::Key(k) => format!(
                    "flow.{v} = match {} {{\n    Some(key) => {repo}.get(&key).await?,\n    None => None,\n}};\n",
                    compile(k)
                ),
                LoadBy::Filter(conds) => format!(
                    "flow.{v} = {repo}.list().await?.into_iter().find(|item| {});\n",
                    filter_code(conds)
                ),
                LoadBy::Single => {
                    format!(
                        "flow.{v} = Some({repo}.list().await?.into_iter().next().unwrap_or_default());\n"
                    )
                }
            };
            if let Some(e) = error {
                let _ = writeln!(out, "if flow.{v}.is_none() {{ {} }}", fail(e));
            }
            out
        }
        StepIr::List { var, term, filter } => {
            let cond = if filter.is_empty() {
                "true".to_owned()
            } else {
                filter_code(filter)
            };
            format!(
                "flow.{} = state.{}.list().await?.into_iter().filter(|item| {cond}).collect();\n",
                ident(var),
                ident(term)
            )
        }
        StepIr::Create {
            var,
            term,
            values,
            gen_id,
        } => {
            let name = ir
                .type_def(term)
                .map(|t| t.name.clone())
                .unwrap_or_default();
            let mut fields: Vec<String> = values
                .iter()
                .map(|(f, x)| format!("{}: {}", ident(&f.name), field_value(f, x)))
                .collect();
            if *gen_id {
                // El id lleva el tipo de su campo: `Option<String>` si es opcional.
                let optional = ir
                    .type_def(term)
                    .and_then(|t| t.field("id"))
                    .is_some_and(|f| f.optional);
                fields.push(if optional {
                    "id: Some(feel::new_id())".into()
                } else {
                    "id: feel::new_id()".into()
                });
            }
            fields.push("..Default::default()".into());
            format!(
                "let value = {name} {{ {} }};\nflow.{} = Some(value);\n",
                fields.join(", "),
                ident(var)
            )
        }
        StepIr::Check {
            rule_fn,
            args,
            error,
        } => format!(
            "let holds = (|| Some(rules::{rule_fn}({})))().unwrap_or(false);\nif !holds {{ {} }}\n",
            call_args(args),
            fail(error)
        ),
        StepIr::Fail { when, error } => {
            format!(
                "if feel::is_true({}) {{ {} }}\n",
                compile(when),
                fail(error)
            )
        }
        StepIr::Derive {
            rule_fn,
            args,
            var,
            field,
        } => {
            let value = if field.ty.is_list() {
                format!(
                    "(|| Some(rules::{rule_fn}({})))().unwrap_or_default()",
                    call_args(args)
                )
            } else {
                format!("(|| rules::{rule_fn}({}))()", call_args(args))
            };
            format!(
                "let value = {value};\nif let Some(target) = flow.{}.as_mut() {{ {} }}\n",
                ident(var),
                assign("target", field)
            )
        }
        StepIr::Decide {
            decision_fn,
            args,
            var,
            collect,
            error,
        } => {
            let v = ident(var);
            let mut out = if *collect {
                format!(
                    "flow.{v} = (|| Some(decisions::{decision_fn}({})))().unwrap_or_default();\n",
                    call_args(args)
                )
            } else {
                format!(
                    "flow.{v} = (|| decisions::{decision_fn}({}))();\n",
                    call_args(args)
                )
            };
            if let Some(e) = error {
                let empty = if *collect { "is_empty" } else { "is_none" };
                let _ = writeln!(out, "if flow.{v}.{empty}() {{ {} }}", fail(e));
            }
            out
        }
        StepIr::Set { var, field, value } => format!(
            "let value = {};\nif let Some(target) = flow.{}.as_mut() {{ {} }}\n",
            set_value(field, value),
            ident(var),
            assign("target", field)
        ),
        StepIr::Append { var, field, value } => {
            let elem = field.ty.element().cloned().unwrap_or(IrType::Null);
            // Un `ref`: la variable entera; un valor: del tipo del elemento.
            let code = match (&elem, &value.kind) {
                (IrType::Ref(_), ExprKind::Path { root: r, steps }) if steps.is_empty() => {
                    format!("{}.cloned()", root(r))
                }
                _ => compile_as(value, &elem),
            };
            format!(
                "let value = {code};\nif let (Some(value), Some(target)) = (value, flow.{}.as_mut()) {{ target.{}.push(value); }}\n",
                ident(var),
                ident(&field.name)
            )
        }
        StepIr::Save { var, term, key } | StepIr::Delete { var, term, key } => {
            let v = ident(var);
            let action = match s {
                StepIr::Save { .. } => {
                    format!("state.{}.save(&key, value.clone()).await?;", ident(term))
                }
                _ => format!("state.{}.delete(&key).await?;", ident(term)),
            };
            format!(
                "let key = {};\nif let (Some(key), Some(value)) = (key, flow.{v}.as_ref()) {{ {action} }} else {{ return Err(OpError::Invalid(String::from({}))); }}\n",
                compile(key),
                quoted(&format!("{}: falta la clave de `{var}`", op.id))
            )
        }
        StepIr::Call { name } => format!(
            "crate::ops::{}::{}(state, &mut flow).await?;\n",
            op.fn_name,
            ident(name)
        ),
        StepIr::Return { fields } => {
            let flow = op.flow.as_ref().expect("tiene flujo");
            let mut values: Vec<String> = fields
                .iter()
                .map(|(f, v)| {
                    let code = match v {
                        ReturnValue::Var(name) => match &f.ty {
                            IrType::List(_) => format!("flow.{}.clone()", ident(name)),
                            _ => format!("flow.{}.clone().map(Box::new)", ident(name)),
                        },
                        ReturnValue::Expr(x) => field_value(f, x),
                        ReturnValue::Null => "Default::default()".into(),
                    };
                    format!("{}: {code}", ident(&f.name))
                })
                .collect();
            values.push("..Default::default()".into());
            format!(
                "return Ok({} {{ {} }});\n",
                flow.response.name,
                values.join(", ")
            )
        }
    }
}

/// Condición de `where`: cada atributo de `item` igual a su valor.
fn filter_code(conds: &[(TExpr, TExpr)]) -> String {
    conds
        .iter()
        .map(|(item, value)| {
            let cmp = TExpr {
                kind: ExprKind::Compare(CmpOp::Eq, Box::new(item.clone()), Box::new(value.clone())),
                ty: IrType::Boolean,
                nullable: true,
            };
            format!("feel::is_true({})", compile(&cmp))
        })
        .collect::<Vec<_>>()
        .join(" && ")
}

fn step_doc(s: &StepIr) -> String {
    match s {
        StepIr::Load { var, term, .. } => format!("load {var} ({term})"),
        StepIr::List { var, term, .. } => format!("list {var} ({term})"),
        StepIr::Create { var, term, .. } => format!("create {var} ({term})"),
        StepIr::Check { rule_fn, .. } => format!("check {rule_fn}"),
        StepIr::Fail { error, .. } => format!("fail {error}"),
        StepIr::Derive { rule_fn, .. } => format!("derive {rule_fn}"),
        StepIr::Decide { decision_fn, .. } => format!("decide {decision_fn}"),
        StepIr::Set { var, field, .. } => format!("set {var}.{}", field.name),
        StepIr::Append { var, field, .. } => format!("append {var}.{}", field.name),
        StepIr::Save { var, .. } => format!("save {var}"),
        StepIr::Delete { var, .. } => format!("delete {var}"),
        StepIr::Call { name } => format!("call {name}"),
        StepIr::Return { .. } => "return".into(),
    }
}

/// `src/generated/flows.rs`.
pub fn flows(ir: &Ir) -> String {
    let mut s = header();
    s.push_str(
        "//! Operaciones con flujo (`flow` en `rules/operations.json`): cada una es\n\
         //! una función que hace sus pasos en orden, con los tipos del dominio (el\n\
         //! servidor gRPC o HTTP convierte la entrada, la salida y los errores).\n\
         //! Los pasos `call` están en `crate::ops`.\n",
    );
    s.push_str(PRELUDE);
    s.push_str(
        "use super::decisions::{self, *};\nuse super::errors::{BusinessError, OpError};\nuse super::rules;\nuse super::store::Repository;\n\
         use crate::state::AppState;\n",
    );
    for op in &ir.operations {
        let Some(flow) = &op.flow else { continue };
        // Lo que dejan sus pasos `call`.
        for (_, def) in flow.hooks.iter().filter_map(|h| h.output.as_ref()) {
            s.push('\n');
            s.push_str(&doc("", &def.doc));
            let _ = writeln!(
                s,
                "#[derive(Debug, Clone, PartialEq, Default)]\npub struct {} {{",
                def.name
            );
            for f in &def.fields {
                s.push_str(&doc("    ", &f.doc));
                let _ = writeln!(s, "    pub {}: {},", ident(&f.name), field_type(f));
            }
            s.push_str("}\n");
        }
        // Las variables del flujo.
        let _ = write!(
            s,
            "\n/// Variables del flujo de {id}: la petición y lo que crean sus pasos.\n\
             #[derive(Debug, Default)]\npub struct {ty} {{\n    pub input: {req},\n",
            id = op.id,
            ty = flow_type(op),
            req = flow.request.name
        );
        for v in &flow.vars {
            let ty = match &v.kind {
                VarKind::One(t) => format!(
                    "Option<{}>",
                    ir.type_def(t).map(|t| t.name.clone()).unwrap_or_default()
                ),
                VarKind::Many(t) => format!(
                    "Vec<{}>",
                    ir.type_def(t).map(|t| t.name.clone()).unwrap_or_default()
                ),
                VarKind::Decision {
                    output_type,
                    collect: true,
                } => format!("Vec<{output_type}>"),
                VarKind::Decision { output_type, .. } => format!("Option<{output_type}>"),
                VarKind::Hook { type_name } => format!("Option<{type_name}>"),
            };
            let _ = writeln!(s, "    pub {}: {ty},", ident(&v.name));
        }
        s.push_str("}\n\n");
        s.push_str(&doc("", &format!("{}: {}", op.id, op.description)));
        s.push_str("///\n");
        let steps: Vec<String> = flow.steps.iter().map(step_doc).collect();
        s.push_str(&doc("", &format!("Pasos: {}.", steps.join(" → "))));
        let _ = writeln!(
            s,
            "pub async fn {f}(state: &AppState, input: {req}) -> Result<{resp}, OpError> {{\n\
             \x20   let mut flow = {ty} {{ input, ..Default::default() }};",
            f = op.fn_name,
            ty = flow_type(op),
            req = flow.request.name,
            resp = flow.response.name
        );
        let body = with_roots(roots(flow), || {
            flow.steps
                .iter()
                .map(|st| format!("{{\n{}}}\n", step(ir, op, st)))
                .collect::<String>()
        });
        s.push_str(&body);
        s.push_str("}\n");
    }
    s
}

/// `src/ops/<op>.rs` de una operación con flujo y pasos `call`: una función
/// por paso, que escribe el programador.
pub fn hooks_stub(op: &OperationIr, flow: &FlowIr) -> String {
    let mut s = format!(
        "//! {id}: los pasos que no salen de las reglas. El resto del flujo está\n\
         //! generado en `crate::generated::flows::{f}`, que llama a estas\n\
         //! funciones en su orden. Cada una puede leer y cambiar las variables\n\
         //! del flujo (`flow`) y terminar con un error de negocio\n\
         //! (`return Err(BusinessError::X.into())`).\n\n\
         #[allow(unused_imports)]\nuse crate::generated::errors::BusinessError;\n\
         use crate::generated::errors::OpError;\nuse crate::generated::flows::*;\nuse crate::state::AppState;\n",
        id = op.id,
        f = op.fn_name,
    );
    for h in &flow.hooks {
        s.push('\n');
        s.push_str(&doc("", &h.description));
        if let Some((var, def)) = &h.output {
            s.push_str(&doc(
                "",
                &format!(
                    "Deja lo que produce en `flow.{var} = Some({} {{ .. }})`.",
                    def.name
                ),
            ));
        }
        if !h.errors.is_empty() {
            s.push_str(&doc(
                "",
                &format!(
                    "Puede terminar con: {}.",
                    h.errors
                        .iter()
                        .map(|e| format!("`return Err(BusinessError::{e}.into())`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        let _ = write!(
            s,
            "pub async fn {name}(state: &AppState, flow: &mut {ty}) -> Result<(), OpError> {{\n\
             \x20   let _ = (state, flow);\n\
             \x20   Err(OpError::NotImplemented(String::from({msg})))\n}}\n",
            name = ident(&h.name),
            ty = flow_type(op),
            msg = quoted(&format!(
                "{}: {} todavía no está implementado",
                op.id, h.name
            ))
        );
    }
    s
}
