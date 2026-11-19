//! Binario de myfactory-logs.
//!
//! `healthcheck` comprueba que el servicio responde (Docker Compose).
//! `export` escribe las líneas de un módulo (ver `myfactory_logs::export`).
//!
//! Variables de entorno:
//! - `DATABASE_URL`: conexión con el rol `myfactory_logs`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `LOGS_POLL_SECS`: cada cuánto se traen los logs de lo desplegado (30).
//! - `LOGS_RETENTION_DAYS`: días que se guardan (7).
//! - `LOGS_MAX_LINES_PER_MODULE`: líneas por módulo como mucho (200000).
//! - `GRPC_LISTEN`: en el servidor del proyecto, dirección TCP donde escucha
//!   para los módulos (`0.0.0.0:50051`). Con ella no recoge de myfactory-ship.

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("export") {
        return export(&args[1..]).await;
    }
    myfactory_rpc::init_tracing();

    let database_url = std::env::var("DATABASE_URL").context("falta DATABASE_URL")?;
    let tcp: Option<std::net::SocketAddr> = match std::env::var("GRPC_LISTEN") {
        Ok(v) if !v.trim().is_empty() => Some(v.trim().parse().context("GRPC_LISTEN no válida")?),
        _ => None,
    };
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
    // En el servidor del proyecto no hay myfactory-ship: los módulos le envían.
    let ship = if tcp.is_some() {
        None
    } else {
        myfactory_rpc::uds::channel(socket("myfactory-ship"))
            .map(ShipServiceClient::new)
            .ok()
    };
    let settings = myfactory_logs::collector::Settings {
        poll: Duration::from_secs(env_num("LOGS_POLL_SECS", 30u64).max(5)),
        retention_days: env_num("LOGS_RETENTION_DAYS", 7i64).max(1),
        max_lines_per_module: env_num("LOGS_MAX_LINES_PER_MODULE", 200_000i64).max(1000),
    };
    myfactory_logs::serve_with(
        pool,
        ship,
        settings,
        &socket("myfactory-logs"),
        tcp,
        myfactory_rpc::uds::shutdown_signal(),
    )
    .await
}

/// `export`: sin logs de tracing en stdout (stdout son las líneas).
async fn export(args: &[String]) -> anyhow::Result<()> {
    let a = myfactory_logs::export::parse_args(args)?;
    let database_url = std::env::var("DATABASE_URL").context("falta DATABASE_URL")?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    let store = myfactory_logs::store::Store::new(pool);
    if !myfactory_logs::export::run(&store, &a).await? {
        eprintln!("el módulo no ha enviado logs");
        std::process::exit(myfactory_logs::export::NEVER_SENT);
    }
    Ok(())
}
