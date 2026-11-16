//! De una API legacy en TypeScript (Express + zod) a una api en Rust, sin
//! LLM: el análisis saca las rutas con su entrada y sus errores, los
//! esqueletos las convierten en operaciones de rules/v1, la IR las tipa y el
//! generador escribe el crate axum.
//!
//! Con `TEST_CARGO_BUILD=1`, además se compila y se llama por HTTP: las rutas
//! y los códigos de error son los del legacy.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use myfactory_analyzer::analysis::analyze;
use myfactory_analyzer::extraction::skeleton;
use myfactory_rules::{RuleSet, Severity};
use serde_json::{Value, json};

const LEGACY: &[(&str, &str)] = &[
    (
        "package.json",
        r#"{"name":"orders","dependencies":{"express":"^4.18.0","zod":"^3.22.0"}}"#,
    ),
    (
        "src/app.ts",
        "import express from 'express';\nimport orders from './routes/orders';\nconst app = express();\napp.use(express.json());\napp.get('/health', (req, res) => res.send('ok'));\napp.use('/api/orders', orders);\nexport default app;\n",
    ),
    (
        "src/routes/orders.ts",
        r#"import { Router, Request, Response } from 'express';
import { getOrder } from '../controllers/orders';
import { createOrderSchema } from '../schemas';
import { auth, asyncHandler } from '../middleware';

const router = Router();

router.get('/', auth, async (req: Request, res: Response) => {
  const { status, page } = req.query;
  res.json(await Order.findAll({ where: { status }, offset: page }));
});

router.get('/:orderId', auth, getOrder);

router.post('/', auth, asyncHandler(async (req: Request, res: Response) => {
  const body = createOrderSchema.parse(req.body);
  const order = await Order.create(body);
  res.status(201).json(order);
}));

router.post('/:orderId/confirm', auth, async (req: Request, res: Response) => {
  const { notify = false } = req.body;
  const order = await Order.findByPk(req.params.orderId);
  if (!order) return res.status(404).json({ error: 'Order not found' });
  if (order.status !== 'draft') return res.status(409).json({ error: 'Order already confirmed' });
  order.status = 'confirmed';
  await order.save();
  res.json(order);
});

export default router;
"#,
    ),
    (
        "src/controllers/orders.ts",
        r#"import { Request, Response } from 'express';
export async function getOrder(req: Request<{ orderId: string }>, res: Response) {
  const order = await Order.findByPk(req.params.orderId);
  if (!order) throw new NotFoundError('Order not found');
  res.json(order);
}
"#,
    ),
    (
        "src/schemas.ts",
        r#"import { z } from 'zod';
export const createOrderSchema = z.object({
  customerId: z.string().uuid(),
  quantity: z.number().int().min(1),
  amount: z.number().positive(),
  priority: z.enum(['low', 'high']),
  note: z.string().optional(),
  tags: z.array(z.string()).optional(),
});
"#,
    ),
    (
        "src/middleware.ts",
        "export function auth(req, res, next) { next(); }\nexport const asyncHandler = (fn) => (req, res, next) => fn(req, res, next).catch(next);\n",
    ),
];

/// Lo que haría la persona (o el LLM) después: el término y el flujo de
/// `ConfirmOrder`. La entrada, las rutas y los errores salen del parser.
fn complete(ops: &mut [Value]) {
    for op in ops.iter_mut() {
        op["description"] = json!(format!("{} del legacy.", op["id"].as_str().unwrap()));
        op["status"] = json!("extracted");
        op["confidence"] = json!("high");
        if op["id"] == "ConfirmOrder" {
            op["output"] =
                json!([{"id": "order", "type": "ref", "ref": "order", "required": true}]);
            op["rules"] = json!(["R-001"]);
            op["reads"] = json!(["order"]);
            op["writes"] = json!(["order"]);
            for e in op["errors"].as_array_mut().unwrap() {
                if e["id"] == "ORDER_ALREADY_CONFIRMED" {
                    e["rules"] = json!(["R-001"]);
                }
            }
            op["flow"] = json!([
                {"step": "load", "as": "order", "term": "order", "key": "input.order_id", "error": "ORDER_NOT_FOUND"},
                {"step": "check", "rule": "R-001", "error": "ORDER_ALREADY_CONFIRMED"},
                {"step": "set", "target": "order.status", "value": "\"confirmed\""},
                {"step": "save", "var": "order", "key": "input.order_id"},
                {"step": "return"}
            ]);
        }
    }
}

fn rules(ops: Vec<Value>) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    files.insert(
        "vocabulary.json".into(),
        json!({"version": "rules/v1", "terms": [{
            "id": "order", "name": "Pedido",
            "attributes": [
                {"id": "status", "name": "Estado", "type": "enum", "values": ["draft", "confirmed"], "required": true},
                {"id": "amount", "name": "Importe", "type": "decimal", "required": true}
            ],
            "trace": [], "confidence": "high", "status": "edited"
        }]})
        .to_string(),
    );
    files.insert(
        "rules.json".into(),
        json!({"version": "rules/v1", "rules": [{
            "id": "R-001", "kind": "obligation",
            "statement": "Solo se confirma un pedido en borrador.",
            "condition": "order.status = \"draft\"",
            "terms": ["order.status"], "applies_to": ["ConfirmOrder"],
            "trace": [], "confidence": "high", "status": "edited"
        }]})
        .to_string(),
    );
    files.insert(
        "operations.json".into(),
        json!({"version": "rules/v1", "operations": ops}).to_string(),
    );
    files
}

#[test]
fn express_legacy_to_rust_api() {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in LEGACY {
        let p = dir.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let out = analyze(dir.path(), |_| {}).unwrap();
    let facts: Vec<_> = out.facts.iter().collect();
    let sk = skeleton::skeletons(&facts);
    let keys: Vec<(String, String)> = sk.iter().map(|s| (s.key(), s.id.clone())).collect();
    // Con el prefijo del montaje, sin /health y con nombres de negocio.
    assert_eq!(
        keys,
        [
            ("GET /api/orders".into(), "ListOrders".into()),
            ("GET /api/orders/{order_id}".into(), "GetOrder".into()),
            ("POST /api/orders".into(), "CreateOrder".into()),
            (
                "POST /api/orders/{order_id}/confirm".into(),
                "ConfirmOrder".into()
            ),
        ],
        "{sk:#?}"
    );
    // El agente no devolvió nada: los esqueletos solos dan las operaciones.
    let mut ops = Vec::new();
    skeleton::apply(&mut ops, &sk, true, "public");
    let op = |id: &str| ops.iter().find(|o| o["id"] == id).cloned().unwrap();

    let create = op("CreateOrder");
    let input: BTreeMap<String, Value> = create["input"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["id"].as_str().unwrap().to_owned(), a.clone()))
        .collect();
    assert_eq!(input["customer_id"]["type"], "string");
    assert_eq!(input["quantity"]["type"], "integer");
    assert_eq!(input["amount"]["type"], "decimal");
    assert_eq!(input["priority"]["values"], json!(["low", "high"]));
    assert_eq!(input["note"]["required"], false);
    assert_eq!(input["tags"]["many"], true);

    let list = op("ListOrders");
    let ids: Vec<&str> = list["input"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["status", "page"]);
    assert_eq!(list["input"][1]["type"], "integer");
    assert_eq!(list["input"][1]["required"], false, "en la query, opcional");

    let get = op("GetOrder");
    assert_eq!(get["input"][0]["id"], "order_id");
    assert_eq!(
        get["errors"][0]["id"], "ORDER_NOT_FOUND",
        "del handler en otro fichero"
    );
    assert_eq!(get["errors"][0]["status"], 404);

    let confirm = op("ConfirmOrder");
    let errors: Vec<(&str, u64)> = confirm["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["id"].as_str().unwrap(), e["status"].as_u64().unwrap()))
        .collect();
    assert_eq!(
        errors,
        [("ORDER_NOT_FOUND", 404), ("ORDER_ALREADY_CONFIRMED", 409)]
    );
    assert_eq!(
        confirm["http"],
        json!({"method": "POST", "path": "/api/orders/{order_id}/confirm"})
    );

    // rules/v1 válido → IR → crate axum.
    complete(&mut ops);
    let (set, issues) = RuleSet::parse(&rules(ops));
    let errors: Vec<_> = issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let files =
        myfactory_codegen_rust::generate("orders-api", &set).unwrap_or_else(|e| panic!("{e}"));
    let http = files
        .iter()
        .find(|f| f.path == "orders-api/src/generated/http.rs")
        .unwrap();
    assert!(
        http.content
            .contains("\"ORDER_ALREADY_CONFIRMED\" => {\n            StatusCode::from_u16(409)"),
        "{}",
        http.content
    );
    let openapi: Value = serde_json::from_str(
        &files
            .iter()
            .find(|f| f.path == "orders-api/src/generated/openapi.json")
            .unwrap()
            .content,
    )
    .unwrap();
    assert!(
        openapi["paths"]["/api/orders/{order_id}/confirm"]["post"]["responses"]["409"].is_object()
    );

    if std::env::var("TEST_CARGO_BUILD").is_err() {
        eprintln!("sin TEST_CARGO_BUILD: no se compila");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    for f in &files {
        let p = tmp.path().join(&f.path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, &f.content).unwrap();
    }
    let crate_dir = tmp.path().join("orders-api");
    std::fs::create_dir_all(crate_dir.join("tests")).unwrap();
    std::fs::write(crate_dir.join("tests/legacy_http.rs"), HTTP_TEST).unwrap();
    let toml = crate_dir.join("Cargo.toml");
    let mut s = std::fs::read_to_string(&toml).unwrap();
    s.push_str("\n[workspace]\n");
    std::fs::write(&toml, s).unwrap();
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/codegen-check");
    let run = Command::new(env!("CARGO"))
        .args(["test", "--quiet"])
        .current_dir(&crate_dir)
        .env("CARGO_TARGET_DIR", target)
        .env("RUSTFLAGS", "-D warnings")
        .output()
        .unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(run.status.success(), "cargo test falló:\n{text}");
}

/// Llamadas HTTP a la api generada: las rutas y los códigos del legacy.
const HTTP_TEST: &str = r#"
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use orders_api::generated::{http, store::Repository, types::*};
use orders_api::state::AppState;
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
async fn same_routes_and_status_codes() {
    let state = Arc::new(AppState::default());
    state.order.save("o1", Order { status: OrderStatus::Draft, ..Default::default() }).await.unwrap();
    let app = http::router(state.clone());

    let (status, v) = call(&app, "POST", "/api/orders/o1/confirm").await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["order"]["status"], "confirmed");

    // Ya confirmado: 409, como el legacy.
    let (status, v) = call(&app, "POST", "/api/orders/o1/confirm").await;
    assert_eq!(status, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["reason"], "ORDER_ALREADY_CONFIRMED");

    let (status, v) = call(&app, "POST", "/api/orders/nope/confirm").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["reason"], "ORDER_NOT_FOUND");

    // Sin flujo, la escribe el programador: de momento, 501.
    let (status, _) = call(&app, "GET", "/api/orders/o1").await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
}
"#;
