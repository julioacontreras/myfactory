//! gRPC sobre Unix Domain Sockets.
//!
//! Cada servicio crea su socket en el volumen compartido
//! (`/run/myfactory/<servicio>.sock`) y los clientes se conectan a él.

use std::path::{Path, PathBuf};

use hyper_util::rt::TokioIo;
use tokio::net::{UnixListener, UnixStream};
use tokio_stream::wrappers::UnixListenerStream;
use tonic::transport::{Channel, Endpoint, Uri};

/// Errores al preparar o usar un socket.
#[derive(Debug, thiserror::Error)]
pub enum UdsError {
    #[error("no se pudo preparar el socket {path}: {source}")]
    Bind {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("error de transporte gRPC: {0}")]
    Transport(#[from] tonic::transport::Error),
}

/// Ruta del socket de un servicio dentro de `dir`.
pub fn socket_path(dir: impl AsRef<Path>, service: &str) -> PathBuf {
    dir.as_ref().join(format!("{service}.sock"))
}

/// Crea el listener del socket. Borra un socket viejo que haya quedado
/// de un arranque anterior y deja permisos 0660 (mismo UID/grupo en todos
/// los contenedores).
pub fn bind(path: impl AsRef<Path>) -> Result<UnixListenerStream, UdsError> {
    let path = path.as_ref();
    let err = |source| UdsError::Bind {
        path: path.to_path_buf(),
        source,
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(err)?;
    }
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(e)),
    }
    let listener = UnixListener::bind(path).map_err(err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660)).map_err(err)?;
    }
    Ok(UnixListenerStream::new(listener))
}

/// Canal gRPC hacia el socket de otro servicio. La conexión es perezosa:
/// se abre en la primera llamada y se reintenta si el servicio aún no ha arrancado.
pub fn channel(path: impl AsRef<Path>) -> Result<Channel, UdsError> {
    let path = path.as_ref().to_path_buf();
    // La URI no se usa para conectar (lo hace el conector), pero tonic necesita una.
    let channel = Endpoint::try_from("http://localhost")?.connect_with_connector_lazy(
        tower::service_fn(move |_: Uri| {
            let path = path.clone();
            async move { UnixStream::connect(path).await.map(TokioIo::new) }
        }),
    );
    Ok(channel)
}

/// Futuro que termina al recibir SIGTERM (parada de Docker) o Ctrl+C.
pub async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("señal de parada recibida");
}

/// Comprueba el health check gRPC estándar de un servicio (lo usa el
/// `healthcheck` de Docker Compose). Falla si no responde SERVING en 3 s.
pub async fn check_health(path: impl AsRef<Path>) -> anyhow::Result<()> {
    use tonic_health::pb::{
        HealthCheckRequest, health_check_response::ServingStatus, health_client::HealthClient,
    };
    let mut client = HealthClient::new(channel(path)?);
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        client.check(HealthCheckRequest {
            service: String::new(),
        }),
    )
    .await
    .map_err(|_| anyhow::anyhow!("sin respuesta en 3 s"))??
    .into_inner();
    if response.status() == ServingStatus::Serving {
        Ok(())
    } else {
        anyhow::bail!("estado {:?}", response.status())
    }
}

/// Atiende el subcomando `healthcheck` de un binario: comprueba su propio
/// socket y termina el proceso con 0 (sano) o 1. Devuelve si no se pidió.
pub async fn healthcheck_command(service: &str) {
    if std::env::args().nth(1).as_deref() != Some("healthcheck") {
        return;
    }
    let dir = std::env::var("SOCKET_DIR").unwrap_or_else(|_| "/run/myfactory".into());
    match check_health(socket_path(dir, service)).await {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("{service} no está sano: {e:#}");
            std::process::exit(1)
        }
    }
}
