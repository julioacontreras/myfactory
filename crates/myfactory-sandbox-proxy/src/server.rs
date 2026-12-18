//! Servidor HTTP sobre UDS que valida y reenvía a Docker.

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited, combinators::BoxBody};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::{UnixListener, UnixStream};

use crate::policy::{
    Allowed, ContainerOp, LIST_SANDBOX, PHASE_LABEL, PRUNE_BUILD_CACHE, PRUNE_DANGLING_IMAGES,
    Policy, check_create_query, is_sandbox, is_validation_network, memory_stats_path, route,
    trim_memory_stats, trim_sandbox_list, trim_state,
};

type Body = BoxBody<Bytes, hyper::Error>;

/// Tamaño máximo del cuerpo de una creación.
const MAX_CREATE_BODY: usize = 256 * 1024;

pub struct Proxy {
    pub policy: Policy,
    /// Socket de Docker (`/var/run/docker.sock`).
    pub docker: PathBuf,
}

fn full(status: StatusCode, body: Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(
            Full::new(Bytes::from(body.to_string()))
                .map_err(|never| match never {})
                .boxed(),
        )
        .expect("valid response")
}

fn denied(msg: impl Into<String>) -> Response<Body> {
    let msg = msg.into();
    tracing::warn!(reason = %msg, "request denied");
    full(
        StatusCode::FORBIDDEN,
        json!({"message": format!("sandbox-proxy: {msg}")}),
    )
}

impl Proxy {
    /// Envía una petición a Docker y devuelve la respuesta en streaming.
    async fn docker(&self, req: Request<Body>) -> anyhow::Result<Response<Incoming>> {
        let stream = UnixStream::connect(&self.docker).await?;
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(async move {
            if let Err(e) = conn.await {
                tracing::debug!(error = %e, "connection to Docker closed");
            }
        });
        Ok(sender.send_request(req).await?)
    }

    async fn docker_json(&self, method: Method, path: &str) -> anyhow::Result<(StatusCode, Value)> {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "docker")
            .body(
                Full::new(Bytes::new())
                    .map_err(|never| match never {})
                    .boxed(),
            )?;
        let resp = self.docker(req).await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// Reenvía la petición (con el cuerpo ya leído o en streaming).
    async fn forward(&self, parts: hyper::http::request::Parts, body: Body) -> Response<Body> {
        let uri = parts
            .uri
            .path_and_query()
            .map(|p| p.as_str().to_owned())
            .unwrap_or_else(|| "/".into());
        let mut builder = Request::builder().method(parts.method).uri(uri);
        for (k, v) in parts.headers.iter() {
            if k == "content-type" || k == "content-length" || k == "accept" {
                builder = builder.header(k, v);
            }
        }
        let req = match builder.header("host", "docker").body(body) {
            Ok(r) => r,
            Err(e) => return full(StatusCode::BAD_REQUEST, json!({"message": e.to_string()})),
        };
        match self.docker(req).await {
            Ok(resp) => resp.map(|b| b.boxed()),
            Err(e) => full(
                StatusCode::BAD_GATEWAY,
                json!({"message": format!("sandbox-proxy: Docker is not responding: {e}")}),
            ),
        }
    }

    pub async fn handle(self: Arc<Self>, req: Request<Incoming>) -> Response<Body> {
        let method = req.method().as_str().to_owned();
        let path = req.uri().path().to_owned();
        let allowed = match route(&method, &path) {
            Ok(a) => a,
            Err(e) => return denied(e),
        };
        let (parts, body) = req.into_parts();
        match allowed {
            Allowed::Ping => self.forward(parts, body.boxed()).await,
            Allowed::PruneBuildCache | Allowed::PruneDanglingImages => {
                // La consulta de quien llama no se reenvía: el proxy fija qué
                // se borra (nunca imágenes etiquetadas ni volúmenes).
                let path = if matches!(allowed, Allowed::PruneBuildCache) {
                    PRUNE_BUILD_CACHE
                } else {
                    PRUNE_DANGLING_IMAGES
                };
                match self.docker_json(Method::POST, path).await {
                    Ok((status, v)) => {
                        tracing::info!(%path, %status, reclaimed = %v["SpaceReclaimed"], "Docker cleanup");
                        full(status, v)
                    }
                    Err(e) => full(
                        StatusCode::BAD_GATEWAY,
                        json!({"message": format!("sandbox-proxy: Docker is not responding: {e}")}),
                    ),
                }
            }
            Allowed::ListSandbox => {
                // La consulta de quien llama no se reenvía: el proxy fija el
                // filtro y recorta la respuesta.
                match self.docker_json(Method::GET, LIST_SANDBOX).await {
                    Ok((status, v)) if status.is_success() => full(status, trim_sandbox_list(&v)),
                    Ok((status, v)) => full(status, v),
                    Err(e) => full(
                        StatusCode::BAD_GATEWAY,
                        json!({"message": format!("sandbox-proxy: Docker is not responding: {e}")}),
                    ),
                }
            }
            Allowed::Create => {
                if let Err(e) = check_create_query(parts.uri.query()) {
                    return denied(e);
                }
                let bytes = match Limited::new(body, MAX_CREATE_BODY).collect().await {
                    Ok(b) => b.to_bytes(),
                    Err(_) => return denied("create body too large or invalid"),
                };
                let json: Value = match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(_) => return denied("the create body is not JSON"),
                };
                if let Err(e) = self.policy.check_create(&json) {
                    return denied(e);
                }
                // Fase validate: la red tiene que existir y ser una red
                // interna creada por este proxy (no basta con el nombre).
                if json["Labels"][PHASE_LABEL] == "validate" {
                    let net = json["HostConfig"]["NetworkMode"].as_str().unwrap_or("");
                    match self
                        .docker_json(Method::GET, &format!("/networks/{net}"))
                        .await
                    {
                        Ok((s, v)) if s.is_success() && is_validation_network(&v) => {}
                        Ok(_) => return denied(format!("{net} is not an internal sandbox network")),
                        Err(e) => {
                            return full(
                                StatusCode::BAD_GATEWAY,
                                json!({"message": format!("sandbox-proxy: Docker is not responding: {e}")}),
                            );
                        }
                    }
                }
                tracing::info!(image = %json["Image"], "sandbox container allowed");
                self.forward(
                    parts,
                    Full::new(bytes).map_err(|never| match never {}).boxed(),
                )
                .await
            }
            Allowed::CreateNetwork => {
                let bytes = match Limited::new(body, MAX_CREATE_BODY).collect().await {
                    Ok(b) => b.to_bytes(),
                    Err(_) => return denied("network body too large or invalid"),
                };
                let json: Value = match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(_) => return denied("the network body is not JSON"),
                };
                if let Err(e) = self.policy.check_network_create(&json) {
                    return denied(e);
                }
                tracing::info!(network = %json["Name"], "internal validation network allowed");
                self.forward(
                    parts,
                    Full::new(bytes).map_err(|never| match never {}).boxed(),
                )
                .await
            }
            Allowed::DeleteNetwork { name } => {
                match self
                    .docker_json(Method::GET, &format!("/networks/{name}"))
                    .await
                {
                    Ok((s, v)) if s.is_success() && is_validation_network(&v) => {}
                    Ok((StatusCode::NOT_FOUND, _)) => {
                        return full(StatusCode::NOT_FOUND, json!({"message": "not found"}));
                    }
                    Ok(_) => return denied("the network does not belong to the sandbox"),
                    Err(e) => {
                        return full(
                            StatusCode::BAD_GATEWAY,
                            json!({"message": format!("sandbox-proxy: Docker is not responding: {e}")}),
                        );
                    }
                }
                self.forward(parts, body.boxed()).await
            }
            Allowed::OnContainer { id, op } => {
                // Solo contenedores con la etiqueta del sandbox.
                let inspect = match self
                    .docker_json(Method::GET, &format!("/containers/{id}/json"))
                    .await
                {
                    Ok((s, v)) if s.is_success() && is_sandbox(&v) => v,
                    Ok((StatusCode::NOT_FOUND, _)) => {
                        return full(StatusCode::NOT_FOUND, json!({"message": "not found"}));
                    }
                    Ok(_) => return denied("the container does not belong to the sandbox"),
                    Err(e) => {
                        return full(
                            StatusCode::BAD_GATEWAY,
                            json!({"message": format!("sandbox-proxy: Docker is not responding: {e}")}),
                        );
                    }
                };
                // Lecturas: la consulta de quien llama no se reenvía y la
                // respuesta va recortada.
                match op {
                    ContainerOp::State => return full(StatusCode::OK, trim_state(&inspect)),
                    ContainerOp::Memory => {
                        return match self.docker_json(Method::GET, &memory_stats_path(&id)).await {
                            Ok((s, v)) if s.is_success() => full(s, trim_memory_stats(&v)),
                            Ok((s, v)) => full(s, v),
                            Err(e) => full(
                                StatusCode::BAD_GATEWAY,
                                json!({"message": format!("sandbox-proxy: Docker is not responding: {e}")}),
                            ),
                        };
                    }
                    _ => {}
                }
                let resp = self.forward(parts, body.boxed()).await;
                if op == ContainerOp::Start && resp.status().is_success() {
                    self.clone().kill_after(id);
                }
                resp
            }
        }
    }

    /// Crea la red de salida de la fase de dependencias si no existe (una red
    /// bridge normal, separada de la de MyFactory).
    pub async fn ensure_network(&self) -> anyhow::Result<()> {
        let name = &self.policy.egress_network;
        let (s, _) = self
            .docker_json(Method::GET, &format!("/networks/{name}"))
            .await?;
        if s.is_success() {
            return Ok(());
        }
        let body =
            json!({"Name": name, "Driver": "bridge", "Labels": {crate::policy::LABEL: "true"}});
        let req = Request::builder()
            .method(Method::POST)
            .uri("/networks/create")
            .header("host", "docker")
            .header("content-type", "application/json")
            .body(
                Full::new(Bytes::from(body.to_string()))
                    .map_err(|never| match never {})
                    .boxed(),
            )?;
        let resp = self.docker(req).await?;
        let status = resp.status();
        if !status.is_success() && status != StatusCode::CONFLICT {
            let b = resp.into_body().collect().await?.to_bytes();
            anyhow::bail!(
                "could not create the network {name}: {}",
                String::from_utf8_lossy(&b)
            );
        }
        tracing::info!(network = %name, "sandbox egress network created");
        Ok(())
    }

    /// Mata el contenedor si sigue vivo al pasar el tiempo máximo.
    fn kill_after(self: Arc<Self>, id: String) {
        let wait = Duration::from_secs(self.policy.max_seconds);
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            match self
                .docker_json(Method::POST, &format!("/containers/{id}/kill"))
                .await
            {
                Ok((s, _)) if s.is_success() => {
                    tracing::warn!(container = %id, "sandbox container stopped on timeout")
                }
                _ => {}
            }
        });
    }
}

/// Atiende conexiones en `socket` hasta que `shutdown` termine.
pub async fn serve(
    proxy: Arc<Proxy>,
    socket: &Path,
    owner: Option<(u32, u32)>,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    let _ = std::fs::remove_file(socket);
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let listener = UnixListener::bind(socket)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o660))?;
    }
    // Si el proxy corre con otro usuario, su socket pasa al de los demás
    // servicios para que puedan conectarse.
    if let Some((uid, gid)) = owner
        && let Err(e) = std::os::unix::fs::chown(socket, Some(uid), Some(gid))
    {
        tracing::warn!(error = %e, "could not change the socket owner");
    }
    tracing::info!(socket = %socket.display(), "myfactory-sandbox-proxy listening");
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let proxy = proxy.clone();
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |req| {
                        let proxy = proxy.clone();
                        async move { Ok::<_, Infallible>(proxy.handle(req).await) }
                    });
                    if let Err(e) = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await
                    {
                        tracing::debug!(error = %e, "connection closed");
                    }
                });
            }
        }
    }
    let _ = std::fs::remove_file(socket);
    Ok(())
}
