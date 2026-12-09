//! Binario de myfactory-distill.
//!
//! `healthcheck` comprueba que el servicio responde (Docker Compose).
//!
//! Variables de entorno:
//! - `DATABASE_URL`: conexión con el rol `myfactory_distill`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `MODELS_DIR`: carpeta de los modelos (por defecto `/models`), la misma
//!   del host que usa el entrenador.
//! - `DISTILL_BASE_MODEL`: modelo base por defecto.
//! - `DISTILL_CHECK_MINUTES` (60): cada cuánto mira el aprendizaje continuo.
//! - `DISTILL_MIN_NEW_EXAMPLES` (0 = no entrena solo): aprobados nuevos que
//!   hacen falta para entrenar otra versión.
//! - `DISTILL_AUTO_PROMOTE` (`true`/`false`): activa sola la versión que
//!   mejora a la activa en el benchmark.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use sqlx::postgres::PgPoolOptions;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    myfactory_rpc::uds::healthcheck_command("myfactory-distill").await;
    myfactory_rpc::init_tracing();

    let database_url = env("DATABASE_URL").context("falta DATABASE_URL")?;
    let socket_dir = env("SOCKET_DIR").unwrap_or_else(|| "/run/myfactory".into());
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    myfactory_distill::MIGRATOR
        .run(&pool)
        .await
        .context("fallaron las migraciones")?;

    let mut config = myfactory_distill::Config::default();
    if let Some(v) = env("MODELS_DIR") {
        config.models_dir = v.into();
    }
    if let Some(v) = env("DISTILL_BASE_MODEL") {
        config.base_model = v;
    }
    if let Some(v) = env("DISTILL_CHECK_MINUTES") {
        config.check_interval = Duration::from_secs(v.parse::<u64>()?.max(1) * 60);
    }
    if let Some(v) = env("DISTILL_MIN_NEW_EXAMPLES") {
        config.min_new_examples = v.parse()?;
    }
    config.auto_promote = env("DISTILL_AUTO_PROMOTE").as_deref() == Some("true");
    std::fs::create_dir_all(&config.models_dir).ok();

    let socket = |name| myfactory_rpc::uds::socket_path(&socket_dir, name);
    let tracking =
        myfactory_proto::tracking::v1::tracking_service_client::TrackingServiceClient::new(
            myfactory_rpc::uds::channel(socket("myfactory-tracking"))?,
        );
    let ctx = Arc::new(myfactory_distill::Ctx {
        store: myfactory_distill::store::Store::new(pool),
        config,
        tracking: Some(tracking),
    });
    myfactory_distill::serve(
        ctx,
        &socket("myfactory-distill"),
        myfactory_rpc::uds::shutdown_signal(),
    )
    .await
}
