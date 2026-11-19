//! Binario de myfactory-logs.
//!
//! `healthcheck` comprueba que el servicio responde (Docker Compose).
//!
//! Variables de entorno:
//! - `DATABASE_URL`: conexión con el rol `myfactory_logs`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `LOGS_POLL_SECS`: cada cuánto se traen los logs de lo desplegado (30).
//! - `LOGS_RETENTION_DAYS`: días que se guardan (7).
//! - `LOGS_MAX_LINES_PER_MODULE`: líneas por módulo como mucho (200000).

use std::time::Duration;

use anyhow::Context;
use myfactory_proto::ship::v1::ship_service_client::ShipServiceClient;
use sqlx::postgres::PgPoolOptions;

fn env_num<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    myfactory_rpc::uds::healthcheck_command("myfactory-logs").await;
    myfactory_rpc::init_tracing();

    let database_url = std::env::var("DATABASE_URL").context("falta DATABASE_URL")?;
    let socket_dir = std::env::var("SOCKET_DIR").unwrap_or_else(|_| "/run/myfactory".into());
    let socket = |name| myfactory_rpc::uds::socket_path(&socket_dir, name);
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    myfactory_logs::MIGRATOR
        .run(&pool)
        .await
        .context("fallaron las migraciones")?;
    let ship = myfactory_rpc::uds::channel(socket("myfactory-ship"))
        .map(ShipServiceClient::new)
        .ok();
    let settings = myfactory_logs::collector::Settings {
        poll: Duration::from_secs(env_num("LOGS_POLL_SECS", 30u64).max(5)),
        retention_days: env_num("LOGS_RETENTION_DAYS", 7i64).max(1),
        max_lines_per_module: env_num("LOGS_MAX_LINES_PER_MODULE", 200_000i64).max(1000),
    };
    myfactory_logs::serve(
        pool,
        ship,
        settings,
        &socket("myfactory-logs"),
        myfactory_rpc::uds::shutdown_signal(),
    )
    .await
}
