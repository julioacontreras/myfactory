//! Binario de myfactory-memory.
//!
//! Variables de entorno:
//! - `DATABASE_URL`: conexión con el rol `myfactory_memory`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `DATABASE_MAX_CONNECTIONS`: tamaño del pool (por defecto 10).
//! - El resto, en [`myfactory_memory::Config::from_env`].

use std::sync::Arc;

use anyhow::Context;
use sqlx::postgres::PgPoolOptions;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    myfactory_rpc::init_tracing();

    let database_url = std::env::var("DATABASE_URL").context("falta DATABASE_URL")?;
    let socket_dir = std::env::var("SOCKET_DIR").unwrap_or_else(|_| "/run/myfactory".into());
    let max_connections = std::env::var("DATABASE_MAX_CONNECTIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    let config = myfactory_memory::Config::from_env()?;

    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    myfactory_memory::MIGRATOR
        .run(&pool)
        .await
        .context("fallaron las migraciones")?;

    let tracking_socket = myfactory_rpc::uds::socket_path(&socket_dir, "myfactory-tracking");
    let tracker =
        myfactory_memory::tracker::GrpcTracker::new(myfactory_rpc::uds::channel(&tracking_socket)?);

    let ctx = Arc::new(myfactory_memory::Ctx {
        pool,
        config,
        tracker: Arc::new(tracker),
        graph: Arc::new(myfactory_memory::graph::NoGraph),
    });
    let socket = myfactory_rpc::uds::socket_path(&socket_dir, "myfactory-memory");
    myfactory_memory::serve(ctx, &socket, myfactory_rpc::uds::shutdown_signal()).await
}
