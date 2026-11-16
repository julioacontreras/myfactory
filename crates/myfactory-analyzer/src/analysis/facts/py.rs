//! Hechos de Python.
//!
//! Tipos: clases con atributos, modelos de Django, SQLAlchemy y
//! Flask-SQLAlchemy (con su tabla), esquemas de Pydantic y enums.
//! Validación: las restricciones de los campos (`Field(gt=0)`,
//! `max_length=...`). Operaciones: funciones y métodos (los que empiezan por
//! `_` son privados). Guardas: `if` que lanza (`raise`), aborta (`abort`) o
//! responde con un error HTTP. Tablas de valores: cadenas `if/elif` que
//! devuelven literales. Datos: `X.objects...` (Django), `db.query(X)` y
//! `X.query` (SQLAlchemy) y SQL en textos. Fuera: requests, httpx, correo y
//! tareas en cola (Celery).

use tree_sitter::Node;

use super::{
    Cx, FactData, Field, NamedValue, access_kind, http_error_status, is_screaming, join_scope,
    snippet, sql_access, unparen,
};

/// Restricciones de un campo que son reglas de validación.
const CONSTRAINTS: &[&str] = &[
    "gt",
    "ge",
    "lt",
    "le",
    "min_length",
    "max_length",
    "min_items",
    "max_items",
    "regex",
    "pattern",
    "max_digits",
    "decimal_places",
    "null",
    "blank",
    "unique",
    "choices",
    "default",
    "nullable",
    "multiple_of",
];

const ENUM_BASES: &[&str] = &[
    "Enum",
    "IntEnum",
    "StrEnum",
    "TextChoices",
    "IntegerChoices",
    "Choices",
];

pub(super) fn walk(cx: &mut Cx, node: Node, scope: &str, depth: usize) {
    if Cx::deep(depth) {
        return;
    }
    let mut inner: Option<String> = None;
    match node.kind() {
        "class_definition" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_owned())
            {
                class(cx, node, scope, &name);
                inner = Some(join_scope(scope, &name));
            }
        }
        "function_definition" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_owned())
            {
                if !(name.starts_with("__") && name.ends_with("__")) {
                    let data = FactData::Operation {
                        name: name.clone(),
                        params: params(cx, node),
                        returns: node
                            .child_by_field_name("return_type")
                            .map(|t| cx.text(t).to_owned())
                            .unwrap_or_default(),
                        exported: !name.starts_with('_'),
                        http: None,
                        io: None,
                    };
                    cx.push(node, scope, data);
                }
                inner = Some(join_scope(scope, &name));
            }
        }
        "if_statement" => {
            branch(cx, node, scope);
            value_table(cx, node, scope);
        }
        "expression_statement" if scope.is_empty() => module_constant(cx, node),
        "call" => call(cx, node, scope),
        "string" => {
            if let Some((table, op)) = sql_access(&string_text(cx, node)) {
                cx.push(
                    node,
                    scope,
                    FactData::DataAccess {
                        entity: table,
                        operation: op.into(),
                        via: "sql".into(),
                    },
                );
            }
        }
        _ => {}
    }
    let scope = inner.as_deref().unwrap_or(scope);
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        walk(cx, child, scope, depth + 1);
    }
}

fn named(n: Node) -> impl Iterator<Item = Node> {
    let mut c = n.walk();
    n.named_children(&mut c).collect::<Vec<_>>().into_iter()
}

fn string_text(cx: &Cx, n: Node) -> String {
    let parts: Vec<&str> = named(n)
        .filter(|c| c.kind() == "string_content")
        .map(|c| cx.text(c))
        .collect();
    parts.concat()
}

fn literal(cx: &Cx, n: Node) -> Option<String> {
    match n.kind() {
        "string" if !named(n).any(|c| c.kind() == "interpolation") => Some(string_text(cx, n)),
        "integer" | "float" | "true" | "false" | "none" => Some(cx.text(n).to_owned()),
        "unary_operator" if named(n).all(|c| matches!(c.kind(), "integer" | "float")) => {
            Some(cx.text(n).to_owned())
        }
        _ => None,
    }
}

fn literal_or_snippet(cx: &Cx, n: Node) -> String {
    literal(cx, n).unwrap_or_else(|| cx.snippet(n))
}

fn params(cx: &Cx, func: Node) -> Vec<Field> {
    let Some(ps) = func.child_by_field_name("parameters") else {
        return Vec::new();
    };
    named(ps)
        .filter_map(|p| {
            let (name, type_hint, optional) = match p.kind() {
                "identifier" => (cx.text(p).to_owned(), String::new(), false),
                "typed_parameter" => (
                    named(p)
                        .next()
                        .map(|n| cx.text(n).to_owned())
                        .unwrap_or_default(),
                    p.child_by_field_name("type")
                        .map(|t| cx.text(t).to_owned())
                        .unwrap_or_default(),
                    false,
                ),
                "default_parameter" | "typed_default_parameter" => (
                    p.child_by_field_name("name")
                        .map(|n| cx.text(n).to_owned())
                        .unwrap_or_default(),
                    p.child_by_field_name("type")
                        .map(|t| cx.text(t).to_owned())
                        .unwrap_or_default(),
                    true,
                ),
                _ => return None,
            };
            (!matches!(name.as_str(), "self" | "cls" | "")).then_some(Field {
                name,
                type_hint,
                optional,
            })
        })
        .collect()
}

/// Nombre final de un tipo base (`models.Model` → `Model`).
fn last_part(s: &str) -> &str {
    s.rsplit('.').next().unwrap_or(s)
}

fn class(cx: &mut Cx, node: Node, scope: &str, name: &str) {
    // `class Meta` (Django) y `class Config` (Pydantic) configuran la clase
    // que los contiene: no son datos.
    if !scope.is_empty() && matches!(name, "Meta" | "Config") {
        return;
    }
    let bases: Vec<String> = node
        .child_by_field_name("superclasses")
        .map(|b| named(b).map(|x| cx.text(x).to_owned()).collect())
        .unwrap_or_default();
    let base_names: Vec<&str> = bases.iter().map(|b| last_part(b)).collect();
    let Some(body) = node.child_by_field_name("body") else {
        return;
    };
    let class_scope = join_scope(scope, name);

    // Enum: sus valores.
    if base_names.iter().any(|b| ENUM_BASES.contains(b)) {
        let values: Vec<NamedValue> = named(body)
            .filter_map(|st| assignment(st))
            .filter_map(|a| {
                let left = a.child_by_field_name("left")?;
                let right = a.child_by_field_name("right")?;
                Some(NamedValue {
                    name: cx.text(left).to_owned(),
                    value: literal_or_snippet(cx, right),
                })
            })
            .collect();
        cx.push(
            node,
            scope,
            FactData::Constant {
                name: name.to_owned(),
                source: "enum".into(),
                values,
            },
        );
        return;
    }

    let orm = base_names.iter().any(|b| {
        matches!(
            *b,
            "Model" | "Base" | "DeclarativeBase" | "Document" | "SQLModel"
        )
    });
    let library = if base_names
        .iter()
        .any(|b| matches!(*b, "BaseModel" | "BaseSettings" | "SQLModel"))
    {
        "pydantic"
    } else if bases.iter().any(|b| b.starts_with("models.")) {
        "django"
    } else if orm {
        "sqlalchemy"
    } else if base_names
        .iter()
        .any(|b| matches!(*b, "Schema" | "Serializer" | "ModelSerializer"))
    {
        "marshmallow"
    } else {
        ""
    };
    let mut table = String::new();
    let mut fields = Vec::new();
    for st in named(body) {
        // class Meta: db_table = "orders"
        if st.kind() == "class_definition"
            && st
                .child_by_field_name("name")
                .is_some_and(|n| cx.text(n) == "Meta")
            && let Some(meta) = st.child_by_field_name("body")
        {
            for a in named(meta).filter_map(assignment) {
                if a.child_by_field_name("left")
                    .is_some_and(|l| cx.text(l) == "db_table")
                    && let Some(v) = a.child_by_field_name("right").and_then(|r| literal(cx, r))
                {
                    table = v;
                }
            }
            continue;
        }
        let Some(a) = assignment(st) else { continue };
        let Some(left) = a
            .child_by_field_name("left")
            .filter(|l| l.kind() == "identifier")
        else {
            continue;
        };
        let field_name = cx.text(left).to_owned();
        let right = a.child_by_field_name("right");
        if field_name == "__tablename__" {
            table = right.and_then(|r| literal(cx, r)).unwrap_or_default();
            continue;
        }
        if field_name.starts_with('_')
            || is_screaming(&field_name) && right.is_some_and(|r| literal(cx, r).is_some())
        {
            continue;
        }
        // Tipo: la anotación o la clase del campo (DecimalField, Column(Integer)).
        let mut type_hint = a
            .child_by_field_name("type")
            .map(|t| cx.text(t).to_owned())
            .unwrap_or_default();
        let mut rules = Vec::new();
        let mut optional = false;
        if let Some(r) = right.filter(|r| r.kind() == "call") {
            let func = r
                .child_by_field_name("function")
                .map(|f| cx.text(f))
                .unwrap_or("");
            let args: Vec<Node> = r
                .child_by_field_name("arguments")
                .map(|a| named(a).collect())
                .unwrap_or_default();
            if type_hint.is_empty() {
                type_hint = match last_part(func) {
                    "Column" | "mapped_column" => args
                        .iter()
                        .find(|a| a.kind() != "keyword_argument")
                        .map(|a| cx.text(*a).to_owned())
                        .unwrap_or_default(),
                    other => other.to_owned(),
                };
            }
            for kw in args.iter().filter(|a| a.kind() == "keyword_argument") {
                let (Some(k), Some(v)) = (
                    kw.child_by_field_name("name"),
                    kw.child_by_field_name("value"),
                ) else {
                    continue;
                };
                let k = cx.text(k);
                if CONSTRAINTS.contains(&k) {
                    if (k == "null" || k == "nullable" || k == "blank") && cx.text(v) == "True" {
                        optional = true;
                    }
                    rules.push(format!("{k}={}", literal_or_snippet(cx, v)));
                }
            }
        } else if right.is_some() {
            optional = true; // tiene valor por defecto
        }
        if type_hint.starts_with("Optional") || type_hint.contains("| None") {
            optional = true;
        }
        if !rules.is_empty() {
            cx.push(
                st,
                &class_scope,
                FactData::Validation {
                    target: field_name.clone(),
                    rules,
                    library: if library.is_empty() {
                        "python".into()
                    } else {
                        library.into()
                    },
                },
            );
        }
        fields.push(Field {
            name: field_name,
            type_hint,
            optional,
        });
    }
    if !fields.is_empty() || orm {
        cx.push(
            node,
            scope,
            FactData::Type {
                name: name.to_owned(),
                source: if orm { "orm_model" } else { "class" }.into(),
                extends: bases.first().cloned().unwrap_or_default(),
                table,
                fields,
            },
        );
    }
}

/// La asignación de una sentencia `x = ...` o `x: T = ...`.
fn assignment(st: Node) -> Option<Node> {
    (st.kind() == "expression_statement")
        .then(|| named(st).next())
        .flatten()
        .filter(|a| a.kind() == "assignment")
}

/// `MIN_ORDER = 20` a nivel de módulo.
fn module_constant(cx: &mut Cx, st: Node) {
    let Some(a) = assignment(st) else { return };
    let (Some(left), Some(right)) = (
        a.child_by_field_name("left"),
        a.child_by_field_name("right"),
    ) else {
        return;
    };
    let name = cx.text(left).to_owned();
    if left.kind() == "identifier"
        && is_screaming(&name)
        && let Some(v) = literal(cx, right)
    {
        cx.push(
            st,
            "",
            FactData::Constant {
                name: name.clone(),
                source: "const".into(),
                values: vec![NamedValue { name, value: v }],
            },
        );
    }
}

fn outcome(cx: &Cx, s: Node) -> Option<(&'static str, String)> {
    match s.kind() {
        "raise_statement" => Some((
            "throw",
            named(s).next().map(|e| cx.snippet(e)).unwrap_or_default(),
        )),
        "return_statement" => {
            let t = cx.text(s);
            if (t.contains("status") || t.contains("Response") || t.contains("abort"))
                && let Some(code) = http_error_status(t)
            {
                return Some(("http_error", code.to_owned()));
            }
            Some((
                "return",
                named(s).next().map(|e| cx.snippet(e)).unwrap_or_default(),
            ))
        }
        "expression_statement" => {
            let e = named(s).next()?;
            let f = e.child_by_field_name("function").map(|f| cx.text(f))?;
            (e.kind() == "call" && matches!(f, "abort" | "flask.abort")).then(|| {
                let args = e
                    .child_by_field_name("arguments")
                    .map(|a| {
                        named(a)
                            .map(|x| literal_or_snippet(cx, x))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                ("abort", args)
            })
        }
        _ => None,
    }
}

fn branch(cx: &mut Cx, node: Node, scope: &str) {
    let (Some(cond), Some(cons)) = (
        node.child_by_field_name("condition"),
        node.child_by_field_name("consequence"),
    ) else {
        return;
    };
    let found: Vec<(&str, String)> = named(cons).filter_map(|s| outcome(cx, s)).collect();
    let pick = ["throw", "abort", "http_error", "return"]
        .iter()
        .find_map(|k| found.iter().find(|(o, _)| o == k));
    // Las cadenas if/elif que devuelven literales son tablas de valores, no guardas.
    if let Some((o, detail)) = pick
        && !(*o == "return" && node.child_by_field_name("alternative").is_some())
    {
        let data = FactData::Branch {
            condition: snippet(unparen(cx.text(cond))),
            outcome: (*o).to_owned(),
            detail: detail.clone(),
        };
        cx.push(node, scope, data);
    }
}

/// `if x == "a": return 1 elif x == "b": return 2`: una tabla de valores.
fn value_table(cx: &mut Cx, node: Node, scope: &str) {
    // (sujeto, caso, valor) de una rama.
    let arm = |cond: Option<Node>, body: Option<Node>| -> Option<(String, String, String)> {
        let cond = cond.filter(|c| c.kind() == "comparison_operator")?;
        let parts: Vec<Node> = named(cond).collect();
        let [subject, case] = parts.as_slice() else {
            return None;
        };
        if !cx.text(cond).contains("==") {
            return None;
        }
        let ret = named(body?).find(|s| s.kind() == "return_statement")?;
        let value = literal(cx, named(ret).next()?)?;
        Some((cx.text(*subject).to_owned(), literal(cx, *case)?, value))
    };
    let Some((subject, case, value)) = arm(
        node.child_by_field_name("condition"),
        node.child_by_field_name("consequence"),
    ) else {
        return;
    };
    let mut values = vec![NamedValue { name: case, value }];
    let mut c = node.walk();
    for alt in node.children_by_field_name("alternative", &mut c) {
        match alt.kind() {
            "elif_clause" => {
                if let Some((s, case, value)) = arm(
                    alt.child_by_field_name("condition"),
                    alt.child_by_field_name("consequence"),
                ) && s == subject
                {
                    values.push(NamedValue { name: case, value });
                }
            }
            "else_clause" => {
                if let Some(v) = alt
                    .child_by_field_name("body")
                    .and_then(|b| named(b).find(|s| s.kind() == "return_statement"))
                    .and_then(|r| named(r).next())
                    .and_then(|e| literal(cx, e))
                {
                    values.push(NamedValue {
                        name: "default".into(),
                        value: v,
                    });
                }
            }
            _ => {}
        }
    }
    if values.len() >= 2 {
        cx.push(
            node,
            scope,
            FactData::Constant {
                name: snippet(&subject),
                source: "switch".into(),
                values,
            },
        );
    }
}

/// Último método de una cadena (`X.objects.filter().first()` → `first`).
fn chain_end<'a>(cx: &'a Cx, mut call: Node) -> &'a str {
    let name = |c: Node| {
        c.child_by_field_name("function")
            .and_then(|f| f.child_by_field_name("attribute"))
            .map(|a| cx.text(a))
    };
    let mut last = name(call).unwrap_or("");
    // call → attribute (object = call) → call ...
    while let Some(attr) = call.parent().filter(|p| p.kind() == "attribute")
        && let Some(outer) = attr.parent().filter(|p| p.kind() == "call")
    {
        if let Some(n) = name(outer) {
            last = n;
        }
        call = outer;
    }
    last
}

/// Primera parte de una expresión `a.b.c` → `a`.
fn root<'a>(cx: &'a Cx, n: Node) -> &'a str {
    match n.kind() {
        "identifier" => cx.text(n),
        "attribute" => n.child_by_field_name("object").map_or("", |o| root(cx, o)),
        "call" => n
            .child_by_field_name("function")
            .map_or("", |f| root(cx, f)),
        _ => "",
    }
}

fn call(cx: &mut Cx, node: Node, scope: &str) {
    let Some(f) = node.child_by_field_name("function") else {
        return;
    };
    let args: Vec<Node> = node
        .child_by_field_name("arguments")
        .map(|a| named(a).collect())
        .unwrap_or_default();
    let first = args
        .iter()
        .find(|a| a.kind() != "keyword_argument")
        .copied();
    let ext = |cx: &mut Cx, target: String, method: String, via: &str| {
        cx.push(
            node,
            scope,
            FactData::ExternalCall {
                target,
                method,
                via: via.into(),
            },
        )
    };
    if f.kind() == "identifier" {
        if cx.text(f) == "send_mail" {
            ext(cx, "mail".into(), String::new(), "mail");
        }
        return;
    }
    if f.kind() != "attribute" {
        return;
    }
    let (Some(obj), Some(attr)) = (
        f.child_by_field_name("object"),
        f.child_by_field_name("attribute"),
    ) else {
        return;
    };
    let method = cx.text(attr).to_owned();
    let object = cx.text(obj).to_owned();
    match (object.as_str(), method.as_str()) {
        ("requests" | "httpx", m)
            if matches!(m, "get" | "post" | "put" | "patch" | "delete" | "request") =>
        {
            let target = first.map(|a| literal_or_snippet(cx, a)).unwrap_or_default();
            let via = object.clone();
            ext(
                cx,
                target,
                if m == "request" {
                    String::new()
                } else {
                    m.to_uppercase()
                },
                &via,
            );
        }
        (_, "delay" | "apply_async") => ext(cx, object.clone(), String::new(), "queue"),
        (_, "send_mail") => ext(cx, "mail".into(), String::new(), "mail"),
        // Django: Order.objects.filter(...)
        (o, m) if o.ends_with(".objects") => {
            let entity = o
                .trim_end_matches(".objects")
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .to_owned();
            let mut op = access_kind(chain_end(cx, node));
            if op == "unknown" {
                op = access_kind(m);
            }
            cx.push(
                node,
                scope,
                FactData::DataAccess {
                    entity,
                    operation: op.into(),
                    via: "django".into(),
                },
            );
        }
        // SQLAlchemy: db.query(Order)... / session.query(Order)
        (_, "query") if first.is_some_and(|a| a.kind() == "identifier") => {
            let entity = cx.text(first.unwrap()).to_owned();
            let op = match access_kind(chain_end(cx, node)) {
                "unknown" => "read",
                op => op,
            };
            cx.push(
                node,
                scope,
                FactData::DataAccess {
                    entity,
                    operation: op.into(),
                    via: "sqlalchemy".into(),
                },
            );
        }
        // Flask-SQLAlchemy: Order.query.filter_by(...)
        (o, _)
            if o.ends_with(".query")
                && root(cx, obj).starts_with(|c: char| c.is_ascii_uppercase()) =>
        {
            let entity = o
                .trim_end_matches(".query")
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .to_owned();
            let op = match access_kind(chain_end(cx, node)) {
                "unknown" => "read",
                op => op,
            };
            // Solo una vez por cadena: la llamada más interna.
            if obj.kind() == "attribute" {
                cx.push(
                    node,
                    scope,
                    FactData::DataAccess {
                        entity,
                        operation: op.into(),
                        via: "sqlalchemy".into(),
                    },
                );
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Fact, FactData, extract};
    use crate::analysis::parse::Lang;

    fn facts(src: &str) -> Vec<Fact> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_python::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        extract(Lang::Python, tree.root_node(), src.as_bytes())
    }

    fn of<'a>(facts: &'a [Fact], kind: &str) -> Vec<&'a Fact> {
        facts.iter().filter(|f| f.data.kind() == kind).collect()
    }

    const SRC: &str = r#"
from django.db import models

class Order(models.Model):
    total = models.DecimalField(max_digits=10, decimal_places=2)
    note = models.CharField(max_length=200, null=True)
    class Meta:
        db_table = "orders"

class OrderIn(BaseModel):
    email: EmailStr
    qty: int = Field(gt=0)

class Tier(Enum):
    GOLD = "gold"
    VIP = "vip"

MIN_ORDER = 20

@router.post("/orders/{order_id}/confirm")
def confirm(order_id: int, db: Session = None) -> Order:
    if order.total < MIN_ORDER:
        raise HTTPException(status_code=400, detail="min")
    if not user:
        return JSONResponse(status_code=403, content={})
    o = Order.objects.filter(id=order_id).first()
    db.query(Order).filter(Order.id == order_id).update({"status": "confirmed"})
    rows = db.execute("SELECT * FROM order_lines WHERE order_id = :id")
    requests.post("https://pay.example.com/charge", json={})
    send_invoice.delay(order_id)
    return o

def rate(tier):
    if tier == "gold":
        return 0.1
    elif tier == "vip":
        return 0.15
    else:
        return 0

def _private():
    pass
"#;

    #[test]
    fn types_validation_and_constants() {
        let f = facts(SRC);
        let types = of(&f, "type");
        let FactData::Type {
            name,
            source,
            table,
            fields,
            ..
        } = &types[0].data
        else {
            unreachable!()
        };
        assert_eq!(
            (name.as_str(), source.as_str(), table.as_str()),
            ("Order", "orm_model", "orders")
        );
        assert_eq!(fields[0].type_hint, "DecimalField");
        assert!(fields[1].optional);
        let FactData::Type { name, fields, .. } = &types[1].data else {
            unreachable!()
        };
        assert_eq!(name, "OrderIn");
        assert_eq!(fields[0].type_hint, "EmailStr");

        let v: Vec<String> = of(&f, "validation")
            .iter()
            .map(|v| match &v.data {
                FactData::Validation {
                    target,
                    rules,
                    library,
                } => format!("{target}:{library}:{}", rules.join(",")),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            v,
            [
                "total:django:max_digits=10,decimal_places=2",
                "note:django:max_length=200,null=True",
                "qty:pydantic:gt=0"
            ]
        );
        let c: Vec<String> = of(&f, "constant")
            .iter()
            .map(|c| match &c.data {
                FactData::Constant {
                    name,
                    source,
                    values,
                } => format!("{name}:{source}:{}", values.len()),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(c, ["Tier:enum:2", "MIN_ORDER:const:1", "tier:switch:3"]);
    }

    #[test]
    fn operations_branches_data_and_calls() {
        let f = facts(SRC);
        let ops: Vec<(String, bool)> = of(&f, "operation")
            .iter()
            .map(|o| match &o.data {
                FactData::Operation { name, exported, .. } => (name.clone(), *exported),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            ops,
            [
                ("confirm".into(), true),
                ("rate".into(), true),
                ("_private".into(), false)
            ]
        );
        let FactData::Operation {
            params, returns, ..
        } = &of(&f, "operation")[0].data
        else {
            unreachable!()
        };
        assert_eq!(params.len(), 2);
        assert!(params[1].optional);
        assert_eq!(returns, "Order");

        let b: Vec<String> = of(&f, "branch")
            .iter()
            .map(|b| match &b.data {
                FactData::Branch {
                    condition,
                    outcome,
                    detail,
                } => format!("{condition}|{outcome}|{detail}"),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            b,
            [
                "order.total < MIN_ORDER|throw|HTTPException(status_code=400, detail=\"min\")",
                "not user|http_error|403"
            ]
        );
        assert_eq!(of(&f, "branch")[0].scope, "confirm");

        let d: Vec<String> = of(&f, "data_access")
            .iter()
            .map(|d| match &d.data {
                FactData::DataAccess {
                    entity,
                    operation,
                    via,
                } => format!("{entity}:{operation}:{via}"),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            d,
            [
                "Order:read:django",
                "Order:write:sqlalchemy",
                "order_lines:read:sql"
            ]
        );
        let e: Vec<String> = of(&f, "external_call")
            .iter()
            .map(|e| match &e.data {
                FactData::ExternalCall {
                    target,
                    method,
                    via,
                } => format!("{via}:{method}:{target}"),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            e,
            [
                "requests:POST:https://pay.example.com/charge",
                "queue::send_invoice"
            ]
        );
    }
}
