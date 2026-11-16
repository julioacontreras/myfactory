//! Hechos de Java.
//!
//! Pensado sobre todo para Spring: entidades JPA (`@Entity`, `@Table`) y DTOs
//! (clases y `record`) con sus campos, Bean Validation en los campos
//! (`@NotNull`, `@Min`...), enums y constantes `static final`. Operaciones:
//! métodos (públicos o no). Guardas: `if` que lanza o responde con un
//! `ResponseEntity` de error. Tablas de valores: `switch`. Datos:
//! repositorios de Spring Data, `EntityManager` y SQL en textos (también en
//! `@Query`). Fuera: `RestTemplate`, `WebClient`, correo y colas (Kafka,
//! Rabbit).

use tree_sitter::Node;

use super::{
    Cx, FactData, Field, NamedValue, access_kind, http_error_status, is_orm_method, is_screaming,
    join_scope, snippet, sql_access, unparen,
};

/// Anotaciones de Bean Validation.
const VALIDATION: &[&str] = &[
    "NotNull",
    "NotBlank",
    "NotEmpty",
    "Size",
    "Min",
    "Max",
    "Email",
    "Pattern",
    "Positive",
    "PositiveOrZero",
    "Negative",
    "NegativeOrZero",
    "Past",
    "PastOrPresent",
    "Future",
    "FutureOrPresent",
    "DecimalMin",
    "DecimalMax",
    "Digits",
    "AssertTrue",
    "AssertFalse",
];

/// Estados HTTP de error por nombre (`HttpStatus.BAD_REQUEST`, `badRequest()`).
const HTTP_NAMES: &[(&str, &str)] = &[
    ("BAD_REQUEST", "400"),
    ("badRequest", "400"),
    ("UNAUTHORIZED", "401"),
    ("FORBIDDEN", "403"),
    ("NOT_FOUND", "404"),
    ("notFound", "404"),
    ("CONFLICT", "409"),
    ("UNPROCESSABLE_ENTITY", "422"),
    ("unprocessableEntity", "422"),
];

pub(super) fn walk(cx: &mut Cx, node: Node, scope: &str, depth: usize) {
    if Cx::deep(depth) {
        return;
    }
    let mut inner: Option<String> = None;
    match node.kind() {
        "class_declaration" | "record_declaration" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_owned())
            {
                class(cx, node, scope, &name);
                inner = Some(join_scope(scope, &name));
            }
        }
        "interface_declaration" => {
            inner = node
                .child_by_field_name("name")
                .map(|n| join_scope(scope, cx.text(n)));
        }
        "enum_declaration" => enum_decl(cx, node, scope),
        "method_declaration" => {
            if let Some(name) = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_owned())
            {
                let public = modifiers(node)
                    .is_some_and(|m| cx.text(m).split_whitespace().any(|w| w == "public"));
                let data = FactData::Operation {
                    name: name.clone(),
                    params: params(cx, node),
                    returns: node
                        .child_by_field_name("type")
                        .map(|t| cx.text(t).to_owned())
                        .unwrap_or_default(),
                    exported: public,
                    http: None,
                    io: None,
                };
                cx.push(node, scope, data);
                inner = Some(join_scope(scope, &name));
            }
        }
        "if_statement" => branch(cx, node, scope),
        "switch_expression" | "switch_statement" => switch(cx, node, scope),
        "method_invocation" => invocation(cx, node, scope),
        "string_literal" => {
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

fn modifiers(n: Node) -> Option<Node> {
    named(n).find(|c| c.kind() == "modifiers")
}

/// Anotaciones de un nodo: (nombre, texto completo).
fn annotations<'a>(cx: &'a Cx, n: Node<'a>) -> Vec<(&'a str, Node<'a>)> {
    modifiers(n)
        .map(|m| {
            named(m)
                .filter(|a| matches!(a.kind(), "annotation" | "marker_annotation"))
                .filter_map(|a| Some((cx.text(a.child_by_field_name("name")?), a)))
                .collect()
        })
        .unwrap_or_default()
}

fn string_text(cx: &Cx, n: Node) -> String {
    let parts: Vec<&str> = named(n)
        .filter(|c| matches!(c.kind(), "string_fragment" | "multiline_string_fragment"))
        .map(|c| cx.text(c))
        .collect();
    parts.concat()
}

fn literal(cx: &Cx, n: Node) -> Option<String> {
    match n.kind() {
        "string_literal" => Some(string_text(cx, n)),
        "decimal_integer_literal"
        | "decimal_floating_point_literal"
        | "hex_integer_literal"
        | "true"
        | "false"
        | "null_literal"
        | "character_literal" => Some(cx.text(n).to_owned()),
        "unary_expression" if named(n).all(|c| c.kind().ends_with("literal")) => {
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
        .filter(|p| matches!(p.kind(), "formal_parameter" | "spread_parameter"))
        .filter_map(|p| {
            Some(Field {
                name: cx.text(p.child_by_field_name("name")?).to_owned(),
                type_hint: p
                    .child_by_field_name("type")
                    .map(|t| cx.text(t).to_owned())
                    .unwrap_or_default(),
                optional: annotations(cx, p).iter().any(|(a, _)| *a == "Nullable"),
            })
        })
        .collect()
}

/// Valor de un argumento con nombre de una anotación (`@Table(name = "x")`).
fn annotation_value(cx: &Cx, a: Node, key: &str) -> Option<String> {
    let args = a.child_by_field_name("arguments")?;
    named(args).find_map(|p| {
        if p.kind() == "element_value_pair"
            && p.child_by_field_name("key")
                .is_some_and(|k| cx.text(k) == key)
        {
            literal(cx, p.child_by_field_name("value")?)
        } else {
            None
        }
    })
}

fn class(cx: &mut Cx, node: Node, scope: &str, name: &str) {
    let anns = annotations(cx, node);
    let orm = anns.iter().any(|(a, _)| {
        matches!(
            *a,
            "Entity" | "Document" | "Embeddable" | "MappedSuperclass"
        )
    });
    let table = anns
        .iter()
        .find(|(a, _)| matches!(*a, "Table" | "Document"))
        .and_then(|(_, a)| {
            annotation_value(cx, *a, "name").or_else(|| annotation_value(cx, *a, "collection"))
        })
        .unwrap_or_default();
    let extends = node
        .child_by_field_name("superclass")
        .map(|s| cx.text(s).trim_start_matches("extends").trim().to_owned())
        .unwrap_or_default();
    let class_scope = join_scope(scope, name);
    let mut fields = Vec::new();
    let mut constants = Vec::new();

    // record Order(String id, BigDecimal total)
    if node.kind() == "record_declaration" {
        fields = params(cx, node);
    }
    if let Some(body) = node.child_by_field_name("body") {
        for f in named(body).filter(|f| f.kind() == "field_declaration") {
            let mods = modifiers(f)
                .map(|m| cx.text(m).to_owned())
                .unwrap_or_default();
            let type_hint = f
                .child_by_field_name("type")
                .map(|t| cx.text(t).to_owned())
                .unwrap_or_default();
            let mut c = f.walk();
            for decl in f.children_by_field_name("declarator", &mut c) {
                let Some(field_name) = decl
                    .child_by_field_name("name")
                    .map(|n| cx.text(n).to_owned())
                else {
                    continue;
                };
                let value = decl.child_by_field_name("value");
                // static final con literal: una constante, no un campo.
                if mods.contains("static") && mods.contains("final") {
                    if let Some(v) = value.and_then(|v| literal(cx, v)) {
                        constants.push(NamedValue {
                            name: field_name,
                            value: v,
                        });
                    }
                    continue;
                }
                // Las dependencias inyectadas no son datos.
                if type_hint.ends_with("Repository")
                    || type_hint.ends_with("Service")
                    || type_hint.ends_with("Template")
                {
                    continue;
                }
                let rules: Vec<String> = annotations(cx, f)
                    .iter()
                    .filter(|(a, _)| VALIDATION.contains(a))
                    .map(|(_, a)| cx.snippet(*a).trim_start_matches('@').to_owned())
                    .collect();
                let optional = !rules.iter().any(|r| {
                    r.starts_with("NotNull")
                        || r.starts_with("NotBlank")
                        || r.starts_with("NotEmpty")
                });
                if !rules.is_empty() {
                    cx.push(
                        f,
                        &class_scope,
                        FactData::Validation {
                            target: field_name.clone(),
                            rules,
                            library: "bean-validation".into(),
                        },
                    );
                }
                fields.push(Field {
                    name: field_name,
                    type_hint: type_hint.clone(),
                    optional,
                });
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
                table,
                fields,
            },
        );
    }
    if !constants.is_empty() && constants.iter().all(|c| is_screaming(&c.name)) {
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
        .filter(|c| c.kind() == "enum_constant")
        .filter_map(|c| {
            Some(NamedValue {
                name: cx.text(c.child_by_field_name("name")?).to_owned(),
                value: c
                    .child_by_field_name("arguments")
                    .map(|a| {
                        named(a)
                            .map(|x| literal_or_snippet(cx, x))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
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

fn http_error(t: &str) -> Option<String> {
    if let Some((_, code)) = HTTP_NAMES.iter().find(|(n, _)| t.contains(n)) {
        return Some((*code).to_owned());
    }
    (t.contains("ResponseEntity") || t.contains("status("))
        .then(|| http_error_status(t).map(str::to_owned))
        .flatten()
}

fn outcome(cx: &Cx, s: Node) -> Option<(&'static str, String)> {
    match s.kind() {
        "throw_statement" => Some((
            "throw",
            named(s).next().map(|e| cx.snippet(e)).unwrap_or_default(),
        )),
        "return_statement" => {
            let t = cx.text(s);
            if let Some(code) = http_error(t) {
                return Some(("http_error", code));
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
    let (Some(cond), Some(cons)) = (
        node.child_by_field_name("condition"),
        node.child_by_field_name("consequence"),
    ) else {
        return;
    };
    let stmts: Vec<Node> = if cons.kind() == "block" {
        named(cons).collect()
    } else {
        vec![cons]
    };
    let found: Vec<(&str, String)> = stmts.iter().filter_map(|s| outcome(cx, *s)).collect();
    let pick = ["throw", "http_error", "return"]
        .iter()
        .find_map(|k| found.iter().find(|(o, _)| o == k));
    if let Some((o, detail)) = pick {
        let data = FactData::Branch {
            condition: snippet(unparen(cx.text(cond))),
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
    for group in named(body) {
        let label = named(group).find(|c| c.kind() == "switch_label").map(|l| {
            named(l)
                .next()
                .map(|v| literal_or_snippet(cx, v))
                .unwrap_or_else(|| "default".into())
        });
        let Some(label) = label else { continue };
        let result = match group.kind() {
            // case "x": return 1;
            "switch_block_statement_group" => named(group).find_map(|s| match s.kind() {
                "return_statement" => named(s).next().and_then(|e| literal(cx, e)),
                "yield_statement" => named(s).next().and_then(|e| literal(cx, e)),
                _ => None,
            }),
            // case "x" -> 1;
            "switch_rule" => named(group)
                .filter(|c| c.kind() != "switch_label")
                .find_map(|e| match e.kind() {
                    "expression_statement" => named(e).next().and_then(|x| literal(cx, x)),
                    _ => literal(cx, e),
                }),
            _ => None,
        };
        if let Some(v) = result {
            values.push(NamedValue {
                name: label,
                value: v,
            });
        }
    }
    if values.len() >= 2 {
        cx.push(
            node,
            scope,
            FactData::Constant {
                name: snippet(unparen(cx.text(cond))),
                source: "switch".into(),
                values,
            },
        );
    }
}

/// Spring Data: findBy..., existsBy..., deleteBy..., save, findAll...
fn is_repository_method(m: &str) -> bool {
    is_orm_method(m)
        || [
            "findBy",
            "findAllBy",
            "existsBy",
            "countBy",
            "deleteBy",
            "removeBy",
            "getBy",
            "readBy",
            "saveAll",
            "deleteAll",
            "findAll",
        ]
        .iter()
        .any(|p| m.starts_with(p))
}

fn invocation(cx: &mut Cx, node: Node, scope: &str) {
    let Some(method) = node
        .child_by_field_name("name")
        .map(|n| cx.text(n).to_owned())
    else {
        return;
    };
    let Some(obj) = node.child_by_field_name("object") else {
        return;
    };
    let object = cx.text(obj).to_owned();
    let last = object.rsplit('.').next().unwrap_or(&object).to_owned();
    let lower = last.to_ascii_lowercase();
    let args: Vec<Node> = node
        .child_by_field_name("arguments")
        .map(|a| named(a).collect())
        .unwrap_or_default();
    let ext = |cx: &mut Cx, target: String, m: String, via: &str| {
        cx.push(
            node,
            scope,
            FactData::ExternalCall {
                target,
                method: m,
                via: via.into(),
            },
        )
    };

    // orderRepository.findById(id)
    if obj.kind() == "identifier" || obj.kind() == "field_access" {
        if let Some(stem) = lower
            .strip_suffix("repository")
            .or_else(|| lower.strip_suffix("repo"))
            .filter(|s| !s.is_empty())
            && is_repository_method(&method)
        {
            let entity = last[..stem.len()].to_owned();
            cx.push(
                node,
                scope,
                FactData::DataAccess {
                    entity,
                    operation: access_kind(&method).into(),
                    via: "spring-data".into(),
                },
            );
            return;
        }
        // entityManager.persist(o) / find(Order.class, id)
        if lower.contains("entitymanager") || lower == "em" {
            let op = match method.as_str() {
                "persist" | "merge" => "write",
                "remove" => "delete",
                "find" | "createQuery" | "getReference" => "read",
                _ => return,
            };
            let entity = args
                .iter()
                .find(|a| a.kind() == "class_literal")
                .map(|a| cx.text(*a).trim_end_matches(".class").to_owned())
                .unwrap_or_default();
            cx.push(
                node,
                scope,
                FactData::DataAccess {
                    entity,
                    operation: op.into(),
                    via: "jpa".into(),
                },
            );
            return;
        }
    }
    let target = || {
        args.first()
            .map(|a| literal_or_snippet(cx, *a))
            .unwrap_or_default()
    };
    if lower.contains("resttemplate") || lower.contains("restclient") || lower.contains("webclient")
    {
        let verb = ["get", "post", "put", "patch", "delete", "exchange"]
            .into_iter()
            .find(|v| method.to_ascii_lowercase().starts_with(v));
        if let Some(v) = verb {
            let t = target();
            ext(
                cx,
                t,
                if v == "exchange" {
                    String::new()
                } else {
                    v.to_uppercase()
                },
                "http",
            );
        }
        return;
    }
    if lower.contains("mailsender") && method == "send" {
        ext(cx, "mail".into(), String::new(), "mail");
    } else if (lower.contains("kafkatemplate") && method == "send")
        || (lower.contains("rabbittemplate") && method.starts_with("convertAndSend"))
    {
        let t = target();
        ext(cx, t, String::new(), "queue");
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Fact, FactData, extract};
    use crate::analysis::parse::Lang;

    fn facts(src: &str) -> Vec<Fact> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_java::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        extract(Lang::Java, tree.root_node(), src.as_bytes())
    }

    fn of<'a>(facts: &'a [Fact], kind: &str) -> Vec<&'a Fact> {
        facts.iter().filter(|f| f.data.kind() == kind).collect()
    }

    const SRC: &str = r#"
@Entity
@Table(name = "orders")
public class Order {
    public static final int MIN_ORDER = 20;
    @NotNull @Min(1) private BigDecimal total;
    private String note;
}

public record OrderIn(String email, int qty) {}

public enum Tier { GOLD("gold"), VIP("vip") }

@RestController
public class OrderController {
    private final OrderRepository orderRepository;

    @PostMapping("/orders/{id}/confirm")
    public ResponseEntity<Order> confirm(@PathVariable Long id) {
        if (order.getTotal().compareTo(MIN) < 0) { throw new BelowMinimumException("min"); }
        if (user == null) return ResponseEntity.status(HttpStatus.FORBIDDEN).build();
        Order o = orderRepository.findById(id).orElseThrow();
        orderRepository.save(o);
        restTemplate.postForObject("https://pay.example.com/charge", o, Void.class);
        kafkaTemplate.send("orders", o);
        return ResponseEntity.ok(o);
    }

    @Query("SELECT o FROM orders o WHERE o.status = 'draft'")
    List<Order> drafts();

    private double rate(String tier) {
        switch (tier) {
            case "gold": return 0.1;
            case "vip": return 0.15;
            default: return 0;
        }
    }
}
"#;

    #[test]
    fn types_validation_and_constants() {
        let f = facts(SRC);
        let types: Vec<String> = of(&f, "type")
            .iter()
            .map(|t| match &t.data {
                FactData::Type {
                    name,
                    source,
                    table,
                    fields,
                    ..
                } => format!("{name}:{source}:{table}:{}", fields.len()),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(types, ["Order:orm_model:orders:2", "OrderIn:class::2"]);
        let FactData::Type { fields, .. } = &of(&f, "type")[0].data else {
            unreachable!()
        };
        assert!(!fields[0].optional, "@NotNull");
        assert!(fields[1].optional);
        let FactData::Validation { target, rules, .. } = &of(&f, "validation")[0].data else {
            unreachable!()
        };
        assert_eq!(
            (target.as_str(), rules.clone()),
            ("total", vec!["NotNull".to_owned(), "Min(1)".to_owned()])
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
        assert_eq!(
            c,
            ["Order:class_constants:1", "Tier:enum:2", "tier:switch:3"]
        );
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
                ("drafts".into(), false),
                ("rate".into(), false)
            ]
        );
        let b: Vec<String> = of(&f, "branch")
            .iter()
            .map(|b| match &b.data {
                FactData::Branch {
                    outcome, detail, ..
                } => format!("{outcome}|{detail}"),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            b,
            ["throw|new BelowMinimumException(\"min\")", "http_error|403"]
        );
        assert_eq!(of(&f, "branch")[0].scope, "OrderController.confirm");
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
                "order:read:spring-data",
                "order:write:spring-data",
                "orders:read:sql"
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
            ["http:POST:https://pay.example.com/charge", "queue::orders"]
        );
    }
}
