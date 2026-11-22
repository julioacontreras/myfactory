//! Hechos de JavaScript y TypeScript.
//!
//! Tipos: clases con campos, interfaces, tipos objeto y enums. Operaciones:
//! funciones, métodos y funciones flecha con nombre. Validación: Zod, Joi,
//! Yup y decoradores de class-validator. Datos: Prisma, ORMs con modelos en
//! PascalCase (Sequelize, Mongoose, TypeORM) y repositorios. Fuera: fetch,
//! axios y correo. Configuración: variables de entorno y ficheros de
//! configuración ([`config`]).

use tree_sitter::Node;

mod config;

use super::{
    Cx, FactData, Field, Http, Io, NamedValue, Reply, access_kind, http_error_status,
    is_orm_method, is_pascal, is_screaming, join_scope, snippet, sql_access, unparen,
};

/// Objetos globales con métodos que se llaman como los de un ORM.
const NOT_MODELS: &[&str] = &[
    "Object", "Array", "Promise", "JSON", "Math", "Date", "Number", "String", "Reflect", "Buffer",
    "Intl", "Map", "Set", "URL", "Response", "Request", "Joi", "Boolean", "Symbol", "Error",
    "Headers", "FormData", "Blob", "File", "Atomics", "Proxy", "WeakMap", "WeakSet",
];

const HTTP_METHODS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "head", "options", "request",
];

pub(super) fn walk(cx: &mut Cx, node: Node, scope: &str, depth: usize) {
    if Cx::deep(depth) {
        return;
    }
    let mut inner: Option<String> = None;
    match node.kind() {
        "class_declaration" | "abstract_class_declaration" | "class" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_owned())
            {
                class(cx, node, scope, &name);
                inner = Some(join_scope(scope, &name));
            }
        }
        "interface_declaration" => object_type(cx, node, scope, "interface"),
        "type_alias_declaration" => {
            if node
                .child_by_field_name("value")
                .is_some_and(|v| v.kind() == "object_type")
            {
                object_type(cx, node, scope, "type_alias");
            }
        }
        "enum_declaration" => enum_decl(cx, node, scope),
        "function_declaration" | "generator_function_declaration" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_owned())
            {
                let exported = node
                    .parent()
                    .is_some_and(|p| p.kind() == "export_statement");
                operation(cx, node, node, scope, &name, exported);
                inner = Some(join_scope(scope, &name));
            }
        }
        "method_definition" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_owned())
            {
                let private = name.starts_with('#')
                    || children(node)
                        .any(|c| c.kind() == "accessibility_modifier" && cx.text(c) != "public");
                if name != "constructor" {
                    operation(cx, node, node, scope, &name, !private);
                }
                inner = Some(join_scope(scope, &name));
            }
        }
        "variable_declarator" => {
            config::destructuring(cx, node, scope);
            inner = variable(cx, node, scope);
        }
        "member_expression" => config::member(cx, node, scope),
        "subscript_expression" => config::subscript(cx, node, scope),
        "if_statement" => branch(cx, node, scope),
        "switch_statement" => switch(cx, node, scope),
        "call_expression" => {
            config::call_site(cx, node);
            config::file_read(cx, node, scope);
            call(cx, node, scope);
        }
        "string" | "template_string" => {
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

fn children(n: Node) -> impl Iterator<Item = Node> {
    let mut c = n.walk();
    n.children(&mut c).collect::<Vec<_>>().into_iter()
}

fn named(n: Node) -> impl Iterator<Item = Node> {
    let mut c = n.walk();
    n.named_children(&mut c).collect::<Vec<_>>().into_iter()
}

/// Tipo de una anotación (`: string` → `string`).
fn type_of(cx: &Cx, n: Node, field: &str) -> String {
    n.child_by_field_name(field)
        .map(|t| cx.text(t).trim_start_matches(':').trim().to_owned())
        .unwrap_or_default()
}

/// Contenido de un texto sin comillas.
fn string_text(cx: &Cx, n: Node) -> String {
    let t = cx.text(n);
    t.get(1..t.len().saturating_sub(1)).unwrap_or("").to_owned()
}

/// Valor de un literal (texto, número, booleano); `None` si no lo es.
fn literal(cx: &Cx, n: Node) -> Option<String> {
    match n.kind() {
        "string" => Some(string_text(cx, n)),
        "template_string" if !named(n).any(|c| c.kind() == "template_substitution") => {
            Some(string_text(cx, n))
        }
        "number" | "true" | "false" | "null" => Some(cx.text(n).to_owned()),
        "unary_expression" if named(n).all(|c| c.kind() == "number") => Some(cx.text(n).to_owned()),
        _ => None,
    }
}

/// Literal o, si no lo es, el fragmento de código.
fn literal_or_snippet(cx: &Cx, n: Node) -> String {
    literal(cx, n).unwrap_or_else(|| cx.snippet(n))
}

/// Identificador del que sale una expresión (`axios.get` → `axios`;
/// `yup.object().shape` → `yup`).
fn root_identifier<'a>(cx: &'a Cx, n: Node) -> &'a str {
    match n.kind() {
        "identifier" => cx.text(n),
        "member_expression" => n
            .child_by_field_name("object")
            .map_or("", |o| root_identifier(cx, o)),
        "call_expression" => n
            .child_by_field_name("function")
            .map_or("", |f| root_identifier(cx, f)),
        _ => "",
    }
}

/// Último nombre de una expresión (`this.orders.repo` → `repo`).
fn last_name<'a>(cx: &'a Cx, n: Node) -> &'a str {
    match n.kind() {
        "member_expression" => n.child_by_field_name("property").map_or("", |p| cx.text(p)),
        "identifier" | "this" => cx.text(n),
        _ => "",
    }
}

fn params(cx: &Cx, func: Node) -> Vec<Field> {
    let Some(ps) = func.child_by_field_name("parameters") else {
        // Flecha con un solo parámetro sin paréntesis: `x => ...`.
        return func
            .child_by_field_name("parameter")
            .map(|p| {
                vec![Field {
                    name: cx.text(p).to_owned(),
                    ..Default::default()
                }]
            })
            .unwrap_or_default();
    };
    named(ps)
        .filter(|p| p.kind() != "comment")
        .map(|p| match p.kind() {
            "required_parameter" | "optional_parameter" => Field {
                name: p
                    .child_by_field_name("pattern")
                    .map(|n| snippet(cx.text(n)))
                    .unwrap_or_default(),
                type_hint: type_of(cx, p, "type"),
                optional: p.kind() == "optional_parameter"
                    || p.child_by_field_name("value").is_some(),
            },
            "assignment_pattern" => Field {
                name: p
                    .child_by_field_name("left")
                    .map(|n| snippet(cx.text(n)))
                    .unwrap_or_default(),
                optional: true,
                ..Default::default()
            },
            _ => Field {
                name: cx.snippet(p),
                ..Default::default()
            },
        })
        .collect()
}

/// `at` es el nodo cuya línea se apunta; `func` el que tiene los parámetros.
fn operation(cx: &mut Cx, at: Node, func: Node, scope: &str, name: &str, exported: bool) {
    let data = FactData::Operation {
        name: name.to_owned(),
        params: params(cx, func),
        returns: type_of(cx, func, "return_type"),
        exported,
        http: None,
        io: Some(request_io(cx, func)).filter(|io| !io.is_empty()),
    };
    cx.push(at, scope, data);
}

fn decorator_name<'a>(cx: &'a Cx, d: Node) -> &'a str {
    let Some(e) = named(d).next() else { return "" };
    match e.kind() {
        "call_expression" => e
            .child_by_field_name("function")
            .map_or("", |f| last_name(cx, f)),
        _ => last_name(cx, e),
    }
}

fn is_validator(decorator: &str) -> bool {
    const OTHERS: &[&str] = &[
        "Min",
        "Max",
        "Length",
        "MinLength",
        "MaxLength",
        "Matches",
        "Contains",
        "ArrayMinSize",
        "ArrayMaxSize",
        "ValidateNested",
        "Equals",
        "NotEquals",
        "Allow",
    ];
    (decorator.starts_with("Is") && decorator.len() > 2) || OTHERS.contains(&decorator)
}

fn class(cx: &mut Cx, node: Node, scope: &str, name: &str) {
    let extends = children(node)
        .find(|c| c.kind() == "class_heritage")
        .map(|h| {
            let t = cx.text(h).trim().trim_start_matches("extends").trim();
            t.split(" implements ")
                .next()
                .unwrap_or("")
                .trim()
                .to_owned()
        })
        .unwrap_or_default();
    // `@Entity() export class X` deja el decorador en el `export_statement`.
    let outer = node.parent().filter(|p| p.kind() == "export_statement");
    let orm_decorated = children(node)
        .chain(outer.into_iter().flat_map(children))
        .filter(|c| c.kind() == "decorator")
        .any(|d| {
            matches!(
                decorator_name(cx, d),
                "Entity" | "Table" | "Schema" | "Model"
            )
        });
    let orm = orm_decorated || matches!(extends.as_str(), "Model" | "BaseEntity");
    let class_scope = join_scope(scope, name);

    let mut fields = Vec::new();
    if let Some(body) = node.child_by_field_name("body") {
        for f in named(body)
            .filter(|f| matches!(f.kind(), "public_field_definition" | "field_definition"))
        {
            let Some(n) = f
                .child_by_field_name("name")
                .or_else(|| f.child_by_field_name("property"))
            else {
                continue;
            };
            let field_name = cx.text(n).to_owned();
            fields.push(Field {
                name: field_name.clone(),
                type_hint: type_of(cx, f, "type"),
                optional: children(f).any(|c| cx.text(c) == "?"),
            });
            let rules: Vec<String> = children(f)
                .filter(|c| c.kind() == "decorator")
                .filter(|d| is_validator(decorator_name(cx, *d)))
                .map(|d| cx.snippet(d).trim_start_matches('@').to_owned())
                .collect();
            if !rules.is_empty() {
                cx.push(
                    f,
                    &class_scope,
                    FactData::Validation {
                        target: field_name,
                        rules,
                        library: "class-validator".into(),
                    },
                );
            }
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
                table: String::new(),
                fields,
            },
        );
    }
}

/// Interfaz o `type X = { ... }`.
fn object_type(cx: &mut Cx, node: Node, scope: &str, source: &str) {
    let Some(name) = node
        .child_by_field_name("name")
        .map(|n| cx.text(n).to_owned())
    else {
        return;
    };
    let Some(body) = node
        .child_by_field_name("body")
        .or_else(|| node.child_by_field_name("value"))
    else {
        return;
    };
    let fields: Vec<Field> = named(body)
        .filter(|p| p.kind() == "property_signature")
        .filter_map(|p| {
            Some(Field {
                name: cx.text(p.child_by_field_name("name")?).to_owned(),
                type_hint: type_of(cx, p, "type"),
                optional: children(p).any(|c| cx.text(c) == "?"),
            })
        })
        .collect();
    let extends = children(node)
        .find(|c| c.kind() == "extends_type_clause")
        .map(|e| cx.text(e).trim_start_matches("extends").trim().to_owned())
        .unwrap_or_default();
    cx.push(
        node,
        scope,
        FactData::Type {
            name,
            source: source.into(),
            extends,
            table: String::new(),
            fields,
        },
    );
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
        .filter_map(|m| match m.kind() {
            "property_identifier" => Some(NamedValue {
                name: cx.text(m).to_owned(),
                value: String::new(),
            }),
            "enum_assignment" => Some(NamedValue {
                name: cx.text(m.child_by_field_name("name")?).to_owned(),
                value: m
                    .child_by_field_name("value")
                    .map(|v| literal_or_snippet(cx, v))
                    .unwrap_or_default(),
            }),
            _ => None,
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

/// `const x = ...`: funciones con nombre y constantes. Devuelve el ámbito de
/// dentro si es una función.
fn variable(cx: &mut Cx, node: Node, scope: &str) -> Option<String> {
    let name = cx.text(node.child_by_field_name("name")?).to_owned();
    let value = node.child_by_field_name("value")?;
    let exported = node
        .parent()
        .and_then(|p| p.parent())
        .is_some_and(|g| g.kind() == "export_statement");
    match value.kind() {
        "arrow_function" | "function_expression" | "function" => {
            operation(cx, node, value, scope, &name, exported);
            Some(join_scope(scope, &name))
        }
        "object" if is_screaming(&name) || is_pascal(&name) => {
            let values: Option<Vec<NamedValue>> = named(value)
                .filter(|p| p.kind() != "comment")
                .map(|p| {
                    if p.kind() != "pair" {
                        return None;
                    }
                    let key = p.child_by_field_name("key")?;
                    Some(NamedValue {
                        name: literal(cx, key).unwrap_or_else(|| cx.text(key).to_owned()),
                        value: literal(cx, p.child_by_field_name("value")?)?,
                    })
                })
                .collect();
            if let Some(values) = values.filter(|v| v.len() >= 2) {
                cx.push(
                    node,
                    scope,
                    FactData::Constant {
                        name,
                        source: "const".into(),
                        values,
                    },
                );
            }
            None
        }
        // const createOrderSchema = z.object({...}): sus validaciones van con
        // el nombre del esquema, que es lo que cita `schema.parse(req.body)`.
        "call_expression"
            if matches!(
                root_identifier(cx, value),
                "z" | "Joi" | "joi" | "yup" | "Yup"
            ) =>
        {
            Some(join_scope(scope, &name))
        }
        _ if is_screaming(&name) => {
            if let Some(v) = literal(cx, value) {
                cx.push(
                    node,
                    scope,
                    FactData::Constant {
                        name: name.clone(),
                        source: "const".into(),
                        values: vec![NamedValue { name, value: v }],
                    },
                );
            }
            None
        }
        _ => None,
    }
}

/// Qué hace una sentencia que corta el flujo: (resultado, detalle).
fn outcome(cx: &Cx, s: Node) -> Option<(&'static str, String)> {
    match s.kind() {
        "throw_statement" => Some((
            "throw",
            named(s).next().map(|e| cx.snippet(e)).unwrap_or_default(),
        )),
        "return_statement" => {
            let t = cx.text(s);
            if (t.contains(".status(") || t.contains(".sendStatus(") || t.contains("Response("))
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
            let t = cx.text(s);
            if (t.contains(".status(") || t.contains(".sendStatus("))
                && let Some(code) = http_error_status(t)
            {
                return Some(("http_error", code.to_owned()));
            }
            t.trim_start()
                .starts_with("next(")
                .then(|| ("throw", cx.snippet(s)))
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
    let stmts: Vec<Node> = if cons.kind() == "statement_block" {
        named(cons).collect()
    } else {
        vec![cons]
    };
    // Lo más fuerte primero: lanzar, error HTTP y después devolver.
    let found: Vec<(&str, String)> = stmts.iter().filter_map(|s| outcome(cx, *s)).collect();
    let pick = ["throw", "http_error", "return"]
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

/// `switch` que asigna o devuelve un literal en cada caso: una tabla de valores.
fn switch(cx: &mut Cx, node: Node, scope: &str) {
    let (Some(value), Some(body)) = (
        node.child_by_field_name("value"),
        node.child_by_field_name("body"),
    ) else {
        return;
    };
    let mut values = Vec::new();
    for case in named(body) {
        let label = match case.kind() {
            "switch_case" => case
                .child_by_field_name("value")
                .map(|v| literal_or_snippet(cx, v)),
            "switch_default" => Some("default".to_owned()),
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
        let name = snippet(unparen(cx.text(value)));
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

fn first_arg(node: Node) -> Option<Node> {
    node.child_by_field_name("arguments")
        .and_then(|a| named(a).find(|n| n.kind() != "comment"))
}

fn nth_arg(node: Node, i: usize) -> Option<Node> {
    node.child_by_field_name("arguments")
        .and_then(|a| named(a).filter(|n| n.kind() != "comment").nth(i))
}

/// Validaciones de un esquema objeto (`z.object({ email: z.string() })`).
fn schema_fields(cx: &mut Cx, obj: Node, scope: &str, library: &str) {
    for p in named(obj).filter(|p| p.kind() == "pair") {
        let (Some(k), Some(v)) = (p.child_by_field_name("key"), p.child_by_field_name("value"))
        else {
            continue;
        };
        let target = literal(cx, k).unwrap_or_else(|| cx.text(k).to_owned());
        let rules = vec![cx.snippet(v)];
        cx.push(
            p,
            scope,
            FactData::Validation {
                target,
                rules,
                library: library.to_owned(),
            },
        );
    }
}

fn call(cx: &mut Cx, node: Node, scope: &str) {
    let Some(f) = node.child_by_field_name("function") else {
        return;
    };
    match f.kind() {
        "identifier" => match cx.text(f) {
            "fetch" => {
                let target = first_arg(node)
                    .map(|a| literal_or_snippet(cx, a))
                    .unwrap_or_default();
                let method = nth_arg(node, 1)
                    .filter(|o| o.kind() == "object")
                    .and_then(|o| {
                        named(o).find(|p| {
                            p.kind() == "pair"
                                && p.child_by_field_name("key")
                                    .is_some_and(|k| cx.text(k) == "method")
                        })
                    })
                    .and_then(|p| p.child_by_field_name("value"))
                    .and_then(|v| literal(cx, v))
                    .unwrap_or_else(|| "GET".into())
                    .to_uppercase();
                cx.push(
                    node,
                    scope,
                    FactData::ExternalCall {
                        target,
                        method,
                        via: "fetch".into(),
                    },
                );
            }
            "axios" => {
                let target = first_arg(node)
                    .map(|a| literal_or_snippet(cx, a))
                    .unwrap_or_default();
                cx.push(
                    node,
                    scope,
                    FactData::ExternalCall {
                        target,
                        method: String::new(),
                        via: "axios".into(),
                    },
                );
            }
            _ => {}
        },
        "member_expression" => {
            let (Some(obj), Some(prop)) = (
                f.child_by_field_name("object"),
                f.child_by_field_name("property"),
            ) else {
                return;
            };
            let prop = cx.text(prop).to_owned();
            let root = root_identifier(cx, obj).to_owned();

            // Rutas: `router.post('/x', auth, async (req, res) => ...)`.
            if ROUTE_METHODS.contains(&prop.as_str()) && route(cx, node, obj, &prop, scope) {
                return;
            }

            // Esquemas de validación.
            let library = match root.as_str() {
                "z" => Some("zod"),
                "Joi" | "joi" => Some("joi"),
                "yup" | "Yup" => Some("yup"),
                _ => None,
            };
            if let Some(library) = library
                && matches!(prop.as_str(), "object" | "shape" | "keys")
                && let Some(arg) = first_arg(node).filter(|a| a.kind() == "object")
            {
                schema_fields(cx, arg, scope, library);
                return;
            }

            // Llamadas de fuera.
            if root == "axios"
                && obj.kind() == "identifier"
                && HTTP_METHODS.contains(&prop.as_str())
            {
                let target = first_arg(node)
                    .map(|a| literal_or_snippet(cx, a))
                    .unwrap_or_default();
                cx.push(
                    node,
                    scope,
                    FactData::ExternalCall {
                        target,
                        method: if prop == "request" {
                            String::new()
                        } else {
                            prop.to_uppercase()
                        },
                        via: "axios".into(),
                    },
                );
                return;
            }
            if prop == "sendMail" {
                cx.push(
                    node,
                    scope,
                    FactData::ExternalCall {
                        target: "mail".into(),
                        method: String::new(),
                        via: "mail".into(),
                    },
                );
                return;
            }

            // Acceso a datos.
            if !is_orm_method(&prop) {
                return;
            }
            let access = |entity: String, via: &str| FactData::DataAccess {
                entity,
                operation: access_kind(&prop).into(),
                via: via.into(),
            };
            // prisma.order.findMany(...)
            if obj.kind() == "member_expression"
                && let Some(inner) = obj.child_by_field_name("object")
                && last_name(cx, inner) == "prisma"
            {
                let entity = last_name(cx, obj).to_owned();
                cx.push(node, scope, access(entity, "prisma"));
                return;
            }
            let name = last_name(cx, obj);
            // Order.findAll(...)
            if obj.kind() == "identifier" && is_pascal(name) && !NOT_MODELS.contains(&name) {
                let entity = name.to_owned();
                cx.push(node, scope, access(entity, "orm"));
                return;
            }
            // this.orderRepository.save(...)
            let lower = name.to_ascii_lowercase();
            if let Some(stem) = lower
                .strip_suffix("repository")
                .or_else(|| lower.strip_suffix("repo"))
                .filter(|s| !s.is_empty())
            {
                let entity = name[..stem.len()].to_owned();
                cx.push(node, scope, access(entity, "repository"));
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Handlers HTTP: qué recibe y qué responde cada ruta.

const ROUTE_METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "del", "all"];

/// Nombres habituales del primer parámetro de un handler sin tipo.
const REQUEST_NAMES: &[&str] = &["req", "request", "ctx", "context"];

/// `req.body`, `req.query`, `req.params` (o `ctx.request.body`): qué parte
/// de la petición es.
fn req_part(cx: &Cx, n: Node, req: &str) -> Option<&'static str> {
    if req.is_empty() || n.kind() != "member_expression" {
        return None;
    }
    let obj = n.child_by_field_name("object")?;
    let prop = cx.text(n.child_by_field_name("property")?);
    let from_req = match obj.kind() {
        "identifier" => cx.text(obj) == req,
        "member_expression" => {
            obj.child_by_field_name("property")
                .is_some_and(|p| cx.text(p) == "request")
                && obj
                    .child_by_field_name("object")
                    .is_some_and(|o| cx.text(o) == req)
        }
        _ => false,
    };
    if !from_req {
        return None;
    }
    match prop {
        "body" => Some("body"),
        "query" => Some("query"),
        "params" => Some("params"),
        _ => None,
    }
}

fn io_list<'a>(io: &'a mut Io, part: &str) -> &'a mut Vec<Field> {
    match part {
        "body" => &mut io.body,
        "query" => &mut io.query,
        _ => &mut io.path,
    }
}

fn push_field(list: &mut Vec<Field>, f: Field) {
    if f.name.is_empty() || f.name.starts_with("...") {
        return;
    }
    match list.iter_mut().find(|x| x.name == f.name) {
        // Un tipo visto después completa al campo sin tipo.
        Some(x) if x.type_hint.is_empty() && !f.type_hint.is_empty() => *x = f,
        Some(_) => {}
        None => list.push(f),
    }
}

fn set_type(io: &mut Io, part: &str, name: String) {
    let slot = match part {
        "body" => &mut io.body_type,
        "query" => &mut io.query_type,
        _ => return,
    };
    if slot.is_empty() {
        *slot = name;
    }
}

/// Campos de un patrón `{ a, b = 1, c: d }`.
fn pattern_fields(cx: &Cx, p: Node) -> Vec<Field> {
    named(p)
        .filter_map(|c| match c.kind() {
            "shorthand_property_identifier_pattern" => Some(Field {
                name: cx.text(c).to_owned(),
                ..Default::default()
            }),
            "pair_pattern" => c.child_by_field_name("key").map(|k| Field {
                name: literal(cx, k).unwrap_or_else(|| cx.text(k).to_owned()),
                ..Default::default()
            }),
            "object_assignment_pattern" => c.child_by_field_name("left").map(|l| Field {
                name: cx.text(l).to_owned(),
                optional: true,
                ..Default::default()
            }),
            _ => None,
        })
        .collect()
}

/// Campos de un tipo objeto (`{ id: string; page?: number }`).
fn object_type_fields(cx: &Cx, t: Node) -> Vec<Field> {
    named(t)
        .filter(|c| c.kind() == "property_signature")
        .filter_map(|c| {
            let name = c.child_by_field_name("name")?;
            Some(Field {
                name: literal(cx, name).unwrap_or_else(|| cx.text(name).to_owned()),
                type_hint: type_of(cx, c, "type"),
                optional: children(c).any(|x| cx.text(x) == "?"),
            })
        })
        .collect()
}

/// Un argumento de tipo: sus campos si es `{...}`; si no, su nombre.
fn type_arg(cx: &Cx, t: Node, part: &str, io: &mut Io) {
    match t.kind() {
        "object_type" => {
            for f in object_type_fields(cx, t) {
                push_field(io_list(io, part), f);
            }
        }
        "type_identifier" | "nested_type_identifier" | "generic_type" => {
            set_type(io, part, cx.text(t).to_owned());
        }
        _ => {}
    }
}

/// Genéricos de la petición: `Request<Params, ResBody, ReqBody, Query>`
/// (Express) o `{ Body; Params; Querystring }` (Fastify, en la petición o en
/// la ruta).
fn request_generics(cx: &Cx, args: Node, io: &mut Io) {
    let list: Vec<Node> = named(args).collect();
    if let [single] = list.as_slice()
        && single.kind() == "object_type"
    {
        for c in named(*single).filter(|c| c.kind() == "property_signature") {
            let (Some(name), Some(ty)) =
                (c.child_by_field_name("name"), c.child_by_field_name("type"))
            else {
                continue;
            };
            let part = match cx.text(name) {
                "Body" => "body",
                "Querystring" | "Query" => "query",
                "Params" => "params",
                _ => continue,
            };
            if let Some(t) = named(ty).next() {
                type_arg(cx, t, part, io);
            }
        }
        return;
    }
    for (i, part) in [(0, "params"), (2, "body"), (3, "query")] {
        if let Some(t) = list.get(i) {
            type_arg(cx, *t, part, io);
        }
    }
}

/// Estado de una excepción por su nombre (`NotFoundException` → 404).
fn exception_status(name: &str) -> Option<u16> {
    let n = name.trim_end_matches("Exception").trim_end_matches("Error");
    Some(match n {
        "BadRequest" => 400,
        "Unauthorized" | "Unauthenticated" => 401,
        "Forbidden" => 403,
        "NotFound" => 404,
        "Conflict" => 409,
        "Gone" => 410,
        "UnprocessableEntity" | "Validation" => 422,
        "TooManyRequests" => 429,
        "InternalServer" => 500,
        "ServiceUnavailable" => 503,
        _ => return None,
    })
}

/// `404` o `HttpStatus.NOT_FOUND`.
fn status_of(cx: &Cx, n: Node) -> Option<u16> {
    let t = cx.text(n);
    if let Ok(s) = t.parse::<u16>() {
        return (100..600).contains(&s).then_some(s);
    }
    Some(match t.rsplit('.').next().unwrap_or("") {
        "BAD_REQUEST" => 400,
        "UNAUTHORIZED" => 401,
        "FORBIDDEN" => 403,
        "NOT_FOUND" => 404,
        "CONFLICT" => 409,
        "UNPROCESSABLE_ENTITY" => 422,
        "CREATED" => 201,
        "NO_CONTENT" => 204,
        _ => return None,
    })
}

/// El mensaje de lo que se responde: `{ error: 'x' }` → `x`.
fn message(cx: &Cx, n: Node) -> String {
    if n.kind() == "object" {
        let m = named(n).filter(|p| p.kind() == "pair").find_map(|p| {
            let k = p.child_by_field_name("key")?;
            let key = literal(cx, k).unwrap_or_else(|| cx.text(k).to_owned());
            matches!(
                key.as_str(),
                "error" | "message" | "msg" | "detail" | "code"
            )
            .then(|| p.child_by_field_name("value").and_then(|v| literal(cx, v)))
            .flatten()
        });
        if let Some(m) = m {
            return m;
        }
    }
    literal(cx, n).unwrap_or_else(|| cx.snippet(n))
}

fn push_reply(io: &mut Io, status: u16, detail: String) {
    if !io
        .replies
        .iter()
        .any(|r| r.status == status && r.detail == detail)
    {
        io.replies.push(Reply { status, detail });
    }
}

/// `res.status(404).json({...})`, `reply.code(201).send(x)`,
/// `res.sendStatus(204)`, `ctx.throw(404, 'x')`.
fn reply(cx: &Cx, call: Node, io: &mut Io) {
    let Some(f) = call
        .child_by_field_name("function")
        .filter(|f| f.kind() == "member_expression")
    else {
        return;
    };
    let Some(prop) = f.child_by_field_name("property").map(|p| cx.text(p)) else {
        return;
    };
    match prop {
        "status" | "code" => {
            let Some(s) = first_arg(call).and_then(|a| status_of(cx, a)) else {
                return;
            };
            let detail = call
                .parent()
                .filter(|p| p.kind() == "member_expression")
                .and_then(|m| m.parent())
                .filter(|c| c.kind() == "call_expression")
                .and_then(first_arg)
                .map(|a| message(cx, a))
                .unwrap_or_default();
            push_reply(io, s, detail);
        }
        "sendStatus" => {
            if let Some(s) = first_arg(call).and_then(|a| status_of(cx, a)) {
                push_reply(io, s, String::new());
            }
        }
        "throw" => {
            if let Some(s) = first_arg(call).and_then(|a| status_of(cx, a)) {
                let detail = nth_arg(call, 1).map(|a| message(cx, a)).unwrap_or_default();
                push_reply(io, s, detail);
            }
        }
        _ => {}
    }
}

/// `throw new NotFoundException('x')`, `throw new HttpError(404, 'x')`,
/// `throw createError(404, 'x')`.
fn thrown(cx: &Cx, n: Node, io: &mut Io) {
    let Some(e) = named(n).next() else { return };
    let (name, args): (&str, Vec<Node>) = match e.kind() {
        "new_expression" => (
            e.child_by_field_name("constructor")
                .map_or("", |c| last_name(cx, c)),
            e.child_by_field_name("arguments")
                .map(|a| named(a).collect())
                .unwrap_or_default(),
        ),
        "call_expression" => (
            e.child_by_field_name("function")
                .map_or("", |c| last_name(cx, c)),
            e.child_by_field_name("arguments")
                .map(|a| named(a).collect())
                .unwrap_or_default(),
        ),
        _ => return,
    };
    let status = exception_status(name).or_else(|| {
        args.iter()
            .find_map(|a| status_of(cx, *a).filter(|s| *s >= 400))
    });
    let Some(status) = status else { return };
    let detail = args
        .iter()
        .find(|a| status_of(cx, **a).is_none())
        .map(|a| message(cx, *a))
        .unwrap_or_default();
    push_reply(io, status, detail);
}

fn unwrap_await(n: Node) -> Node {
    if n.kind() == "await_expression" {
        named(n).next().unwrap_or(n)
    } else {
        n
    }
}

/// `schema.parse(req.body)` → (`body`, `schema`).
fn parsed_part(cx: &Cx, call: Node, req: &str) -> Option<(&'static str, String)> {
    if call.kind() != "call_expression" {
        return None;
    }
    let f = call.child_by_field_name("function")?;
    if f.kind() != "member_expression" {
        return None;
    }
    let prop = cx.text(f.child_by_field_name("property")?);
    if !matches!(
        prop,
        "parse"
            | "safeParse"
            | "parseAsync"
            | "safeParseAsync"
            | "validate"
            | "validateAsync"
            | "validateSync"
            | "cast"
    ) {
        return None;
    }
    let part = req_part(cx, first_arg(call)?, req)?;
    let schema = last_name(cx, f.child_by_field_name("object")?).to_owned();
    (!schema.is_empty()).then_some((part, schema))
}

fn scan_body(cx: &Cx, n: Node, req: &str, io: &mut Io, depth: usize) {
    if Cx::deep(depth) {
        return;
    }
    match n.kind() {
        "member_expression" => {
            if let Some(obj) = n.child_by_field_name("object")
                && let Some(part) = req_part(cx, obj, req)
                && let Some(p) = n.child_by_field_name("property")
            {
                push_field(
                    io_list(io, part),
                    Field {
                        name: cx.text(p).to_owned(),
                        ..Default::default()
                    },
                );
            }
        }
        "variable_declarator" => {
            if let (Some(name), Some(value)) = (
                n.child_by_field_name("name"),
                n.child_by_field_name("value"),
            ) && name.kind() == "object_pattern"
            {
                let value = unwrap_await(value);
                let part =
                    req_part(cx, value, req).or_else(|| parsed_part(cx, value, req).map(|p| p.0));
                if let Some(part) = part {
                    for f in pattern_fields(cx, name) {
                        push_field(io_list(io, part), f);
                    }
                }
            }
        }
        "call_expression" => {
            if let Some((part, schema)) = parsed_part(cx, n, req) {
                set_type(io, part, schema);
            }
            reply(cx, n, io);
        }
        "throw_statement" => thrown(cx, n, io),
        _ => {}
    }
    for c in named(n) {
        scan_body(cx, c, req, io, depth + 1);
    }
}

/// Qué recibe y responde una función, si es un handler HTTP: su primer
/// parámetro es la petición (`req`, `request`, `ctx` o con tipo `Request<…>`)
/// o sus parámetros llevan decoradores de Nest (`@Body()`, `@Param('id')`).
fn request_io(cx: &Cx, func: Node) -> Io {
    let mut io = Io::default();
    let mut req = String::new();
    let mut handler = false;
    if let Some(ps) = func.child_by_field_name("parameters") {
        for (i, p) in named(ps).filter(|p| p.kind() != "comment").enumerate() {
            let pattern = p.child_by_field_name("pattern").unwrap_or(p);
            // Nest: @Body() dto: CreateDto, @Param('id') id: string...
            if let Some(d) = children(p).find(|c| c.kind() == "decorator") {
                let part = match decorator_name(cx, d) {
                    "Body" => "body",
                    "Query" => "query",
                    "Param" => "params",
                    _ => continue,
                };
                handler = true;
                let key = named(d)
                    .next()
                    .filter(|e| e.kind() == "call_expression")
                    .and_then(first_arg)
                    .and_then(|a| literal(cx, a));
                let ty = type_of(cx, p, "type");
                match key {
                    Some(k) => push_field(
                        io_list(&mut io, part),
                        Field {
                            name: k,
                            type_hint: ty,
                            optional: p.kind() == "optional_parameter",
                        },
                    ),
                    None => set_type(&mut io, part, ty.trim_end_matches("[]").to_owned()),
                }
                continue;
            }
            if i == 0 && pattern.kind() == "identifier" {
                let name = cx.text(pattern).to_owned();
                let generic = p
                    .child_by_field_name("type")
                    .and_then(|t| named(t).next())
                    .filter(|t| t.kind() == "generic_type");
                let typed = generic.is_some_and(|g| {
                    g.child_by_field_name("name")
                        .is_some_and(|n| cx.text(n).ends_with("Request"))
                }) || type_of(cx, p, "type").ends_with("Request")
                    || type_of(cx, p, "type") == "Context";
                if typed || REQUEST_NAMES.contains(&name.as_str()) {
                    handler = true;
                    req = name;
                    if let Some(args) =
                        generic.and_then(|g| g.child_by_field_name("type_arguments"))
                    {
                        request_generics(cx, args, &mut io);
                    }
                }
            }
        }
    } else if let Some(p) = func.child_by_field_name("parameter")
        && REQUEST_NAMES.contains(&cx.text(p))
    {
        handler = true;
        req = cx.text(p).to_owned();
    }
    if !handler {
        return Io::default();
    }
    if let Some(body) = func.child_by_field_name("body") {
        scan_body(cx, body, &req, &mut io, 0);
    }
    io
}

fn is_function(n: Node) -> bool {
    matches!(
        n.kind(),
        "arrow_function" | "function_expression" | "function"
    )
}

/// `router.post('/x', auth, handler)` o `router.route('/x').post(handler)`:
/// un endpoint con su handler (en línea, envuelto en `asyncHandler(...)` o
/// por su nombre) y lo que corre antes. `false` si no es una ruta.
fn route(cx: &mut Cx, node: Node, obj: Node, method: &str, scope: &str) -> bool {
    if crate::analysis::endpoints::CLIENT_OBJECTS.contains(&last_name(cx, obj)) {
        return false;
    }
    let args: Vec<Node> = node
        .child_by_field_name("arguments")
        .map(|a| named(a).filter(|n| n.kind() != "comment").collect())
        .unwrap_or_default();
    let (path, handlers) = match args.first().and_then(|a| literal(cx, *a)) {
        Some(r) if r.starts_with('/') => (r, &args[1..]),
        _ => {
            // obj.route('/x').get(...)
            let chained = (obj.kind() == "call_expression")
                .then(|| obj.child_by_field_name("function"))
                .flatten()
                .filter(|g| {
                    g.kind() == "member_expression"
                        && g.child_by_field_name("property")
                            .is_some_and(|p| cx.text(p) == "route")
                });
            match chained
                .and_then(|_| first_arg(obj))
                .and_then(|a| literal(cx, a))
                .filter(|r| r.starts_with('/'))
            {
                Some(r) => (r, &args[..]),
                None => return false,
            }
        }
    };
    let Some(last) = handlers.last().copied() else {
        return false;
    };
    // asyncHandler(async (req, res) => ...) o catchAsync(ctrl.create)
    let target = if last.kind() == "call_expression"
        && let Some(inner) = node_args(last).last().copied()
        && (is_function(inner) || matches!(inner.kind(), "identifier" | "member_expression"))
    {
        inner
    } else {
        last
    };
    let mut io = Io::default();
    let mut ps = Vec::new();
    if is_function(target) {
        io = request_io(cx, target);
        ps = params(cx, target);
    } else if matches!(target.kind(), "identifier" | "member_expression") {
        io.handler = cx.text(target).to_owned();
    }
    io.middlewares = handlers[..handlers.len() - 1]
        .iter()
        .filter(|m| m.kind() != "object")
        .map(|m| cx.snippet(*m))
        .collect();
    if let Some(ta) = node.child_by_field_name("type_arguments") {
        request_generics(cx, ta, &mut io);
    }
    let method = match method {
        "del" => "DELETE".to_owned(),
        "all" => "ANY".to_owned(),
        m => m.to_ascii_uppercase(),
    };
    cx.push(
        node,
        scope,
        FactData::Operation {
            name: String::new(),
            params: ps,
            returns: String::new(),
            exported: true,
            http: Some(Http {
                method,
                route: path,
            }),
            io: Some(io),
        },
    );
    true
}

fn node_args(call: Node) -> Vec<Node> {
    call.child_by_field_name("arguments")
        .map(|a| named(a).filter(|n| n.kind() != "comment").collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::super::{Fact, FactData, extract};
    use crate::analysis::parse::Lang;

    fn facts(lang: Lang, src: &str) -> Vec<Fact> {
        let mut p = tree_sitter::Parser::new();
        let language: tree_sitter::Language = match lang {
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            _ => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        };
        p.set_language(&language).unwrap();
        let tree = p.parse(src, None).unwrap();
        extract(lang, tree.root_node(), src.as_bytes())
    }

    fn of<'a>(facts: &'a [Fact], kind: &str) -> Vec<&'a Fact> {
        facts.iter().filter(|f| f.data.kind() == kind).collect()
    }

    const TS: &str = r#"
@Entity()
export class Order {
  @IsPositive() total: number;
  note?: string;
}

export class OrderService {
  constructor(private readonly orderRepository: Repository<Order>) {}

  async confirm(id: string, qty: number = 1): Promise<Order> {
    const order = await prisma.order.findUnique({ where: { id } });
    if (order.total < MIN_ORDER) {
      throw new HttpException('Importe mínimo', 400);
    }
    if (!user) return res.status(403).json({});
    await this.orderRepository.save(order);
    await fetch('https://pay.example.com/charge', { method: 'post' });
    return order;
  }

  private secret() {}
}

export interface Customer { email: string; tier?: Tier }
export enum Tier { Gold = 'gold', Vip = 'vip' }
export const MIN_ORDER = 20;
export const confirmOrder = async (req: Request) => {};
const schema = z.object({ email: z.string().email(), qty: z.number().min(1) });

function rate(tier) {
  switch (tier) {
    case 'gold': return 0.1;
    case 'vip': return 0.15;
    default: return 0;
  }
}
const rows = db.query("SELECT * FROM order_lines WHERE order_id = ?");
"#;

    #[test]
    fn types_and_constants() {
        let f = facts(Lang::TypeScript, TS);
        let types = of(&f, "type");
        let names: Vec<_> = types
            .iter()
            .map(|t| match &t.data {
                FactData::Type { name, source, .. } => format!("{name}:{source}"),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(names, ["Order:orm_model", "Customer:interface"]);
        let FactData::Type { fields, .. } = &types[0].data else {
            unreachable!()
        };
        assert_eq!(fields[0].name, "total");
        assert_eq!(fields[0].type_hint, "number");
        assert!(fields[1].optional);

        let consts = of(&f, "constant");
        assert_eq!(consts.len(), 3, "{consts:#?}");
        let FactData::Constant {
            name,
            values,
            source,
        } = &consts[2].data
        else {
            unreachable!()
        };
        assert_eq!((name.as_str(), source.as_str()), ("tier", "switch"));
        assert_eq!(values.len(), 3);
        assert_eq!(values[1].name, "vip");
        assert_eq!(values[1].value, "0.15");
    }

    #[test]
    fn operations() {
        let f = facts(Lang::TypeScript, TS);
        let ops: Vec<(String, bool, String)> = of(&f, "operation")
            .iter()
            .map(|o| match &o.data {
                FactData::Operation { name, exported, .. } => {
                    (name.clone(), *exported, o.scope.clone())
                }
                _ => unreachable!(),
            })
            .collect();
        assert!(
            ops.contains(&("confirm".into(), true, "OrderService".into())),
            "{ops:?}"
        );
        assert!(
            ops.contains(&("secret".into(), false, "OrderService".into())),
            "{ops:?}"
        );
        assert!(
            ops.contains(&("confirmOrder".into(), true, String::new())),
            "{ops:?}"
        );
        assert!(
            ops.contains(&("rate".into(), false, String::new())),
            "{ops:?}"
        );
        assert!(!ops.iter().any(|o| o.0 == "constructor"));
        let confirm = of(&f, "operation")
            .into_iter()
            .find(|o| matches!(&o.data, FactData::Operation { name, .. } if name == "confirm"))
            .unwrap();
        let FactData::Operation {
            params, returns, ..
        } = &confirm.data
        else {
            unreachable!()
        };
        assert_eq!(params.len(), 2);
        assert_eq!(params[1].name, "qty");
        assert!(params[1].optional);
        assert_eq!(returns, "Promise<Order>");
    }

    #[test]
    fn branches_validation_data_and_calls() {
        let f = facts(Lang::TypeScript, TS);
        let branches = of(&f, "branch");
        assert_eq!(branches.len(), 2);
        let FactData::Branch {
            condition,
            outcome,
            detail,
        } = &branches[0].data
        else {
            unreachable!()
        };
        assert_eq!(condition, "order.total < MIN_ORDER");
        assert_eq!(outcome, "throw");
        assert!(detail.contains("HttpException"));
        assert_eq!(branches[0].scope, "OrderService.confirm");
        let FactData::Branch {
            outcome, detail, ..
        } = &branches[1].data
        else {
            unreachable!()
        };
        assert_eq!((outcome.as_str(), detail.as_str()), ("http_error", "403"));

        let validations = of(&f, "validation");
        let targets: Vec<_> = validations
            .iter()
            .map(|v| match &v.data {
                FactData::Validation {
                    target, library, ..
                } => format!("{target}:{library}"),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(targets, ["total:class-validator", "email:zod", "qty:zod"]);

        let access: Vec<_> = of(&f, "data_access")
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
            access,
            [
                "order:read:prisma",
                "order:write:repository",
                "order_lines:read:sql"
            ]
        );

        let calls = of(&f, "external_call");
        assert_eq!(calls.len(), 1);
        let FactData::ExternalCall {
            target,
            method,
            via,
        } = &calls[0].data
        else {
            unreachable!()
        };
        assert_eq!(
            (target.as_str(), method.as_str(), via.as_str()),
            ("https://pay.example.com/charge", "POST", "fetch")
        );
    }

    #[test]
    fn plain_javascript() {
        let src = r#"
const Joi = require('joi');
const schema = Joi.object({ name: Joi.string().required() });
module.exports.create = async function create(req, res) {
  if (!req.body.name) { return res.status(422).send('x'); }
  const user = await User.create(req.body);
  await axios.post('https://hooks.example.com', user);
};
"#;
        let f = facts(Lang::JavaScript, src);
        assert_eq!(of(&f, "validation").len(), 1);
        assert_eq!(of(&f, "branch").len(), 1);
        assert_eq!(of(&f, "data_access").len(), 1);
        assert_eq!(of(&f, "external_call").len(), 1);
        // `Object.keys` y similares no son modelos.
        let f = facts(
            Lang::JavaScript,
            "Object.keys(x); JSON.parse(y); Promise.all([]);",
        );
        assert!(of(&f, "data_access").is_empty());
    }

    fn routes(lang: Lang, src: &str) -> Vec<(String, String, String, super::super::Io)> {
        facts(lang, src)
            .into_iter()
            .filter_map(|f| match f.data {
                FactData::Operation {
                    name,
                    http: Some(h),
                    io,
                    ..
                } => Some((
                    format!("{} {}", h.method, h.route),
                    name,
                    f.scope,
                    io.unwrap_or_default(),
                )),
                _ => None,
            })
            .collect()
    }

    fn names(fs: &[super::super::Field]) -> Vec<String> {
        fs.iter()
            .map(|f| {
                let o = if f.optional { "?" } else { "" };
                if f.type_hint.is_empty() {
                    format!("{}{o}", f.name)
                } else {
                    format!("{}{o}: {}", f.name, f.type_hint)
                }
            })
            .collect()
    }

    #[test]
    fn express_handlers() {
        let src = r#"
const router = require('express').Router();
router.post('/:orderId/confirm', authenticate, requireRole('admin'), async (req, res) => {
  const { reason, notify = false } = req.body;
  if (!req.body.amount) return res.status(400).json({ error: 'Amount required' });
  const order = await Order.findByPk(req.params.orderId);
  if (!order) return res.status(404).json({ error: 'Order not found' });
  res.status(201).json(order);
});
router.get('/', asyncHandler(async (req, res) => {
  const page = req.query.page;
  res.json([]);
}));
router.delete('/:id', auth, ordersController.remove);
router.route('/:id/items').put((req, res) => { throw new ConflictError('locked'); });
"#;
        let r = routes(Lang::JavaScript, src);
        assert_eq!(r.len(), 4, "{r:#?}");
        let (key, _, _, io) = &r[0];
        assert_eq!(key, "POST /:orderId/confirm");
        assert_eq!(names(&io.body), ["reason", "notify?", "amount"]);
        assert_eq!(names(&io.path), ["orderId"]);
        assert_eq!(io.middlewares, ["authenticate", "requireRole('admin')"]);
        let replies: Vec<_> = io
            .replies
            .iter()
            .map(|r| (r.status, r.detail.as_str()))
            .collect();
        assert_eq!(
            replies,
            [
                (400, "Amount required"),
                (404, "Order not found"),
                (201, "order")
            ]
        );
        assert_eq!(names(&r[1].3.query), ["page"], "asyncHandler(...)");
        assert_eq!(r[2].3.handler, "ordersController.remove");
        assert_eq!(r[2].3.middlewares, ["auth"]);
        assert_eq!(r[3].0, "PUT /:id/items");
        assert_eq!(r[3].3.replies[0].status, 409);
    }

    #[test]
    fn typed_handlers() {
        // Express con genéricos y zod; Fastify con genéricos en la ruta.
        let src = r#"
export const create = async (req: Request<{ id: string }, unknown, CreateOrderBody>, res: Response) => {
  const data = createOrderSchema.parse(req.body);
};
fastify.post<{ Body: { email: string; password: string; remember?: boolean }; Querystring: ListQuery }>(
  '/login',
  async (request, reply) => {
    if (!user) { return reply.code(401).send({ message: 'Invalid credentials' }); }
  },
);
app.post('/orders', async (req: Request, res: Response) => {
  const { items } = await orderSchema.parseAsync(req.body);
});
"#;
        let f = facts(Lang::TypeScript, src);
        let create = f
            .iter()
            .find_map(|f| match &f.data {
                FactData::Operation { name, io, .. } if name == "create" => io.clone(),
                _ => None,
            })
            .expect("create es un handler");
        assert_eq!(names(&create.path), ["id: string"]);
        assert_eq!(
            create.body_type, "CreateOrderBody",
            "el genérico manda sobre el esquema"
        );
        let r = routes(Lang::TypeScript, src);
        let login = &r[0].3;
        assert_eq!(
            names(&login.body),
            ["email: string", "password: string", "remember?: boolean"]
        );
        assert_eq!(login.query_type, "ListQuery");
        assert_eq!(login.replies[0].status, 401);
        assert_eq!(login.replies[0].detail, "Invalid credentials");
        assert_eq!(r[1].3.body_type, "orderSchema");
        assert_eq!(names(&r[1].3.body), ["items"]);
    }

    #[test]
    fn nest_handlers() {
        let src = r#"
@Controller('orders')
export class OrdersController {
  @Post(':id/confirm')
  @HttpCode(200)
  async confirm(@Param('id') id: string, @Body() dto: ConfirmOrderDto, @Query('notify') notify?: boolean) {
    const order = await this.orders.find(id);
    if (!order) throw new NotFoundException('Order not found');
    if (order.total < 20) throw new HttpException('Below minimum', HttpStatus.UNPROCESSABLE_ENTITY);
    return order;
  }
  helper(x: number) { return x; }
}
"#;
        let f = facts(Lang::TypeScript, src);
        let io = |n: &str| {
            f.iter().find_map(|f| match &f.data {
                FactData::Operation { name, io, .. } if name == n => Some(io.clone()),
                _ => None,
            })
        };
        let confirm = io("confirm").flatten().expect("handler de Nest");
        assert_eq!(names(&confirm.path), ["id: string"]);
        assert_eq!(confirm.body_type, "ConfirmOrderDto");
        assert_eq!(names(&confirm.query), ["notify?: boolean"]);
        let replies: Vec<_> = confirm
            .replies
            .iter()
            .map(|r| (r.status, r.detail.as_str()))
            .collect();
        assert_eq!(replies, [(404, "Order not found"), (422, "Below minimum")]);
        assert_eq!(
            io("helper"),
            Some(None),
            "una función cualquiera no es un handler"
        );
    }
}
