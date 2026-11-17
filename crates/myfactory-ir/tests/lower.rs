//! La IR del ejemplo de la tienda (`myfactory-rules/tests/fixtures/shop`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use myfactory_ir::*;
use myfactory_rules::RuleSet;
use serde_json::Value;

fn files() -> BTreeMap<String, String> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../myfactory-rules/tests/fixtures/shop/rules");
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect()
}

fn shop() -> Ir {
    let (set, issues) = RuleSet::parse(&files());
    assert!(issues.is_empty(), "{issues:?}");
    lower("order-service", &set).unwrap()
}

/// La IR tras cambiar un fichero del ejemplo.
fn with(file: &str, edit: impl FnOnce(&mut Value)) -> Result<Ir, Vec<myfactory_rules::Issue>> {
    let mut f = files();
    let mut v: Value = serde_json::from_str(&f[file]).unwrap();
    edit(&mut v);
    f.insert(file.into(), v.to_string());
    let (set, issues) = RuleSet::parse(&f);
    assert!(issues.is_empty(), "{issues:?}");
    lower("order-service", &set)
}

#[test]
fn types_and_enums() {
    let ir = shop();
    assert_eq!(ir.service, "OrderService");
    assert_eq!(ir.proto_package, "order_service.v1");
    let order = ir.type_def("order").unwrap();
    assert_eq!(order.name, "Order");
    let f = |n: &str| order.field(n).unwrap();
    assert_eq!(f("total").ty, IrType::Decimal);
    assert!(!f("total").optional);
    assert!(f("discount").optional);
    assert_eq!(f("status").ty, IrType::Enum("OrderStatus".into()));
    assert_eq!(f("customer").ty, IrType::Ref("customer".into()));
    assert!(f("customer").optional, "los ref siempre pueden faltar");
    assert_eq!(
        f("lines").ty,
        IrType::List(Box::new(IrType::Ref("order_line".into())))
    );
    assert_eq!(
        ir.enum_def("CustomerTier").unwrap().values,
        ["basic", "gold", "vip"]
    );
}

#[test]
fn rules_are_typed() {
    let ir = shop();
    let r = |id: &str| ir.rules.iter().find(|r| r.id == id).unwrap();
    // R-001: order.total = sum(order.lines.amount) - order.discount
    let r1 = r("R-001");
    assert_eq!(r1.fn_name, "r_001");
    assert_eq!(r1.params, ["order"]);
    let RuleBody::Derivation { value, .. } = &r1.body else {
        panic!()
    };
    assert_eq!(value.ty, IrType::Decimal);
    let ExprKind::Arith(ArithOp::Sub, sum, _) = &value.kind else {
        panic!("{value:?}")
    };
    let ExprKind::Call(Builtin::Sum, args) = &sum.kind else {
        panic!()
    };
    assert_eq!(
        args[0].ty,
        IrType::List(Box::new(IrType::Decimal)),
        "ruta a través de una lista"
    );
    // R-002: prohibición que compara dos importes de dos términos.
    let r2 = r("R-002");
    assert_eq!(r2.params, ["order", "settings"]);
    let RuleBody::Condition(c) = &r2.body else {
        panic!()
    };
    assert!(matches!(c.kind, ExprKind::Compare(CmpOp::Lt, _, _)));
    // R-003: count(order.lines) >= 1
    let RuleBody::Condition(c) = &r("R-003").body else {
        panic!()
    };
    let ExprKind::Compare(_, count, _) = &c.kind else {
        panic!()
    };
    assert_eq!(count.ty, IrType::Integer);
}

#[test]
fn decisions_and_operations() {
    let ir = shop();
    let d = &ir.decisions[0];
    assert_eq!(
        (d.fn_name.as_str(), d.output_type.as_str()),
        ("d_001", "D001Output")
    );
    assert_eq!(d.params, ["order"]);
    assert_eq!(d.inputs[0].1.ty, IrType::Enum("CustomerTier".into()));
    assert_eq!(d.rows.len(), 4);
    assert!(
        matches!(&d.rows[1].cells[0], TCell::Tests { negated: false, tests } if tests.len() == 2)
    );
    let op = ir
        .operations
        .iter()
        .find(|o| o.id == "ConfirmOrder")
        .unwrap();
    assert_eq!(op.fn_name, "confirm_order");
    assert_eq!(
        op.errors,
        [
            "ORDER_NOT_FOUND",
            "ORDER_BELOW_MINIMUM",
            "ORDER_WITHOUT_LINES"
        ]
    );
    let e = &ir.errors[1];
    assert_eq!(
        (e.id.as_str(), e.name.as_str()),
        ("ORDER_BELOW_MINIMUM", "OrderBelowMinimum")
    );
}

#[test]
fn cases_for_decisions_and_rules() {
    let ir = shop();
    let of = |s: &str| {
        ir.cases
            .iter()
            .filter(|c| c.subject == s)
            .cloned()
            .collect::<Vec<_>>()
    };
    let d = of("D-001");
    assert_eq!(d.len(), 4, "{d:#?}");
    // Fila 2: gold y menos de 100 → 0.05.
    assert_eq!(d[1].name, "d_001_row_2");
    assert_eq!(
        d[1].inputs,
        [
            ("order.customer.tier".to_owned(), Lit::String("gold".into())),
            ("order.lines.amount".to_owned(), Lit::Number("99".into()))
        ]
    );
    assert_eq!(
        d[1].expected,
        Expected::Row(Some(vec![Lit::Number("0.05".into())]))
    );
    assert_eq!(
        d[3].expected,
        Expected::Row(Some(vec![Lit::Number("0.15".into())]))
    );
    // R-002 (prohibición): total < mínimo (20) incumple; 20 y 21 cumplen.
    let r = of("R-002");
    let holds: Vec<(Lit, Expected)> = r
        .iter()
        .map(|c| (c.inputs[0].1.clone(), c.expected.clone()))
        .collect();
    assert_eq!(
        holds,
        [
            (Lit::Number("19".into()), Expected::Holds(false)),
            (Lit::Number("20".into()), Expected::Holds(true)),
            (Lit::Number("21".into()), Expected::Holds(true)),
        ]
    );
    assert_eq!(
        r[0].inputs[1],
        (
            "settings.min_order_amount".to_owned(),
            Lit::Number("20".into())
        )
    );
}

#[test]
fn type_errors_are_reported_with_their_path() {
    let err = |file: &str, edit: fn(&mut Value)| -> Vec<String> {
        with(file, edit)
            .unwrap_err()
            .iter()
            .map(|i| format!("{} {}", i.path, i.message))
            .collect()
    };
    let e = err("rules.json", |v| {
        v["rules"][1]["condition"] = "order.total < \"x\"".into()
    });
    assert!(
        e.iter().any(
            |m| m.starts_with("rules[1].condition") && m.contains("compara decimal con string")
        ),
        "{e:?}"
    );
    let e = err("rules.json", |v| {
        v["rules"][2]["condition"] = "sum(order.total) > 1".into()
    });
    assert!(
        e.iter()
            .any(|m| m.contains("sum() necesita una lista de números")),
        "{e:?}"
    );
    let e = err("rules.json", |v| {
        v["rules"][1]["condition"] = "order.status = \"shipped\"".into()
    });
    assert!(
        e.iter()
            .any(|m| m.contains("`shipped` no es un valor de OrderStatus")),
        "{e:?}"
    );
    let e = err("rules.json", |v| {
        v["rules"][1]["condition"] = "order.total + 1".into()
    });
    assert!(
        e.iter().any(|m| m.contains("una condición es booleana")),
        "{e:?}"
    );
    let e = err("rules.json", |v| {
        v["rules"][0]["value"] = "order.customer.email".into()
    });
    assert!(
        e.iter().any(|m| m.starts_with("rules[0].value")
            && m.contains("calcula string para un atributo decimal")),
        "{e:?}"
    );
    let e = err("decisions.json", |v| {
        v["decisions"][0]["rows"][0]["outputs"][0] = "\"cero\"".into()
    });
    assert!(
        e.iter()
            .any(|m| m.starts_with("decisions[0].rows[0].outputs[0]")),
        "{e:?}"
    );
    // `type_issues` da lo mismo, para validar antes de aprobar.
    let (set, _) = RuleSet::parse(&files());
    assert!(type_issues("order-service", &set).is_empty());
}

#[test]
fn durations_follow_feel() {
    // Fecha + número * duración, y la resta de dos fechas comparada con una duración.
    let ir = with("vocabulary.json", |v| {
        v["terms"][3]["attributes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"id": "grace_days", "type": "integer", "required": true}));
    })
    .unwrap();
    assert!(!ir.rules.is_empty());
    let ok = with("rules.json", |v| {
        v["rules"][1]["condition"] = "now() - order.created_at > 2 * duration(\"P1D\")".into();
        v["rules"][1]["terms"] = serde_json::json!(["order.created_at"]);
    });
    assert!(ok.is_ok(), "{:?}", ok.err());
    let e = with("rules.json", |v| {
        v["rules"][1]["condition"] = "order.created_at * 2 > 1".into()
    })
    .unwrap_err();
    assert!(
        e[0].message.contains("operación entre datetime y integer"),
        "{e:?}"
    );
}

#[test]
fn in_needs_a_list_attribute() {
    let e = with("rules.json", |v| {
        v["rules"][1]["condition"] = "\"x\" in order.customer.email".into()
    })
    .unwrap_err();
    assert!(
        e[0].message
            .contains("`order.customer.email` no es una lista")
            && e[0].message.contains("many: true"),
        "{e:?}"
    );
}

#[test]
fn flow_of_confirm_order() {
    let ir = shop();
    let op = ir
        .operations
        .iter()
        .find(|o| o.id == "ConfirmOrder")
        .unwrap();
    let flow = op.flow.as_ref().expect("tiene flujo");
    assert_eq!(flow.request.name, "ConfirmOrderRequest");
    let names: Vec<&str> = flow.vars.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["order", "settings", "discount"]);
    assert!(
        matches!(&flow.steps[0], StepIr::Load { by: LoadBy::Key(_), error: Some(e), .. } if e == "OrderNotFound")
    );
    assert!(matches!(
        &flow.steps[1],
        StepIr::Load {
            by: LoadBy::Single,
            ..
        }
    ));
    assert!(
        matches!(&flow.steps[2], StepIr::Check { rule_fn, args, error } if rule_fn == "r_003" && args == &["order"] && error == "OrderWithoutLines")
    );
    assert!(
        matches!(&flow.steps[5], StepIr::Derive { var, field, .. } if var == "order" && field.name == "total")
    );
    assert!(matches!(&flow.steps[6], StepIr::Check { args, .. } if args == &["order", "settings"]));
    assert!(
        matches!(flow.steps.last(), Some(StepIr::Return { fields }) if matches!(&fields[0].1, ReturnValue::Var(v) if v == "order"))
    );
    // GetOrder también; el evento, no.
    assert!(
        ir.operations
            .iter()
            .find(|o| o.id == "GetOrder")
            .unwrap()
            .flow
            .is_some()
    );
    assert!(
        ir.operations
            .iter()
            .find(|o| o.id == "OrderConfirmed")
            .unwrap()
            .flow
            .is_none()
    );
}

fn flow_issue(edit: impl FnOnce(&mut Value)) -> String {
    let issues = with("operations.json", |v| edit(&mut v["operations"][0]["flow"])).unwrap_err();
    issues
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn flow_type_errors() {
    // Una variable que no existe.
    let e = flow_issue(|f| f[7]["value"] = "customer.tier".into());
    assert!(e.contains("`customer` no es una variable del flujo"), "{e}");
    // Un valor de otro tipo.
    let e = flow_issue(|f| f[7]["value"] = "order.total".into());
    assert!(e.contains("`order.status` es"), "{e}");
    // Un valor que no está en el enum.
    let e = flow_issue(|f| f[7]["value"] = "\"shipped\"".into());
    assert!(e.contains("`order.status`"), "{e}");
    // La regla necesita `settings` y no está cargado.
    let e = flow_issue(|f| {
        f.as_array_mut().unwrap().remove(1);
    });
    assert!(e.contains("usa `settings` y no hay una variable"), "{e}");
    // Una clave que no es texto.
    let e = flow_issue(|f| f[0]["key"] = "1".into());
    assert!(e.contains("una clave es texto"), "{e}");
}

/// La vista para personas: tipos con nombre, reglas como expresiones,
/// flujos en pseudocódigo y el origen de cada cosa en el legacy.
#[test]
fn readable_view() {
    let (set, _) = RuleSet::parse(&files());
    let ir = lower("order-service", &set).unwrap();
    let v = view::view(&ir, &set);
    let order = v["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["term"] == "order")
        .unwrap();
    assert_eq!(order["name"], "Order");
    let lines = order["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "lines")
        .unwrap();
    assert_eq!(lines["type"], "[OrderLine]");
    assert!(order["origin"].as_str().unwrap().starts_with("legacy/"));

    let r002 = v["rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "R-002")
        .unwrap();
    assert_eq!(r002["expr"], "order.total < settings.min_order_amount");
    assert_eq!(r002["type"], "booleano");

    let confirm = v["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"] == "ConfirmOrder")
        .unwrap();
    let steps: Vec<&str> = confirm["flow"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    assert_eq!(
        steps[0],
        "order ← cargar order por clave input.order_id (si no: OrderNotFound)"
    );
    assert!(steps.iter().any(|s| s.starts_with("comprobar r_002(")));
    assert_eq!(*steps.last().unwrap(), "responder {order: order}");
    assert_eq!(confirm["generated"], true);
    assert!(v["tests"].as_u64().unwrap() > 0);
}
