//! Binario de myfactory-api.
//!
//! Subcomandos:
//! - `openapi`: escribe el documento OpenAPI en la salida estándar (lo usa el
//!   frontend: `npm run gen:api`).
//! - `healthcheck`: comprueba `/api/health` (Docker Compose).
//! - `keygen <carpeta>`: crea el par de claves age (`age.key` y `age.pub`).
//!
//! Sin argumentos, arranca el servidor; la configuración está en
//! [`myfactory_api::Config::from_env`].

use anyhow::Context;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("openapi") => {
            println!("{}", myfactory_api::openapi().to_pretty_json()?);
            return Ok(());
        }
        Some("healthcheck") => return healthcheck(),
        Some("keygen") => {
            let dir = args.get(2).map(String::as_str).unwrap_or(".");
            return myfactory_api::crypto::keygen(std::path::Path::new(dir));
        }
        _ => {}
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

/// GET /api/health contra el propio servidor, sin dependencias de HTTP.
fn healthcheck() -> anyhow::Result<()> {
    use std::io::{Read, Write};
    let config = myfactory_api::Config::from_env()?;
    let port = config.bind.port();
    let mut stream = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_secs(3),
    )?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    stream
        .write_all(b"GET /api/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    if response.starts_with("HTTP/1.1 200") {
        Ok(())
    } else {
        anyhow::bail!(
            "respuesta inesperada: {}",
            response.lines().next().unwrap_or_default()
        )
    }
}
