//! La sonda contra módulos generados de verdad: genera la tienda como
//! `service` (gRPC) y como `api` (HTTP), los compila, los arranca y ejecuta
//! sus casos. Compilar tarda: necesita `TEST_CARGO_BUILD=1`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use myfactory_rules::RuleSet;
use myfactory_validation::cases::{self, Expect, Transport};
use myfactory_validation::probe::{self, Plan, Target};

fn shop_files() -> BTreeMap<String, String> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../myfactory-rules/tests/fixtures/shop/rules");
    std::fs::read_dir(&dir)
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

fn api_set() -> RuleSet {
    let mut files = shop_files();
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
    RuleSet::parse(&files).0
}

/// Escribe y compila el módulo; devuelve su binario.
fn build(root: &Path, module: &str, set: &RuleSet) -> PathBuf {
    for f in myfactory_codegen_rust::generate(module, set).unwrap() {
        let p = root.join(&f.path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, &f.content).unwrap();
    }
    let toml = root.join(module).join("Cargo.toml");
    let mut s = std::fs::read_to_string(&toml).unwrap();
    s.push_str("\n[workspace]\n");
    std::fs::write(&toml, s).unwrap();
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/codegen-check");
    let out = Command::new(env!("CARGO"))
        .args(["build", "--quiet"])
        .current_dir(root.join(module))
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    target.join("debug").join(module)
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

#[tokio::test]
async fn cases_pass_against_generated_service_and_api() {
    if std::env::var("TEST_CARGO_BUILD").is_err() {
        eprintln!("sin TEST_CARGO_BUILD: no se compila");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let svc_set = RuleSet::parse(&shop_files()).0;
    let api_set = api_set();
    let svc_bin = build(tmp.path(), "order-service", &svc_set);
    let api_bin = build(tmp.path(), "tienda-api", &api_set);
    let (sp, ap) = (free_port(), free_port());
    let _svc = Kill(
        Command::new(&svc_bin)
            .env("PORT", sp.to_string())
            .env_remove("DATABASE_URL")
            .spawn()
            .unwrap(),
    );
    let _api = Kill(
        Command::new(&api_bin)
            .env("PORT", ap.to_string())
            .env_remove("DATABASE_URL")
            .spawn()
            .unwrap(),
    );

    let svc_ir = myfactory_ir::lower("order-service", &svc_set).unwrap();
    let api_ir = myfactory_ir::lower("tienda-api", &api_set).unwrap();
    let openapi =
        std::fs::read_to_string(tmp.path().join("tienda-api/src/generated/openapi.json")).unwrap();
    let mut all = cases::cases(&svc_ir, Transport::Grpc, None);
    all.extend(cases::cases(&api_ir, Transport::Http, Some(&openapi)));

    // Los casos esperados de la tienda.
    let kinds = |m: &str| -> Vec<(String, String)> {
        all.iter()
            .filter(|c| c.module == m)
            .map(|c| (c.operation.clone(), c.kind.clone()))
            .collect()
    };
    for m in ["order-service", "tienda-api"] {
        let k = kinds(m);
        for op in ["ConfirmOrder", "GetOrder"] {
            assert!(
                k.contains(&(op.into(), "minimal".into())),
                "{m} {op}: {k:?}"
            );
            assert!(
                k.contains(&(op.into(), "not_found".into())),
                "{m} {op}: {k:?}"
            );
        }
    }
    assert!(
        all.iter()
            .any(|c| c.kind == "contract" && matches!(c.expect, Expect::JsonEquals { .. }))
    );
    assert!(
        all.iter()
            .any(|c| c.module == "tienda-api" && c.kind == "invalid")
    );

    let proto_dir = tmp.path().join("order-service/proto");
    let plan = Plan {
        phase: "isolated".into(),
        tracking_prefix: "val-test".into(),
        targets: vec![
            Target {
                module: "order-service".into(),
                transport: Transport::Grpc,
                address: format!("127.0.0.1:{sp}"),
                protos: vec![proto_dir.join("order_service.proto").display().to_string()],
                includes: vec![proto_dir.display().to_string()],
            },
            Target {
                module: "tienda-api".into(),
                transport: Transport::Http,
                address: format!("127.0.0.1:{ap}"),
                protos: vec![],
                includes: vec![],
            },
        ],
        cases: all.clone(),
        ready_timeout_secs: 30,
        request_timeout_secs: 10,
    };
    let results = probe::run(&plan).await;
    let report: Vec<String> = results
        .iter()
        .zip(&all)
        .map(|(r, c)| {
            format!(
                "{} {} {} [{}] {} → {} ({})",
                if r.passed {
                    "OK "
                } else if r.skipped {
                    "-- "
                } else {
                    "MAL"
                },
                c.module,
                c.operation,
                c.kind,
                c.request.describe(),
                r.actual,
                c.expect.describe()
            )
        })
        .collect();
    println!("{}", report.join("\n"));
    assert!(results.iter().all(|r| r.passed), "{}", report.join("\n"));
    assert_eq!(results[0].tracking_id, format!("val-test:{}", all[0].id));
}
