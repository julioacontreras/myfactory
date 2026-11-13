//! Binario de myfactory-api.
//!
//! `myfactory-api openapi` escribe el documento OpenAPI en la salida estándar
//! (lo usa el frontend: `npm run gen:api`). Sin argumentos, arranca el
//! servidor; la configuración está en [`myfactory_api::Config::from_env`].

use anyhow::Context;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("openapi") {
        println!("{}", myfactory_api::openapi().to_pretty_json()?);
        return Ok(());
    }
    myfactory_rpc::init_tracing();
    let config = myfactory_api::Config::from_env()?;
    if config.age_public_key.is_none() {
        tracing::warn!("sin AGE_PUBLIC_KEY: no se podrán guardar secretos");
    }
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("no se pudo escuchar en {}", config.bind))?;
    let state = myfactory_api::AppState::new(config)?;
    myfactory_api::serve(listener, state, myfactory_rpc::uds::shutdown_signal()).await
}
