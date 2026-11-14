//! Binario de myfactory-analyzer.
//!
//! Subcomandos:
//! - `healthcheck`: comprueba que el servicio responde (Docker Compose).
//! - `analyze <carpeta>`: analiza una carpeta y escribe el informe en JSON en
//!   la salida estándar, sin Postgres ni otros servicios (pruebas a mano).
//!
//! Variables de entorno del servicio:
//! - `DATABASE_URL`: conexión con el rol `myfactory_analyzer`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `DATABASE_MAX_CONNECTIONS`: tamaño del pool (por defecto 5).
//! - El resto, en [`myfactory_analyzer::Config::from_env`].

use std::sync::Arc;

use anyhow::Context;
use sqlx::postgres::PgPoolOptions;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    myfactory_rpc::uds::healthcheck_command("myfactory-analyzer").await;
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("analyze") {
        let dir = args
            .get(2)
            .context("uso: myfactory-analyzer analyze <carpeta>")?;
        let out = myfactory_analyzer::analysis::analyze(std::path::Path::new(dir), |stage| {
            eprintln!("· {stage}")
        })?;
        println!("{}", serde_json::to_string_pretty(&out.report)?);
        return Ok(());
    }
    myfactory_rpc::init_tracing();

    let database_url = std::env::var("DATABASE_URL").context("falta DATABASE_URL")?;
    let socket_dir = std::env::var("SOCKET_DIR").unwrap_or_else(|_| "/run/myfactory".into());
    let max_connections = std::env::var("DATABASE_MAX_CONNECTIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    let config = myfactory_analyzer::Config::from_env()?;

    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    myfactory_analyzer::MIGRATOR
        .run(&pool)
        .await
        .context("fallaron las migraciones")?;

    let socket = |name| myfactory_rpc::uds::socket_path(&socket_dir, name);
    let tracker = myfactory_analyzer::tracker::GrpcTracker::new(myfactory_rpc::uds::channel(
        socket("myfactory-tracking"),
    )?);
    let memory =
        myfactory_analyzer::Memory::new(myfactory_rpc::uds::channel(socket("myfactory-memory"))?);
    let ctx = Arc::new(myfactory_analyzer::Ctx {
        pool,
        config,
        memory,
        tracker: Arc::new(tracker),
        wake: tokio::sync::Notify::new(),
    });
    myfactory_analyzer::serve(
        ctx,
        &socket("myfactory-analyzer"),
        myfactory_rpc::uds::shutdown_signal(),
    )
    .await
}
