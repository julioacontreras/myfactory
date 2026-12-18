//! myfactory-ticket: los tickets de Jira de las tareas de myfactory-code.
//!
//! Escucha myfactory-tracking. Al aprobarse un plan crea un ticket por tarea
//! aprobada, con su módulo como etiqueta; al empezar una tarea mueve su
//! tarjeta a «en curso», al integrarse la comenta con el commit y la mueve a
//! «hecho», y si se bloquea, falla o se cancela, comenta el motivo. Las
//! columnas se eligen por la categoría de estado de Jira, así sirve con
//! cualquier flujo de trabajo.
//!
//! También lee Jira cada minuto: si una persona mueve a «por hacer» la
//! tarjeta de una tarea bloqueada o fallida, la tarea se reintenta; si la
//! mueve a «hecho» o borra el ticket de una tarea que no ha terminado, se
//! cancela (módulo `sync`).
//!
//! Y al revés, un tablero de tasks por proyecto (módulo `board`): recoge de
//! Jira cada 10 minutos los issues con la etiqueta «to-do» y los resuelve de
//! uno en uno, con un plan de myfactory-code (internal) o con
//! myfactory-runner en un repositorio del host (external).
//!
//! Tiene su propia cola de acciones en el esquema `ticket`, con reintentos y
//! en orden por proyecto. Un proyecto sin valores JIRA_* no usa Jira.

pub mod board;
pub mod github;
pub mod jira;
pub mod listener;
pub mod service;
pub mod store;
pub mod sync;
pub mod telegram;
pub mod tracker;
pub mod worker;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use myfactory_proto::code::v1::code_service_client::CodeServiceClient;
use myfactory_proto::memory::v1::module_service_client::ModuleServiceClient;
use myfactory_proto::memory::v1::value_service_client::ValueServiceClient;
use myfactory_proto::ticket::v1::ticket_service_server::TicketServiceServer;
use myfactory_proto::tracking::v1::tracking_service_client::TrackingServiceClient;
use tonic::transport::{Channel, Server};

/// Migraciones del esquema `ticket`, incluidas en el binario.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

#[derive(Clone, Debug)]
pub struct Config {
    pub poll_interval: Duration,
    /// Espera antes de volver a suscribirse a myfactory-tracking.
    pub reconnect_delay: Duration,
    /// Cada cuánto se leen en Jira los cambios hechos por personas.
    pub sync_interval: Duration,
    /// Cada cuánto se recogen de Jira los issues con la etiqueta «to-do».
    pub board_interval: Duration,
    /// Cada cuánto avanza el tablero (empezar y seguir tasks).
    pub board_tick: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(5),
            reconnect_delay: listener::reconnect_default(),
            sync_interval: Duration::from_secs(60),
            board_interval: Duration::from_secs(10 * 60),
            board_tick: board::tick_default(),
        }
    }
}

/// Clientes de myfactory-memory (los valores y los módulos del proyecto).
#[derive(Clone)]
pub struct Memory {
    pub values: ValueServiceClient<Channel>,
    pub modules: ModuleServiceClient<Channel>,
}

impl Memory {
    pub fn new(channel: Channel) -> Self {
        Self {
            values: ValueServiceClient::new(channel.clone()),
            modules: ModuleServiceClient::new(channel),
        }
    }
}

pub struct Ctx {
    pub pool: sqlx::PgPool,
    pub config: Config,
    pub memory: Memory,
    pub code: CodeServiceClient<Channel>,
    /// Suscripción a los pasos.
    pub tracking: TrackingServiceClient<Channel>,
    /// Registro de los pasos propios.
    pub tracker: Arc<dyn tracker::Tracker>,
    pub jira: Arc<dyn jira::Jira>,
    /// Avisos de Messenger (Telegram) cuando una task termina o se bloquea.
    pub telegram: Arc<dyn telegram::Telegram>,
    /// Clave privada age: descifra el token de Jira.
    pub identity: Option<age::x25519::Identity>,
    /// Despierta al trabajador cuando hay acciones nuevas.
    pub wake: tokio::sync::Notify,
    /// Despierta al tablero (tasks nuevas o una que terminó).
    pub board_wake: tokio::sync::Notify,
}

/// Arranca el servidor gRPC, el oyente de Tracking y el trabajador hasta que
/// `shutdown` termine.
pub async fn serve(
    ctx: Arc<Ctx>,
    socket: &Path,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let listener = tokio::spawn(listener::run(ctx.clone(), stop_rx.clone()));
    let worker = tokio::spawn(worker::run(ctx.clone(), stop_rx.clone()));
    let sync = tokio::spawn(sync::run(ctx.clone(), stop_rx.clone()));
    let board = tokio::spawn(board::run(ctx.clone(), stop_rx));

    let (health_reporter, health_service) = tonic_health::server::health_reporter();
    health_reporter
        .set_serving::<TicketServiceServer<service::Tickets>>()
        .await;
    let incoming = myfactory_rpc::uds::bind(socket)?;
    tracing::info!(socket = %socket.display(), "myfactory-ticket listening");
    Server::builder()
        .add_service(health_service)
        .add_service(TicketServiceServer::new(service::Tickets {
            ctx: ctx.clone(),
        }))
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await?;
    let _ = stop_tx.send(true);
    listener.abort();
    worker.abort();
    sync.abort();
    board.abort();
    let _ = std::fs::remove_file(socket);
    tracing::info!("myfactory-ticket stopped");
    Ok(())
}
