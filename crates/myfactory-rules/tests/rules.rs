//! Validación y generación del .proto sobre un ejemplo completo
//! (`tests/fixtures/shop/rules/`): una tienda con pedidos, una regla de
//! importe mínimo y una tabla de descuentos.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use myfactory_rules::{Options, Report, RuleSet, Severity, proto, validate};
use serde_json::Value;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/shop/rules")
}

fn fixture_files() -> BTreeMap<String, String> {
    std::fs::read_dir(fixture_dir())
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

/// Valida el ejemplo después de cambiar un fichero con `edit`.
fn check_with(file: &str, edit: impl FnOnce(&mut Value)) -> Report {
    check_files_with(file, edit, &Options::default())
}

fn check_files_with(file: &str, edit: impl FnOnce(&mut Value), opts: &Options) -> Report {
    let mut files = fixture_files();
    let mut v: Value = serde_json::from_str(&files[file]).unwrap();
    edit(&mut v);
    files.insert(file.to_owned(), v.to_string());
    let (set, mut issues) = RuleSet::parse(&files);
    let mut report = validate(&set, opts);
    issues.append(&mut report.issues);
    Report { issues }
}

/// Algún error en `file` cuya ruta empieza por `path` y cuyo mensaje
/// contiene `msg`.
fn has_error(report: &Report, file: &str, path: &str, msg: &str) -> bool {
    report
        .errors()
        .any(|i| i.file == file && i.path.starts_with(path) && i.message.contains(msg))
}

#[test]
fn fixture_is_valid() {
    let (set, issues) = RuleSet::load_dir(&fixture_dir()).unwrap();
    assert!(issues.is_empty(), "{issues:?}");
    let report = validate(&set, &Options::default());
    assert!(report.is_valid(), "{report}");
    assert_eq!(report.warnings().count(), 0, "{report}");
}

#[test]
fn round_trip_keeps_content() {
    let (set, _) = RuleSet::load_dir(&fixture_dir()).unwrap();
    let (again, issues) = RuleSet::parse(&set.to_files());
    assert!(issues.is_empty());
    assert_eq!(set, again);
}

#[test]
fn unknown_fields_are_rejected() {
    // Nadie puede colar el código del legacy en un campo extra.
    let r = check_with("rules.json", |v| {
        v["rules"][1]["snippet"] = "if ($order->total < MIN) throw ...".into();
    });
    assert!(
        has_error(&r, "rules.json", "", "unknown field `snippet`"),
        "{r}"
    );
}

#[test]
fn code_in_statement_is_rejected() {
    let r = check_with("rules.json", |v| {
        v["rules"][1]["statement"] =
            "Si $order->total < config('shop.min') se lanza una excepción".into();
    });
    assert!(
        has_error(&r, "rules.json", "rules[1].statement", "looks like code"),
        "{r}"
    );
}

#[test]
fn condition_must_be_feel_over_vocabulary() {
    let r = check_with("rules.json", |v| {
        v["rules"][1]["condition"] = "order.total == settings.min".into();
    });
    assert!(
        has_error(
            &r,
            "rules.json",
            "rules[1].condition",
            "invalid expression"
        ),
        "{r}"
    );

    let r = check_with("rules.json", |v| {
        v["rules"][1]["condition"] = "order.amount < shop_config.min".into();
    });
    assert!(
        has_error(
            &r,
            "rules.json",
            "rules[1].condition",
            "has no attribute `amount`"
        ),
        "{r}"
    );
    assert!(
        has_error(
            &r,
            "rules.json",
            "rules[1].condition",
            "`shop_config` is not a vocabulary term"
        ),
        "{r}"
    );

    // A través de un `ref`: order.customer.tier existe, order.customer.name no.
    let r = check_with("rules.json", |v| {
        v["rules"][1]["condition"] = "order.customer.name = \"x\"".into();
    });
    assert!(
        has_error(
            &r,
            "rules.json",
            "rules[1].condition",
            "`customer` has no attribute `name`"
        ),
        "{r}"
    );
}

#[test]
fn rule_kind_shape() {
    let r = check_with("rules.json", |v| {
        v["rules"][1].as_object_mut().unwrap().remove("condition");
    });
    assert!(
        has_error(&r, "rules.json", "rules[1]", "needs `condition`"),
        "{r}"
    );

    let r = check_with("rules.json", |v| {
        v["rules"][0]["target"] = "order".into();
    });
    assert!(
        has_error(&r, "rules.json", "rules[0].target", "is a term"),
        "{r}"
    );
}

#[test]
fn provenance_rules() {
    let r = check_with("rules.json", |v| {
        v["rules"][1]["confidence"] = "low".into();
    });
    assert!(
        has_error(&r, "rules.json", "rules[1].status", "needs_review"),
        "{r}"
    );

    let r = check_with("rules.json", |v| {
        v["rules"][1]["trace"] =
            serde_json::json!([{ "file": "src/OrderController.php", "line": 3 }]);
    });
    assert!(
        has_error(
            &r,
            "rules.json",
            "rules[1].trace[0]",
            "is not a file of legacy"
        ),
        "{r}"
    );

    let r = check_with("rules.json", |v| {
        v["rules"][1]["trace"] =
            serde_json::json!([{ "file": "legacy/tienda/../../etc/passwd", "line": 3 }]);
    });
    assert!(
        has_error(
            &r,
            "rules.json",
            "rules[1].trace[0]",
            "is not a file of legacy"
        ),
        "{r}"
    );

    let r = check_with("rules.json", |v| {
        v["rules"][1]["trace"] = serde_json::json!([]);
    });
    assert!(
        has_error(&r, "rules.json", "rules[1].trace", "missing the source"),
        "{r}"
    );

    // Una persona puede escribir una regla sin origen.
    let r = check_with("rules.json", |v| {
        v["rules"][1]["trace"] = serde_json::json!([]);
        v["rules"][1]["status"] = "edited".into();
    });
    assert!(r.is_valid(), "{r}");
}

#[test]
fn ids_are_checked() {
    let r = check_with("rules.json", |v| {
        v["rules"][2]["id"] = "R-002".into();
    });
    assert!(has_error(&r, "rules.json", "rules[2]", "duplicate"), "{r}");

    let r = check_with("operations.json", |v| {
        v["operations"][0]["id"] = "confirm_order".into();
    });
    assert!(
        has_error(&r, "operations.json", "operations[0].id", "PascalCase"),
        "{r}"
    );
}

#[test]
fn overlapping_rows_in_unique_table() {
    let r = check_with("decisions.json", |v| {
        // "gold" con < 200 se solapa con "gold" con >= 100 (fila 2).
        v["decisions"][0]["rows"][1]["inputs"][1] = "< 200".into();
    });
    assert!(
        has_error(
            &r,
            "decisions.json",
            "decisions[0].rows[2]",
            "overlaps with row 1"
        ),
        "{r}"
    );

    // Con `first`, solaparse está permitido.
    let r = check_with("decisions.json", |v| {
        v["decisions"][0]["rows"][1]["inputs"][1] = "< 200".into();
        v["decisions"][0]["hit_policy"] = "first".into();
    });
    assert!(r.is_valid(), "{r}");
}

#[test]
fn decision_cells_match_column_types() {
    let r = check_with("decisions.json", |v| {
        v["decisions"][0]["rows"][1]["inputs"][1] = "< \"cien\"".into();
    });
    assert!(
        has_error(
            &r,
            "decisions.json",
            "decisions[0].rows[1].inputs[1]",
            "is not of the type"
        ),
        "{r}"
    );

    let r = check_with("decisions.json", |v| {
        v["decisions"][0]["rows"][0]["inputs"] = serde_json::json!(["\"basic\""]);
    });
    assert!(
        has_error(
            &r,
            "decisions.json",
            "decisions[0].rows[0]",
            "1 input cells"
        ),
        "{r}"
    );
}

#[test]
fn cross_references() {
    let r = check_with("operations.json", |v| {
        v["operations"][0]["rules"] = serde_json::json!(["R-001", "R-002", "R-003", "R-404"]);
        v["operations"][0]["writes"] = serde_json::json!(["invoice"]);
    });
    assert!(
        has_error(
            &r,
            "operations.json",
            "operations[0].rules",
            "`R-404` does not exist"
        ),
        "{r}"
    );
    assert!(
        has_error(
            &r,
            "operations.json",
            "operations[0].writes",
            "`invoice` is not a vocabulary term"
        ),
        "{r}"
    );

    let r = check_with("rules.json", |v| {
        v["rules"][1]["applies_to"] = serde_json::json!(["CancelOrder"]);
    });
    assert!(
        has_error(
            &r,
            "rules.json",
            "rules[1].applies_to",
            "`CancelOrder` does not exist"
        ),
        "{r}"
    );

    // La operación lista R-002 pero R-002 ya no dice que se aplica en ella.
    let r = check_with("rules.json", |v| {
        v["rules"][1]["applies_to"] = serde_json::json!([]);
    });
    assert!(r.is_valid(), "{r}");
    assert!(
        r.warnings().any(|i| i.file == "operations.json"
            && i.message.contains("`R-002` does not list `ConfirmOrder`")),
        "{r}"
    );
}

#[test]
fn forbidden_legacy_names() {
    let opts = Options {
        forbidden_words: vec!["Laravel".into(), "Eloquent".into()],
    };
    let r = check_files_with(
        "vocabulary.json",
        |v| v["terms"][1]["description"] = "Modelo Eloquent del pedido.".into(),
        &opts,
    );
    assert!(
        has_error(&r, "vocabulary.json", "terms[1].description", "`eloquent`"),
        "{r}"
    );

    // Palabras enteras: `vue` no salta en "devuelve", pero un id
    // `GetOrderRepository` sí contiene la palabra `repository`.
    let opts = Options {
        forbidden_words: vec!["vue".into(), "repository".into()],
    };
    let r = check_files_with(
        "vocabulary.json",
        |v| v["terms"][1]["description"] = "Lo que devuelve la tienda.".into(),
        &opts,
    );
    assert!(r.is_valid(), "{r}");
    let r = check_files_with(
        "operations.json",
        |v| v["operations"][1]["id"] = "GetOrderRepository".into(),
        &opts,
    );
    assert!(
        has_error(&r, "operations.json", "operations[1].id", "`repository`"),
        "{r}"
    );
}

#[test]
fn missing_vocabulary_and_unknown_files() {
    let mut files = fixture_files();
    files.remove("vocabulary.json");
    files.insert("code.json".into(), "{}".into());
    let (set, issues) = RuleSet::parse(&files);
    assert!(
        issues
            .iter()
            .any(|i| i.file == "code.json" && i.severity == Severity::Error)
    );
    let r = validate(&set, &Options::default());
    assert!(has_error(&r, "vocabulary.json", "", "missing"), "{r}");
}

// ---------------------------------------------------------------------
// .proto

fn shop_proto() -> String {
    let (set, _) = RuleSet::load_dir(&fixture_dir()).unwrap();
    proto::generate("order-service", &set).unwrap()
}

#[test]
fn proto_has_service_messages_and_errors() {
    let p = shop_proto();
    assert!(p.contains("package order_service.v1;"), "{p}");
    assert!(p.contains("service OrderService {"), "{p}");
    assert!(
        p.contains("rpc ConfirmOrder(ConfirmOrderRequest) returns (ConfirmOrderResponse);"),
        "{p}"
    );
    assert!(p.contains("// Reglas: R-001, R-002, R-003. Decisiones: D-001. Errores: ORDER_NOT_FOUND, ORDER_BELOW_MINIMUM, ORDER_WITHOUT_LINES."), "{p}");
    assert!(
        p.contains("rpc GetOrder(GetOrderRequest) returns (GetOrderResponse);"),
        "{p}"
    );
    // El evento es un mensaje, no un rpc.
    assert!(p.contains("message OrderConfirmed {"), "{p}");
    assert!(!p.contains("rpc OrderConfirmed"), "{p}");
    // Términos alcanzados por ref, con su enum dentro.
    for m in [
        "message Order {",
        "message Customer {",
        "message OrderLine {",
    ] {
        assert!(p.contains(m), "falta {m}:\n{p}");
    }
    assert!(
        !p.contains("message Settings"),
        "settings no lo alcanza ningún campo:\n{p}"
    );
    assert!(p.contains("    STATUS_CONFIRMED = 2;"), "{p}");
    assert!(p.contains("  repeated OrderLine lines = 2;"), "{p}");
    assert!(p.contains("  optional string discount = 4;"), "{p}");
    assert!(
        p.contains("  google.protobuf.Timestamp created_at = 6;"),
        "{p}"
    );
    assert!(
        p.contains("import \"google/protobuf/timestamp.proto\";"),
        "{p}"
    );
    assert!(p.contains("  ORDER_BELOW_MINIMUM = 2;"), "{p}");
}

#[test]
fn a_secret_attribute_stays_out_of_the_proto() {
    let (mut set, _) = RuleSet::load_dir(&fixture_dir()).unwrap();
    let voc = set.vocabulary.as_mut().unwrap();
    let customer = voc.terms.iter_mut().find(|t| t.id == "customer").unwrap();
    let mut secret = customer.attributes[0].clone();
    secret.id = "password_hash".into();
    secret.value_type = myfactory_rules::ValueType::String;
    secret.secret = true;
    customer.attributes.insert(1, secret);
    let p = proto::generate("order-service", &set).unwrap();
    let customer = p.split("message Customer {").nth(1).unwrap();
    let customer = customer.split("\n}\n").next().unwrap();
    assert!(!customer.contains("password_hash"), "{customer}");
    // Los campos (no los valores del enum) conservan su número: el secreto
    // deja el hueco del 2.
    let numbers: Vec<&str> = customer
        .lines()
        .filter(|l| l.starts_with("  ") && !l.starts_with("   ") && l.ends_with(';'))
        .filter_map(|l| l.rsplit(" = ").next())
        .collect();
    assert!(numbers.contains(&"1;"), "{customer}");
    assert!(numbers.contains(&"3;"), "{customer}");
    assert!(!numbers.contains(&"2;"), "{customer}");
}

#[test]
fn proto_is_deterministic() {
    assert_eq!(shop_proto(), shop_proto());
}

#[test]
fn proto_compiles_with_protoc() {
    protoc_accepts(&shop_proto());
}

/// Una operación que se llama como el mensaje de otra (`ConfirmOrder` y
/// `ConfirmOrderRequest`): dentro del servicio ese nombre es la rpc, así que
/// el mensaje va con su nombre completo.
#[test]
fn an_operation_named_like_the_request_of_another() {
    let mut files = fixture_files();
    let mut ops: Value = serde_json::from_str(&files["operations.json"]).unwrap();
    let list = ops["operations"].as_array_mut().unwrap();
    let mut twin = list
        .iter()
        .find(|o| o["id"] == "ConfirmOrder")
        .expect("la operación ConfirmOrder del ejemplo")
        .clone();
    twin["id"] = "ConfirmOrderRequest".into();
    list.push(twin);
    files.insert("operations.json".into(), ops.to_string());
    let (set, issues) = RuleSet::parse(&files);
    assert!(issues.is_empty(), "{issues:?}");
    let p = proto::generate("order-service", &set).unwrap();
    assert!(
        p.contains(
            "  rpc ConfirmOrder(.order_service.v1.ConfirmOrderRequest) returns (ConfirmOrderResponse);"
        ),
        "{p}"
    );
    assert!(
        p.contains(
            "  rpc ConfirmOrderRequest(ConfirmOrderRequestRequest) returns (ConfirmOrderRequestResponse);"
        ),
        "{p}"
    );
    protoc_accepts(&p);
}

fn protoc_accepts(proto: &str) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("order_service.proto");
    std::fs::write(&file, proto).unwrap();
    let protoc = protoc_bin_vendored::protoc_bin_path().unwrap();
    let include = protoc_bin_vendored::include_path().unwrap();
    let out = std::process::Command::new(protoc)
        .arg(format!("-I{}", dir.path().display()))
        .arg(format!("-I{}", include.display()))
        .arg(format!(
            "--descriptor_set_out={}",
            dir.path().join("out.pb").display()
        ))
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "protoc:\n{}\n{}",
        String::from_utf8_lossy(&out.stderr),
        proto
    );
}

#[test]
fn proto_refuses_invalid_rules_and_public_only() {
    let mut files = fixture_files();
    let mut ops: Value = serde_json::from_str(&files["operations.json"]).unwrap();
    for o in ops["operations"].as_array_mut().unwrap() {
        o["exposure"] = "public".into();
    }
    files.insert("operations.json".into(), ops.to_string());
    let (set, _) = RuleSet::parse(&files);
    assert!(matches!(
        proto::generate("order-service", &set),
        Err(proto::ProtoError::NoOperations)
    ));

    let (set, _) = RuleSet::load_dir(Path::new(&fixture_dir())).unwrap();
    assert!(matches!(
        proto::generate("Order Service", &set),
        Err(proto::ProtoError::BadModuleName(_))
    ));
}

// ---------------------------------------------------------------------
// Pantallas (módulos frontend)

#[test]
fn screens_reference_vocabulary_rules_and_operations() {
    let mut files = fixture_files();
    files.remove("operations.json");
    files.remove("decisions.json");
    // Sin operaciones locales, las reglas no se aplican aquí sino en el api.
    let mut rules: Value = serde_json::from_str(&files["rules.json"]).unwrap();
    for r in rules["rules"].as_array_mut().unwrap() {
        r["applies_to"] = serde_json::json!([]);
    }
    files.insert("rules.json".into(), rules.to_string());
    let screens = serde_json::json!({
        "version": "rules/v1",
        "screens": [
            {
                "id": "checkout",
                "name": "Confirmar pedido",
                "fields": [
                    { "id": "total", "label": "Total", "term": "order.total", "rules": ["R-002"] }
                ],
                "actions": [
                    { "id": "confirm", "label": "Confirmar", "operation": "shop-api/ConfirmOrder", "navigates_to": "done" },
                    { "id": "back", "label": "Volver", "operation": "ConfirmOrder", "navigates_to": "cart" }
                ],
                "trace": [{ "file": "legacy/tienda/resources/views/checkout.blade.php", "line": 1 }],
                "confidence": "high",
                "status": "extracted"
            },
            {
                "id": "done",
                "name": "Pedido confirmado",
                "trace": [{ "file": "legacy/tienda/resources/views/done.blade.php", "line": 1 }],
                "confidence": "high",
                "status": "extracted"
            }
        ]
    });
    files.insert("screens.json".into(), screens.to_string());
    let (set, issues) = RuleSet::parse(&files);
    assert!(issues.is_empty(), "{issues:?}");
    let r = validate(&set, &Options::default());
    // La operación sin módulo no existe aquí; la pantalla `cart` tampoco.
    assert!(
        has_error(
            &r,
            "screens.json",
            "screens[0].actions[1].operation",
            "<module>/ConfirmOrder"
        ),
        "{r}"
    );
    assert!(
        has_error(
            &r,
            "screens.json",
            "screens[0].actions[1].navigates_to",
            "`cart` does not exist"
        ),
        "{r}"
    );
    assert_eq!(r.errors().count(), 2, "{r}");
}

#[test]
fn scenarios_are_checked() {
    let check = |scenarios: Value| {
        let mut files = fixture_files();
        files.insert("scenarios.json".into(), scenarios.to_string());
        let (set, mut issues) = RuleSet::parse(&files);
        let mut report = validate(&set, &Options::default());
        issues.append(&mut report.issues);
        Report { issues }
    };
    let good = serde_json::json!({
        "version": "rules/v1",
        "scenarios": [{
            "id": "confirmar",
            "description": "Se confirma un pedido y se lee.",
            "steps": [
                {"sql": {"module": "shop", "query": "INSERT INTO shop.\"order\" (\"_key\") VALUES ($1)", "args": ["{{uniq}}"]}},
                {"call": "ConfirmOrder", "body": {"order_id": "{{uniq}}"}, "capture": {"status": "$.status"}},
                {"call": "GET /orders/{{uniq}}", "expect": {"status": 200, "has": ["$.id"]}, "headers": {"x-status": "{{status}}"}}
            ]
        }]
    });
    let r = check(good.clone());
    assert!(r.is_valid(), "{r}");
    let (set, _) = RuleSet::parse(&BTreeMap::from([
        (
            "vocabulary.json".to_owned(),
            fixture_files()["vocabulary.json"].clone(),
        ),
        ("scenarios.json".to_owned(), good.to_string()),
    ]));
    let (again, issues) = RuleSet::parse(&set.to_files());
    assert!(issues.is_empty());
    assert_eq!(set, again);

    let bad = serde_json::json!({
        "version": "rules/v1",
        "scenarios": [{
            "id": "Mal",
            "description": "x",
            "steps": [
                {"call": "Missing"},
                {"call": "login"},
                {"call": "GET /x", "sql": {"module": "a", "query": "SELECT 1"}},
                {"call": "POST /x", "body": {"t": "{{token}}"}},
                {"sql": {"module": "a", "query": "SELECT 1"}, "expect": {"status": 200}},
                {"call": "GET /y", "capture": {"Token": "session"}}
            ]
        }]
    });
    let r = check(bad);
    let f = "scenarios.json";
    assert!(has_error(&r, f, "scenarios[0].id", "snake_case"), "{r}");
    assert!(
        has_error(
            &r,
            f,
            "scenarios[0].steps[0].call",
            "is not in operations.json"
        ),
        "{r}"
    );
    assert!(
        has_error(&r, f, "scenarios[0].steps[1].call", "METHOD /route"),
        "{r}"
    );
    assert!(
        has_error(&r, f, "scenarios[0].steps[2]", "either `call` or `sql`"),
        "{r}"
    );
    assert!(
        has_error(&r, f, "scenarios[0].steps[3]", "{{token}}"),
        "{r}"
    );
    assert!(
        has_error(&r, f, "scenarios[0].steps[4]", "has no `expect`"),
        "{r}"
    );
    assert!(
        has_error(&r, f, "scenarios[0].steps[5].capture.Token", "snake_case"),
        "{r}"
    );
    assert!(
        has_error(
            &r,
            f,
            "scenarios[0].steps[5].capture.Token",
            "starts with `$`"
        ),
        "{r}"
    );
}

#[test]
fn legacy_table_and_column() {
    let f = "vocabulary.json";
    // Bien: el término con su tabla y una columna.
    let ok = check_with(f, |v| {
        v["terms"][0]["table"] = "public.orders".into();
        v["terms"][0]["attributes"][0]["column"] = "id".into();
    });
    assert!(ok.is_valid(), "{ok}");
    let r = check_with(f, |v| {
        v["terms"][0]["table"] = "orders".into();
        v["terms"][1]["attributes"][0]["column"] = "x".into();
    });
    assert!(has_error(&r, f, "terms[0].table", "schema.table"), "{r}");
    assert!(
        has_error(
            &r,
            f,
            "terms[1].attributes[0].column",
            "its term's `table`"
        ),
        "{r}"
    );
    let r = check_with(f, |v| {
        v["terms"][0]["table"] = "public.orders".into();
        v["terms"][1]["table"] = "public.orders".into();
    });
    assert!(
        has_error(&r, f, "terms[1].table", "already belongs to term"),
        "{r}"
    );
    let r = check_with("operations.json", |v| {
        v["operations"][0]["input"][0]["column"] = "id".into();
    });
    assert!(
        has_error(
            &r,
            "operations.json",
            "operations[0].input[0].column",
            "only goes in the vocabulary"
        ),
        "{r}"
    );
}

#[test]
fn config_json_round_trip_and_duplicates() {
    use myfactory_rules::{CONFIG, RuleSet};
    let text = r#"{
  "version": "rules/v1",
  "config": [
    {"id": "JWT_SECRET", "source": "file", "file": "env.json", "secret": true, "required": true,
     "via": "env.json", "trace": [{"file": "legacy/auth/src/tenant-manager.ts", "line": 15}]},
    {"id": "DB_CONNECTION_LIMIT", "source": "env", "secret": false, "required": false,
     "default": "2", "via": "process.env", "trace": [{"file": "legacy/auth/src/tenant-manager.ts", "line": 51, "fact": "config:3"}]}
  ],
  "unresolved": [
    {"file": "legacy/auth/src/x.ts", "line": 9, "expression": "process.env[key]", "reason": "el nombre se arma al ejecutar"}
  ]
}
"#;
    let files = std::collections::BTreeMap::from([(CONFIG.to_owned(), text.to_owned())]);
    let (set, issues) = RuleSet::parse(&files);
    assert!(issues.is_empty(), "{issues:?}");
    let c = set.config.as_ref().unwrap();
    assert_eq!(c.config.len(), 2);
    assert_eq!(c.unresolved.len(), 1);
    // Sin vocabulario no es un error: config.json va aparte.
    assert!(
        myfactory_rules::validate(&set, &Default::default())
            .issues
            .is_empty(),
        "{:?}",
        myfactory_rules::validate(&set, &Default::default()).issues
    );
    // Ida y vuelta.
    let (again, _) = RuleSet::parse(&set.to_files());
    assert_eq!(again, set);

    // Repetido y secreto con valor por defecto.
    let mut bad = set.clone();
    let c = bad.config.as_mut().unwrap();
    let mut dup = c.config[0].clone();
    dup.default = Some("dev".into());
    c.config.push(dup);
    let msgs: Vec<String> = myfactory_rules::validate(&bad, &Default::default())
        .issues
        .into_iter()
        .map(|i| i.message)
        .collect();
    assert!(msgs.iter().any(|m| m.contains("duplicate")), "{msgs:?}");
    assert!(msgs.iter().any(|m| m.contains("secret")), "{msgs:?}");
}

/// El ejemplo como un módulo `api`: sus operaciones son públicas.
fn api_files() -> BTreeMap<String, String> {
    let mut files = fixture_files();
    let mut ops: Value = serde_json::from_str(&files["operations.json"]).unwrap();
    for o in ops["operations"].as_array_mut().unwrap() {
        o["exposure"] = "public".into();
    }
    files.insert("operations.json".into(), ops.to_string());
    files
}

fn op_ids(set: &RuleSet) -> Vec<&str> {
    set.operations
        .iter()
        .flat_map(|o| &o.operations)
        .map(|o| o.id.as_str())
        .collect()
}

#[test]
fn endpoints_select_what_is_generated() {
    // Sin endpoints.json no hay ningún endpoint elegido; el evento se queda.
    let (set, issues) = RuleSet::parse(&api_files());
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(op_ids(&set.selected()), ["OrderConfirmed"]);

    let mut files = api_files();
    let chosen = myfactory_rules::Endpoints::with_selected(["GetOrder", "GetOrder"]);
    files.insert(
        "endpoints.json".into(),
        serde_json::to_string(&chosen).unwrap(),
    );
    let (set, issues) = RuleSet::parse(&files);
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(set.endpoints.as_ref().unwrap().endpoints.len(), 1);
    assert_eq!(op_ids(&set.selected()), ["GetOrder", "OrderConfirmed"]);
    let report = validate(&set, &Options::default());
    assert!(report.is_valid(), "{report}");
    assert_eq!(report.warnings().count(), 0, "{report}");
    let (again, issues) = RuleSet::parse(&set.to_files());
    assert!(issues.is_empty());
    assert_eq!(set, again);

    // Las operaciones internas (un service) no se filtran.
    let (set, _) = RuleSet::parse(&fixture_files());
    assert_eq!(op_ids(&set.selected()), op_ids(&set));
}

#[test]
fn endpoints_are_checked() {
    let mut files = api_files();
    files.insert(
        "endpoints.json".into(),
        serde_json::json!({
            "version": "rules/v1",
            "endpoints": [
                {"operation": "Missing", "status": "selected"},
                {"operation": "OrderConfirmed", "status": "selected"},
                {"operation": "GetOrder", "status": "excluded"},
                {"operation": "GetOrder", "status": "selected"}
            ]
        })
        .to_string(),
    );
    let (set, issues) = RuleSet::parse(&files);
    assert!(issues.is_empty(), "{issues:?}");
    let r = validate(&set, &Options::default());
    assert!(
        has_error(&r, "endpoints.json", "endpoints[3]", "duplicate"),
        "{r}"
    );
    let warned = |path: &str, msg: &str| {
        r.warnings().any(|i| {
            i.file == "endpoints.json" && i.path.starts_with(path) && i.message.contains(msg)
        })
    };
    assert!(warned("endpoints[0]", "does not exist"), "{r}");
    assert!(warned("endpoints[1]", "is not an endpoint"), "{r}");
}

#[test]
fn opaque_internal_output_is_rejected() {
    let opaque = serde_json::json!([{ "id": "result", "type": "string" }]);
    let r = check_with("operations.json", |v| {
        v["operations"][1]["output"] = opaque.clone();
    });
    assert!(
        has_error(&r, "operations.json", "operations[1].output", "opaque text"),
        "{r}"
    );

    // Un texto con nombre propio sí vale: dice qué es.
    let r = check_with("operations.json", |v| {
        v["operations"][1]["output"] =
            serde_json::json!([{ "id": "access_token", "type": "string" }]);
    });
    assert!(
        !has_error(&r, "operations.json", "operations[1].output", "opaque text"),
        "{r}"
    );

    // Una operación pública (la expone el api) no tiene .proto: no aplica.
    let r = check_with("operations.json", |v| {
        v["operations"][1]["exposure"] = "public".into();
        v["operations"][1]["output"] = opaque.clone();
    });
    assert!(
        !has_error(&r, "operations.json", "operations[1].output", "opaque text"),
        "{r}"
    );
}
