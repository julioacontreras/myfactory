//! Binario de myfactory-validation.
//!
//! Subcomandos:
//! - `healthcheck`: comprueba que el servicio responde (Docker Compose).
//! - `probe <plan.json> <resultados.json>`: la sonda (en un contenedor de la
//!   red interna de una validación).
//! - `wait <segundos> <host:puerto>...`: espera a que escuchen (fase `stack`).
//! - `data <petición.json> <respuesta.json>`: lee la base de datos de un
//!   servicio para Data en develop (ver `devdata`).
//!
//! Variables de entorno:
//! - `DATABASE_URL`: conexión con el rol `myfactory_validation`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `SANDBOX_ROOT`: carpeta `sandbox/` del volumen (por defecto `/workspaces/sandbox`).
//! - `PREVIEWS_ROOT`: carpeta `previews/` del volumen (por defecto
//!   `/workspaces/previews`): las vistas previas de los frontends.
//! - `SANDBOX_VOLUME`: volumen de workspaces (por defecto `myfactory_workspaces`).
//! - `SANDBOX_EGRESS_NETWORK`: red de salida para `cargo fetch`.
//! - `VALIDATION_PROBE_IMAGE`: imagen de la sonda (por defecto `myfactory/validation:dev`).
//! - `VALIDATION_READY_SECS` (60) y `VALIDATION_REQUEST_SECS` (15): espera a que
//!   un módulo escuche y tiempo máximo de cada petición.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use myfactory_proto::logs::v1::logs_service_client::LogsServiceClient;
use sqlx::postgres::PgPoolOptions;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("probe") {
        let (Some(plan), Some(out)) = (args.get(2), args.get(3)) else {
            anyhow::bail!("usage: myfactory-validation probe <plan.json> <results.json>");
        };
        return myfactory_validation::probe::main(plan, out).await;
    }
    if args.get(1).map(String::as_str) == Some("data") {
        let (Some(req), Some(out)) = (args.get(2), args.get(3)) else {
            anyhow::bail!("usage: myfactory-validation data <request.json> <response.json>");
        };
        return myfactory_validation::devdata::probe_main(req, out).await;
    }
    if args.get(1).map(String::as_str) == Some("wait") {
        return myfactory_validation::probe::wait_main(&args[2..]).await;
    }
    // La fase legacy (ver myfactory_validation::legacy), también en la sonda.
    match (args.get(1).map(String::as_str), args.get(2), args.get(3)) {
        (Some("legacy-restore"), Some(plan), Some(out)) => {
            let secs = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(3600);
            return myfactory_validation::legacy::restore_main(plan, out, secs).await;
        }
        (Some("legacy-migrate"), Some(plan), Some(out)) => {
            return myfactory_validation::legacy::migrate_main(plan, out).await;
        }
        _ => {}
    }
    myfactory_rpc::uds::healthcheck_command("myfactory-validation").await;
    myfactory_rpc::init_tracing();

    let database_url = env("DATABASE_URL").context("DATABASE_URL is missing")?;
    let socket_dir = env("SOCKET_DIR").unwrap_or_else(|| "/run/myfactory".into());
    let socket = |name| myfactory_rpc::uds::socket_path(&socket_dir, name);
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await
        .context("could not connect to Postgres")?;
    myfactory_validation::MIGRATOR
        .run(&pool)
        .await
        .context("the migrations failed")?;

    let mut sandbox = myfactory_validation::run::Sandbox {
        memory_bytes: myfactory_sandbox::memory_bytes_from_env(),
        ..Default::default()
    };
    if let Some(v) = env("SANDBOX_ROOT") {
        sandbox.root = v.into();
    }
    if let Some(v) = env("SANDBOX_VOLUME") {
        sandbox.volume = v;
    }
    if let Some(v) = env("SANDBOX_EGRESS_NETWORK") {
        sandbox.egress_network = v;
    }
    if let Some(v) = env("VALIDATION_PROBE_IMAGE") {
        sandbox.probe_image = v;
    }
    if let Some(v) = env("VALIDATION_READY_SECS").and_then(|v| v.parse().ok()) {
        sandbox.ready_timeout_secs = v;
    }
    if let Some(v) = env("VALIDATION_REQUEST_SECS").and_then(|v| v.parse().ok()) {
        sandbox.request_timeout_secs = v;
    }
    if let Some(v) = env("VALIDATION_LEGACY_TIMEOUT_SECS").and_then(|v| v.parse().ok()) {
        sandbox.legacy_timeout = Duration::from_secs(v);
    }
    let memory =
        myfactory_validation::Memory::new(myfactory_rpc::uds::channel(socket("myfactory-memory"))?);
    let tracker = myfactory_validation::tracker::Tracker::new(
        myfactory_rpc::uds::channel(socket("myfactory-tracking")).ok(),
    );
    let logs = myfactory_rpc::uds::channel(socket("myfactory-logs"))
        .ok()
        .map(LogsServiceClient::new);
    let runner = myfactory_validation::run::Runner {
        docker: myfactory_sandbox::DockerClient::new(socket("myfactory-sandbox-proxy")),
        sandbox: sandbox.clone(),
        logs,
    };
    let ctx = Arc::new(myfactory_validation::Context {
        pool,
        memory,
        tracker,
        runner,
        sandbox,
        previews: myfactory_validation::preview::Previews::new(
            env("PREVIEWS_ROOT").unwrap_or_else(|| "/workspaces/previews".into()),
        ),
        devdata: Default::default(),
        poll_interval: Duration::from_secs(5),
        wake: tokio::sync::Notify::new(),
    });
    myfactory_validation::serve(
        ctx,
        &socket("myfactory-validation"),
        myfactory_rpc::uds::shutdown_signal(),
    )
    .await
}
