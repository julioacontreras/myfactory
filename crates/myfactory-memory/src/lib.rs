//! myfactory-memory: gestiona el workspace y las bases de datos de los proyectos.
//!
//! No gestiona procesos: no tiene cola ni avisa al frontend. Registra sus pasos
//! en myfactory-tracking.

pub mod config;
pub mod error;
pub mod git;
pub mod graph;
pub mod llm;
pub mod lock;
pub mod projects;
pub mod tracker;
pub mod values;

use std::path::Path;
use std::sync::Arc;

use myfactory_proto::memory::v1::{
    project_service_server::ProjectServiceServer, value_service_server::ValueServiceServer,
};
use tonic::transport::Server;

pub use config::Config;

/// Migraciones del esquema `memory`, incluidas en el binario.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Estado compartido por todos los servicios gRPC de myfactory-memory.
pub struct Ctx {
    pub pool: sqlx::PgPool,
    pub config: Config,
    pub tracker: Arc<dyn tracker::Tracker>,
    pub graph: Arc<dyn graph::Graph>,
}

/// Prepara las carpetas de trabajo.
pub async fn prepare(config: &Config) -> anyhow::Result<()> {
    tokio::fs::create_dir_all(&config.repos_dir).await?;
    tokio::fs::create_dir_all(&config.worktrees_dir).await?;
    Ok(())
}

/// Arranca el servidor gRPC en `socket` hasta que `shutdown` termine.
pub async fn serve(
    ctx: Arc<Ctx>,
    socket: &Path,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    prepare(&ctx.config).await?;
    let (health_reporter, health_service) = tonic_health::server::health_reporter();
    health_reporter
        .set_serving::<ProjectServiceServer<projects::Projects>>()
        .await;

    let incoming = myfactory_rpc::uds::bind(socket)?;
    tracing::info!(socket = %socket.display(), "myfactory-memory escuchando");
    Server::builder()
        .add_service(health_service)
        .add_service(ProjectServiceServer::new(projects::Projects {
            ctx: ctx.clone(),
        }))
        .add_service(ValueServiceServer::new(values::Values { ctx: ctx.clone() }))
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await?;
    let _ = std::fs::remove_file(socket);
    tracing::info!("myfactory-memory parado");
    Ok(())
}
