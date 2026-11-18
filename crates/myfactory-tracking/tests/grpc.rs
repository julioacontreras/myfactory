//! Pruebas de integración de myfactory-tracking: servidor real sobre UDS
//! y Postgres real. Necesitan `TEST_DATABASE_URL` (un usuario que pueda crear
//! esquemas); sin ella, se saltan.

use std::time::Duration;

use myfactory_proto::tracking::v1::{
    ListStepsRequest, LlmUsage, RecordStepRequest, Step, StepStatus, SubscribeRequest,
    tracking_service_client::TrackingServiceClient,
};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio_stream::StreamExt;
use tonic::{Code, transport::Channel};

struct Harness {
    client: TrackingServiceClient<Channel>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<anyhow::Result<()>>,
    _dir: tempfile::TempDir,
}

impl Harness {
    async fn stop(mut self) {
        let _ = self.shutdown.take().unwrap().send(());
        self.server.await.unwrap().unwrap();
    }
}

/// Arranca el servicio en un esquema de Postgres nuevo y un socket temporal.
async fn start() -> Option<Harness> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return None;
    };
    let schema = format!("tracking_test_{}", uuid::Uuid::new_v4().simple());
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
    myfactory_tracking::MIGRATOR.run(&pool).await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("myfactory-tracking.sock");
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        myfactory_tracking::serve(pool, &server_socket, async {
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
    let client = TrackingServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());
    Some(Harness {
        client,
        shutdown: Some(tx),
        server,
        _dir: dir,
    })
}

fn step(project: &str, action: &str, status: StepStatus) -> RecordStepRequest {
    RecordStepRequest {
        project_id: project.to_owned(),
        service: "myfactory-code".into(),
        job_id: "job-1".into(),
        action: action.into(),
        status: status as i32,
        message: format!("{action} en marcha"),
        ..Default::default()
    }
}

async fn next(stream: &mut tonic::Streaming<Step>) -> Step {
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("no llegó ningún paso")
        .expect("el stream terminó")
        .expect("error en el stream")
}

#[tokio::test]
async fn records_lists_and_validates() {
    let Some(mut h) = start().await else { return };
    let project = uuid::Uuid::new_v4().to_string();

    // Un paso con detalles y uso de IA vuelve completo.
    let mut req = step(&project, "agent.code", StepStatus::Succeeded);
    req.details = myfactory_rpc::json::json_to_struct(&json!({"files": ["a.rs"], "turns": 12}));
    req.llm_usage = Some(LlmUsage {
        purpose: "code".into(),
        profile: "standard".into(),
        provider: "claude".into(),
        model: "claude-sonnet-5-5".into(),
        input_tokens: 1000,
        output_tokens: 200,
        cache_read_tokens: 800,
        cost_micros_usd: 4000,
        cache_write_tokens: 300,
    });
    let first = h.client.record_step(req).await.unwrap().into_inner();
    assert!(first.id > 0);
    assert_eq!(first.status, StepStatus::Succeeded as i32);
    assert_eq!(first.llm_usage.as_ref().unwrap().model, "claude-sonnet-5-5");
    assert_eq!(first.llm_usage.as_ref().unwrap().cache_write_tokens, 300);
    assert_eq!(
        myfactory_rpc::json::struct_to_json(first.details.as_ref().unwrap()),
        json!({"files": ["a.rs"], "turns": 12})
    );

    // Subpaso con padre.
    let mut child = step(&project, "agent.verify", StepStatus::Started);
    child.parent_step_id = first.id;
    let child = h.client.record_step(child).await.unwrap().into_inner();
    assert_eq!(child.parent_step_id, first.id);

    // Otro proyecto no aparece al filtrar.
    let other = uuid::Uuid::new_v4().to_string();
    h.client
        .record_step(step(&other, "workspace.integrate", StepStatus::Succeeded))
        .await
        .unwrap();

    // Listado del más reciente al más antiguo, con paginación.
    let page = h
        .client
        .list_steps(ListStepsRequest {
            project_id: project.clone(),
            page_size: 1,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(page.steps.len(), 1);
    assert_eq!(page.steps[0].id, child.id);
    assert_eq!(page.next_before_id, child.id);
    let page2 = h
        .client
        .list_steps(ListStepsRequest {
            project_id: project.clone(),
            before_id: page.next_before_id,
            page_size: 1,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(page2.steps.len(), 1);
    assert_eq!(page2.steps[0].id, first.id);
    assert_eq!(page2.next_before_id, 0);

    // Validaciones.
    let mut bad = step(&project, "x", StepStatus::Started);
    bad.service = String::new();
    assert_eq!(
        h.client.record_step(bad).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    let bad = step(&project, "x", StepStatus::Unspecified);
    assert_eq!(
        h.client.record_step(bad).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    let bad = step("no-es-uuid", "x", StepStatus::Started);
    assert_eq!(
        h.client.record_step(bad).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    let mut bad = step(&project, "x", StepStatus::Started);
    bad.parent_step_id = 999_999;
    assert_eq!(
        h.client.record_step(bad).await.unwrap_err().code(),
        Code::InvalidArgument
    );

    h.stop().await;
}

#[tokio::test]
async fn subscribe_resumes_and_filters_by_project() {
    let Some(mut h) = start().await else { return };
    let project = uuid::Uuid::new_v4().to_string();
    let other = uuid::Uuid::new_v4().to_string();

    let s1 = h
        .client
        .record_step(step(&project, "a", StepStatus::Started))
        .await
        .unwrap()
        .into_inner();
    let s2 = h
        .client
        .record_step(step(&project, "b", StepStatus::Progress))
        .await
        .unwrap()
        .into_inner();

    // Reanuda después de s1: primero recibe s2 desde Postgres.
    let mut resumed = h
        .client
        .subscribe(SubscribeRequest {
            project_id: project.clone(),
            after_id: s1.id,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(next(&mut resumed).await.id, s2.id);

    // Solo pasos nuevos, de todos los proyectos.
    let mut all = h
        .client
        .subscribe(SubscribeRequest::default())
        .await
        .unwrap()
        .into_inner();
    // Da tiempo a que la suscripción quede registrada antes de escribir.
    tokio::time::sleep(Duration::from_millis(100)).await;

    let s3 = h
        .client
        .record_step(step(&other, "c", StepStatus::Succeeded))
        .await
        .unwrap()
        .into_inner();
    let s4 = h
        .client
        .record_step(step(&project, "d", StepStatus::Succeeded))
        .await
        .unwrap()
        .into_inner();

    // La suscripción del proyecto se salta s3 (otro proyecto) y recibe s4.
    assert_eq!(next(&mut resumed).await.id, s4.id);
    // La suscripción global recibe los dos, en orden.
    assert_eq!(next(&mut all).await.id, s3.id);
    assert_eq!(next(&mut all).await.id, s4.id);

    // Parar el servicio con suscripciones abiertas no se queda colgado
    // y las suscripciones terminan.
    tokio::time::timeout(Duration::from_secs(5), h.stop())
        .await
        .expect("el servidor no paró con suscripciones abiertas");
    let end = tokio::time::timeout(Duration::from_secs(5), resumed.next())
        .await
        .unwrap();
    assert!(end.is_none() || end.unwrap().is_err());
    drop(all);
}

/// Los pasos de un trabajo heredan el módulo del primer paso que lo tiene.
#[tokio::test]
async fn module_is_inherited_by_job_and_filters() {
    let Some(mut h) = start().await else {
        return;
    };
    let project = uuid::Uuid::new_v4().to_string();
    let module = uuid::Uuid::new_v4().to_string();
    let record = |action: &str, job: &str, module_id: &str| RecordStepRequest {
        job_id: job.into(),
        module_id: module_id.into(),
        ..step(&project, action, StepStatus::Progress)
    };

    let first = h
        .client
        .record_step(record("task.start", "job-1", &module))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(first.module_id, module);
    // Mismo trabajo, sin módulo: lo hereda.
    let inherited = h
        .client
        .record_step(record("worktree.acquire", "job-1", ""))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(inherited.module_id, module);
    // Otro trabajo o sin trabajo: es un paso del proyecto.
    for job in ["job-2", ""] {
        let other = h
            .client
            .record_step(record("workspace.import", job, ""))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(other.module_id, "");
    }
    let bad = h.client.record_step(record("x", "", "no-uuid")).await;
    assert_eq!(bad.unwrap_err().code(), Code::InvalidArgument);

    let of_module = h
        .client
        .list_steps(ListStepsRequest {
            project_id: project.clone(),
            module_id: module.clone(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    let actions: Vec<_> = of_module.steps.iter().map(|s| s.action.as_str()).collect();
    assert_eq!(actions, ["worktree.acquire", "task.start"]);

    h.stop().await;
}

/// El uso de IA del proyecto (tokens y coste) suma las llamadas de todos los servicios.
#[tokio::test]
async fn llm_usage_sums_every_service() {
    let Some(mut h) = start().await else {
        return;
    };
    let project = uuid::Uuid::new_v4().to_string();
    let usage = |cost: i64| LlmUsage {
        purpose: "x".into(),
        profile: "standard".into(),
        provider: "claude".into(),
        model: "claude-sonnet-5-5".into(),
        cost_micros_usd: cost,
        // Leídos = entrada + caché: cost + 15. Escritos: cost / 10.
        input_tokens: cost,
        cache_read_tokens: 10,
        cache_write_tokens: 5,
        output_tokens: cost / 10,
    };
    for (service, cost) in [
        ("myfactory-code", 1_000),
        ("myfactory-code", 2_500),
        ("myfactory-ship", 400),
    ] {
        h.client
            .record_step(RecordStepRequest {
                service: service.into(),
                llm_usage: Some(usage(cost)),
                ..step(&project, "llm.call", StepStatus::Progress)
            })
            .await
            .unwrap();
    }
    // Pasos sin llamada a un modelo y de otro proyecto: no cuentan.
    h.client
        .record_step(step(&project, "task.start", StepStatus::Started))
        .await
        .unwrap();
    h.client
        .record_step(RecordStepRequest {
            llm_usage: Some(usage(99_999)),
            ..step(
                &uuid::Uuid::new_v4().to_string(),
                "llm.call",
                StepStatus::Progress,
            )
        })
        .await
        .unwrap();

    let u = h
        .client
        .get_llm_usage(myfactory_proto::tracking::v1::GetLlmUsageRequest {
            project_id: project.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((u.cost_micros_usd, u.calls), (3_900, 3));
    assert_eq!((u.tokens_read, u.tokens_written), (3_945, 390));
    let by: Vec<(String, i64, i64, i64, i64)> = u
        .by_service
        .iter()
        .map(|s| {
            (
                s.service.clone(),
                s.cost_micros_usd,
                s.calls,
                s.tokens_read,
                s.tokens_written,
            )
        })
        .collect();
    assert_eq!(
        by,
        [
            ("myfactory-code".to_owned(), 3_500, 2, 3_530, 350),
            ("myfactory-ship".to_owned(), 400, 1, 415, 40)
        ]
    );
    let empty = h
        .client
        .get_llm_usage(myfactory_proto::tracking::v1::GetLlmUsageRequest {
            project_id: uuid::Uuid::new_v4().to_string(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((empty.cost_micros_usd, empty.by_service.len()), (0, 0));
    let bad = h
        .client
        .get_llm_usage(myfactory_proto::tracking::v1::GetLlmUsageRequest {
            project_id: String::new(),
        })
        .await;
    assert_eq!(bad.unwrap_err().code(), Code::InvalidArgument);

    h.stop().await;
}
