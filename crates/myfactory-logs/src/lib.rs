//! myfactory-logs: los logs de los módulos api y service de los proyectos.
//!
//! Dos sitios donde corre:
//!
//! - En MyFactory (por el socket):
//!   - De la validación: myfactory-validation envía la salida de cada
//!     contenedor con `Ingest`.
//!   - De lo desplegado: los trae de myfactory-ship (`FetchLogs`, por SSH)
//!     cada `LOGS_POLL_SECS` segundos, por cada módulo con la recogida
//!     activada.
//! - En el servidor del proyecto (`GRPC_LISTEN`, en `deploy/logs/` del
//!   proyecto): los módulos le envían sus logs con `Ingest` por la red del
//!   proyecto. No recoge de nadie; MyFactory se los lleva con el subcomando
//!   `export` (ver [`export`]).
//!
//! Cada línea guarda su `tracking_id`: con `GetFlow` se ve una petición por
//! todos los módulos por los que pasó. Es el único que lee y escribe su
//! esquema (`logs`).

pub mod collector;
pub mod export;
pub mod parse;
pub mod service;
pub mod store;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use myfactory_proto::logs::v1::logs_service_server::LogsServiceServer;
use myfactory_proto::ship::v1::ship_service_client::ShipServiceClient;
use tonic::transport::{Channel, Server};

/// Migraciones del esquema `logs`, incluidas en el binario.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// gRPC sobre `socket` y la recogida, hasta que `shutdown` termine. Sin
/// `ship`, no se recoge lo desplegado.
pub async fn serve(
    pool: sqlx::PgPool,
    ship: Option<ShipServiceClient<Channel>>,
    settings: collector::Settings,
    socket: &Path,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    serve_with(pool, ship, settings, socket, None, shutdown).await
}

/// Como [`serve`] y, con `tcp`, también por TCP (en el servidor del
/// proyecto, para los módulos).
pub async fn serve_with(
    pool: sqlx::PgPool,
    ship: Option<ShipServiceClient<Channel>>,
    settings: collector::Settings,
    socket: &Path,
    tcp: Option<SocketAddr>,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    let (health_reporter, health_service) = tonic_health::server::health_reporter();
    health_reporter
        .set_serving::<LogsServiceServer<Arc<service::Logs>>>()
        .await;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let logs = Arc::new(service::Logs::new(store::Store::new(pool), stop_rx.clone()));
    let collector = tokio::spawn(collector::run(
        logs.clone(),
        ship,
        settings,
        stop_rx.clone(),
    ));
    let incoming = myfactory_rpc::uds::bind(socket)?;
    tracing::info!(socket = %socket.display(), "myfactory-logs escuchando");
    let tcp_server = tcp.map(|addr| {
        tracing::info!(%addr, "myfactory-logs escuchando por TCP");
        let mut stop = stop_rx.clone();
        let server = Server::builder()
            .add_service(health_service.clone())
            .add_service(LogsServiceServer::from_arc(logs.clone()))
            .serve_with_shutdown(addr, async move {
                let _ = stop.wait_for(|s| *s).await;
            });
        tokio::spawn(server)
    });
    let shutdown = async move {
        shutdown.await;
        let _ = stop_tx.send(true);
    };
    Server::builder()
        .add_service(health_service)
        .add_service(LogsServiceServer::from_arc(logs))
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await?;
    if let Some(t) = tcp_server {
        t.await??;
    }
    let _ = collector.await;
    let _ = std::fs::remove_file(socket);
    tracing::info!("myfactory-logs parado");
    Ok(())
}
