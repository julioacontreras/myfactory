//! Build, tests y lint del código de una tarea, en contenedores aislados.
//!
//! - No se trabaja en el worktree: se copia a `sandbox/<proyecto>/<tarea>/`
//!   (sin `.git` ni dependencias), así las dependencias y los resultados del
//!   build nunca llegan al commit.
//! - Por cada módulo afectado (la carpeta con manifiesto más cercana a cada
//!   fichero cambiado) se instalan las dependencias con una orden fija y con
//!   red, solo si cambió el fichero de bloqueo, y después se ejecutan las
//!   comprobaciones sin red.
//! - Docker se usa a través de myfactory-sandbox-proxy, que valida cada
//!   petición; este servicio nunca ve el socket de Docker.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use myfactory_sandbox_proxy::policy::{LABEL, PHASE_LABEL, SANDBOX_DIR, WORKDIR};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::UnixStream;

/// Salida que se guarda de cada paso (el final, que es donde está el error).
const OUTPUT_TAIL: usize = 6000;
const DEPS_MARKER: &str = ".myfactory-deps";
/// Carpetas que no se copian al sandbox (las crea la instalación o el build).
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
    DEPS_MARKER,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ecosystem {
    Node,
    Python,
    Go,
    Rust,
}

#[derive(Clone, Debug)]
pub struct StepResult {
    pub name: String,
    pub ok: bool,
    pub output: String,
}

#[derive(Clone, Debug)]
pub struct ModuleCheck {
    /// Carpeta del módulo, relativa a la raíz del proyecto.
    pub dir: String,
    pub ecosystem: Ecosystem,
    pub steps: Vec<StepResult>,
}

#[derive(Clone, Debug, Default)]
pub struct CheckReport {
    pub passed: bool,
    pub modules: Vec<ModuleCheck>,
    /// Motivo si no se pudo comprobar nada (no es un fallo del código).
    pub note: String,
    /// Falló el sandbox, no el código (imagen sin descargar, Docker caído,
    /// petición rechazada por el proxy): la tarea se bloquea en vez de
    /// mandar al programador a arreglar algo que no está roto.
    pub infra_error: bool,
}

impl CheckReport {
    /// Qué falla, en corto, para Tracking: «api · test: error[E0432]: …»
    /// por cada comprobación que falla (la primera línea con un error, o la
    /// última de su salida).
    pub fn failures(&self) -> String {
        let mut out = Vec::new();
        for m in &self.modules {
            for st in m.steps.iter().filter(|s| !s.ok) {
                let lines: Vec<&str> = st
                    .output
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect();
                let line = lines
                    .iter()
                    .find(|l| {
                        let l = l.to_lowercase();
                        l.contains("error") || l.contains("failed") || l.contains("panicked")
                    })
                    .or(lines.last())
                    .copied()
                    .unwrap_or("");
                let mut line = line.to_owned();
                crate::tools::truncate_bytes(&mut line, 240);
                let dir = if m.dir.is_empty() { "/" } else { &m.dir };
                out.push(if line.is_empty() {
                    format!("{dir} · {}", st.name)
                } else {
                    format!("{dir} · {}: {line}", st.name)
                });
            }
        }
        out.join("; ")
    }

    /// Texto para el modelo (programador o verificador).
    pub fn render(&self) -> String {
        let mut s = String::new();
        if !self.note.is_empty() {
            s.push_str(&self.note);
            s.push('\n');
        }
        for m in &self.modules {
            for st in &m.steps {
                s.push_str(&format!(
                    "## {} · {} · {}\n",
                    if m.dir.is_empty() { "/" } else { &m.dir },
                    st.name,
                    if st.ok { "OK" } else { "FALLA" }
                ));
                if !st.ok && !st.output.is_empty() {
                    s.push_str("```\n");
                    s.push_str(&st.output);
                    s.push_str("\n```\n");
                }
            }
        }
        if s.is_empty() {
            s.push_str("Sin módulos que comprobar.\n");
        }
        s
    }
}

/// Lo que se pide comprobar.
pub struct CheckRequest<'a> {
    pub project_id: &'a str,
    pub task_id: &'a str,
    pub worktree: &'a Path,
    pub changed: &'a [String],
}

#[tonic::async_trait]
pub trait Sandbox: Send + Sync + 'static {
    async fn check(&self, req: CheckRequest<'_>) -> CheckReport;
}

/// Sin contenedores (pruebas o sin proxy configurado): no comprueba nada.
pub struct NoSandbox;

#[tonic::async_trait]
impl Sandbox for NoSandbox {
    async fn check(&self, _req: CheckRequest<'_>) -> CheckReport {
        CheckReport {
            passed: true,
            modules: Vec::new(),
            note: "El sandbox no está configurado: no se ejecutaron build ni tests.".into(),
            infra_error: false,
        }
    }
}

// --- Módulos ----------------------------------------------------------------

fn manifest_of(dir: &Path) -> Option<Ecosystem> {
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

/// Módulos afectados por los ficheros cambiados (la carpeta con manifiesto
/// más cercana a cada uno).
pub fn affected_modules(root: &Path, changed: &[String]) -> Vec<(String, Ecosystem)> {
    let mut found = BTreeSet::new();
    let mut out = Vec::new();
    for path in changed {
        let mut dir = path
            .rsplit_once('/')
            .map(|(d, _)| d.to_owned())
            .unwrap_or_default();
        loop {
            if let Some(eco) = manifest_of(&root.join(&dir)) {
                if found.insert(dir.clone()) {
                    out.push((dir, eco));
                }
                break;
            }
            if dir.is_empty() {
                break;
            }
            dir = dir
                .rsplit_once('/')
                .map(|(d, _)| d.to_owned())
                .unwrap_or_default();
        }
    }
    out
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

/// Pasos de comprobación (nombre y orden de shell). Las órdenes las decide
/// este servicio según el manifiesto, nunca el agente.
pub fn check_steps(eco: &Ecosystem, dir: &Path) -> Vec<(String, String)> {
    match eco {
        Ecosystem::Node => {
            let pkg: Value = std::fs::read_to_string(dir.join("package.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(Value::Null);
            let script = |n: &str| pkg["scripts"][n].as_str().map(str::to_owned);
            let mut steps = Vec::new();
            if script("build").is_some() {
                steps.push(("build".to_owned(), "npm run build".to_owned()));
            } else if dir.join("tsconfig.json").is_file() {
                steps.push((
                    "tipos".to_owned(),
                    "if [ -x node_modules/.bin/tsc ]; then node_modules/.bin/tsc --noEmit; else echo 'sin TypeScript instalado'; fi".to_owned(),
                ));
            }
            if script("lint").is_some() {
                steps.push(("lint".to_owned(), "npm run lint".to_owned()));
            }
            match script("test") {
                Some(t) if !t.contains("no test specified") => {
                    steps.push(("tests".to_owned(), "npm test".to_owned()))
                }
                _ => {}
            }
            if steps.is_empty() {
                steps.push((
                    "sintaxis".to_owned(),
                    "find . -name '*.js' -not -path './node_modules/*' -print0 | xargs -0 -r -n 50 node --check".to_owned(),
                ));
            }
            steps
        }
        Ecosystem::Python => vec![
            (
                "compilación".to_owned(),
                "python -m compileall -q -x '(^|/)(\\.deps|\\.venv|venv)/' .".to_owned(),
            ),
            (
                "tests".to_owned(),
                "if [ -d .deps/pytest ] || python -c 'import pytest' 2>/dev/null; then \
                 PYTHONPATH=.deps python -m pytest -q -p no:cacheprovider; \
                 else echo 'sin pytest instalado'; fi"
                    .to_owned(),
            ),
        ],
        Ecosystem::Go => vec![
            ("build".to_owned(), "go build ./...".to_owned()),
            ("vet".to_owned(), "go vet ./...".to_owned()),
            ("tests".to_owned(), "go test ./...".to_owned()),
        ],
        Ecosystem::Rust => vec![
            (
                "build".to_owned(),
                "cargo build --offline --all-targets".to_owned(),
            ),
            ("tests".to_owned(), "cargo test --offline".to_owned()),
        ],
    }
}

fn image(eco: &Ecosystem) -> &'static str {
    match eco {
        Ecosystem::Node => "node:22-bookworm-slim",
        Ecosystem::Python => "python:3.12-slim-bookworm",
        Ecosystem::Go => "golang:1.25-bookworm",
        Ecosystem::Rust => "rust:1-slim-bookworm",
    }
}

/// Variables de entorno de cada ecosistema (dentro de la copia del módulo).
fn env(eco: &Ecosystem, module_dir: &str, deps: bool) -> Vec<String> {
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
        let (s, b) = self
            .request(Method::POST, "/containers/create", Some(spec))
            .await?;
        if s != 201 {
            return Err(Self::error(s, &b));
        }
        let id = serde_json::from_slice::<Value>(&b)?["Id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Docker no devolvió el id"))?
            .to_owned();
        let result = async {
            let (s, b) = self
                .request(Method::POST, &format!("/containers/{id}/start"), None)
                .await?;
            if s != 204 && s != 304 {
                return Err(Self::error(s, &b));
            }
            let waited = tokio::time::timeout(
                timeout,
                self.request(Method::POST, &format!("/containers/{id}/wait"), None),
            )
            .await;
            let code = match waited {
                Err(_) => -1,
                Ok(r) => {
                    let (s, b) = r?;
                    if s != 200 {
                        return Err(Self::error(s, &b));
                    }
                    serde_json::from_slice::<Value>(&b)?["StatusCode"]
                        .as_i64()
                        .unwrap_or(-1)
                }
            };
            let (_, logs) = self
                .request(
                    Method::GET,
                    &format!("/containers/{id}/logs?stdout=1&stderr=1"),
                    None,
                )
                .await?;
            let mut out = demux(&logs);
            if code == -1 {
                out.push_str(&format!("\n[parado: superó {} s]", timeout.as_secs()));
            }
            Ok((code, out))
        }
        .await;
        let _ = self
            .request(Method::DELETE, &format!("/containers/{id}?force=1"), None)
            .await;
        result
    }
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

fn tail(s: &str) -> String {
    if s.len() <= OUTPUT_TAIL {
        return s.trim().to_owned();
    }
    let mut start = s.len() - OUTPUT_TAIL;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("[…]\n{}", s[start..].trim())
}

fn hash_inputs(dir: &Path, files: &[&str]) -> String {
    let mut h = Sha256::new();
    for f in files {
        if let Ok(b) = std::fs::read(dir.join(f)) {
            h.update(f.as_bytes());
            h.update(&b);
        }
    }
    format!("{:x}", h.finalize())
}

/// Resultado de un módulo cuando falla el sandbox (no el código).
fn infra(dir: &str, eco: Ecosystem, error: String) -> ModuleCheck {
    ModuleCheck {
        dir: dir.to_owned(),
        ecosystem: eco,
        steps: vec![StepResult {
            name: "sandbox".into(),
            ok: false,
            output: error,
        }],
    }
}

/// Sandbox con contenedores a través de myfactory-sandbox-proxy.
pub struct DockerSandbox {
    pub docker: DockerClient,
    /// Carpeta `sandbox/` del volumen de workspaces, montada en este servicio.
    pub root: PathBuf,
    pub volume: String,
    pub egress_network: String,
    pub memory_bytes: i64,
    pub nano_cpus: i64,
    pub pids: i64,
    pub step_timeout: Duration,
}

impl DockerSandbox {
    fn spec(
        &self,
        eco: &Ecosystem,
        subpath: &str,
        module_dir: &str,
        deps: bool,
        cmd: Vec<String>,
    ) -> Value {
        let workdir = if module_dir.is_empty() {
            WORKDIR.to_owned()
        } else {
            format!("{WORKDIR}/{module_dir}")
        };
        json!({
            "Image": image(eco),
            "Cmd": cmd,
            "Env": env(eco, module_dir, deps),
            "WorkingDir": workdir,
            "User": "10001:10001",
            "Labels": {LABEL: "true", PHASE_LABEL: if deps { "deps" } else { "check" }},
            "HostConfig": {
                "Mounts": [{"Type": "volume", "Source": self.volume, "Target": WORKDIR,
                            "VolumeOptions": {"Subpath": subpath}}],
                "NetworkMode": if deps { self.egress_network.as_str() } else { "none" },
                "Memory": self.memory_bytes,
                "MemorySwap": self.memory_bytes,
                "NanoCpus": self.nano_cpus,
                "PidsLimit": self.pids,
                "CapDrop": ["ALL"],
                "SecurityOpt": ["no-new-privileges"],
            }
        })
    }

    async fn check_module(
        &self,
        scratch: &Path,
        subpath: &str,
        dir: &str,
        eco: Ecosystem,
    ) -> ModuleCheck {
        let module = scratch.join(dir);
        let mut steps = Vec::new();
        // 1. Dependencias (con red), solo si cambiaron.
        if let Some((cmd, inputs)) = install_command(&eco, &module) {
            let hash = hash_inputs(&module, &inputs);
            let marker = module.join(DEPS_MARKER);
            if std::fs::read_to_string(&marker).ok().as_deref() != Some(hash.as_str()) {
                let spec = self.spec(
                    &eco,
                    subpath,
                    dir,
                    true,
                    cmd.iter().map(|s| s.to_string()).collect(),
                );
                let r = self.docker.run(spec, self.step_timeout).await;
                let (ok, output) = match r {
                    Ok((code, out)) => (code == 0, tail(&out)),
                    Err(e) => return infra(dir, eco, format!("{e:#}")),
                };
                if ok {
                    let _ = std::fs::write(&marker, &hash);
                }
                steps.push(StepResult {
                    name: format!("dependencias ({})", cmd.join(" ")),
                    ok,
                    output,
                });
                if !ok {
                    return ModuleCheck {
                        dir: dir.to_owned(),
                        ecosystem: eco,
                        steps,
                    };
                }
            }
        }
        // 2. Comprobaciones (sin red), en un solo contenedor por paso.
        for (name, script) in check_steps(&eco, &module) {
            let spec = self.spec(
                &eco,
                subpath,
                dir,
                false,
                vec!["sh".into(), "-c".into(), script],
            );
            let (ok, output) = match self.docker.run(spec, self.step_timeout).await {
                Ok((code, out)) => (code == 0, tail(&out)),
                Err(e) => return infra(dir, eco, format!("{e:#}")),
            };
            steps.push(StepResult { name, ok, output });
            if !ok {
                break;
            }
        }
        ModuleCheck {
            dir: dir.to_owned(),
            ecosystem: eco,
            steps,
        }
    }
}

#[tonic::async_trait]
impl Sandbox for DockerSandbox {
    async fn check(&self, req: CheckRequest<'_>) -> CheckReport {
        let modules = affected_modules(req.worktree, req.changed);
        if modules.is_empty() {
            return CheckReport {
                passed: true,
                modules: Vec::new(),
                note: "Los cambios no pertenecen a ningún módulo con manifiesto: no hay build ni tests que ejecutar.".into(),
                infra_error: false,
            };
        }
        let subpath = format!("{SANDBOX_DIR}/{}/{}", req.project_id, req.task_id);
        let scratch = self.root.join(req.project_id).join(req.task_id);
        let (wt, sc) = (req.worktree.to_path_buf(), scratch.clone());
        let copied = tokio::task::spawn_blocking(move || mirror(&wt, &sc)).await;
        if let Err(e) = copied
            .map_err(anyhow::Error::from)
            .and_then(|r| r.map_err(anyhow::Error::from))
        {
            return CheckReport {
                passed: false,
                modules: Vec::new(),
                note: format!("No se pudo preparar el sandbox: {e:#}"),
                infra_error: true,
            };
        }
        let mut report = CheckReport {
            passed: true,
            ..Default::default()
        };
        for (dir, eco) in modules {
            let m = self.check_module(&scratch, &subpath, &dir, eco).await;
            if m.steps.iter().any(|s| !s.ok) {
                report.passed = false;
            }
            if m.steps.iter().any(|s| s.name == "sandbox") {
                report.infra_error = true;
                report.note = format!(
                    "El sandbox no pudo ejecutar las comprobaciones de {}: {}. Revisa que myfactory-sandbox-proxy esté en marcha y las imágenes descargadas (scripts/setup.sh).",
                    if m.dir.is_empty() { "/" } else { &m.dir },
                    m.steps.last().map(|s| s.output.as_str()).unwrap_or("")
                );
            }
            report.modules.push(m);
        }
        report
    }
}

/// Borra la copia del sandbox de una tarea.
pub fn cleanup(root: &Path, project_id: &str, task_id: &str) {
    let _ = std::fs::remove_dir_all(root.join(project_id).join(task_id));
}

#[cfg(test)]
mod tests {
    use super::*;
    use myfactory_sandbox_proxy::policy::{INSTALL_COMMANDS, Policy};

    #[test]
    fn failures_say_which_check_fails_and_its_error() {
        let step = |name: &str, ok: bool, output: &str| StepResult {
            name: name.into(),
            ok,
            output: output.into(),
        };
        let report = CheckReport {
            passed: false,
            modules: vec![ModuleCheck {
                dir: "api".into(),
                ecosystem: Ecosystem::Rust,
                steps: vec![
                    step("build", true, ""),
                    step(
                        "test",
                        false,
                        "running 3 tests\nerror[E0432]: unresolved import `crate::support`\n  --> src/lib.rs:3",
                    ),
                    step("lint", false, "warning: x\nlast line"),
                ],
            }],
            ..Default::default()
        };
        assert_eq!(
            report.failures(),
            "api · test: error[E0432]: unresolved import `crate::support`; api · lint: last line"
        );
    }

    fn write(root: &Path, p: &str, c: &str) {
        let p = root.join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, c).unwrap();
    }

    #[test]
    fn finds_modules() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "legacy/package.json", "{}");
        write(d.path(), "legacy/api/go.mod", "module x");
        let m = affected_modules(
            d.path(),
            &[
                "legacy/src/a.ts".into(),
                "legacy/src/b.ts".into(),
                "legacy/api/main.go".into(),
                "README.md".into(),
            ],
        );
        assert_eq!(
            m,
            [
                ("legacy".to_owned(), Ecosystem::Node),
                ("legacy/api".to_owned(), Ecosystem::Go)
            ]
        );
    }

    #[test]
    fn mirrors_without_git_and_deps() {
        let d = tempfile::tempdir().unwrap();
        let (src, dst) = (d.path().join("wt"), d.path().join("sb"));
        write(&src, "legacy/a.ts", "1");
        write(&src, ".git", "gitdir: x");
        write(&src, "legacy/node_modules/x/i.js", "x");
        mirror(&src, &dst).unwrap();
        assert!(dst.join("legacy/a.ts").exists());
        assert!(!dst.join(".git").exists());
        assert!(!dst.join("legacy/node_modules").exists());
        // Las dependencias instaladas en la copia se conservan; lo borrado se borra.
        write(&dst, "legacy/node_modules/y/i.js", "y");
        write(&dst, "legacy/old.ts", "old");
        std::fs::write(src.join("legacy/a.ts"), "2").unwrap();
        mirror(&src, &dst).unwrap();
        assert_eq!(
            std::fs::read_to_string(dst.join("legacy/a.ts")).unwrap(),
            "2"
        );
        assert!(!dst.join("legacy/old.ts").exists());
        assert!(dst.join("legacy/node_modules/y/i.js").exists());
    }

    #[test]
    fn specs_pass_the_proxy_policy() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            "m/package.json",
            r#"{"scripts":{"build":"tsc","test":"jest"}}"#,
        );
        write(d.path(), "m/package-lock.json", "{}");
        let sb = DockerSandbox {
            docker: DockerClient::new("/nonexistent"),
            root: d.path().into(),
            volume: "myfactory_workspaces".into(),
            egress_network: "myfactory_sandbox-egress".into(),
            memory_bytes: 2 * 1024 * 1024 * 1024,
            nano_cpus: 2_000_000_000,
            pids: 512,
            step_timeout: Duration::from_secs(60),
        };
        let policy = Policy::default();
        for eco in [
            Ecosystem::Node,
            Ecosystem::Python,
            Ecosystem::Go,
            Ecosystem::Rust,
        ] {
            let module = d.path().join("m");
            write(d.path(), "m/requirements.txt", "flask");
            if let Some((cmd, _)) = install_command(&eco, &module) {
                assert!(INSTALL_COMMANDS.contains(&cmd.as_slice()), "{cmd:?}");
                let spec = sb.spec(
                    &eco,
                    "sandbox/p/t",
                    "m",
                    true,
                    cmd.iter().map(|s| s.to_string()).collect(),
                );
                policy
                    .check_create(&spec)
                    .unwrap_or_else(|e| panic!("{eco:?} deps: {e}"));
            }
            for (_, script) in check_steps(&eco, &module) {
                let spec = sb.spec(
                    &eco,
                    "sandbox/p/t",
                    "m",
                    false,
                    vec!["sh".into(), "-c".into(), script],
                );
                policy
                    .check_create(&spec)
                    .unwrap_or_else(|e| panic!("{eco:?} check: {e}"));
            }
        }
        let steps: Vec<_> = check_steps(&Ecosystem::Node, &d.path().join("m"))
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(steps, ["build", "tests"]);
    }

    #[test]
    fn demuxes_logs() {
        let mut raw = vec![1, 0, 0, 0, 0, 0, 0, 3];
        raw.extend_from_slice(b"ok\n");
        raw.extend_from_slice(&[2, 0, 0, 0, 0, 0, 0, 4]);
        raw.extend_from_slice(b"err\n");
        assert_eq!(demux(&raw), "ok\nerr\n");
    }
}
