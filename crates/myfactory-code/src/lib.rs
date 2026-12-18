//! myfactory-code: genera el código del plan con agentes.
//!
//! - Planificador: convierte el plan de un módulo en tareas; una persona las
//!   aprueba.
//! - Programador: uno por tarea, en su worktree, con herramientas que no le
//!   dejan salir de él (sin terminal, sin git, sin red).
//! - Verificador: build, tests y lint en el sandbox y revisión del diff con
//!   LLM; si pasa, myfactory-memory integra la tarea en main.
//!
//! Tiene su propia cola en el esquema `code` y registra cada paso (y el uso
//! de IA de cada llamada) en myfactory-tracking.

pub mod agents;
pub mod build_memory;
pub mod cleanup;
pub mod evaluate;
pub mod health;
pub mod llmcall;
pub mod rules;
pub mod runner;
pub mod sandbox;
pub mod service;
pub mod store;
pub mod student;
pub mod teacher;
pub mod tools;
pub mod tracker;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use myfactory_llm::Providers;
use myfactory_proto::code::v1::code_service_server::CodeServiceServer;
use myfactory_proto::memory::v1::{
    graph_service_client::GraphServiceClient, module_service_client::ModuleServiceClient,
    project_service_client::ProjectServiceClient, workspace_service_client::WorkspaceServiceClient,
};
use tonic::transport::{Channel, Server};

/// Migraciones del esquema `code`, incluidas en el binario.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

#[derive(Clone, Debug)]
pub struct Config {
    pub poll_interval: Duration,
    /// Tareas a la vez en esta instancia (todas los proyectos).
    pub max_concurrent_tasks: usize,
    /// Carpeta `sandbox/` del volumen de workspaces.
    pub sandbox_root: PathBuf,
    /// Cada cuánto se limpia sin esperar a que falte sitio (`HYGIENE_MINUTES`).
    pub hygiene_interval: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(3),
            max_concurrent_tasks: 3,
            sandbox_root: "/workspaces/sandbox".into(),
            hygiene_interval: Duration::from_secs(30 * 60),
        }
    }
}

/// Clientes de myfactory-memory.
#[derive(Clone)]
pub struct Memory {
    pub projects: ProjectServiceClient<Channel>,
    pub modules: ModuleServiceClient<Channel>,
    pub workspace: WorkspaceServiceClient<Channel>,
    pub graph: GraphServiceClient<Channel>,
}

impl Memory {
    pub fn new(channel: Channel) -> Self {
        let max = 64 * 1024 * 1024;
        Self {
            projects: ProjectServiceClient::new(channel.clone()).max_decoding_message_size(max),
            modules: ModuleServiceClient::new(channel.clone()).max_decoding_message_size(max),
            workspace: WorkspaceServiceClient::new(channel.clone()).max_decoding_message_size(max),
            graph: GraphServiceClient::new(channel).max_decoding_message_size(max),
        }
    }
}

pub struct Ctx {
    pub pool: sqlx::PgPool,
    pub config: Config,
    pub memory: Memory,
    pub tracker: Arc<dyn tracker::Tracker>,
    pub providers: Providers,
    pub sandbox: Arc<dyn sandbox::Sandbox>,
    /// Despierta a los trabajadores cuando hay trabajo nuevo.
    pub wake: tokio::sync::Notify,
    /// myfactory-ship: al terminar un plan, genera el Docker de su módulo.
    /// `None` en las pruebas que no lo usan.
    pub ship: Option<
        myfactory_proto::ship::v1::ship_service_client::ShipServiceClient<
            tonic::transport::Channel,
        >,
    >,
    /// myfactory-distill: ejemplos para los modelos propios y la versión
    /// activa del Student. `None` si no está (las tareas siguen igual).
    pub distill: Option<
        myfactory_proto::distill::v1::distill_service_client::DistillServiceClient<
            tonic::transport::Channel,
        >,
    >,
}

/// Arranca el servidor gRPC y los trabajadores hasta que `shutdown` termine.
pub async fn serve(
    ctx: Arc<Ctx>,
    socket: &Path,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    let recovered = store::recover(&ctx.pool).await?;
    if recovered > 0 {
        tracing::info!(recovered, "interrupted tasks go back to the queue");
    }
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let planner = tokio::spawn(runner::planner_loop(ctx.clone(), stop_rx.clone()));
    let splitter = tokio::spawn(runner::splitter_loop(ctx.clone(), stop_rx.clone()));
    let hygiene = tokio::spawn(cleanup::hygiene_loop(ctx.clone(), stop_rx.clone()));
    let evaluator = tokio::spawn(evaluate::evaluate_loop(ctx.clone(), stop_rx.clone()));
    let dispatcher = tokio::spawn(runner::dispatch_loop(ctx.clone(), stop_rx));

    let (health_reporter, health_service) = tonic_health::server::health_reporter();
    health_reporter
        .set_serving::<CodeServiceServer<service::Coder>>()
        .await;
    let incoming = myfactory_rpc::uds::bind(socket)?;
    tracing::info!(socket = %socket.display(), "myfactory-code escuchando");
    Server::builder()
        .add_service(health_service)
        .add_service(CodeServiceServer::new(service::Coder { ctx: ctx.clone() }))
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await?;
    let _ = stop_tx.send(true);
    planner.abort();
    splitter.abort();
    hygiene.abort();
    evaluator.abort();
    dispatcher.abort();
    let _ = std::fs::remove_file(socket);
    tracing::info!("myfactory-code parado");
    Ok(())
}
