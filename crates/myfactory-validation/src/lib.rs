//! myfactory-validation: prueba los módulos `api` (REST) y `service` (gRPC)
//! de un proyecto arrancándolos en el sandbox.
//!
//! - Casos desde las reglas, sin IA (`cases`).
//! - Fases: cada módulo solo (`isolated`), las api con sus service
//!   (`connected`) y las api con sus service parados (`service_down`).
//! - Todo corre en contenedores del sandbox, en una red interna propia de la
//!   validación (sin salida a internet); las peticiones las hace la sonda
//!   (`probe`), otro contenedor de esa red.
//! - Los logs de cada contenedor van a myfactory-logs, con el trackingId de
//!   cada caso.
//! - Vista previa de los frontends (`preview`): su build, servido por el
//!   NGINX de la fábrica.

pub mod cases;
pub mod devdata;
pub mod grpc;
pub mod legacy;
pub mod preview;
pub mod probe;
pub mod run;
pub mod schema;
pub mod service;
pub mod stack;
pub mod store;
pub mod tracker;
pub mod worker;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use myfactory_proto::memory::v1::{
    database_service_client::DatabaseServiceClient, module_service_client::ModuleServiceClient,
    project_service_client::ProjectServiceClient, workspace_service_client::WorkspaceServiceClient,
};
use myfactory_proto::validation::v1::validation_service_server::ValidationServiceServer;
use tonic::transport::{Channel, Server};

/// Migraciones del esquema `validation`, incluidas en el binario.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Clientes de myfactory-memory.
#[derive(Clone)]
pub struct Memory {
    pub projects: ProjectServiceClient<Channel>,
    pub modules: ModuleServiceClient<Channel>,
    pub workspace: WorkspaceServiceClient<Channel>,
    pub databases: DatabaseServiceClient<Channel>,
}

impl Memory {
    pub fn new(channel: Channel) -> Self {
        Self {
            projects: ProjectServiceClient::new(channel.clone()),
            modules: ModuleServiceClient::new(channel.clone()),
            workspace: WorkspaceServiceClient::new(channel.clone()),
            databases: DatabaseServiceClient::new(channel),
        }
    }
}

pub struct Context {
    pub pool: sqlx::PgPool,
    pub memory: Memory,
    pub tracker: tracker::Tracker,
    pub runner: run::Runner,
    pub sandbox: run::Sandbox,
    pub previews: preview::Previews,
    /// Data en develop: la base de datos de la última validación.
    pub devdata: devdata::DevData,
    pub poll_interval: Duration,
    pub wake: tokio::sync::Notify,
}

/// gRPC sobre `socket` y el trabajador, hasta que `shutdown` termine.
pub async fn serve(
    ctx: Arc<Context>,
    socket: &Path,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    let interrupted = store::fail_running(&ctx.pool).await?;
    if interrupted > 0 {
        tracing::warn!(
            interrupted,
            "validaciones interrumpidas por el reinicio: quedan con error"
        );
    }
    ctx.previews.fail_interrupted();
    let (health_reporter, health_service) = tonic_health::server::health_reporter();
    health_reporter
        .set_serving::<ValidationServiceServer<service::Validator>>()
        .await;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(worker::run(ctx.clone(), stop_rx));
    // Data en develop: para las bases de datos que nadie usa.
    let reaper = {
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            loop {
                tick.tick().await;
                ctx.devdata.reap(&ctx.runner).await;
            }
        })
    };
    let incoming = myfactory_rpc::uds::bind(socket)?;
    tracing::info!(socket = %socket.display(), "myfactory-validation escuchando");
    let shutdown = async move {
        shutdown.await;
        let _ = stop_tx.send(true);
    };
    Server::builder()
        .add_service(health_service)
        .add_service(ValidationServiceServer::new(service::Validator {
            ctx: ctx.clone(),
        }))
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await?;
    reaper.abort();
    ctx.devdata.stop_all(&ctx.runner).await;
    let _ = worker.await;
    let _ = std::fs::remove_file(socket);
    tracing::info!("myfactory-validation parado");
    Ok(())
}
