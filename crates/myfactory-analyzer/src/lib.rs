//! myfactory-analyzer: análisis estático de una carpeta del workspace: una
//! importación (`legacy/<importación>/`) o la carpeta de un módulo.
//!
//! Tiene su propia cola de análisis en el esquema `analyzer` de Postgres.
//! Lee el código desde un worktree de lectura que le da myfactory-memory y le
//! envía el grafo del código; registra el progreso en myfactory-tracking.
//!
//! Tiene una segunda cola, la de extracción de reglas ([`extraction`]): de
//! los hechos de una parte detectada a las reglas genéricas de su módulo,
//! con el LLM. Es la única parte del servicio que escribe en el workspace
//! (`<módulo>/rules/`, en su propio worktree).

pub mod ai_call;
pub mod analysis;
pub mod database;
pub mod database_link;
pub mod extraction;
pub mod link_ai;
pub mod pdf;
pub mod plan;
pub mod security;
pub mod service;
pub mod split_ai;
pub mod store;
pub mod tracker;
pub mod worker;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use myfactory_proto::analyzer::v1::analyzer_service_server::AnalyzerServiceServer;
use myfactory_proto::memory::v1::{
    database_service_client::DatabaseServiceClient, graph_service_client::GraphServiceClient,
    module_service_client::ModuleServiceClient, project_service_client::ProjectServiceClient,
    workspace_service_client::WorkspaceServiceClient,
};
use tonic::transport::{Channel, Server};

/// Migraciones del esquema `analyzer`, incluidas en el binario.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Mensajes gRPC de hasta 64 MiB (el grafo de un repositorio grande).
const MAX_MESSAGE: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Config {
    /// Cada cuánto se mira la cola si nadie avisa.
    pub poll_interval: Duration,
    /// Caducidad del worktree de lectura (segundos).
    pub worktree_ttl_seconds: i32,
    pub trivy: security::TrivyConfig,
    pub typst: pdf::TypstConfig,
    /// Reglas de cuántos módulos se escriben a la vez (cada una en su
    /// trabajador; un módulo grande no hace esperar a los demás).
    pub rules_workers: usize,
    /// Trozos de una misma fase de la extracción que se preguntan a la vez
    /// al modelo (operaciones, reglas, flujos y pantallas). El vocabulario va
    /// siempre en orden: cada trozo recibe los términos de los anteriores.
    pub rules_parallel_chunks: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(5),
            worktree_ttl_seconds: 1800,
            trivy: Default::default(),
            typst: Default::default(),
            rules_workers: 3,
            rules_parallel_chunks: 2,
        }
    }
}

impl Config {
    /// `POLL_INTERVAL_MS`, `WORKTREE_TTL_SECONDS`, `TRIVY_BIN`,
    /// `TRIVY_CACHE_DIR`, `TRIVY_TIMEOUT_SECONDS`, `TYPST_BIN` y
    /// `RULES_WORKERS` (por defecto 3) y `RULES_PARALLEL_CHUNKS` (por defecto 2;
    /// 1 = de uno en uno).
    pub fn from_env() -> anyhow::Result<Self> {
        let mut c = Self::default();
        if let Ok(v) = std::env::var("RULES_WORKERS") {
            c.rules_workers = v
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=16).contains(n))
                .ok_or_else(|| anyhow::anyhow!("RULES_WORKERS must be a number between 1 and 16"))?;
        }
        if let Ok(v) = std::env::var("RULES_PARALLEL_CHUNKS") {
            c.rules_parallel_chunks = v
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=8).contains(n))
                .ok_or_else(|| {
                    anyhow::anyhow!("RULES_PARALLEL_CHUNKS must be a number between 1 and 8")
                })?;
        }
        if let Ok(v) = std::env::var("POLL_INTERVAL_MS") {
            c.poll_interval = Duration::from_millis(v.parse()?);
        }
        if let Ok(v) = std::env::var("WORKTREE_TTL_SECONDS") {
            c.worktree_ttl_seconds = v.parse()?;
        }
        if let Ok(v) = std::env::var("TRIVY_BIN") {
            c.trivy.bin = v;
        }
        if let Ok(v) = std::env::var("TRIVY_CACHE_DIR") {
            c.trivy.cache_dir = Some(v);
        }
        if let Ok(v) = std::env::var("TRIVY_TIMEOUT_SECONDS") {
            c.trivy.timeout = Duration::from_secs(v.parse()?);
        }
        if let Ok(v) = std::env::var("TYPST_BIN") {
            c.typst.bin = v;
        }
        Ok(c)
    }
}

/// Clientes de myfactory-memory.
#[derive(Clone)]
pub struct Memory {
    pub projects: ProjectServiceClient<Channel>,
    pub modules: ModuleServiceClient<Channel>,
    pub workspace: WorkspaceServiceClient<Channel>,
    pub graph: GraphServiceClient<Channel>,
    pub databases: DatabaseServiceClient<Channel>,
}

impl Memory {
    pub fn new(channel: Channel) -> Self {
        Self {
            projects: ProjectServiceClient::new(channel.clone()),
            modules: ModuleServiceClient::new(channel.clone()),
            workspace: WorkspaceServiceClient::new(channel.clone())
                .max_decoding_message_size(MAX_MESSAGE),
            databases: DatabaseServiceClient::new(channel.clone())
                .max_decoding_message_size(MAX_MESSAGE),
            graph: GraphServiceClient::new(channel)
                .max_encoding_message_size(MAX_MESSAGE)
                .max_decoding_message_size(MAX_MESSAGE),
        }
    }
}

/// Estado compartido por el servicio gRPC y el trabajador.
pub struct Ctx {
    pub pool: sqlx::PgPool,
    pub config: Config,
    pub memory: Memory,
    pub tracker: Arc<dyn tracker::Tracker>,
    /// Despierta al trabajador cuando se encola un análisis.
    pub wake: tokio::sync::Notify,
    /// Proveedores de IA (extracción de reglas).
    pub providers: myfactory_llm::Providers,
    /// Despierta al trabajador de extracciones cuando se encola una.
    pub wake_rules: tokio::sync::Notify,
}

/// Arranca el servidor gRPC en `socket` y el trabajador, hasta que
/// `shutdown` termine.
pub async fn serve(
    ctx: Arc<Ctx>,
    socket: &Path,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    let requeued = store::requeue_running(&ctx.pool).await?;
    if requeued > 0 {
        tracing::info!(requeued, "interrupted analyses go back to the queue");
    }
    let requeued = extraction::store::requeue_running(&ctx.pool).await?;
    if requeued > 0 {
        tracing::info!(requeued, "interrupted extractions go back to the queue");
    }
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(worker::run(ctx.clone(), stop_rx.clone()));
    // Varios trabajadores de reglas: la cola los reparte (SKIP LOCKED).
    let rules_workers: Vec<_> = (0..ctx.config.rules_workers.max(1))
        .map(|_| tokio::spawn(extraction::run(ctx.clone(), stop_rx.clone())))
        .collect();

    let (health_reporter, health_service) = tonic_health::server::health_reporter();
    health_reporter
        .set_serving::<AnalyzerServiceServer<service::Analyzer>>()
        .await;
    let incoming = myfactory_rpc::uds::bind(socket)?;
    tracing::info!(socket = %socket.display(), "myfactory-analyzer listening");
    Server::builder()
        .add_service(health_service)
        .add_service(AnalyzerServiceServer::new(service::Analyzer {
            ctx: ctx.clone(),
        }))
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await?;
    // Un análisis en marcha se corta: al arrancar vuelve a la cola.
    let _ = stop_tx.send(true);
    worker.abort();
    for w in rules_workers {
        w.abort();
    }
    let _ = std::fs::remove_file(socket);
    tracing::info!("myfactory-analyzer stopped");
    Ok(())
}
