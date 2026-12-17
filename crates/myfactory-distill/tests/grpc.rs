//! Pruebas de integración de myfactory-distill: servidor real sobre UDS y
//! Postgres real. Necesitan `TEST_DATABASE_URL`; sin ella, se saltan.

use std::sync::Arc;
use std::time::Duration;

use myfactory_proto::distill::v1::{
    ClaimJobRequest, CreateModelVersionRequest, ExampleStatus, FinishJobRequest,
    FreezeDatasetRequest, GetActiveModelRequest, GetOverviewRequest, ModelStatus,
    ModelVersionRequest, Origin, RecordExampleRequest, RecordFailureRequest, Split,
    distill_service_client::DistillServiceClient,
};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tonic::{Code, transport::Channel};

struct Harness {
    client: DistillServiceClient<Channel>,
    ctx: Arc<myfactory_distill::Ctx>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<anyhow::Result<()>>,
    dir: tempfile::TempDir,
}

impl Harness {
    async fn stop(mut self) {
        let _ = self.shutdown.take().unwrap().send(());
        self.server.await.unwrap().unwrap();
    }
}

async fn start(tune: impl FnOnce(&mut myfactory_distill::Config)) -> Option<Harness> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return None;
    };
    let schema = format!("distill_test_{}", uuid::Uuid::new_v4().simple());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let options: PgConnectOptions = url.parse().unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap();
    myfactory_distill::MIGRATOR.run(&pool).await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let mut config = myfactory_distill::Config {
        models_dir: dir.path().join("models"),
        ..Default::default()
    };
    tune(&mut config);
    let ctx = Arc::new(myfactory_distill::Ctx {
        store: myfactory_distill::store::Store::new(pool),
        config,
        tracking: None,
    });
    let socket = dir.path().join("myfactory-distill.sock");
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let (server_socket, server_ctx) = (socket.clone(), ctx.clone());
    let server = tokio::spawn(async move {
        myfactory_distill::serve(server_ctx, &server_socket, async {
            let _ = rx.await;
        })
        .await
    });
    for _ in 0..50 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let client = DistillServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());
    Some(Harness {
        client,
        ctx,
        shutdown: Some(tx),
        server,
        dir,
    })
}

const PROJECT: &str = "0190a0b0-0000-7000-8000-000000000001";

fn example(op: &str, output: &str) -> RecordExampleRequest {
    RecordExampleRequest {
        project_id: PROJECT.into(),
        module: "pedidos".into(),
        module_kind: "service".into(),
        operation: op.into(),
        task_id: "t1".into(),
        base_commit: "aaaa".into(),
        commit: "bbbb".into(),
        origin: Origin::Teacher as i32,
        system: "Eres el programador de operaciones.".into(),
        input: format!("Escribe {op}"),
        output: output.into(),
        model: "claude-sonnet-5-5".into(),
        cycles: 1,
        checks: "build y tests correctos".into(),
        review: "aprobado".into(),
        corrects_failure_ids: vec![],
    }
}

#[tokio::test]
async fn capture_dataset_train_evaluate_and_activate() {
    let Some(h) = start(|_| {}).await else { return };
    let mut c = h.client.clone();

    // Captura: aprobados, duplicados y cuarentena.
    let mut benchmark_op = None;
    for i in 0..40 {
        let op = format!("op_{i}");
        let e = c
            .record_example(example(
                &op,
                &format!("pub async fn handle() {{ /* {i} */ }}"),
            ))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(e.status, ExampleStatus::Approved as i32);
        if e.split == Split::Benchmark as i32 && benchmark_op.is_none() {
            benchmark_op = Some((op, e.id));
        }
    }
    let (_, bench_id) = benchmark_op.expect("alguna operación va al benchmark");
    let again = c
        .record_example(example("op_0", "pub async fn handle() { /* 0 */ }"))
        .await
        .unwrap()
        .into_inner();
    assert!(again.duplicate);
    let leaked = c
        .record_example(example("op_x", "const K: &str = \"AKIAIOSFODNN7EXAMPLE\";"))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(leaked.status, ExampleStatus::Quarantined as i32);
    assert!(leaked.status_reason.contains("AWS"));
    let bad = c
        .record_example(RecordExampleRequest {
            output: String::new(),
            ..example("op_y", "")
        })
        .await
        .unwrap_err();
    assert_eq!(bad.code(), Code::InvalidArgument);

    // Un intento del Student y la corrección del Teacher.
    let failure = c
        .record_failure(RecordFailureRequest {
            project_id: PROJECT.into(),
            module: "pedidos".into(),
            operation: "op_z".into(),
            input: "Escribe op_z".into(),
            output: "fn roto(".into(),
            errors: "no compila".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    let corrected = c
        .record_example(RecordExampleRequest {
            origin: Origin::TeacherCorrection as i32,
            corrects_failure_ids: vec![failure.id.clone()],
            ..example("op_z", "pub async fn handle() { /* z */ }")
        })
        .await
        .unwrap()
        .into_inner();
    let failures = c
        .list_failures(myfactory_proto::distill::v1::ListFailuresRequest::default())
        .await
        .unwrap()
        .into_inner()
        .failures;
    assert_eq!(failures[0].corrected_by, corrected.id);

    // Sin dataset no se puede entrenar.
    let e = c
        .create_model_version(CreateModelVersionRequest {
            train: true,
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), Code::FailedPrecondition);

    // Dataset congelado y escrito.
    let d = c
        .freeze_dataset(FreezeDatasetRequest {
            format: String::new(),
            requested_by: "prueba".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(d.version, "d0001");
    assert_eq!(
        d.train + d.valid + d.benchmark,
        41,
        "sin el de la cuarentena"
    );
    let dir = h.dir.path().join("models/datasets/d0001");
    let train = std::fs::read_to_string(dir.join("train.jsonl")).unwrap();
    assert_eq!(train.lines().count() as i32, d.train);
    let bench = std::fs::read_to_string(dir.join("benchmark.jsonl")).unwrap();
    assert!(bench.contains(&bench_id));

    // Entrenar: el entrenador pide el trabajo y devuelve las salidas.
    let m = c
        .create_model_version(CreateModelVersionRequest {
            train: true,
            requested_by: "prueba".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(m.status, ModelStatus::Training as i32);
    assert_eq!(m.adapter_path, "adapters/m0001");
    let none = c
        .claim_job(ClaimJobRequest {
            kinds: vec!["evaluate".into()],
            worker: "code".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(none.job.is_none());
    let job = c
        .claim_job(ClaimJobRequest {
            kinds: vec!["train".into()],
            worker: "trainer".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .job
        .unwrap();
    let payload: Value = serde_json::from_str(&job.payload).unwrap();
    assert_eq!(payload["dataset_dir"], "datasets/d0001");
    assert_eq!(payload["hyperparams"]["lora_rank"], 8);
    c.finish_job(FinishJobRequest {
        id: job.id,
        ok: true,
        error: String::new(),
        result: json!({
            "mlx_version": "0.30.0",
            "metrics": {"train_loss": 0.5, "valid_loss": 0.7},
            "benchmark": [{"example_id": bench_id, "output": "fn x() {}", "latency_ms": 900}],
        })
        .to_string(),
    })
    .await
    .unwrap();

    // Evaluar: myfactory-code comprueba las salidas.
    let eval = c
        .claim_job(ClaimJobRequest {
            kinds: vec!["evaluate".into()],
            worker: "code".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .job
        .unwrap();
    let payload: Value = serde_json::from_str(&eval.payload).unwrap();
    assert_eq!(payload["cases"][0]["output"], "fn x() {}");
    assert_eq!(payload["cases"][0]["base_commit"], "aaaa");
    c.finish_job(FinishJobRequest {
        id: eval.id,
        ok: true,
        error: String::new(),
        result: json!({"cases": [{"example_id": bench_id, "implemented": true, "compiled": true,
            "tests_passed": true, "rules_tested": true}]})
        .to_string(),
    })
    .await
    .unwrap();
    let ov = c
        .get_overview(GetOverviewRequest {})
        .await
        .unwrap()
        .into_inner();
    let v = &ov.versions[0];
    assert_eq!(v.status, ModelStatus::Evaluated as i32);
    assert_eq!(v.mlx_version, "0.30.0");
    let metrics: Value = serde_json::from_str(&v.metrics).unwrap();
    assert_eq!(metrics["benchmark"]["passed"], 1);
    assert_eq!(metrics["benchmark"]["latency_ms_avg"], 900);
    assert!(metrics["benchmark"].get("by_case").is_none());
    assert!(ov.active.is_none(), "sin promoción automática");

    // Activar a mano: encola el trabajo serve.
    c.activate_model_version(ModelVersionRequest {
        id: m.id.clone(),
        requested_by: String::new(),
    })
    .await
    .unwrap();
    let active = c
        .get_active_model(GetActiveModelRequest {})
        .await
        .unwrap()
        .into_inner();
    assert!(active.active);
    let serve = c
        .claim_job(ClaimJobRequest {
            kinds: vec!["serve".into()],
            worker: "trainer".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .job
        .unwrap();
    let payload: Value = serde_json::from_str(&serve.payload).unwrap();
    assert_eq!(payload["adapter_path"], "adapters/m0001");

    // Retirarla deja sin versión activa.
    c.retire_model_version(ModelVersionRequest {
        id: m.id.clone(),
        requested_by: String::new(),
    })
    .await
    .unwrap();
    assert!(
        !c.get_active_model(GetActiveModelRequest {})
            .await
            .unwrap()
            .into_inner()
            .active
    );
    h.stop().await;
}

#[tokio::test]
async fn learning_round_trains_and_promotes_alone() {
    let Some(h) = start(|c| {
        c.min_new_examples = 5;
        c.auto_promote = true;
    })
    .await
    else {
        return;
    };
    let mut c = h.client.clone();
    for i in 0..4 {
        c.record_example(example(&format!("op_{i}"), &format!("fn a{i}() {{}}")))
            .await
            .unwrap();
    }
    myfactory_distill::learning_round(&h.ctx).await.unwrap();
    let ov = c
        .get_overview(GetOverviewRequest {})
        .await
        .unwrap()
        .into_inner();
    assert!(ov.datasets.is_empty(), "aún faltan ejemplos");

    for i in 4..30 {
        c.record_example(example(&format!("op_{i}"), &format!("fn a{i}() {{}}")))
            .await
            .unwrap();
    }
    // La misma salida para la misma operación no enseña nada nuevo.
    c.record_example(RecordExampleRequest {
        input: "otro contexto".into(),
        ..example("op_1", "fn a1() {}")
    })
    .await
    .unwrap();
    myfactory_distill::learning_round(&h.ctx).await.unwrap();
    let ov = c
        .get_overview(GetOverviewRequest {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(ov.datasets.len(), 1);
    assert_eq!(
        ov.datasets[0].train + ov.datasets[0].valid + ov.datasets[0].benchmark,
        30
    );
    assert_eq!(ov.versions.len(), 1);
    // Con un entrenamiento en marcha no se encola otro.
    myfactory_distill::learning_round(&h.ctx).await.unwrap();
    let ov = c
        .get_overview(GetOverviewRequest {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(ov.versions.len(), 1);

    // Sin casos de benchmark que generar, la versión queda evaluada; con
    // casos que pasan, se promociona sola.
    let job = c
        .claim_job(ClaimJobRequest {
            kinds: vec!["train".into()],
            worker: "trainer".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .job
        .unwrap();
    let bench_ids: Vec<String> =
        std::fs::read_to_string(h.dir.path().join("models/datasets/d0001/benchmark.jsonl"))
            .unwrap()
            .lines()
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["example_id"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
    assert!(!bench_ids.is_empty());
    c.finish_job(FinishJobRequest {
        id: job.id,
        ok: true,
        error: String::new(),
        result: json!({"metrics": {}, "benchmark": bench_ids.iter()
            .map(|id| json!({"example_id": id, "output": "fn x() {}", "latency_ms": 10}))
            .collect::<Vec<_>>()})
        .to_string(),
    })
    .await
    .unwrap();
    let eval = c
        .claim_job(ClaimJobRequest {
            kinds: vec!["evaluate".into()],
            worker: "code".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .job
        .unwrap();
    c.finish_job(FinishJobRequest {
        id: eval.id,
        ok: true,
        error: String::new(),
        result: json!({"cases": bench_ids.iter().map(|id| json!({"example_id": id,
            "implemented": true, "compiled": true, "tests_passed": true, "rules_tested": true})).collect::<Vec<_>>()})
        .to_string(),
    })
    .await
    .unwrap();
    let active = c
        .get_active_model(GetActiveModelRequest {})
        .await
        .unwrap()
        .into_inner();
    assert!(active.active, "promoción automática");
    h.stop().await;
}
