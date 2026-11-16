//! Hechos de PHP.
//!
//! Pensado sobre todo para Laravel, que es lo que más llega, pero lo básico
//! sirve para cualquier PHP: clases y sus propiedades, enums y constantes de
//! clase, funciones y métodos, cláusulas de guarda y SQL en textos. De
//! Laravel: modelos de Eloquent (`$table`, `$fillable`, `$casts`), consultas
//! de Eloquent y de `DB::table`, validación (`validate`, `Validator::make`,
//! `rules()` de un FormRequest), `abort`/`abort_if`, `Http::`, `Mail::` y
//! trabajos en cola. También Guzzle y cURL.

use tree_sitter::Node;

use super::{
    Cx, FactData, Field, NamedValue, access_kind, http_error_status, is_orm_method, is_pascal,
    join_scope, snippet, sql_access, unparen,
};

/// Fachadas de Laravel y clases con métodos estáticos que no son modelos.
const NOT_MODELS: &[&str] = &[
    "DB",
    "Http",
    "Mail",
    "Cache",
    "Log",
    "Validator",
    "Route",
    "Auth",
    "Session",
    "Storage",
    "Config",
    "Event",
    "Queue",
    "Bus",
    "Hash",
    "Str",
    "Arr",
    "Carbon",
    "Gate",
    "Schema",
    "Redis",
    "Request",
    "Response",
    "View",
    "URL",
    "Redirect",
    "Artisan",
    "Notification",
    "Lang",
    "App",
    "Crypt",
    "Cookie",
    "File",
    "Password",
    "Rule",
    "Date",
    "Collection",
    "Model",
    "Factory",
    "parent",
    "self",
    "static",
];

/// Propiedades de un modelo de Eloquent que son configuración, no datos.
const MODEL_CONFIG: &[&str] = &[
    "table",
    "fillable",
    "guarded",
    "casts",
    "hidden",
    "visible",
    "appends",
    "with",
    "withCount",
    "primaryKey",
    "keyType",
    "incrementing",
    "timestamps",
    "connection",
    "dates",
    "dateFormat",
    "perPage",
    "touches",
    "attributes",
];

const MODEL_BASES: &[&str] = &["Model", "Authenticatable", "Pivot", "Eloquent", "BaseModel"];

pub(super) fn walk(cx: &mut Cx, node: Node, scope: &str, depth: usize) {
    if Cx::deep(depth) {
        return;
    }
    let mut inner: Option<String> = None;
    match node.kind() {
        "class_declaration" | "trait_declaration" | "interface_declaration" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_owned())
            {
                if node.kind() == "class_declaration" {
                    class(cx, node, scope, &name);
                }
                inner = Some(join_scope(scope, &name));
            }
        }
        "enum_declaration" => enum_decl(cx, node, scope),
        "function_definition" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_owned())
            {
                operation(cx, node, scope, &name, true);
                inner = Some(join_scope(scope, &name));
            }
        }
        "method_declaration" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_owned())
            {
                let method_scope = join_scope(scope, &name);
                let public = !named(node)
                    .any(|c| c.kind() == "visibility_modifier" && cx.text(c) != "public");
                if !name.starts_with("__") {
                    operation(cx, node, scope, &name, public);
                }
                if name == "rules" {
                    form_request_rules(cx, node, &method_scope);
                }
                inner = Some(method_scope);
            }
        }
        "if_statement" => branch(cx, node, scope),
        "switch_statement" => switch(cx, node, scope),
        "function_call_expression" => function_call(cx, node, scope),
        "scoped_call_expression" => static_call(cx, node, scope),
        "member_call_expression" => member_call(cx, node, scope),
        "string" | "encapsed_string" | "heredoc" | "nowdoc" => {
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

/// Contenido de un texto: sus partes literales, sin comillas.
fn string_text(cx: &Cx, n: Node) -> String {
    let parts: Vec<&str> = named(n)
        .filter(|c| {
            matches!(
                c.kind(),
                "string_content" | "string_value" | "heredoc_body" | "nowdoc_body"
            )
        })
        .map(|c| cx.text(c))
        .collect();
    if parts.is_empty() {
        let t = cx.text(n);
        t.get(1..t.len().saturating_sub(1)).unwrap_or("").to_owned()
    } else {
        parts.concat()
    }
}

/// Valor de un literal; `None` si no lo es (o si interpola variables).
fn literal(cx: &Cx, n: Node) -> Option<String> {
    match n.kind() {
        "string" => Some(string_text(cx, n)),
        "encapsed_string"
            if named(n).all(|c| c.kind() == "string_content" || c.kind() == "escape_sequence") =>
        {
            Some(string_text(cx, n))
        }
        "integer" | "float" | "boolean" | "null" => Some(cx.text(n).to_owned()),
        "unary_op_expression" if named(n).all(|c| matches!(c.kind(), "integer" | "float")) => {
            Some(cx.text(n).to_owned())
        }
        _ => None,
    }
}

fn literal_or_snippet(cx: &Cx, n: Node) -> String {
    literal(cx, n).unwrap_or_else(|| cx.snippet(n))
}

/// Argumentos de una llamada (el valor de cada `argument`).
fn args(node: Node) -> Vec<Node> {
    node.child_by_field_name("arguments")
        .map(|a| {
            named(a)
                .filter(|x| x.kind() == "argument")
                .filter_map(|x| named(x).last())
                .collect()
        })
        .unwrap_or_default()
}

/// Tipo escrito antes del nombre (`?int`, `Request`).
fn type_text(cx: &Cx, n: Node) -> String {
    n.child_by_field_name("type")
        .map(|t| cx.text(t).to_owned())
        .unwrap_or_default()
}

fn var_name(cx: &Cx, n: Node) -> String {
    cx.text(n).trim_start_matches('$').to_owned()
}

fn params(cx: &Cx, func: Node) -> Vec<Field> {
    let Some(ps) = func.child_by_field_name("parameters") else {
        return Vec::new();
    };
    named(ps)
        .filter(|p| p.kind().ends_with("parameter"))
        .map(|p| {
            let type_hint = type_text(cx, p);
            Field {
                name: p
                    .child_by_field_name("name")
                    .map(|n| var_name(cx, n))
                    .unwrap_or_default(),
                optional: p.child_by_field_name("default_value").is_some()
                    || type_hint.starts_with('?'),
                type_hint,
            }
        })
        .collect()
}

fn operation(cx: &mut Cx, node: Node, scope: &str, name: &str, exported: bool) {
    let data = FactData::Operation {
        name: name.to_owned(),
        params: params(cx, node),
        returns: node
            .child_by_field_name("return_type")
            .map(|t| cx.text(t).to_owned())
            .unwrap_or_default(),
        exported,
        http: None,
        io: None,
    };
    cx.push(node, scope, data);
}

fn class(cx: &mut Cx, node: Node, scope: &str, name: &str) {
    let extends = named(node)
        .find(|c| c.kind() == "base_clause")
        .and_then(|b| named(b).next())
        .map(|n| cx.text(n).rsplit('\\').next().unwrap_or("").to_owned())
        .unwrap_or_default();
    let orm = MODEL_BASES.contains(&extends.as_str());
    let class_scope = join_scope(scope, name);
    let Some(body) = node.child_by_field_name("body") else {
        return;
    };

    let mut table = String::new();
    let mut fields: Vec<Field> = Vec::new();
    let mut constants = Vec::new();
    let add = |fields: &mut Vec<Field>, f: Field| {
        if let Some(existing) = fields.iter_mut().find(|x| x.name == f.name) {
            if existing.type_hint.is_empty() {
                existing.type_hint = f.type_hint;
            }
        } else {
            fields.push(f);
        }
    };
    for member in named(body) {
        match member.kind() {
            "property_declaration" => {
                let type_hint = type_text(cx, member);
                for el in named(member).filter(|e| e.kind() == "property_element") {
                    let Some(prop) = el.child_by_field_name("name").map(|n| var_name(cx, n)) else {
                        continue;
                    };
                    let value = el.child_by_field_name("default_value");
                    if orm && MODEL_CONFIG.contains(&prop.as_str()) {
                        match (prop.as_str(), value) {
                            ("table", Some(v)) => table = literal(cx, v).unwrap_or_default(),
                            ("fillable", Some(v)) => {
                                for (k, _) in array_items(cx, v) {
                                    add(
                                        &mut fields,
                                        Field {
                                            name: k,
                                            ..Default::default()
                                        },
                                    );
                                }
                            }
                            ("casts", Some(v)) => {
                                for (k, t) in array_items(cx, v) {
                                    add(
                                        &mut fields,
                                        Field {
                                            name: k,
                                            type_hint: t,
                                            optional: false,
                                        },
                                    );
                                }
                            }
                            _ => {}
                        }
                    } else if !orm {
                        add(
                            &mut fields,
                            Field {
                                name: prop,
                                type_hint: type_hint.clone(),
                                optional: type_hint.starts_with('?'),
                            },
                        );
                    }
                }
            }
            "const_declaration" => {
                for el in named(member).filter(|e| e.kind() == "const_element") {
                    let mut parts = named(el);
                    let (Some(n), Some(v)) = (parts.next(), parts.next()) else {
                        continue;
                    };
                    constants.push(NamedValue {
                        name: cx.text(n).to_owned(),
                        value: literal_or_snippet(cx, v),
                    });
                }
            }
            _ => {}
        }
    }
    if !fields.is_empty() || orm {
        cx.push(
            node,
            scope,
            FactData::Type {
                name: name.to_owned(),
                source: if orm { "orm_model" } else { "class" }.into(),
                extends,
                table,
                fields,
            },
        );
    }
    if !constants.is_empty() {
        cx.push(
            node,
            &class_scope,
            FactData::Constant {
                name: name.to_owned(),
                source: "class_constants".into(),
                values: constants,
            },
        );
    }
}

/// Elementos de un array: (`clave` o valor si no hay clave, valor).
fn array_items(cx: &Cx, arr: Node) -> Vec<(String, String)> {
    if arr.kind() != "array_creation_expression" {
        return Vec::new();
    }
    named(arr)
        .filter(|e| e.kind() == "array_element_initializer")
        .filter_map(|e| {
            let parts: Vec<Node> = named(e).collect();
            match parts.as_slice() {
                [v] => Some((literal_or_snippet(cx, *v), String::new())),
                [k, v] => Some((literal_or_snippet(cx, *k), literal_or_snippet(cx, *v))),
                _ => None,
            }
        })
        .collect()
}

fn enum_decl(cx: &mut Cx, node: Node, scope: &str) {
    let Some(name) = node
        .child_by_field_name("name")
        .map(|n| cx.text(n).to_owned())
    else {
        return;
    };
    let Some(body) = node.child_by_field_name("body") else {
        return;
    };
    let values = named(body)
        .filter(|c| c.kind() == "enum_case")
        .filter_map(|c| {
            Some(NamedValue {
                name: cx.text(c.child_by_field_name("name")?).to_owned(),
                value: c
                    .child_by_field_name("value")
                    .map(|v| literal_or_snippet(cx, v))
                    .unwrap_or_default(),
            })
        })
        .collect();
    cx.push(
        node,
        scope,
        FactData::Constant {
            name,
            source: "enum".into(),
            values,
        },
    );
}

/// Validaciones de un array de reglas de Laravel:
/// `['email' => 'required|email', 'qty' => ['required', 'integer']]`.
fn validation_array(cx: &mut Cx, arr: Node, scope: &str) {
    if arr.kind() != "array_creation_expression" {
        return;
    }
    for e in named(arr).filter(|e| e.kind() == "array_element_initializer") {
        let parts: Vec<Node> = named(e).collect();
        let [k, v] = parts.as_slice() else { continue };
        let target = literal_or_snippet(cx, *k);
        let rules: Vec<String> = match v.kind() {
            "array_creation_expression" => named(*v)
                .filter(|x| x.kind() == "array_element_initializer")
                .filter_map(|x| named(x).last())
                .map(|x| literal_or_snippet(cx, x))
                .collect(),
            _ => match literal(cx, *v) {
                Some(s) => s
                    .split('|')
                    .map(|r| r.trim().to_owned())
                    .filter(|r| !r.is_empty())
                    .collect(),
                None => vec![cx.snippet(*v)],
            },
        };
        cx.push(
            e,
            scope,
            FactData::Validation {
                target,
                rules,
                library: "laravel".into(),
            },
        );
    }
}

/// `public function rules()` de un FormRequest: el array que devuelve.
fn form_request_rules(cx: &mut Cx, method: Node, scope: &str) {
    let Some(body) = method.child_by_field_name("body") else {
        return;
    };
    for s in named(body).filter(|s| s.kind() == "return_statement") {
        if let Some(arr) = named(s).next() {
            validation_array(cx, arr, scope);
        }
    }
}

fn outcome(cx: &Cx, s: Node) -> Option<(&'static str, String)> {
    match s.kind() {
        "throw_statement" | "throw_expression" => Some((
            "throw",
            named(s).next().map(|e| cx.snippet(e)).unwrap_or_default(),
        )),
        "expression_statement" => {
            let e = named(s).next()?;
            match e.kind() {
                "throw_expression" => outcome(cx, e),
                "function_call_expression" => {
                    let f = e.child_by_field_name("function").map(|f| cx.text(f))?;
                    (f == "abort").then(|| {
                        let a: Vec<String> =
                            args(e).iter().map(|a| literal_or_snippet(cx, *a)).collect();
                        ("abort", a.join(", "))
                    })
                }
                _ => None,
            }
        }
        "return_statement" => {
            let t = cx.text(s);
            if (t.contains("response") || t.contains("Response") || t.contains("abort"))
                && let Some(code) = http_error_status(t)
            {
                return Some(("http_error", code.to_owned()));
            }
            Some((
                "return",
                named(s).next().map(|e| cx.snippet(e)).unwrap_or_default(),
            ))
        }
        _ => None,
    }
}

fn branch(cx: &mut Cx, node: Node, scope: &str) {
    let (Some(cond), Some(body)) = (
        node.child_by_field_name("condition"),
        node.child_by_field_name("body"),
    ) else {
        return;
    };
    let stmts: Vec<Node> = if body.kind() == "compound_statement" {
        named(body).collect()
    } else {
        vec![body]
    };
    let found: Vec<(&str, String)> = stmts.iter().filter_map(|s| outcome(cx, *s)).collect();
    let pick = ["throw", "abort", "http_error", "return"]
        .iter()
        .find_map(|k| found.iter().find(|(o, _)| o == k));
    if let Some((o, detail)) = pick {
        let condition = unparen(cx.text(cond));
        let data = FactData::Branch {
            condition: snippet(condition),
            outcome: (*o).to_owned(),
            detail: detail.clone(),
        };
        cx.push(node, scope, data);
    }
}

fn switch(cx: &mut Cx, node: Node, scope: &str) {
    let (Some(cond), Some(body)) = (
        node.child_by_field_name("condition"),
        node.child_by_field_name("body"),
    ) else {
        return;
    };
    let mut values = Vec::new();
    for case in named(body) {
        let label = match case.kind() {
            "case_statement" => case
                .child_by_field_name("value")
                .map(|v| literal_or_snippet(cx, v)),
            "default_statement" => Some("default".to_owned()),
            _ => None,
        };
        let Some(label) = label else { continue };
        let result = named(case).find_map(|s| match s.kind() {
            "return_statement" => named(s).next().and_then(|e| literal(cx, e)),
            "expression_statement" => named(s)
                .next()
                .filter(|e| e.kind() == "assignment_expression")
                .and_then(|e| e.child_by_field_name("right"))
                .and_then(|r| literal(cx, r)),
            _ => None,
        });
        if let Some(v) = result {
            values.push(NamedValue {
                name: label,
                value: v,
            });
        }
    }
    if values.len() >= 2 {
        let name = snippet(unparen(cx.text(cond)));
        cx.push(
            node,
            scope,
            FactData::Constant {
                name,
                source: "switch".into(),
                values,
            },
        );
    }
}

fn external(cx: &mut Cx, node: Node, scope: &str, target: String, method: &str, via: &str) {
    cx.push(
        node,
        scope,
        FactData::ExternalCall {
            target,
            method: method.to_owned(),
            via: via.to_owned(),
        },
    );
}

fn function_call(cx: &mut Cx, node: Node, scope: &str) {
    let Some(f) = node
        .child_by_field_name("function")
        .map(|f| cx.text(f).to_owned())
    else {
        return;
    };
    let a = args(node);
    match f.as_str() {
        // abort_if($cond, 403) es una cláusula de guarda en una línea.
        "abort_if" | "abort_unless" if !a.is_empty() => {
            let c = cx.snippet(a[0]);
            let condition = if f == "abort_unless" {
                format!("!({c})")
            } else {
                c
            };
            let detail: Vec<String> = a[1..].iter().map(|x| literal_or_snippet(cx, *x)).collect();
            cx.push(
                node,
                scope,
                FactData::Branch {
                    condition: snippet(&condition),
                    outcome: "abort".into(),
                    detail: detail.join(", "),
                },
            );
        }
        "curl_init" => {
            let target = a
                .first()
                .map(|x| literal_or_snippet(cx, *x))
                .unwrap_or_default();
            external(cx, node, scope, target, "", "curl");
        }
        "file_get_contents" => {
            if let Some(url) = a
                .first()
                .and_then(|x| literal(cx, *x))
                .filter(|u| u.starts_with("http"))
            {
                external(cx, node, scope, url, "GET", "http");
            }
        }
        "dispatch" | "event" => {
            let target = a.first().map(|x| cx.snippet(*x)).unwrap_or_default();
            external(cx, node, scope, target, "", "queue");
        }
        "mail" => external(cx, node, scope, "mail".into(), "", "mail"),
        _ => {}
    }
}

/// Último método de una cadena (`Order::where(...)->first()` → `first`).
fn chain_end<'a>(cx: &'a Cx, mut node: Node) -> &'a str {
    let mut last = node.child_by_field_name("name").map_or("", |n| cx.text(n));
    while let Some(p) = node.parent() {
        if p.kind() == "member_call_expression"
            && p.child_by_field_name("object")
                .is_some_and(|o| o.id() == node.id())
        {
            last = p.child_by_field_name("name").map_or(last, |n| cx.text(n));
            node = p;
        } else {
            break;
        }
    }
    last
}

fn static_call(cx: &mut Cx, node: Node, scope: &str) {
    let (Some(class), Some(method)) = (
        node.child_by_field_name("scope")
            .map(|n| cx.text(n).rsplit('\\').next().unwrap_or("").to_owned()),
        node.child_by_field_name("name")
            .map(|n| cx.text(n).to_owned()),
    ) else {
        return;
    };
    let a = args(node);
    match (class.as_str(), method.as_str()) {
        ("Validator", "make") => {
            if let Some(rules) = a.get(1) {
                validation_array(cx, *rules, scope);
            }
        }
        ("DB", "table") => {
            let entity = a
                .first()
                .map(|x| literal_or_snippet(cx, *x))
                .unwrap_or_default();
            let op = access_kind(chain_end(cx, node));
            cx.push(
                node,
                scope,
                FactData::DataAccess {
                    entity,
                    operation: op.into(),
                    via: "query_builder".into(),
                },
            );
        }
        ("Http", m) if matches!(m, "get" | "post" | "put" | "patch" | "delete" | "head") => {
            let target = a
                .first()
                .map(|x| literal_or_snippet(cx, *x))
                .unwrap_or_default();
            external(cx, node, scope, target, &m.to_uppercase(), "http");
        }
        ("Mail", "to" | "send" | "queue" | "raw") => {
            external(cx, node, scope, "mail".into(), "", "mail");
        }
        (_, "dispatch" | "dispatchSync" | "dispatchNow") if is_pascal(&class) && class != "Bus" => {
            external(cx, node, scope, class.clone(), "", "queue");
        }
        (c, m) if is_pascal(c) && !NOT_MODELS.contains(&c) && is_orm_method(m) => {
            let mut op = access_kind(chain_end(cx, node));
            if op == "unknown" {
                op = access_kind(m);
            }
            cx.push(
                node,
                scope,
                FactData::DataAccess {
                    entity: class.clone(),
                    operation: op.into(),
                    via: "eloquent".into(),
                },
            );
        }
        _ => {}
    }
}

fn member_call(cx: &mut Cx, node: Node, scope: &str) {
    let (Some(obj), Some(method)) = (
        node.child_by_field_name("object"),
        node.child_by_field_name("name")
            .map(|n| cx.text(n).to_owned()),
    ) else {
        return;
    };
    let object = cx.text(obj).to_owned();
    let a = args(node);
    match method.as_str() {
        // $request->validate([...]) o $this->validate($request, [...]).
        "validate" => {
            if let Some(arr) = a
                .iter()
                .rev()
                .find(|x| x.kind() == "array_creation_expression")
            {
                validation_array(cx, *arr, scope);
            }
        }
        m if {
            let o = object.to_ascii_lowercase();
            o.contains("client") || o.contains("guzzle") || o.contains("http")
        } && matches!(m, "request" | "get" | "post" | "put" | "patch" | "delete") =>
        {
            let (method, target) = if m == "request" {
                (
                    a.first()
                        .and_then(|x| literal(cx, *x))
                        .unwrap_or_default()
                        .to_uppercase(),
                    a.get(1)
                        .map(|x| literal_or_snippet(cx, *x))
                        .unwrap_or_default(),
                )
            } else {
                (
                    m.to_uppercase(),
                    a.first()
                        .map(|x| literal_or_snippet(cx, *x))
                        .unwrap_or_default(),
                )
            };
            external(cx, node, scope, target, &method, "guzzle");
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
        p.set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        extract(Lang::Php, tree.root_node(), src.as_bytes())
    }

    fn of<'a>(facts: &'a [Fact], kind: &str) -> Vec<&'a Fact> {
        facts.iter().filter(|f| f.data.kind() == kind).collect()
    }

    const SRC: &str = r#"<?php
namespace App\Models;

class Order extends Model {
    protected $table = 'orders';
    protected $fillable = ['total', 'status', 'customer_id'];
    protected $casts = ['total' => 'decimal:2', 'confirmed_at' => 'datetime'];
    const STATUS_DRAFT = 'draft';
    const STATUS_CONFIRMED = 'confirmed';
}

enum Tier: string { case Gold = 'gold'; case Vip = 'vip'; }

class ConfirmOrderRequest extends FormRequest {
    public function rules(): array {
        return ['order_id' => 'required|exists:orders,id', 'note' => ['nullable', 'string']];
    }
}

class OrderController extends Controller {
    private PaymentClient $client;

    public function confirm(Request $request, int $id, ?string $note = null): JsonResponse {
        $request->validate(['email' => 'required|email']);
        $order = Order::where('id', $id)->firstOrFail();
        if ($order->total < config('shop.min_order')) {
            throw new OrderBelowMinimum($order->total);
        }
        if (!$request->user()) abort(403);
        abort_unless($order->isDraft(), 409, 'Ya confirmado');
        DB::table('order_lines')->where('order_id', $id)->delete();
        $order->update(['status' => 'confirmed']);
        Http::post('https://pay.example.com/charge', ['amount' => $order->total]);
        $this->client->request('POST', 'https://erp.example.com/orders');
        SendInvoice::dispatch($order);
        $rows = DB::select("SELECT * FROM customers WHERE id = ?", [$id]);
        switch ($order->tier) { case 'gold': return 0.1; case 'vip': return 0.15; default: return 0; }
    }

    protected function helper() {}
}
"#;

    #[test]
    fn eloquent_model_and_constants() {
        let f = facts(SRC);
        let types = of(&f, "type");
        let FactData::Type {
            name,
            source,
            table,
            fields,
            extends,
        } = &types[0].data
        else {
            unreachable!()
        };
        assert_eq!(
            (
                name.as_str(),
                source.as_str(),
                table.as_str(),
                extends.as_str()
            ),
            ("Order", "orm_model", "orders", "Model")
        );
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["total", "status", "customer_id", "confirmed_at"]);
        assert_eq!(fields[0].type_hint, "decimal:2");
        // OrderController tiene una propiedad con tipo.
        assert!(types.iter().any(|t| matches!(&t.data, FactData::Type { name, fields, .. } if name == "OrderController" && fields[0].type_hint == "PaymentClient")));

        let consts = of(&f, "constant");
        let summary: Vec<String> = consts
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
        assert_eq!(
            summary,
            [
                "Order:class_constants:2",
                "Tier:enum:2",
                "$order->tier:switch:3"
            ]
        );
    }

    #[test]
    fn operations_and_validation() {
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
                ("rules".into(), true),
                ("confirm".into(), true),
                ("helper".into(), false)
            ]
        );
        let confirm = of(&f, "operation")[1];
        let FactData::Operation {
            params, returns, ..
        } = &confirm.data
        else {
            unreachable!()
        };
        assert_eq!(returns, "JsonResponse");
        assert_eq!(params[2].name, "note");
        assert!(params[2].optional);
        assert_eq!(params[0].type_hint, "Request");

        let v: Vec<String> = of(&f, "validation")
            .iter()
            .map(|v| match &v.data {
                FactData::Validation { target, rules, .. } => {
                    format!("{target}={}", rules.join(","))
                }
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            v,
            [
                "order_id=required,exists:orders,id",
                "note=nullable,string",
                "email=required,email"
            ]
        );
    }

    #[test]
    fn branches() {
        let f = facts(SRC);
        let b: Vec<String> = of(&f, "branch")
            .iter()
            .map(|b| match &b.data {
                FactData::Branch {
                    condition,
                    outcome,
                    detail,
                } => format!("{condition} | {outcome} | {detail}"),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            b,
            [
                "$order->total < config('shop.min_order') | throw | new OrderBelowMinimum($order->total)",
                "!$request->user() | abort | 403",
                "!($order->isDraft()) | abort | 409, Ya confirmado",
            ]
        );
        assert_eq!(of(&f, "branch")[0].scope, "OrderController.confirm");
    }

    #[test]
    fn data_and_external_calls() {
        let f = facts(SRC);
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
                "Order:read:eloquent",
                "order_lines:delete:query_builder",
                "customers:read:sql"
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
                "http:POST:https://pay.example.com/charge",
                "guzzle:POST:https://erp.example.com/orders",
                "queue::SendInvoice",
            ]
        );
    }
}
