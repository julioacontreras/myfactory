//! Binario de myfactory-tracking.
//!
//! `healthcheck` comprueba que el servicio responde (Docker Compose).
//!
//! Variables de entorno:
//! - `DATABASE_URL`: conexión con el rol `myfactory_tracking`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `DATABASE_MAX_CONNECTIONS`: tamaño del pool (por defecto 10).

use anyhow::Context;
use sqlx::postgres::PgPoolOptions;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    myfactory_rpc::uds::healthcheck_command("myfactory-tracking").await;
    myfactory_rpc::init_tracing();

    let database_url = std::env::var("DATABASE_URL").context("falta DATABASE_URL")?;
    let socket_dir = std::env::var("SOCKET_DIR").unwrap_or_else(|_| "/run/myfactory".into());
    let max_connections = std::env::var("DATABASE_MAX_CONNECTIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);

    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    myfactory_tracking::MIGRATOR
        .run(&pool)
        .await
        .context("fallaron las migraciones")?;

    let socket = myfactory_rpc::uds::socket_path(&socket_dir, "myfactory-tracking");
    myfactory_tracking::serve(pool, &socket, myfactory_rpc::uds::shutdown_signal()).await
}
