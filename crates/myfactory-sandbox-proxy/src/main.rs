//! Binario de myfactory-sandbox-proxy.
//!
//! Variables de entorno:
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `DOCKER_SOCKET`: socket de Docker (por defecto `/var/run/docker.sock`).
//! - `SANDBOX_IMAGES`: imágenes permitidas, separadas por comas.
//! - `SANDBOX_VOLUME`: volumen de workspaces (por defecto `myfactory_workspaces`).
//! - `SANDBOX_EGRESS_NETWORK`: red con salida para la fase de dependencias.
//! - `SANDBOX_MAX_SECONDS`: vida máxima de un contenedor (por defecto 1200).
//! - `SOCKET_OWNER`: dueño del socket del proxy (por defecto `10001:10001`).
//!
//! `healthcheck` comprueba que el socket responde a `/_ping`.

use std::sync::Arc;

use myfactory_sandbox_proxy::{policy::Policy, server};

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let socket_dir = env("SOCKET_DIR").unwrap_or_else(|| "/run/myfactory".into());
    let socket = myfactory_rpc::uds::socket_path(&socket_dir, "myfactory-sandbox-proxy");
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        let ok = std::os::unix::net::UnixStream::connect(&socket).is_ok();
        std::process::exit(if ok { 0 } else { 1 });
    }
    myfactory_rpc::init_tracing();

    let mut policy = Policy::default();
    if let Some(v) = env("SANDBOX_IMAGES") {
        policy.images = v.split(',').map(|s| s.trim().to_owned()).collect();
    }
    if let Some(v) = env("SANDBOX_VOLUME") {
        policy.volume = v;
    }
    if let Some(v) = env("SANDBOX_EGRESS_NETWORK") {
        policy.egress_network = v;
    }
    if let Some(v) = env("SANDBOX_MAX_SECONDS") {
        policy.max_seconds = v.parse()?;
    }
    let docker = env("DOCKER_SOCKET").unwrap_or_else(|| "/var/run/docker.sock".into());
    tracing::info!(?policy, "sandbox rules");
    let proxy = Arc::new(server::Proxy {
        policy,
        docker: docker.into(),
    });
    // Sin la red no hay fase de dependencias: se reintenta hasta que Docker responda.
    for attempt in 1.. {
        match proxy.ensure_network().await {
            Ok(()) => break,
            Err(e) if attempt < 10 => {
                tracing::warn!(error = format!("{e:#}"), "Docker is not responding yet");
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
            Err(e) => return Err(e),
        }
    }
    // SOCKET_OWNER=uid:gid (por defecto 10001:10001, el de los demás servicios).
    let owner = env("SOCKET_OWNER")
        .unwrap_or_else(|| "10001:10001".into())
        .split_once(':')
        .and_then(|(u, g)| Some((u.parse().ok()?, g.parse().ok()?)));
    server::serve(proxy, &socket, owner, myfactory_rpc::uds::shutdown_signal()).await
}
