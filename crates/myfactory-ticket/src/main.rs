//! Binario de myfactory-ticket.
//!
//! Variables de entorno:
//! - `DATABASE_URL`: conexión con el rol `myfactory_ticket`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `AGE_PRIVATE_KEY_FILE` (secreto de Docker): clave privada age, para
//!   descifrar el token de Jira y el de Telegram de cada proyecto.
//!
//! Subcomandos:
//! - `healthcheck`: comprueba que el servicio responde (Docker Compose).

use std::sync::Arc;

use anyhow::Context;
use myfactory_proto::code::v1::code_service_client::CodeServiceClient;
use myfactory_proto::tracking::v1::tracking_service_client::TrackingServiceClient;
use sqlx::postgres::PgPoolOptions;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    myfactory_rpc::uds::healthcheck_command("myfactory-ticket").await;
    myfactory_rpc::init_tracing();

    let database_url = env("DATABASE_URL").context("falta DATABASE_URL")?;
    let socket_dir = env("SOCKET_DIR").unwrap_or_else(|| "/run/myfactory".into());
    let socket = |name| myfactory_rpc::uds::socket_path(&socket_dir, name);
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    myfactory_ticket::MIGRATOR
        .run(&pool)
        .await
        .context("fallaron las migraciones")?;

    let identity = match env("AGE_PRIVATE_KEY_FILE") {
        Some(path) => {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("no se pudo leer {path}"))?;
            let line = text
                .lines()
                .map(str::trim)
                .find(|l| l.starts_with("AGE-SECRET-KEY-"))
                .context("AGE_PRIVATE_KEY_FILE no tiene una clave privada age")?;
            Some(
                line.parse::<age::x25519::Identity>()
                    .map_err(|e| anyhow::anyhow!("clave privada age no válida: {e}"))?,
            )
        }
        None => {
            tracing::warn!("sin AGE_PRIVATE_KEY_FILE: no se podrá usar Jira");
            None
        }
    };

    let tracking = myfactory_rpc::uds::channel(socket("myfactory-tracking"))?;
    let ctx = Arc::new(myfactory_ticket::Ctx {
        pool,
        config: myfactory_ticket::Config::default(),
        memory: myfactory_ticket::Memory::new(myfactory_rpc::uds::channel(socket(
            "myfactory-memory",
        ))?),
        code: CodeServiceClient::new(myfactory_rpc::uds::channel(socket("myfactory-code"))?),
        tracking: TrackingServiceClient::new(tracking.clone()),
        tracker: Arc::new(myfactory_ticket::tracker::GrpcTracker::new(tracking)),
        jira: Arc::new(myfactory_ticket::jira::HttpJira::new()?),
        telegram: Arc::new(myfactory_ticket::telegram::HttpTelegram::new()?),
        identity,
        wake: tokio::sync::Notify::new(),
        board_wake: tokio::sync::Notify::new(),
    });
    myfactory_ticket::serve(
        ctx,
        &socket("myfactory-ticket"),
        myfactory_rpc::uds::shutdown_signal(),
    )
    .await
}
