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

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub use myfactory_sandbox::{
    DEPS_MARKER, DockerClient, Ecosystem, adopt_lockfiles, demux, env, hash_inputs, image,
    install_command, manifest_of, mirror, tail,
};
use myfactory_sandbox::{LABEL, PHASE_LABEL, SANDBOX_DIR, SandboxContainer, TASK_LABEL, WORKDIR};
use serde_json::{Value, json};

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
                let mut line = failure_line(&st.output);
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

/// La línea que mejor dice por qué falla una comprobación. No vale la
/// primera que contenga «error»: `Compiling thiserror v2` la contiene, y las
/// líneas de órdenes de rustc también.
fn failure_line(output: &str) -> String {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    // Lo que no es el código: rustc muerto por falta de memoria, o el disco
    // de Docker lleno.
    if lines
        .iter()
        .any(|l| {
            l.contains("(signal: 9, SIGKILL")
                || l.contains(OOM_MARK)
                || l.contains("[parado: se quedó sin memoria")
        })
    {
        return OUT_OF_MEMORY.to_owned();
    }
    if is_out_of_disk(output) {
        return OUT_OF_DISK.to_owned();
    }
    // El build.rs de un service: protoc rechaza el .proto.
    if let Some(l) = lines
        .iter()
        .find_map(|l| l.find("protoc failed").map(|i| &l[i..]))
    {
        return l.trim_end_matches(['"', '\\', 'n', ' ', '}']).to_owned();
    }
    let summary = |l: &str| {
        l.starts_with("error: could not compile")
            || l.starts_with("error: test failed")
            || l.starts_with("error: build failed")
    };
    let noise = |l: &str| {
        [
            "Compiling ",
            "Downloaded ",
            "Downloading ",
            "Running ",
            "Finished ",
            "Checking ",
        ]
        .iter()
        .any(|p| l.starts_with(p))
            || l.starts_with("warning: build failed")
            || l.starts_with("process didn't exit successfully")
    };
    lines
        .iter()
        .find(|l| l.starts_with("error[") || (l.starts_with("error") && !summary(l)))
        .or_else(|| {
            lines
                .iter()
                .find(|l| l.contains("panicked") || l.contains("FAILED") || l.starts_with("Error"))
        })
        .or_else(|| lines.iter().find(|l| l.starts_with("error")))
        .or_else(|| lines.iter().rev().find(|l| !noise(l)))
        .or(lines.last())
        .map(|l| (*l).to_owned())
        .unwrap_or_default()
}

/// Lo que se dice cuando el sandbox mata el build por memoria.
pub const OUT_OF_MEMORY: &str = "the sandbox ran out of memory during the build (Docker stopped it or rustc ended with SIGKILL); \
     raise it with SANDBOX_MEMORY_MB";

/// El principio de `OUT_OF_MEMORY` en las versiones anteriores (en español),
/// para reconocer las filas que ya están guardadas.
pub const LEGACY_OUT_OF_MEMORY: &str = "el sandbox se quedó sin memoria";

/// Lo que `DockerClient::run` añade a la salida cuando Docker mata el
/// contenedor por memoria.
const OOM_MARK: &str = "[stopped: out of memory";

/// Principio de lo que se dice cuando el sandbox no pudo ejecutar nada.
pub const SANDBOX_DOWN: &str = "The sandbox could not run the checks for";

/// `SANDBOX_DOWN` en las versiones anteriores (en español).
pub const LEGACY_SANDBOX_DOWN: &str = "El sandbox no pudo ejecutar las comprobaciones de";

/// Lo que se dice cuando el build no cabe en el disco de Docker.
pub const OUT_OF_DISK: &str = "Docker's disk filled up while compiling (No space left on device); \
     the task goes back to the queue until there is room";

/// La salida dice que el disco está lleno (`ENOSPC`).
pub fn is_out_of_disk(output: &str) -> bool {
    output.contains("No space left on device") || output.contains("os error 28")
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

    /// Qué falta (disco o memoria) para empezar un build: `None` si cabe o
    /// si este sandbox no ejecuta nada.
    fn shortfall(&self) -> Option<String> {
        None
    }

    /// Limpia lo que es del sandbox fuera del volumen (caché de build e
    /// imágenes colgantes de Docker). Devuelve los bytes recuperados.
    async fn prune(&self) -> anyhow::Result<u64> {
        Ok(0)
    }

    /// Para y borra los contenedores de build que siguen vivos sin una tarea
    /// en marcha (`active`), para liberar su memoria. Devuelve cuántos.
    async fn free_memory(&self, _active: &HashSet<uuid::Uuid>) -> anyhow::Result<usize> {
        Ok(0)
    }

    /// Lo que hace falta, lo que hay libre y los builds en marcha, para la
    /// salud de la fábrica. `None` si este sandbox no ejecuta nada.
    fn resources(&self) -> Option<Resources> {
        None
    }
}

/// Estado de los recursos del sandbox.
#[derive(Clone, Copy, Debug)]
pub struct Resources {
    pub needs: myfactory_sandbox::resources::Needs,
    pub free: myfactory_sandbox::resources::Free,
    pub builds_running: usize,
    pub builds_total: usize,
}

/// Sin contenedores (pruebas o sin proxy configurado): no comprueba nada.
pub struct NoSandbox;

#[tonic::async_trait]
impl Sandbox for NoSandbox {
    async fn check(&self, _req: CheckRequest<'_>) -> CheckReport {
        CheckReport {
            passed: true,
            modules: Vec::new(),
            note: "The sandbox is not configured: no build or tests were run.".into(),
            infra_error: false,
        }
    }
}

// --- Módulos ----------------------------------------------------------------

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

// --- Órdenes de cada ecosistema -------------------------------------------------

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
                    "types".to_owned(),
                    "if [ -x node_modules/.bin/tsc ]; then node_modules/.bin/tsc --noEmit; else echo 'TypeScript not installed'; fi".to_owned(),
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
                    "syntax".to_owned(),
                    "find . -name '*.js' -not -path './node_modules/*' -print0 | xargs -0 -r -n 50 node --check".to_owned(),
                ));
            }
            steps
        }
        Ecosystem::Python => vec![
            (
                "compile".to_owned(),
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
    /// Disco y memoria libres que hacen falta para empezar una tarea.
    pub needs: myfactory_sandbox::resources::Needs,
    /// Builds a la vez (`resources::parallel_builds`): las tareas escriben
    /// código en paralelo, pero dos rustc de 4 GB en una VM de 8 GB acaban
    /// muertos por falta de memoria.
    pub builds: Arc<tokio::sync::Semaphore>,
    pub builds_total: usize,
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
        // `sandbox/<proyecto>/<tarea>`: la tarea va en una etiqueta para saber
        // luego si el contenedor sigue teniendo una en marcha.
        let task = subpath.rsplit('/').next().unwrap_or("");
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
            "Labels": {LABEL: "true", PHASE_LABEL: if deps { "deps" } else { "check" },
                       TASK_LABEL: task},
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
        worktree: &Path,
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
                let r = self.docker.run_measured(spec, self.step_timeout).await;
                let (ok, output) = match r {
                    Ok(r) => {
                        crate::build_memory::record(&eco, r.mem_peak, r.oom_killed);
                        if r.oom_killed {
                            return infra(dir, eco, OUT_OF_MEMORY.to_owned());
                        }
                        (r.code == 0, tail(&r.output))
                    }
                    Err(e) => return infra(dir, eco, format!("{e:#}")),
                };
                if !ok && is_out_of_disk(&output) {
                    return infra(dir, eco, OUT_OF_DISK.to_owned());
                }
                if ok {
                    // El lockfile que creó la instalación vuelve al worktree
                    // (entra en el commit). La marca se calcula después, con
                    // él dentro, para no reinstalar en la próxima comprobación.
                    adopt_lockfiles(&eco, &module, &worktree.join(dir));
                    let _ = std::fs::write(&marker, hash_inputs(&module, &inputs));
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
            let (ok, output, oom) = match self.docker.run_measured(spec, self.step_timeout).await {
                Ok(r) => {
                    crate::build_memory::record(&eco, r.mem_peak, r.oom_killed);
                    (r.code == 0, tail(&r.output), r.oom_killed)
                }
                Err(e) => return infra(dir, eco, format!("{e:#}")),
            };
            // Docker o el kernel mataron el build por memoria, o el disco se
            // llenó: no es un fallo del código, y el programador no lo puede
            // arreglar.
            if !ok && (oom || output.contains("(signal: 9, SIGKILL")) {
                return infra(dir, eco, OUT_OF_MEMORY.to_owned());
            }
            if !ok && is_out_of_disk(&output) {
                return infra(dir, eco, OUT_OF_DISK.to_owned());
            }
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
                note: "The changes do not belong to any module with a manifest: there is no build or tests to run.".into(),
                infra_error: false,
            };
        }
        // El semáforo no se cierra nunca.
        let _build = self.builds.acquire().await.expect("build semaphore");
        let subpath = format!("{SANDBOX_DIR}/{}/{}", req.project_id, req.task_id);
        let scratch = self.root.join(req.project_id).join(req.task_id);
        let (wt, sc) = (req.worktree.to_path_buf(), scratch.clone());
        let copied = tokio::task::spawn_blocking(move || mirror(&wt, &sc)).await;
        if let Err(e) = copied
            .map_err(anyhow::Error::from)
            .and_then(|r| r.map_err(anyhow::Error::from))
        {
            let e = format!("{e:#}");
            return CheckReport {
                passed: false,
                modules: Vec::new(),
                note: if is_out_of_disk(&e) {
                    OUT_OF_DISK.to_owned()
                } else {
                    format!("Could not prepare the sandbox: {e}")
                },
                infra_error: true,
            };
        }
        let mut report = CheckReport {
            passed: true,
            ..Default::default()
        };
        for (dir, eco) in modules {
            let m = self
                .check_module(req.worktree, &scratch, &subpath, &dir, eco)
                .await;
            if m.steps.iter().any(|s| !s.ok) {
                report.passed = false;
            }
            let dir_name = if m.dir.is_empty() { "/" } else { &m.dir };
            if let Some(s) = m.steps.iter().find(|s| {
                s.name == "sandbox" && (s.output == OUT_OF_MEMORY || s.output == OUT_OF_DISK)
            }) {
                report.infra_error = true;
                report.note = format!("{dir_name}: {}", s.output);
            } else if m.steps.iter().any(|s| s.name == "sandbox") {
                report.infra_error = true;
                report.note = format!(
                    "{SANDBOX_DOWN} {}: {}. Check that myfactory-sandbox-proxy is running and the images are pulled (scripts/setup.sh).",
                    if m.dir.is_empty() { "/" } else { &m.dir },
                    m.steps.last().map(|s| s.output.as_str()).unwrap_or("")
                );
            }
            report.modules.push(m);
        }
        report
    }

    fn shortfall(&self) -> Option<String> {
        myfactory_sandbox::resources::shortfall(
            self.needs,
            myfactory_sandbox::resources::measure(&self.root),
        )
    }

    fn resources(&self) -> Option<Resources> {
        Some(Resources {
            needs: self.needs,
            free: myfactory_sandbox::resources::measure(&self.root),
            builds_running: self
                .builds_total
                .saturating_sub(self.builds.available_permits()),
            builds_total: self.builds_total,
        })
    }

    async fn prune(&self) -> anyhow::Result<u64> {
        self.docker.prune().await
    }

    async fn free_memory(&self, active: &HashSet<uuid::Uuid>) -> anyhow::Result<usize> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let mut removed = 0;
        for c in self.docker.list_sandbox().await? {
            if without_task(&c, active, now) {
                tracing::info!(container = %c.id, task = ?c.task, "sandbox container without a running task: removing it");
                self.docker.remove(&c.id).await;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// Lo que puede vivir un contenedor sin etiqueta de tarea (los de antes de
/// la etiqueta) antes de darlo por perdido: lo que deja vivir el proxy.
const UNLABELED_MAX_SECS: i64 = 1200;

/// Si un contenedor de build (fases `deps` y `check`; los de
/// myfactory-validation no se tocan) ya no tiene tarea en marcha.
fn without_task(c: &SandboxContainer, active: &HashSet<uuid::Uuid>, now: i64) -> bool {
    if c.phase != "deps" && c.phase != "check" {
        return false;
    }
    match c.task.as_deref().map(uuid::Uuid::parse_str) {
        Some(Ok(id)) => !active.contains(&id),
        // Sin etiqueta (o con una que no es una tarea): solo si ya debería
        // haber terminado.
        _ => now - c.created > UNLABELED_MAX_SECS,
    }
}

impl CheckReport {
    /// Falló porque el disco de Docker está lleno: la tarea espera en la cola
    /// en vez de bloquearse.
    pub fn out_of_disk(&self) -> bool {
        self.infra_error && self.note.contains(OUT_OF_DISK)
    }
}

/// Borra la copia del sandbox de una tarea.
pub fn cleanup(root: &Path, project_id: &str, task_id: &str) {
    let _ = std::fs::remove_dir_all(root.join(project_id).join(task_id));
}

/// Borra las copias de tareas que ya no están en marcha (las que dejó un
/// reinicio, un pánico o una tarea devuelta a la cola). Solo toca carpetas
/// con nombre de tarea (un UUID): `validation/` y `preview/` son de
/// myfactory-validation. Devuelve cuántas borró.
pub fn remove_orphans(root: &Path, active: &std::collections::HashSet<uuid::Uuid>) -> usize {
    let mut removed = 0;
    let Ok(projects) = std::fs::read_dir(root) else {
        return 0;
    };
    for project in projects.flatten() {
        let Ok(tasks) = std::fs::read_dir(project.path()) else {
            continue;
        };
        for task in tasks.flatten() {
            let name = task.file_name();
            let Some(id) = name.to_str().and_then(|n| uuid::Uuid::parse_str(n).ok()) else {
                continue;
            };
            if !active.contains(&id)
                && task.path().is_dir()
                && std::fs::remove_dir_all(task.path()).is_ok()
            {
                removed += 1;
            }
        }
    }
    removed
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

    /// Salidas de verdad del build de un service (invoice): ni «Compiling
    /// thiserror» ni la línea de órdenes de rustc dicen qué pasa.
    #[test]
    fn failure_line_skips_crate_names_and_rustc_commands() {
        let types = "   Compiling thiserror v2.0.21\n   Compiling invoice v0.1.0 (/work/invoice)\n\
                     error[E0308]: mismatched types\n    --> src/generated/flows.rs:2403:20\n\
                     error: could not compile `invoice` (lib) due to 5 previous errors";
        assert_eq!(failure_line(types), "error[E0308]: mismatched types");
        let protoc = "   Compiling thiserror v2.0.21\n\
                      error: failed to run custom build command for `invoice v0.1.0 (/work/invoice)`\n\
                      Caused by:\n  --- stderr\n  Error: Custom { kind: Other, error: \"protoc failed: \
                      proto/invoice.proto:1220:24: \\\"CreateRescheduleRequest\\\" is not a message type.\\n\" }";
        assert_eq!(
            failure_line(protoc),
            "protoc failed: proto/invoice.proto:1220:24: \\\"CreateRescheduleRequest\\\" is not a message type."
        );
        let oom = "   Compiling invoice v0.1.0\nerror: could not compile `invoice` (lib)\n\
                   Caused by:\n  process didn't exit successfully: `rustc --crate-name invoice -L dependency=/work/x` (signal: 9, SIGKILL: kill)";
        assert_eq!(failure_line(oom), OUT_OF_MEMORY);
        // La de verdad de invoice (tareas 4 y 8 del plan que se atascó).
        let disk = "   Compiling invoice v0.1.0 (/work/invoice)\n\
                    error: failed to write to `/work/invoice/target/debug/build/invoice/efc1685c9f7c7497/out/rmetaK17Zci/full.rmeta`: \
                    No space left on device (os error 28)\n\
                    error: could not compile `invoice` (lib)";
        assert_eq!(failure_line(disk), OUT_OF_DISK);
    }

    fn write(root: &Path, p: &str, c: &str) {
        let p = root.join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, c).unwrap();
    }

    #[test]
    fn removes_only_copies_of_tasks_not_running() {
        let d = tempfile::tempdir().unwrap();
        let (running, stale) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
        write(d.path(), &format!("p/{running}/m/a.rs"), "1");
        write(d.path(), &format!("p/{stale}/m/target/x"), "1");
        write(d.path(), "p/validation/api/target/x", "1");
        write(d.path(), "p/preview/web/index.html", "1");
        let active = [running].into_iter().collect();
        assert_eq!(remove_orphans(d.path(), &active), 1);
        assert!(d.path().join(format!("p/{running}")).exists());
        assert!(!d.path().join(format!("p/{stale}")).exists());
        assert!(d.path().join("p/validation/api/target/x").exists());
        assert!(d.path().join("p/preview/web/index.html").exists());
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
    fn adopts_lockfiles_the_install_created() {
        let d = tempfile::tempdir().unwrap();
        let (sc, wt) = (d.path().join("sc"), d.path().join("wt"));
        write(&sc, "web/package-lock.json", "{\"nuevo\":1}");
        write(&sc, "web/yarn.lock", "y");
        write(&wt, "web/package.json", "{}");
        write(&wt, "web/yarn.lock", "original");
        let copied = adopt_lockfiles(&Ecosystem::Node, &sc.join("web"), &wt.join("web"));
        assert_eq!(copied, vec!["package-lock.json"]);
        assert_eq!(
            std::fs::read_to_string(wt.join("web/package-lock.json")).unwrap(),
            "{\"nuevo\":1}"
        );
        // El que ya estaba en el worktree no se toca.
        assert_eq!(
            std::fs::read_to_string(wt.join("web/yarn.lock")).unwrap(),
            "original"
        );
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
            needs: myfactory_sandbox::resources::Needs {
                disk_bytes: 0,
                mem_bytes: 0,
            },
            builds: Arc::new(tokio::sync::Semaphore::new(1)),
            builds_total: 1,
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
                assert_eq!(spec["Labels"][TASK_LABEL], "t");
            }
        }
        let steps: Vec<_> = check_steps(&Ecosystem::Node, &d.path().join("m"))
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(steps, ["build", "tests"]);
    }

    #[test]
    fn frees_only_build_containers_without_a_running_task() {
        let running = uuid::Uuid::new_v4();
        let gone = uuid::Uuid::new_v4();
        let active: HashSet<_> = [running].into();
        let c = |phase: &str, task: Option<String>, created| SandboxContainer {
            id: "x".into(),
            phase: phase.into(),
            task,
            running: true,
            created,
        };
        let now = 10_000;
        assert!(!without_task(
            &c("check", Some(running.to_string()), 0),
            &active,
            now
        ));
        assert!(without_task(
            &c("check", Some(gone.to_string()), now),
            &active,
            now
        ));
        assert!(without_task(
            &c("deps", Some(gone.to_string()), now),
            &active,
            now
        ));
        // Los de la validación son de otro servicio.
        assert!(!without_task(
            &c("validate", Some(gone.to_string()), 0),
            &active,
            now
        ));
        assert!(!without_task(&c("stack", None, 0), &active, now));
        // Sin etiqueta: solo los que pasaron del tiempo máximo.
        assert!(!without_task(&c("check", None, now - 60), &active, now));
        assert!(without_task(&c("check", None, now - 3600), &active, now));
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
