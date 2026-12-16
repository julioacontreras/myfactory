//! El generador sobre el ejemplo de la tienda (y, si se pide, sobre otras
//! reglas): la salida es estable (golden) y compila con sus tests.
//!
//! - `UPDATE_GOLDEN=1` reescribe `tests/golden/`.
//! - `TEST_CARGO_BUILD=1` escribe el crate en un directorio temporal y pasa
//!   `cargo test` (tarda: descarga y compila tonic).
//! - `TEST_RULES_DIR=<dir>` (con `TEST_CARGO_BUILD`) hace lo mismo con otras
//!   reglas, p. ej. las de un módulo real.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use myfactory_codegen_rust::{File, Overwrite, generate, is_generated};
use myfactory_rules::RuleSet;

fn read_rules(dir: &Path) -> BTreeMap<String, String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect()
}

fn shop_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../myfactory-rules/tests/fixtures/shop/rules")
}

fn gen_from(module: &str, dir: &Path) -> Vec<File> {
    let (set, issues) = RuleSet::parse(&read_rules(dir));
    assert!(
        issues
            .iter()
            .all(|i| i.severity != myfactory_rules::Severity::Error),
        "{issues:?}"
    );
    generate(module, &set).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn shop_golden() {
    let files = gen_from("order-service", &shop_dir());
    let golden = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/order-service");
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        let _ = std::fs::remove_dir_all(&golden);
        for f in &files {
            let p = golden.join(f.path.strip_prefix("order-service/").unwrap());
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, &f.content).unwrap();
        }
    }
    for f in &files {
        let p = golden.join(f.path.strip_prefix("order-service/").unwrap());
        let want = std::fs::read_to_string(&p)
            .unwrap_or_else(|_| panic!("falta {} (UPDATE_GOLDEN=1)", p.display()));
        assert_eq!(
            f.content, want,
            "{} cambió (UPDATE_GOLDEN=1 si es a propósito)",
            f.path
        );
    }
}

#[test]
fn deterministic_and_marked() {
    let a = gen_from("order-service", &shop_dir());
    let b = gen_from("order-service", &shop_dir());
    assert_eq!(a, b);
    for f in &a {
        match f.overwrite {
            Overwrite::Always | Overwrite::IfGenerated if !f.path.ends_with(".proto") => {
                assert!(is_generated(&f.content), "{} sin marca", f.path)
            }
            Overwrite::IfMissing => {
                assert!(f.path.contains("/src/ops/"));
                assert!(!f.should_write(Some("// mío")));
            }
            _ => {}
        }
    }
    let lib = a.iter().find(|f| f.path.ends_with("src/lib.rs")).unwrap();
    assert!(lib.should_write(Some(&lib.content)));
    assert!(!lib.should_write(Some("//! editado a mano\n")));
    assert!(
        a.iter()
            .any(|f| f.path == "order-service/src/generated/rules.rs")
    );
}

/// Test de integración de los flujos de la tienda: lo que harían las
/// operaciones de verdad, contra el código generado.
const SHOP_FLOWS: &str = r#"
use order_service::generated::{feel, grpc, store::Repository, types::*};
use order_service::{pb, state::AppState};

fn order(amount: &str, tier: CustomerTier) -> Order {
    Order {
        customer: Some(Box::new(Customer { email: "ana@example.com".into(), tier, ..Default::default() })),
        lines: vec![OrderLine { product_code: "P-1".into(), quantity: 1, amount: feel::dec(amount).unwrap(), ..Default::default() }],
        status: OrderStatus::Draft,
        ..Default::default()
    }
}

async fn state() -> AppState {
    let state = AppState::default();
    state.settings.save("default", Settings { min_order_amount: feel::dec("50").unwrap(), ..Default::default() }).await.unwrap();
    state
}

fn confirm(id: &str) -> pb::ConfirmOrderRequest {
    pb::ConfirmOrderRequest { order_id: id.into() }
}

#[tokio::test]
async fn confirm_order_applies_discount_and_saves() {
    let state = state().await;
    state.order.save("o1", order("150", CustomerTier::Gold)).await.unwrap();
    let r = grpc::confirm_order(&state, confirm("o1")).await.unwrap();
    let o = r.order.unwrap();
    // D-001: oro y 150 → 10 %; R-001: 150 - 15.
    assert_eq!(feel::dec(&o.total), feel::dec("135"));
    assert_eq!(o.discount.as_deref().and_then(feel::dec), feel::dec("15"));
    assert_eq!(o.status, pb::order::Status::Confirmed as i32);
    assert_eq!(state.order.get("o1").await.unwrap().unwrap().status, OrderStatus::Confirmed);
    let g = grpc::get_order(&state, pb::GetOrderRequest { order_id: "o1".into() }).await.unwrap();
    assert_eq!(g.order.unwrap().status, pb::order::Status::Confirmed as i32);
}

/// El mismo flujo con los datos en Postgres (con `DATABASE_URL`).
#[tokio::test]
async fn confirm_order_in_postgres() {
    let Some(url) = std::env::var("DATABASE_URL").ok().filter(|u| !u.is_empty()) else {
        eprintln!("sin DATABASE_URL: prueba con Postgres saltada");
        return;
    };
    let db = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::query("DROP SCHEMA IF EXISTS order_service CASCADE").execute(&db).await.unwrap();
    let state = AppState::postgres(&url).await.unwrap();
    assert_eq!(state.store_name(), "postgres");
    // Volver a conectar aplica otra vez schema.sql: es idempotente.
    AppState::postgres(&url).await.unwrap();
    state.settings.save("default", Settings { min_order_amount: feel::dec("50").unwrap(), ..Default::default() }).await.unwrap();
    // El cliente es nuevo (sin clave): se guarda antes, con una; la línea va con el pedido.
    state.order.save("o1", order("150", CustomerTier::Gold)).await.unwrap();
    let r = grpc::confirm_order(&state, confirm("o1")).await.unwrap();
    assert_eq!(feel::dec(&r.order.unwrap().total), feel::dec("135"));
    let saved = state.order.get("o1").await.unwrap().unwrap();
    assert_eq!(saved.status, OrderStatus::Confirmed);
    assert_eq!(saved.lines.len(), 1);
    assert_eq!(saved.lines[0].amount, feel::dec("150").unwrap());
    assert_eq!(saved.customer.as_ref().unwrap().tier, CustomerTier::Gold);
    assert!(saved.customer.as_ref().unwrap().stored_key.is_some());
    // En sus tablas, con columnas de verdad.
    let status: String = sqlx::query_scalar("SELECT status FROM order_service.\"order\" WHERE _key = 'o1'")
        .fetch_one(&db).await.unwrap();
    assert_eq!(status, "confirmed");
    let total: rust_decimal::Decimal = sqlx::query_scalar("SELECT total FROM order_service.\"order\" WHERE _key = 'o1'")
        .fetch_one(&db).await.unwrap();
    assert_eq!(total, feel::dec("135").unwrap());
    let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM order_service.order__lines WHERE parent_key = 'o1'")
        .fetch_one(&db).await.unwrap();
    assert_eq!(lines, 1);
    // Un estado que no existe no entra: CHECK.
    let bad = sqlx::query("UPDATE order_service.\"order\" SET status = 'shipped'").execute(&db).await;
    assert!(bad.is_err());
    // Borrar un pedido borra sus líneas de la tabla hija.
    assert!(state.order.delete("o1").await.unwrap());
    let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM order_service.order__lines").fetch_one(&db).await.unwrap();
    assert_eq!(lines, 0);
}

#[tokio::test]
async fn confirm_order_errors() {
    let state = state().await;
    let e = grpc::confirm_order(&state, confirm("nope")).await.unwrap_err();
    assert!(e.message().starts_with("ORDER_NOT_FOUND"), "{e:?}");
    state.order.save("o2", order("20", CustomerTier::Basic)).await.unwrap();
    let e = grpc::confirm_order(&state, confirm("o2")).await.unwrap_err();
    assert!(e.message().starts_with("ORDER_BELOW_MINIMUM"), "{e:?}");
    let mut empty = order("0", CustomerTier::Basic);
    empty.lines.clear();
    state.order.save("o3", empty).await.unwrap();
    let e = grpc::confirm_order(&state, confirm("o3")).await.unwrap_err();
    assert!(e.message().starts_with("ORDER_WITHOUT_LINES"), "{e:?}");
    // Nada se guardó confirmado.
    assert_eq!(state.order.get("o2").await.unwrap().unwrap().status, OrderStatus::Draft);
}
"#;

/// La tienda con dos operaciones más, para los pasos que ella no usa:
/// `where`, `fail`, `create`, `call`, `list` y un enum de la petición que
/// pasa al del término.
fn extra_rules() -> RuleSet {
    let mut files = read_rules(&shop_dir());
    // Listas de enum en el cliente: de una lista literal y de una de textos.
    let mut voc: serde_json::Value = serde_json::from_str(&files["vocabulary.json"]).unwrap();
    let customer = voc["terms"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|t| t["id"] == "customer")
        .unwrap();
    let attrs = customer["attributes"].as_array_mut().unwrap();
    attrs.push(
        serde_json::json!({"id": "tags", "type": "enum", "values": ["new", "loyal"], "many": true}),
    );
    attrs.push(serde_json::json!({"id": "badges", "type": "enum", "values": ["early", "beta"], "many": true}));
    files.insert("vocabulary.json".into(), voc.to_string());
    // Una derivación que da un valor de enum con un texto literal.
    let mut rules: serde_json::Value = serde_json::from_str(&files["rules.json"]).unwrap();
    rules["rules"].as_array_mut().unwrap().push(serde_json::json!({
        "id": "R-010", "kind": "derivation", "statement": "Un pedido revisado queda confirmado.",
        "target": "order.status", "value": "\"confirmed\"", "terms": ["order.status"],
        "applies_to": [], "trace": [], "confidence": "high", "status": "edited"
    }));
    // date() de una fecha-hora (no de un texto): se queda con su día.
    rules["rules"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "R-011", "kind": "prohibition", "statement": "Un pedido no tiene fecha futura.",
            "condition": "date(order.created_at) > today()", "terms": ["order.created_at"],
            "applies_to": [], "trace": [], "confidence": "high", "status": "edited"
        }));
    files.insert("rules.json".into(), rules.to_string());
    let mut ops: serde_json::Value = serde_json::from_str(&files["operations.json"]).unwrap();
    let tier = serde_json::json!({"id": "tier", "type": "enum", "values": ["basic", "gold", "vip"], "required": true});
    let list = ops["operations"].as_array_mut().unwrap();
    list.push(serde_json::json!({
        "id": "RegisterCustomer", "kind": "command", "description": "Da de alta un cliente.",
        "exposure": "internal",
        "input": [{"id": "email", "type": "string", "required": true}, tier,
                  {"id": "badges", "type": "string", "many": true}],
        "output": [{"id": "customer", "type": "ref", "ref": "customer", "required": true},
                   {"id": "welcome_code", "type": "string", "required": true}],
        "errors": [{"id": "EMAIL_TAKEN", "description": "Ya hay un cliente con ese correo."}],
        "reads": ["customer"], "writes": ["customer"],
        "flow": [
            {"step": "load", "as": "existing", "term": "customer", "where": {"email": "input.email"}},
            {"step": "fail", "when": "existing != null", "error": "EMAIL_TAKEN"},
            {"step": "create", "as": "customer", "term": "customer", "values": {
                "email": "input.email", "tier": "input.tier",
                "tags": "[\"new\"]", "badges": "input.badges"}},
            {"step": "append", "target": "customer.tags", "value": "\"loyal\""},
            {"step": "call", "name": "normalize_email", "description": "Deja el correo en minúsculas.", "errors": ["EMAIL_TAKEN"]},
            {"step": "save", "var": "customer", "key": "customer.email"},
            {"step": "call", "name": "issue_welcome_code", "description": "Genera el código de bienvenida.",
             "as": "welcome", "outputs": [{"id": "code", "type": "string", "required": true}]},
            {"step": "return", "values": {"welcome_code": "welcome.code"}}
        ],
        "trace": [], "confidence": "high", "status": "edited"
    }));
    list.push(serde_json::json!({
        "id": "AddLine", "kind": "command", "description": "Añade una línea a un pedido.",
        "exposure": "internal",
        "input": [{"id": "order_id", "type": "string", "required": true},
                  {"id": "product_code", "type": "string", "required": true},
                  {"id": "quantity", "type": "integer", "required": true},
                  {"id": "amount", "type": "decimal", "required": true}],
        "output": [{"id": "order", "type": "ref", "ref": "order", "required": true}],
        "errors": [{"id": "ORDER_NOT_FOUND", "description": "No hay ningún pedido con ese id."}],
        "reads": ["order"], "writes": ["order"],
        "flow": [
            {"step": "load", "as": "order", "term": "order", "key": "input.order_id", "error": "ORDER_NOT_FOUND"},
            {"step": "create", "as": "line", "term": "order_line", "values": {
                "product_code": "input.product_code", "quantity": "input.quantity", "amount": "input.amount"}},
            {"step": "append", "target": "order.lines", "value": "line"},
            {"step": "derive", "rule": "R-001"},
            {"step": "derive", "rule": "R-010"},
            {"step": "save", "var": "order", "key": "input.order_id"},
            {"step": "return"}
        ],
        "trace": [], "confidence": "high", "status": "edited"
    }));
    // Una lista de entidades copiada de otra entidad, en `create` y en `set`.
    list.push(serde_json::json!({
        "id": "CopyOrder", "kind": "command", "description": "Repite un pedido.",
        "exposure": "internal",
        "input": [{"id": "order_id", "type": "string", "required": true},
                  {"id": "copy_id", "type": "string", "required": true}],
        "output": [{"id": "copy", "type": "ref", "ref": "order", "required": true}],
        "errors": [{"id": "ORDER_NOT_FOUND", "description": "No hay ningún pedido con ese id."}],
        "reads": ["order"], "writes": ["order"],
        "flow": [
            {"step": "load", "as": "order", "term": "order", "key": "input.order_id", "error": "ORDER_NOT_FOUND"},
            {"step": "create", "as": "copy", "term": "order", "values": {
                "lines": "order.lines", "total": "order.total",
                "status": "order.status", "created_at": "now()"}},
            {"step": "set", "target": "copy.lines", "value": "order.lines"},
            {"step": "save", "var": "copy", "key": "input.copy_id"},
            {"step": "return"}
        ],
        "trace": [], "confidence": "high", "status": "edited"
    }));
    list.push(serde_json::json!({
        "id": "ListCustomers", "kind": "query", "description": "Clientes de una categoría.",
        "exposure": "internal",
        "input": [tier],
        "output": [{"id": "customers", "type": "ref", "ref": "customer", "many": true}],
        "reads": ["customer"],
        "flow": [
            {"step": "list", "as": "customers", "term": "customer", "where": {"tier": "input.tier"}},
            {"step": "return"}
        ],
        "trace": [], "confidence": "high", "status": "edited"
    }));
    files.insert("operations.json".into(), ops.to_string());
    let (set, issues) = RuleSet::parse(&files);
    assert!(
        issues
            .iter()
            .all(|i| i.severity != myfactory_rules::Severity::Error),
        "{issues:?}"
    );
    set
}

/// La tienda como api: operaciones públicas con su ruta HTTP.
fn api_rules() -> RuleSet {
    let mut files = read_rules(&shop_dir());
    let mut ops: serde_json::Value = serde_json::from_str(&files["operations.json"]).unwrap();
    for op in ops["operations"].as_array_mut().unwrap() {
        op["exposure"] = "public".into();
        match op["id"].as_str() {
            Some("ConfirmOrder") => {
                op["http"] =
                    serde_json::json!({"method": "POST", "path": "/orders/{order_id}/confirm"})
            }
            Some("GetOrder") => {
                op["http"] = serde_json::json!({"method": "GET", "path": "/orders/{order_id}"})
            }
            _ => {}
        }
    }
    files.insert("operations.json".into(), ops.to_string());
    let (set, issues) = RuleSet::parse(&files);
    assert!(
        issues
            .iter()
            .all(|i| i.severity != myfactory_rules::Severity::Error),
        "{issues:?}"
    );
    set
}

/// Llamadas HTTP de verdad (con tower) a la api generada.
const API_HTTP: &str = r#"
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use tienda_api::generated::{feel, http, store::Repository, types::*};
use tienda_api::state::AppState;
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, uri: &str) -> (StatusCode, serde_json::Value) {
    let res = app
        .clone()
        .oneshot(Request::builder().method(method).uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
}

#[tokio::test]
async fn confirm_and_get_over_http() {
    let state = Arc::new(AppState::default());
    state.settings.save("default", Settings { min_order_amount: feel::dec("50").unwrap(), ..Default::default() }).await.unwrap();
    let order = Order {
        customer: Some(Box::new(Customer { email: "ana@example.com".into(), tier: CustomerTier::Gold, ..Default::default() })),
        lines: vec![OrderLine { product_code: "P-1".into(), quantity: 1, amount: feel::dec("150").unwrap(), ..Default::default() }],
        status: OrderStatus::Draft,
        ..Default::default()
    };
    state.order.save("o1", order).await.unwrap();
    let app = http::router(state.clone());

    // POST con el parámetro en la ruta: descuento de oro y total.
    let (status, v) = call(&app, "POST", "/orders/o1/confirm").await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(feel::dec(v["order"]["total"].as_str().unwrap()), feel::dec("135"));
    assert_eq!(v["order"]["status"], "confirmed");
    assert_eq!(v["order"]["customer"]["tier"], "gold");

    // GET lo devuelve confirmado.
    let (status, v) = call(&app, "GET", "/orders/o1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["order"]["status"], "confirmed");

    // Un pedido que no existe: 404 con su motivo.
    let (status, v) = call(&app, "POST", "/orders/nope/confirm").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(v["reason"], "ORDER_NOT_FOUND");

    // El OpenAPI, con las rutas.
    let (status, v) = call(&app, "GET", "/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    assert!(v["paths"]["/orders/{order_id}/confirm"]["post"].is_object(), "{v}");
    assert_eq!(v["paths"]["/orders/{order_id}"]["get"]["parameters"][0]["in"], "path");
}

#[tokio::test]
async fn tracking_id_goes_back_in_header_and_error_body() {
    let app = http::router(Arc::new(AppState::default()));
    // El que llega se conserva.
    let res = app
        .clone()
        .oneshot(Request::builder().method("GET").uri("/orders/nope").header("x-tracking-id", "val-1:case-2").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(res.headers()["x-tracking-id"], "val-1:case-2");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["tracking_id"], "val-1:case-2");
    // Sin cabecera (o con una no válida), uno nuevo.
    let res = app
        .oneshot(Request::builder().method("GET").uri("/openapi.json").header("x-tracking-id", "no válido").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let id = res.headers()["x-tracking-id"].to_str().unwrap().to_owned();
    assert_eq!(id.len(), 36, "{id}");
}
"#;

/// El paso `call` escrito "a mano", como lo haría el programador.
const EXTRA_HOOK: &str = r#"
use tonic::Status;

use crate::generated::flows::{RegisterCustomerFlow, RegisterCustomerIssueWelcomeCodeOutput};
use crate::state::AppState;

/// Genera el código de bienvenida.
pub async fn issue_welcome_code(state: &AppState, flow: &mut RegisterCustomerFlow) -> Result<(), Status> {
    let _ = state;
    let email = flow.customer.as_ref().map(|c| c.email.clone()).unwrap_or_default();
    flow.welcome = Some(RegisterCustomerIssueWelcomeCodeOutput { code: format!("W-{email}") });
    Ok(())
}

/// Deja el correo en minúsculas.
pub async fn normalize_email(state: &AppState, flow: &mut RegisterCustomerFlow) -> Result<(), Status> {
    let _ = state;
    if let Some(c) = flow.customer.as_mut() {
        c.email = c.email.to_lowercase();
    }
    Ok(())
}
"#;

const EXTRA_FLOWS: &str = r#"
use shop_extra::generated::{grpc, store::Repository, types::*};
use shop_extra::{pb, state::AppState};

fn register(email: &str, tier: pb::register_customer_request::Tier) -> pb::RegisterCustomerRequest {
    pb::RegisterCustomerRequest { email: email.into(), tier: tier as i32, badges: vec!["beta".into(), "x".into()] }
}

#[tokio::test]
async fn add_line_appends_and_recalculates() {
    let state = AppState::default();
    // Con el descuento en null, el total también lo sería (FEEL): 0.
    let empty = Order { discount: shop_extra::generated::feel::dec("0"), ..Default::default() };
    state.order.save("o1", empty).await.unwrap();
    let line = |code: &str, amount: &str| pb::AddLineRequest {
        order_id: "o1".into(),
        product_code: code.into(),
        quantity: 1,
        amount: amount.into(),
    };
    grpc::add_line(&state, line("P-1", "30")).await.unwrap();
    let r = grpc::add_line(&state, line("P-2", "12.5")).await.unwrap();
    let o = r.order.unwrap();
    assert_eq!(o.lines.len(), 2);
    assert_eq!(o.lines[1].product_code, "P-2");
    // R-001 sobre las dos líneas; R-010 da el estado con un texto literal.
    assert_eq!(o.total, "42.5");
    assert_eq!(o.status, pb::order::Status::Confirmed as i32);
    assert_eq!(state.order.get("o1").await.unwrap().unwrap().lines.len(), 2);
}

#[tokio::test]
async fn register_and_list() {
    use pb::register_customer_request::Tier;
    let state = AppState::default();
    let r = grpc::register_customer(&state, register("Ana@Example.com", Tier::Gold)).await.unwrap();
    let c = r.customer.clone().unwrap();
    // Lo que produjo el segundo `call`, en la respuesta.
    assert_eq!(r.welcome_code, "W-ana@example.com");
    // El paso `call` pasó el correo a minúsculas antes de guardar.
    assert_eq!(c.email, "ana@example.com");
    assert_eq!(c.tier, pb::customer::Tier::Gold as i32);
    let saved = state.customer.get("ana@example.com").await.unwrap().unwrap();
    assert_eq!(saved.tier, CustomerTier::Gold);
    // La lista literal y la de textos, como listas del enum ("x" no lo es).
    assert_eq!(saved.tags, vec![CustomerTags::New, CustomerTags::Loyal]);
    assert_eq!(saved.badges, vec![CustomerBadges::Beta]);
    // Otra vez el mismo correo: EMAIL_TAKEN (lo busca con `where`).
    let e = grpc::register_customer(&state, register("ana@example.com", Tier::Vip)).await.unwrap_err();
    assert!(e.message().starts_with("EMAIL_TAKEN"), "{e:?}");
    grpc::register_customer(&state, register("bea@example.com", Tier::Basic)).await.unwrap();
    let list = grpc::list_customers(&state, pb::ListCustomersRequest { tier: pb::list_customers_request::Tier::Gold as i32 }).await.unwrap();
    let emails: Vec<String> = list.customers.into_iter().map(|c| c.email).collect();
    assert_eq!(emails, ["ana@example.com"]);
}
"#;

fn cargo_test(module: &str, files: &[File], extra_test: Option<&str>) {
    let tmp = tempfile::tempdir().unwrap();
    for f in files {
        let p = tmp.path().join(&f.path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, &f.content).unwrap();
    }
    if let Some(test) = extra_test {
        let p = tmp.path().join(module).join("tests/flows.rs");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, test).unwrap();
    }
    let dir = tmp.path().join(module);
    // Fuera del workspace: un workspace propio.
    let toml = dir.join("Cargo.toml");
    let mut s = std::fs::read_to_string(&toml).unwrap();
    s.push_str("\n[workspace]\n");
    std::fs::write(&toml, s).unwrap();
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/codegen-check");
    let out = Command::new(env!("CARGO"))
        .args(["test", "--quiet"])
        .current_dir(&dir)
        .env("CARGO_TARGET_DIR", target)
        .env("RUSTFLAGS", "-D warnings")
        .env(
            "DATABASE_URL",
            std::env::var("TEST_DATABASE_URL").unwrap_or_default(),
        )
        .output()
        .unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "cargo test falló en {module}:\n{text}"
    );
    println!("{text}");
}

/// Los errores de negocio que cita el comentario de un paso están en ámbito
/// y se ve cómo devolverlos: si no, quien lo rellena (el Student) escribe
/// `BusinessError::X` sin importarlo y no compila.
#[test]
fn hook_errors_are_in_scope() {
    let files = generate("shop-extra", &extra_rules()).unwrap_or_else(|e| panic!("{e}"));
    let hook = files
        .iter()
        .find(|f| f.path == "shop-extra/src/ops/register_customer.rs")
        .expect("el stub del paso call");
    assert!(
        hook.content
            .contains("Puede terminar con: `return Err(BusinessError::EmailTaken.into())`."),
        "{}",
        hook.content
    );
    assert!(
        hook.content
            .contains("#[allow(unused_imports)]\nuse crate::generated::errors::BusinessError;\n"),
        "{}",
        hook.content
    );
}

#[test]
fn compiles_and_tests_pass() {
    if std::env::var("TEST_CARGO_BUILD").is_err() {
        eprintln!("sin TEST_CARGO_BUILD: no se compila");
        return;
    }
    cargo_test(
        "order-service",
        &gen_from("order-service", &shop_dir()),
        Some(SHOP_FLOWS),
    );
    // Los pasos que la tienda no usa, con un `call` escrito a mano.
    let mut extra = generate("shop-extra", &extra_rules()).unwrap_or_else(|e| panic!("{e}"));
    let hook = extra
        .iter_mut()
        .find(|f| f.path == "shop-extra/src/ops/register_customer.rs")
        .expect("el stub del paso call");
    assert!(
        hook.content.contains("pub async fn normalize_email("),
        "{}",
        hook.content
    );
    assert!(
        hook.content
            .contains("flow.welcome = Some(RegisterCustomerIssueWelcomeCodeOutput"),
        "{}",
        hook.content
    );
    hook.content = EXTRA_HOOK.to_owned();
    assert!(
        !extra
            .iter()
            .any(|f| f.path == "shop-extra/src/ops/list_customers.rs"),
        "sin pasos call no hay nada que escribir"
    );
    cargo_test("shop-extra", &extra, Some(EXTRA_FLOWS));
    // La tienda como api (HTTP con axum).
    let api = generate("tienda-api", &api_rules()).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        api.iter()
            .any(|f| f.path == "tienda-api/src/generated/http.rs")
    );
    assert!(
        api.iter()
            .any(|f| f.path == "tienda-api/src/generated/openapi.json")
    );
    assert!(
        !api.iter()
            .any(|f| f.path.ends_with(".proto") || f.path.ends_with("build.rs"))
    );
    cargo_test("tienda-api", &api, Some(API_HTTP));
    if let Ok(dir) = std::env::var("TEST_RULES_DIR") {
        let module = std::env::var("TEST_RULES_MODULE").unwrap_or_else(|_| "real-service".into());
        cargo_test(&module, &gen_from(&module, Path::new(&dir)), None);
    }
}

/// Un `state.rs` editado a mano sigue al vocabulario: se van los
/// repositorios de los términos quitados y entran los nuevos; lo demás queda.
#[test]
fn hand_edited_state_keeps_its_stores_in_sync() {
    let files = gen_from("order-service", &shop_dir());
    let state = files
        .iter()
        .find(|f| f.path.ends_with("src/state.rs"))
        .unwrap();
    assert_eq!(state.overwrite, Overwrite::Stores);
    let stores: Vec<&str> = state
        .content
        .lines()
        .filter_map(|l| l.trim().strip_prefix("pub "))
        .filter(|l| l.contains(": Store<"))
        .collect();
    assert!(stores.len() >= 2, "{stores:?}");
    let (first, _) = stores[0].split_once(':').unwrap();
    // A mano: sin marca, con un campo propio, sin el primer repositorio y
    // con uno de un término que ya no existe.
    let edited = state
        .content
        .lines()
        .skip(1)
        .filter(|l| !l.contains(&format!("{first}:")))
        .map(|l| {
            if l.trim() == "pub struct AppState {" {
                format!("{l}\n    pub config: Arc<Config>,\n    pub viejo: Store<Viejo>,")
            } else if l.trim() == "Ok(Self {" {
                format!("{l}\n            config: Arc::default(),\n            viejo: Store::postgres(db.clone()),")
            } else {
                l.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    assert!(!is_generated(&edited));
    let out = state.output(Some(&edited)).expect("hay que ponerlo al día");
    assert!(!out.contains("viejo"), "{out}");
    assert!(out.contains("pub config: Arc<Config>,"), "{out}");
    assert!(out.contains("config: Arc::default(),"), "{out}");
    assert!(out.contains(&format!("pub {first}: Store<")), "{out}");
    assert!(
        out.contains(&format!("{first}: Store::postgres(db.clone()),")),
        "{out}"
    );
    assert!(!out.contains("match self.viejo"), "{out}");
    // Ya al día: no se vuelve a escribir.
    assert_eq!(state.output(Some(&out)), None);
}
