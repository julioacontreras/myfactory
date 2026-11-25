//! myfactory-ship: genera los ficheros de despliegue de los módulos de un
//! proyecto y lo despliega en su servidor (una EC2 con Docker Compose) por SSH.
//!
//! - Por módulo, según su tipo y su ecosistema: Dockerfile, .dockerignore y,
//!   si es un frontend estático, su configuración de NGINX.
//! - Por proyecto: Docker Compose con todos los módulos, una pasarela de
//!   NGINX que publica los frontends y las APIs (los servicios internos
//!   quedan en la red interna) y un workflow de GitHub Actions que construye
//!   las imágenes.
//!
//! Las plantillas son fijas; el LLM solo completa los datos que no se pueden
//! deducir de los ficheros. Tiene su propia cola en el esquema `ship`.
//!
//! - Despliegue ([`deploy`]): sube el commit actual de main al servidor y
//!   ejecuta Docker Compose. Es el único servicio que descifra los secretos
//!   de despliegue (tiene la clave privada age).

pub mod deploy;
pub mod detect;
pub mod fill;
pub mod remote;
pub mod service;
pub mod servicedb;
pub mod store;
pub mod templates;
pub mod tracker;
pub mod worker;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use myfactory_llm::Providers;
use myfactory_proto::memory::v1::{
    database_service_client::DatabaseServiceClient, module_service_client::ModuleServiceClient,
    project_service_client::ProjectServiceClient, value_service_client::ValueServiceClient,
    workspace_service_client::WorkspaceServiceClient,
};
use myfactory_proto::ship::v1::ship_service_server::ShipServiceServer;
use tonic::transport::{Channel, Server};

/// Migraciones del esquema `ship`, incluidas en el binario.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

#[derive(Clone, Debug)]
pub struct Config {
    pub poll_interval: Duration,
    /// Caducidad del worktree de escritura (segundos).
    pub worktree_ttl_seconds: i32,
    /// Despliegue: tiempo máximo para subir la release.
    pub upload_timeout: Duration,
    /// Despliegue: tiempo máximo de `docker compose up --build`.
    pub up_timeout: Duration,
    /// Despliegue: comprobaciones del estado de los contenedores y su intervalo.
    pub status_checks: u32,
    pub status_interval: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(5),
            worktree_ttl_seconds: 1800,
            upload_timeout: Duration::from_secs(600),
            up_timeout: Duration::from_secs(1800),
            status_checks: 4,
            status_interval: Duration::from_secs(5),
        }
    }
}

/// Clientes de myfactory-memory.
#[derive(Clone)]
pub struct Memory {
    pub projects: ProjectServiceClient<Channel>,
    pub modules: ModuleServiceClient<Channel>,
    pub workspace: WorkspaceServiceClient<Channel>,
    pub values: ValueServiceClient<Channel>,
    /// Las copias con datos de las BD legacy (para migrar).
    pub databases: DatabaseServiceClient<Channel>,
}

impl Memory {
    pub fn new(channel: Channel) -> Self {
        Self {
            projects: ProjectServiceClient::new(channel.clone()),
            modules: ModuleServiceClient::new(channel.clone()),
            values: ValueServiceClient::new(channel.clone()),
            databases: DatabaseServiceClient::new(channel.clone()),
            workspace: WorkspaceServiceClient::new(channel),
        }
    }
}

pub struct Ctx {
    pub pool: sqlx::PgPool,
    pub config: Config,
    pub memory: Memory,
    pub tracker: Arc<dyn tracker::Tracker>,
    pub providers: Providers,
    /// Clave privada age: descifra los secretos de despliegue. Sin ella no se
    /// puede desplegar.
    pub identity: Option<age::x25519::Identity>,
    /// Órdenes en el servidor (SSH; uno falso en las pruebas).
    pub remote: Arc<dyn remote::Remote>,
    /// Despierta al trabajador cuando se encola una ejecución.
    pub wake: tokio::sync::Notify,
    /// Despierta al trabajador de despliegues.
    pub wake_deploy: tokio::sync::Notify,
}

/// Arranca el servidor gRPC y el trabajador hasta que `shutdown` termine.
pub async fn serve(
    ctx: Arc<Ctx>,
    socket: &Path,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    let requeued = store::requeue_running(&ctx.pool).await?;
    if requeued > 0 {
        tracing::info!(requeued, "ejecuciones interrumpidas vuelven a la cola");
    }
    let interrupted = store::fail_running_deploys(&ctx.pool).await?;
    if interrupted > 0 {
        tracing::warn!(
            interrupted,
            "despliegues interrumpidos por el reinicio: quedan fallidos"
        );
    }
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(worker::run(ctx.clone(), stop_rx.clone()));
    let deployer = tokio::spawn(deploy::run(ctx.clone(), stop_rx));

    let (health_reporter, health_service) = tonic_health::server::health_reporter();
    health_reporter
        .set_serving::<ShipServiceServer<service::Shipper>>()
        .await;
    let incoming = myfactory_rpc::uds::bind(socket)?;
    tracing::info!(socket = %socket.display(), "myfactory-ship escuchando");
    Server::builder()
        .add_service(health_service)
        .add_service(ShipServiceServer::new(service::Shipper {
            ctx: ctx.clone(),
        }))
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await?;
    let _ = stop_tx.send(true);
    worker.abort();
    deployer.abort();
    let _ = std::fs::remove_file(socket);
    tracing::info!("myfactory-ship parado");
    Ok(())
}
