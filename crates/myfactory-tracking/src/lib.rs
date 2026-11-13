//! myfactory-tracking: registra los pasos y resultados de todos los servicios.
//!
//! Guarda los pasos en su propio esquema de Postgres (`tracking`), es el único
//! que lee y escribe esa tabla, y reparte los pasos nuevos a los suscriptores
//! (myfactory-api los reenvía al frontend por SSE).

pub mod service;
pub mod store;

use std::path::Path;

use myfactory_proto::tracking::v1::tracking_service_server::TrackingServiceServer;
use tonic::transport::Server;

/// Migraciones del esquema `tracking`, incluidas en el binario.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Arranca el servidor gRPC en `socket` hasta que `shutdown` termine.
pub async fn serve(
    pool: sqlx::PgPool,
    socket: &Path,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    let (health_reporter, health_service) = tonic_health::server::health_reporter();
    health_reporter
        .set_serving::<TrackingServiceServer<service::Tracking>>()
        .await;

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let tracking = service::Tracking::new(store::Store::new(pool), stop_rx);
    let incoming = myfactory_rpc::uds::bind(socket)?;
    tracing::info!(socket = %socket.display(), "myfactory-tracking escuchando");

    // Al llegar la parada, primero se cierran las suscripciones y después
    // el servidor espera a que terminen las peticiones en curso.
    let shutdown = async move {
        shutdown.await;
        let _ = stop_tx.send(true);
    };
    Server::builder()
        .add_service(health_service)
        .add_service(TrackingServiceServer::new(tracking))
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await?;
    let _ = std::fs::remove_file(socket);
    tracing::info!("myfactory-tracking parado");
    Ok(())
}
