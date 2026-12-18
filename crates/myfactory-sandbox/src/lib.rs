//! Cliente del sandbox de MyFactory, compartido por myfactory-code (build y
//! tests de una tarea) y myfactory-validation (arrancar los módulos y
//! probarlos):
//! - Docker siempre a través de myfactory-sandbox-proxy, que valida cada
//!   petición; quien usa este crate nunca ve el socket de Docker.
//! - Copia del worktree a `sandbox/...` sin `.git` ni dependencias.
//! - Imagen, variables y orden de instalación de cada ecosistema.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
pub use myfactory_sandbox_proxy::policy::{
    LABEL, PHASE_LABEL, SANDBOX_DIR, TASK_LABEL, VALIDATION_NETWORK_PREFIX, WORKDIR,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::UnixStream;

pub mod resources;

/// Memoria de cada contenedor del sandbox: `SANDBOX_MEMORY_MB` (6144 por
/// defecto, el máximo que deja myfactory-sandbox-proxy).
pub fn memory_bytes_from_env() -> i64 {
    let mb: i64 = std::env::var("SANDBOX_MEMORY_MB")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(6144);
    mb * 1024 * 1024
}

/// Salida que se guarda de cada paso (el final, que es donde está el error).
pub const OUTPUT_TAIL: usize = 6000;
/// Fichero con el hash de lo que determina las dependencias instaladas.
pub const DEPS_MARKER: &str = ".myfactory-deps";
/// Carpetas que no se copian al sandbox (las crea la instalación, el build
/// o la validación: `.validation` guarda la base de datos de la última, que
/// Data y Migrar en develop usan aunque la siguiente falle antes de crearla).
const NO_COPY: &[&str] = &[
    ".git",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".deps",
    ".gomodcache",
    ".cargo-home",
    "target",
    ".pytest_cache",
    ".validation",
    DEPS_MARKER,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ecosystem {
    Node,
    Python,
    Go,
    Rust,
}

/// Ecosistema de una carpeta según su manifiesto.
pub fn manifest_of(dir: &Path) -> Option<Ecosystem> {
    if dir.join("package.json").is_file() {
        Some(Ecosystem::Node)
    } else if dir.join("go.mod").is_file() {
        Some(Ecosystem::Go)
    } else if dir.join("Cargo.toml").is_file() {
        Some(Ecosystem::Rust)
    } else if dir.join("requirements.txt").is_file() || dir.join("pyproject.toml").is_file() {
        Some(Ecosystem::Python)
    } else {
        None
    }
}

// --- Copia del worktree -------------------------------------------------------

/// Copia `src` en `dst` sin `.git` ni dependencias: escribe solo lo que
/// cambió y borra lo que ya no está (dejando las dependencias instaladas).
pub fn mirror(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    let mut keep = BTreeSet::new();
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if NO_COPY.contains(&name.as_str()) {
            continue;
        }
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let to = dst.join(&name);
        if ft.is_dir() {
            mirror(&entry.path(), &to)?;
        } else {
            let data = std::fs::read(entry.path())?;
            if std::fs::read(&to).ok().as_deref() != Some(&data[..]) {
                if to.is_dir() {
                    std::fs::remove_dir_all(&to)?;
                }
                std::fs::write(&to, &data)?;
            }
        }
        keep.insert(name);
    }
    for entry in std::fs::read_dir(dst)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if keep.contains(&name) || NO_COPY.contains(&name.as_str()) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

// --- Órdenes de cada ecosistema -------------------------------------------------

/// Orden de instalación (debe estar en la lista del proxy) y ficheros que la
/// determinan (si no cambian, no se reinstala).
pub fn install_command(
    eco: &Ecosystem,
    dir: &Path,
) -> Option<(Vec<&'static str>, Vec<&'static str>)> {
    let has = |f: &str| dir.join(f).is_file();
    let cmd: &[&str] = match eco {
        Ecosystem::Node if has("pnpm-lock.yaml") => &[
            "corepack",
            "pnpm",
            "install",
            "--frozen-lockfile",
            "--ignore-scripts",
        ],
        Ecosystem::Node if has("yarn.lock") => &[
            "corepack",
            "yarn",
            "install",
            "--frozen-lockfile",
            "--ignore-scripts",
        ],
        Ecosystem::Node if has("package-lock.json") => {
            &["npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund"]
        }
        Ecosystem::Node => &[
            "npm",
            "install",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
        ],
        Ecosystem::Python if has("requirements.txt") => &[
            "pip",
            "install",
            "--no-cache-dir",
            "--only-binary=:all:",
            "--target",
            ".deps",
            "-r",
            "requirements.txt",
        ],
        Ecosystem::Python => return None,
        Ecosystem::Go => &["go", "mod", "download"],
        Ecosystem::Rust => &["cargo", "fetch"],
    };
    let inputs: &[&str] = match eco {
        Ecosystem::Node => &[
            "package.json",
            "package-lock.json",
            "yarn.lock",
            "pnpm-lock.yaml",
        ],
        Ecosystem::Python => &["requirements.txt"],
        Ecosystem::Go => &["go.mod", "go.sum"],
        Ecosystem::Rust => &["Cargo.toml", "Cargo.lock"],
    };
    Some((cmd.to_vec(), inputs.to_vec()))
}

/// Ficheros de bloqueo que puede crear la instalación de cada ecosistema.
pub fn lockfiles(eco: &Ecosystem) -> &'static [&'static str] {
    match eco {
        Ecosystem::Node => &["package-lock.json", "yarn.lock", "pnpm-lock.yaml"],
        Ecosystem::Python => &[],
        Ecosystem::Go => &["go.sum"],
        Ecosystem::Rust => &["Cargo.lock"],
    }
}

/// Copia de `from` a `to` los ficheros de bloqueo que creó la instalación y
/// que `to` no tiene, para que entren en el commit y las builds siguientes
/// (sandbox y Ship) instalen las mismas versiones. Devuelve los copiados.
pub fn adopt_lockfiles(eco: &Ecosystem, from: &Path, to: &Path) -> Vec<&'static str> {
    lockfiles(eco)
        .iter()
        .copied()
        .filter(|f| {
            let (src, dst) = (from.join(f), to.join(f));
            std::fs::symlink_metadata(&src).is_ok_and(|m| m.file_type().is_file())
                && std::fs::symlink_metadata(&dst).is_err()
                && std::fs::copy(&src, &dst).is_ok()
        })
        .collect()
}

/// Imagen de cada ecosistema (debe estar en la lista del proxy).
pub fn image(eco: &Ecosystem) -> &'static str {
    match eco {
        Ecosystem::Node => "node:22-bookworm-slim",
        Ecosystem::Python => "python:3.12-slim-bookworm",
        Ecosystem::Go => "golang:1.25-bookworm",
        Ecosystem::Rust => "rust:1-slim-bookworm",
    }
}

/// Variables de entorno de cada ecosistema (dentro de la copia del módulo).
pub fn env(eco: &Ecosystem, module_dir: &str, deps: bool) -> Vec<String> {
    let base = format!("{WORKDIR}/{module_dir}");
    let base = base.trim_end_matches('/');
    let mut env = vec!["HOME=/tmp".to_owned(), "CI=true".to_owned()];
    match eco {
        Ecosystem::Go => {
            env.push(format!("GOMODCACHE={base}/.gomodcache"));
            env.push("GOCACHE=/tmp/gocache".to_owned());
            if !deps {
                env.push("GOFLAGS=-mod=mod".to_owned());
                env.push("GOPROXY=off".to_owned());
            }
        }
        Ecosystem::Rust => {
            env.push(format!("CARGO_HOME={base}/.cargo-home"));
            if !deps {
                env.push(format!("CARGO_TARGET_DIR={base}/target"));
                // Un service generado tiene decenas de miles de líneas en
                // un crate: rustc compilando a la vez la librería y sus tests,
                // con información de depuración, pasa de 2 GiB y el kernel lo
                // mata. De uno en uno y sin depuración cabe (~2,5 GiB).
                env.extend(
                    [
                        "CARGO_BUILD_JOBS=1",
                        "CARGO_INCREMENTAL=0",
                        "CARGO_PROFILE_DEV_DEBUG=0",
                        "CARGO_PROFILE_TEST_DEBUG=0",
                    ]
                    .map(String::from),
                );
            }
        }
        Ecosystem::Python => env.push("PIP_DISABLE_PIP_VERSION_CHECK=1".to_owned()),
        Ecosystem::Node => {}
    }
    env
}

// --- Cliente de Docker (a través del proxy) ---------------------------------------

pub struct DockerClient {
    socket: PathBuf,
}

impl DockerClient {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> anyhow::Result<(u16, Bytes)> {
        let stream = UnixStream::connect(&self.socket).await?;
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let mut b = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "docker");
        let data = match body {
            Some(v) => {
                b = b.header("content-type", "application/json");
                Bytes::from(v.to_string())
            }
            None => Bytes::new(),
        };
        let resp = sender.send_request(b.body(Full::new(data))?).await?;
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok((status, bytes))
    }

    fn error(status: u16, body: &Bytes) -> anyhow::Error {
        let msg = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v["message"].as_str().map(String::from))
            .unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());
        anyhow::anyhow!("Docker ({status}): {msg}")
    }

    /// Crea, arranca y espera un contenedor; devuelve el código de salida y
    /// la salida combinada. Siempre lo borra al terminar.
    pub async fn run(&self, spec: Value, timeout: Duration) -> anyhow::Result<(i64, String)> {
        self.run_measured(spec, timeout)
            .await
            .map(|r| (r.code, r.output))
    }

    /// Como `run`, y además su pico de memoria y si Docker lo mató por
    /// pasarse de ella.
    pub async fn run_measured(&self, spec: Value, timeout: Duration) -> anyhow::Result<RunOutcome> {
        let (s, b) = self
            .request(Method::POST, "/containers/create", Some(spec))
            .await?;
        if s != 201 {
            return Err(Self::error(s, &b));
        }
        let id = serde_json::from_slice::<Value>(&b)?["Id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Docker did not return the id"))?
            .to_owned();
        let result = async {
            let (s, b) = self
                .request(Method::POST, &format!("/containers/{id}/start"), None)
                .await?;
            if s != 204 && s != 304 {
                return Err(Self::error(s, &b));
            }
            // La memoria se lee mientras se espera: al acabar, Docker ya no
            // la da.
            let mut peak: Option<u64> = None;
            let wait_path = format!("/containers/{id}/wait");
            let wait = self.request(Method::POST, &wait_path, None);
            tokio::pin!(wait);
            let deadline = tokio::time::sleep(timeout);
            tokio::pin!(deadline);
            let mut tick = tokio::time::interval(MEMORY_SAMPLE);
            let waited = loop {
                tokio::select! {
                    r = &mut wait => break Some(r),
                    _ = &mut deadline => break None,
                    _ = tick.tick() => {
                        if let Some(m) = self.memory_in_use(&id).await {
                            peak = Some(peak.map_or(m, |p| p.max(m)));
                        }
                    }
                }
            };
            let code = match waited {
                None => -1,
                Some(r) => {
                    let (s, b) = r?;
                    if s != 200 {
                        return Err(Self::error(s, &b));
                    }
                    serde_json::from_slice::<Value>(&b)?["StatusCode"]
                        .as_i64()
                        .unwrap_or(-1)
                }
            };
            let oom_killed = self.oom_killed(&id).await;
            let (_, logs) = self
                .request(
                    Method::GET,
                    &format!("/containers/{id}/logs?stdout=1&stderr=1"),
                    None,
                )
                .await?;
            let mut output = demux(&logs);
            if code == -1 {
                output.push_str(&format!("\n[stopped: exceeded {} s]", timeout.as_secs()));
            }
            if oom_killed {
                output.push_str("\n[stopped: out of memory (SANDBOX_MEMORY_MB)]");
            }
            Ok(RunOutcome {
                code,
                output,
                mem_peak: peak,
                oom_killed,
            })
        }
        .await;
        let _ = self
            .request(
                Method::DELETE,
                &format!("/containers/{id}?force=1&v=1"),
                None,
            )
            .await;
        result
    }

    /// Memoria en uso de un contenedor en marcha, sin la caché de ficheros
    /// inactiva. `None` si no se pudo leer.
    async fn memory_in_use(&self, id: &str) -> Option<u64> {
        let (s, b) = self
            .request(Method::GET, &format!("/containers/{id}/stats"), None)
            .await
            .ok()?;
        if s != 200 {
            return None;
        }
        serde_json::from_slice::<Value>(&b).ok()?["usage"]
            .as_u64()
            .filter(|m| *m > 0)
    }

    /// Si Docker mató el contenedor por pasarse de su memoria.
    async fn oom_killed(&self, id: &str) -> bool {
        match self
            .request(Method::GET, &format!("/containers/{id}/json"), None)
            .await
        {
            Ok((200, b)) => serde_json::from_slice::<Value>(&b)
                .ok()
                .and_then(|v| v["OOMKilled"].as_bool())
                .unwrap_or(false),
            _ => false,
        }
    }
}

/// Cada cuánto se lee la memoria de un contenedor que se espera.
const MEMORY_SAMPLE: Duration = Duration::from_secs(2);

/// Cómo acabó un contenedor de `DockerClient::run`.
#[derive(Clone, Debug, Default)]
pub struct RunOutcome {
    /// Código de salida (-1 si se paró por tiempo).
    pub code: i64,
    /// Salida combinada.
    pub output: String,
    /// La memoria más alta leída mientras corría (cada 2 s: un pico más
    /// corto puede no verse). `None` si no se pudo leer ninguna vez.
    pub mem_peak: Option<u64>,
    /// Docker lo mató por pasarse de su límite de memoria.
    pub oom_killed: bool,
}

impl DockerClient {
    /// Crea un contenedor y lo arranca sin esperar a que termine (los módulos
    /// que se validan). Devuelve su id; si no arranca, lo borra.
    pub async fn start(&self, name: &str, spec: Value) -> anyhow::Result<String> {
        let (s, b) = self
            .request(
                Method::POST,
                &format!("/containers/create?name={name}"),
                Some(spec),
            )
            .await?;
        if s != 201 {
            return Err(Self::error(s, &b));
        }
        let id = serde_json::from_slice::<Value>(&b)?["Id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Docker did not return the id"))?
            .to_owned();
        let (s, b) = self
            .request(Method::POST, &format!("/containers/{id}/start"), None)
            .await?;
        if s != 204 && s != 304 {
            self.remove(&id).await;
            return Err(Self::error(s, &b));
        }
        Ok(id)
    }

    /// Para un contenedor (SIGTERM y, a los `grace` segundos, SIGKILL).
    pub async fn stop(&self, id: &str, grace: u32) -> anyhow::Result<()> {
        let (s, b) = self
            .request(
                Method::POST,
                &format!("/containers/{id}/stop?t={grace}"),
                None,
            )
            .await?;
        if s != 204 && s != 304 && s != 404 {
            return Err(Self::error(s, &b));
        }
        Ok(())
    }

    /// Borra un contenedor (aunque siga en marcha). No falla si no existe.
    pub async fn remove(&self, id: &str) {
        let _ = self
            .request(
                Method::DELETE,
                &format!("/containers/{id}?force=1&v=1"),
                None,
            )
            .await;
    }

    /// Salida (stdout y stderr) de un contenedor, con la marca de tiempo de
    /// Docker al principio de cada línea si `timestamps`.
    pub async fn logs(&self, id: &str, timestamps: bool) -> anyhow::Result<String> {
        let (s, b) = self
            .request(
                Method::GET,
                &format!(
                    "/containers/{id}/logs?stdout=1&stderr=1&timestamps={}",
                    u8::from(timestamps)
                ),
                None,
            )
            .await?;
        if s != 200 {
            return Err(Self::error(s, &b));
        }
        Ok(demux(&b))
    }

    /// Crea una red interna (sin salida a internet) para una validación.
    pub async fn create_internal_network(&self, name: &str) -> anyhow::Result<()> {
        let body = json!({"Name": name, "Driver": "bridge", "Internal": true,
                          "Labels": {LABEL: "true"}});
        let (s, b) = self
            .request(Method::POST, "/networks/create", Some(body))
            .await?;
        if s != 201 && s != 200 {
            return Err(Self::error(s, &b));
        }
        Ok(())
    }

    /// Limpia Docker cuando falta disco: la caché de build y las imágenes
    /// colgantes (qué se borra lo fija myfactory-sandbox-proxy). Devuelve los
    /// bytes recuperados.
    pub async fn prune(&self) -> anyhow::Result<u64> {
        let mut freed = 0;
        for path in ["/build/prune", "/images/prune"] {
            let (s, b) = self.request(Method::POST, path, None).await?;
            if s != 200 {
                return Err(Self::error(s, &b));
            }
            freed += serde_json::from_slice::<Value>(&b)?["SpaceReclaimed"]
                .as_u64()
                .unwrap_or(0);
        }
        Ok(freed)
    }

    /// Los contenedores del sandbox (también los parados), con sus etiquetas
    /// `myfactory.sandbox*`.
    pub async fn list_sandbox(&self) -> anyhow::Result<Vec<SandboxContainer>> {
        let (s, b) = self.request(Method::GET, "/containers/json", None).await?;
        if s != 200 {
            return Err(Self::error(s, &b));
        }
        Ok(serde_json::from_slice::<Value>(&b)?
            .as_array()
            .map(|a| a.as_slice())
            .unwrap_or_default()
            .iter()
            .filter_map(|c| {
                Some(SandboxContainer {
                    id: c["Id"].as_str()?.to_owned(),
                    phase: c["Labels"][PHASE_LABEL].as_str().unwrap_or("").to_owned(),
                    task: c["Labels"][TASK_LABEL].as_str().map(String::from),
                    running: c["State"] == "running",
                    created: c["Created"].as_i64().unwrap_or(0),
                })
            })
            .collect())
    }

    /// Borra una red de validación. No falla si no existe.
    pub async fn remove_network(&self, name: &str) {
        let _ = self
            .request(Method::DELETE, &format!("/networks/{name}"), None)
            .await;
    }
}

/// Un contenedor del sandbox, según el listado del proxy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxContainer {
    pub id: String,
    /// `deps`, `check` (myfactory-code), `validate` o `stack`
    /// (myfactory-validation).
    pub phase: String,
    /// La tarea de myfactory-code que lo creó, si lo dice.
    pub task: Option<String>,
    pub running: bool,
    /// Segundos desde 1970.
    pub created: i64,
}

/// Salida de `logs` sin terminal: tramas con cabecera de 8 bytes.
pub fn demux(raw: &[u8]) -> String {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 8 <= raw.len() {
        let len = u32::from_be_bytes([raw[i + 4], raw[i + 5], raw[i + 6], raw[i + 7]]) as usize;
        let end = (i + 8 + len).min(raw.len());
        out.extend_from_slice(&raw[i + 8..end]);
        i = end;
    }
    if i < raw.len() && out.is_empty() {
        out.extend_from_slice(raw);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// El final de una salida larga.
pub fn tail(s: &str) -> String {
    if s.len() <= OUTPUT_TAIL {
        return s.trim().to_owned();
    }
    let mut start = s.len() - OUTPUT_TAIL;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("[…]\n{}", s[start..].trim())
}

pub fn hash_inputs(dir: &Path, files: &[&str]) -> String {
    let mut h = Sha256::new();
    for f in files {
        if let Ok(b) = std::fs::read(dir.join(f)) {
            h.update(f.as_bytes());
            h.update(&b);
        }
    }
    format!("{:x}", h.finalize())
}
