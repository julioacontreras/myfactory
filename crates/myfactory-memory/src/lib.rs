//! myfactory-memory: gestiona el workspace, los módulos y las bases de datos
//! de los proyectos.
//!
//! No gestiona procesos: no tiene cola ni avisa al frontend. Registra sus pasos
//! en myfactory-tracking.

pub mod codegraph;
pub mod config;
pub mod connectors;
pub mod databases;
pub mod dbgraph;
pub mod error;
pub mod git;
pub mod git_repos;
pub mod graph;
pub mod graphsvc;
pub mod links;
pub mod llm;
pub mod lock;
pub mod modules;
pub mod pgdump;
pub mod projects;
pub mod rulesgraph;
pub mod servicedata;
pub mod serviceschema;
pub mod splitcheck;
pub mod splitlink;
pub mod tracker;
pub mod values;
pub mod workspace;
pub mod zipimport;

use std::path::Path;
use std::sync::Arc;

use myfactory_proto::memory::v1::{
    database_service_server::DatabaseServiceServer, graph_service_server::GraphServiceServer,
    module_service_server::ModuleServiceServer, project_service_server::ProjectServiceServer,
    value_service_server::ValueServiceServer, workspace_service_server::WorkspaceServiceServer,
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
    // Copias del sandbox de myfactory-code (Docker necesita que la carpeta
    // exista para montarla como subcarpeta del volumen).
    if let Some(root) = config.worktrees_dir.parent() {
        tokio::fs::create_dir_all(root.join("sandbox")).await?;
        // Vistas previas de los frontends (las escribe myfactory-validation y
        // las sirve el NGINX de la fábrica).
        tokio::fs::create_dir_all(root.join("previews")).await?;
    }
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

    // Barrido periódico de worktrees caducados.
    let sweeper_ctx = ctx.clone();
    let sweeper = tokio::spawn(async move {
        let mut interval = tokio::time::interval(sweeper_ctx.config.sweep_interval);
        loop {
            interval.tick().await;
            match workspace::sweep_expired(&sweeper_ctx).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(n, "worktrees caducados devueltos"),
                Err(e) => tracing::warn!(error = %e, "falló el barrido de worktrees"),
            }
        }
    });

    let incoming = myfactory_rpc::uds::bind(socket)?;
    tracing::info!(socket = %socket.display(), "myfactory-memory escuchando");
    Server::builder()
        .add_service(health_service)
        .add_service(ProjectServiceServer::new(projects::Projects {
            ctx: ctx.clone(),
        }))
        .add_service(ModuleServiceServer::new(modules::Modules {
            ctx: ctx.clone(),
        }))
        .add_service(ValueServiceServer::new(values::Values { ctx: ctx.clone() }))
        // Un DDL de una base de datos grande puede pasar de los 4 MiB.
        .add_service(
            DatabaseServiceServer::new(databases::Databases { ctx: ctx.clone() })
                .max_decoding_message_size(40 * 1024 * 1024)
                .max_encoding_message_size(40 * 1024 * 1024),
        )
        .add_service(WorkspaceServiceServer::new(workspace::Workspace {
            ctx: ctx.clone(),
        }))
        // El análisis de un repositorio grande puede pasar de los 4 MiB por defecto.
        .add_service(
            GraphServiceServer::new(graphsvc::Graphs { ctx: ctx.clone() })
                .max_decoding_message_size(64 * 1024 * 1024)
                .max_encoding_message_size(64 * 1024 * 1024),
        )
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await?;
    sweeper.abort();
    let _ = std::fs::remove_file(socket);
    tracing::info!("myfactory-memory parado");
    Ok(())
}
