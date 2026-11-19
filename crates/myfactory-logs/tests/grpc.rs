//! Pruebas de integración de myfactory-logs: servidor real sobre UDS y
//! Postgres real. Necesitan `TEST_DATABASE_URL`; sin ella, se saltan.

use std::time::Duration;

use myfactory_proto::logs::v1::{
    GetFlowRequest, IngestRequest, ListCollectionsRequest, LogSource, QueryLogsRequest, RawLogs,
    SetCollectionRequest, TailLogsRequest, logs_service_client::LogsServiceClient,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio_stream::StreamExt;
use tonic::transport::Channel;

struct Harness {
    client: LogsServiceClient<Channel>,
    pool: sqlx::PgPool,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<anyhow::Result<()>>,
    _dir: tempfile::TempDir,
}

async fn start() -> Option<Harness> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return None;
    };
    let schema = format!("logs_test_{}", uuid::Uuid::new_v4().simple());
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
    myfactory_logs::MIGRATOR.run(&pool).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("myfactory-logs.sock");
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let (p, s) = (pool.clone(), socket.clone());
    let server = tokio::spawn(async move {
        let settings = myfactory_logs::collector::Settings {
            poll: Duration::from_secs(3600),
            retention_days: 7,
            max_lines_per_module: 1000,
        };
        myfactory_logs::serve(p, None, settings, &s, async {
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
    let client = LogsServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());
    Some(Harness {
        client,
        pool,
        shutdown: Some(tx),
        server,
        _dir: dir,
    })
}

const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
const API: &str = "22222222-2222-2222-2222-222222222222";
const SVC: &str = "33333333-3333-3333-3333-333333333333";

fn batch(module_id: &str, module: &str, lines: &[&str]) -> RawLogs {
    RawLogs {
        project_id: PROJECT.into(),
        module_id: module_id.into(),
        module: module.into(),
        source: LogSource::Validation as i32,
        source_id: "val-1".into(),
        container: format!("mfv-val-1-{module}"),
        lines: lines.iter().map(|s| s.to_string()).collect(),
    }
}

#[tokio::test]
async fn ingest_query_flow_and_tail() {
    let Some(mut h) = start().await else { return };
    let api = [
        r#"2026-11-19T10:00:00.000Z {"timestamp":"2026-11-19T10:00:00.000Z","level":"INFO","message":"logs en JSON","module":"tienda-api"}"#,
        r#"2026-11-19T10:00:01.300Z {"timestamp":"2026-11-19T10:00:01.300Z","level":"WARN","message":"http","ms":300,"status":404,"span":{"tracking_id":"val-1:c-1","module":"tienda-api","method":"GET","path":"/orders/x","name":"http"}}"#,
        "texto suelto sin marca",
    ];
    let svc = [
        r#"2026-11-19T10:00:01.200Z {"timestamp":"2026-11-19T10:00:01.200Z","level":"WARN","message":"rpc","ms":100,"code":"NotFound","reason":"ORDER_NOT_FOUND","span":{"tracking_id":"val-1:c-1","module":"pedidos","operation":"GetOrder","name":"rpc"}}"#,
    ];
    let r = h
        .client
        .ingest(IngestRequest {
            batches: vec![batch(API, "tienda-api", &api), batch(SVC, "pedidos", &svc)],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((r.stored, r.duplicated), (4, 0));
    // La misma línea otra vez no se repite (salvo la que no tiene marca de tiempo).
    let r = h
        .client
        .ingest(IngestRequest {
            batches: vec![batch(SVC, "pedidos", &svc)],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((r.stored, r.duplicated), (0, 1));

    // Filtros: por nivel, por texto y por módulo.
    let q = |min_level: &str, text: &str, module_id: &str| QueryLogsRequest {
        project_id: PROJECT.into(),
        min_level: min_level.into(),
        text: text.into(),
        module_id: module_id.into(),
        ..Default::default()
    };
    let warn = h
        .client
        .query_logs(q("warn", "", ""))
        .await
        .unwrap()
        .into_inner()
        .lines;
    assert_eq!(warn.len(), 2);
    let found = h
        .client
        .query_logs(q("", "ORDER_NOT", ""))
        .await
        .unwrap()
        .into_inner()
        .lines;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].tracking_id, "val-1:c-1");
    assert_eq!(found[0].operation, "GetOrder");
    let api_lines = h
        .client
        .query_logs(q("", "", API))
        .await
        .unwrap()
        .into_inner()
        .lines;
    assert_eq!(api_lines.len(), 3);

    // El flujo: la api empezó antes que el service.
    let flow = h
        .client
        .get_flow(GetFlowRequest {
            project_id: PROJECT.into(),
            tracking_id: "val-1:c-1".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(flow.lines.len(), 2);
    let hops: Vec<_> = flow
        .hops
        .iter()
        .map(|h| (h.module.as_str(), h.outcome.as_str()))
        .collect();
    assert_eq!(
        hops,
        [
            ("tienda-api", "404"),
            ("pedidos", "NotFound ORDER_NOT_FOUND")
        ]
    );

    // En vivo: lo nuevo llega por TailLogs.
    let mut tail = h
        .client
        .tail_logs(TailLogsRequest {
            project_id: PROJECT.into(),
            tracking_id: "val-1:c-2".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    let mut c = h.client.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        c.ingest(IngestRequest {
            batches: vec![batch(SVC, "pedidos", &[
                r#"2026-11-19T10:00:05Z {"level":"INFO","message":"rpc","ms":1,"code":"OK","span":{"tracking_id":"val-1:c-2","operation":"ListOrders"}}"#,
                r#"2026-11-19T10:00:06Z {"level":"INFO","message":"otra","span":{"tracking_id":"val-1:c-3"}}"#,
            ])],
        })
        .await
        .unwrap();
    });
    let got = tokio::time::timeout(Duration::from_secs(5), tail.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(got.operation, "ListOrders");

    // Recogida de lo desplegado.
    let c = h
        .client
        .set_collection(SetCollectionRequest {
            project_id: PROJECT.into(),
            module_id: SVC.into(),
            enabled: true,
        })
        .await
        .unwrap()
        .into_inner();
    assert!(c.enabled);
    let list = h
        .client
        .list_collections(ListCollectionsRequest {
            project_id: PROJECT.into(),
        })
        .await
        .unwrap()
        .into_inner()
        .collections;
    assert_eq!(list.len(), 1);

    // Retención: lo de 2026-11-19 es "antiguo" si se borra lo anterior a 2027.
    let store = myfactory_logs::store::Store::new(h.pool.clone());
    let n = store
        .prune_older("2027-01-01T00:00:00Z".parse().unwrap())
        .await
        .unwrap();
    assert!(n >= 5, "{n}");

    let _ = h.shutdown.take().unwrap().send(());
    drop(tail);
    h.server.await.unwrap().unwrap();
}

/// En el servidor del proyecto: lo que envía un módulo sale por `export` tal
/// cual llegó, y MyFactory lo guarda sin repetir lo que ya tenía.
#[tokio::test]
async fn export_gives_the_lines_as_they_came() {
    let Some(mut h) = start().await else { return };
    let store = myfactory_logs::store::Store::new(h.pool.clone());
    let (project, api) = (PROJECT.parse().unwrap(), API.parse().unwrap());
    assert!(!store.has_lines(project, api).await.unwrap(), "nunca envió");

    let lines = [
        r#"2026-11-19T10:00:00.000Z {"timestamp":"2026-11-19T10:00:00.000Z","level":"INFO","message":"uno"}"#,
        r#"2026-11-19T10:00:02.000Z {"timestamp":"2026-11-19T10:00:02.000Z","level":"INFO","message":"dos"}"#,
    ];
    let mut b = batch(API, "tienda-api", &lines);
    b.source = LogSource::Deploy as i32;
    b.source_id = String::new();
    h.client
        .ingest(IngestRequest {
            batches: vec![b.clone()],
        })
        .await
        .unwrap();
    assert!(store.has_lines(project, api).await.unwrap());

    let all = store
        .raw_since(project, api, "2026-11-19T00:00:00Z".parse().unwrap(), 100)
        .await
        .unwrap();
    assert_eq!(all, lines);
    let later = store
        .raw_since(project, api, "2026-11-19T10:00:01Z".parse().unwrap(), 100)
        .await
        .unwrap();
    assert_eq!(later, [lines[1]]);

    // Lo exportado, guardado otra vez con el mismo origen, no se repite.
    b.lines = all;
    let r = h
        .client
        .ingest(IngestRequest { batches: vec![b] })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((r.stored, r.duplicated), (0, 2));

    let _ = h.shutdown.take().unwrap().send(());
    h.server.await.unwrap().unwrap();
}
