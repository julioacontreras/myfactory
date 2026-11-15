//! Hechos de JavaScript y TypeScript.
//!
//! Tipos: clases con campos, interfaces, tipos objeto y enums. Operaciones:
//! funciones, métodos y funciones flecha con nombre. Validación: Zod, Joi,
//! Yup y decoradores de class-validator. Datos: Prisma, ORMs con modelos en
//! PascalCase (Sequelize, Mongoose, TypeORM) y repositorios. Fuera: fetch,
//! axios y correo.

use tree_sitter::Node;

use super::{
    Cx, FactData, Field, NamedValue, access_kind, http_error_status, is_orm_method, is_pascal,
    is_screaming, join_scope, snippet, sql_access, unparen,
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
        "variable_declarator" => inner = variable(cx, node, scope),
        "if_statement" => branch(cx, node, scope),
        "switch_statement" => switch(cx, node, scope),
        "call_expression" => call(cx, node, scope),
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
}
