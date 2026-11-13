//! Arranque de myfactory-memory para las pruebas: Postgres real (esquema nuevo
//! por prueba), git real, carpetas temporales y un tracker en memoria.
//! Necesitan `TEST_DATABASE_URL`; sin ella, las pruebas se saltan.

#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use myfactory_memory::{
    Config, Ctx,
    graph::{Graph, NoGraph},
    tracker::MemoryTracker,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tonic::transport::Channel;

pub struct Harness {
    pub channel: Channel,
    pub tracker: Arc<MemoryTracker>,
    pub config: Config,
    pub pool: sqlx::PgPool,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<anyhow::Result<()>>,
    pub dir: tempfile::TempDir,
}

impl Harness {
    pub async fn stop(mut self) {
        let _ = self.shutdown.take().unwrap().send(());
        self.server.await.unwrap().unwrap();
    }

    /// Acciones registradas en tracking, en orden.
    pub fn actions(&self) -> Vec<String> {
        self.tracker
            .steps
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.action.clone())
            .collect()
    }
}

pub async fn start() -> Option<Harness> {
    start_with(|_| {}).await
}

pub async fn start_with(tune: impl FnOnce(&mut Config)) -> Option<Harness> {
    start_full(tune, Arc::new(NoGraph)).await
}

pub async fn start_full(tune: impl FnOnce(&mut Config), graph: Arc<dyn Graph>) -> Option<Harness> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return None;
    };
    let schema = format!("memory_test_{}", uuid::Uuid::new_v4().simple());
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
        .max_connections(10)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap();
    myfactory_memory::MIGRATOR.run(&pool).await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::with_workspaces(dir.path().join("workspaces"));
    tune(&mut config);
    let tracker = Arc::new(MemoryTracker::default());
    let ctx = Arc::new(Ctx {
        pool: pool.clone(),
        config: config.clone(),
        tracker: tracker.clone(),
        graph,
    });
    let socket = dir.path().join("myfactory-memory.sock");
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        myfactory_memory::serve(ctx, &server_socket, async {
            let _ = rx.await;
        })
        .await
    });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Some(Harness {
        channel: myfactory_rpc::uds::channel(&socket).unwrap(),
        tracker,
        config,
        pool,
        shutdown: Some(tx),
        server,
        dir,
    })
}
