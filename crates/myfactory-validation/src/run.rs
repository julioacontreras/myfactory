//! Una validación de principio a fin, en el sandbox.
//!
//! 1. Copia el commit actual de main (worktree de lectura) en
//!    `sandbox/<proyecto>/validation/` (la misma copia para todas las
//!    validaciones del proyecto: así se conservan las dependencias y el build).
//! 2. Compila cada módulo: `cargo fetch` con la red de salida (solo si
//!    cambiaron sus manifiestos) y `cargo build --offline` sin red.
//! 3. Crea una red interna `mfv-<id>` (sin salida a internet).
//! 4. Fases, cada una con sus contenedores y la sonda en esa red:
//!    - `isolated`: cada módulo sin conocer a los demás.
//!    - `connected`: las api con `<SERVICIO>_GRPC_ADDR` de sus service.
//!    - `service_down`: las api con sus service parados.
//! 5. Envía los logs de cada contenedor a myfactory-logs y lo borra todo.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use myfactory_proto::logs::v1::{
    IngestRequest, LogSource, RawLogs, logs_service_client::LogsServiceClient,
};
use myfactory_sandbox::{DockerClient, Ecosystem, LABEL, PHASE_LABEL, SANDBOX_DIR, WORKDIR};
use regex::Regex;
use serde_json::{Value, json};
use tonic::transport::Channel;

use crate::cases::{self, Case, Transport};
use crate::probe::{self, Plan, Target};
use crate::store::{CaseOut, Outcome};

/// Puerto en el que se arranca cada tipo (los de las plantillas de Ship).
pub const GRPC_PORT: u16 = 50051;
pub const HTTP_PORT: u16 = 8080;

/// Configuración del sandbox para las validaciones.
#[derive(Clone, Debug)]
pub struct Sandbox {
    /// Carpeta `sandbox/` del volumen de workspaces, montada en este servicio.
    pub root: PathBuf,
    pub volume: String,
    pub egress_network: String,
    /// Imagen de la sonda (la de este servicio).
    pub probe_image: String,
    pub memory_bytes: i64,
    pub nano_cpus: i64,
    pub pids: i64,
    pub build_timeout: Duration,
    pub probe_timeout: Duration,
    pub ready_timeout_secs: u64,
    pub request_timeout_secs: u64,
}

impl Default for Sandbox {
    fn default() -> Self {
        Self {
            root: PathBuf::from("/workspaces/sandbox"),
            volume: "myfactory_workspaces".into(),
            egress_network: "myfactory_sandbox-egress".into(),
            probe_image: "myfactory/validation:dev".into(),
            memory_bytes: 2 * 1024 * 1024 * 1024,
            nano_cpus: 2_000_000_000,
            pids: 512,
            build_timeout: Duration::from_secs(1100),
            probe_timeout: Duration::from_secs(600),
            ready_timeout_secs: 60,
            request_timeout_secs: 15,
        }
    }
}

/// Un módulo que se valida.
#[derive(Clone, Debug)]
pub struct Module {
    pub id: String,
    pub name: String,
    pub transport: Transport,
    /// Binario dentro del contenedor (`/work/<módulo>/target/debug/<bin>`).
    pub binary: String,
    /// Los service cuyo .proto compila (api).
    pub proto_deps: Vec<String>,
    pub cases: Vec<Case>,
    pub ir: Option<myfactory_ir::Ir>,
}

/// Lo que se va sabiendo, para guardarlo y enseñarlo mientras corre.
pub trait Progress: Send + Sync {
    fn stage(&self, stage: &str, message: &str) -> impl std::future::Future<Output = ()> + Send;
    fn partial(&self, out: &Outcome) -> impl std::future::Future<Output = ()> + Send;
    fn cancelled(&self) -> impl std::future::Future<Output = bool> + Send;
}

fn tail(s: &str) -> String {
    myfactory_sandbox::tail(s)
}

/// Empieza por la cabecera ELF (un ejecutable de Linux).
pub fn is_executable(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && head == *b"\x7fELF"
}

/// Nombre del binario de un crate: `[[bin]]` o `[package].name`.
pub fn binary_name(cargo_toml: &str) -> Option<String> {
    let v: toml::Value = toml::from_str(cargo_toml).ok()?;
    if let Some(b) = v
        .get("bin")
        .and_then(|b| b.as_array())
        .and_then(|a| a.first())
        .and_then(|b| b.get("name"))
        .and_then(|n| n.as_str())
    {
        return Some(b.to_owned());
    }
    v.get("package")?.get("name")?.as_str().map(str::to_owned)
}

/// Los service cuyo .proto compila un módulo (`../<servicio>/proto` en
/// `build.rs`), igual que Ship.
pub fn proto_deps(dir: &Path) -> Vec<String> {
    let Ok(build) = std::fs::read_to_string(dir.join("build.rs")) else {
        return Vec::new();
    };
    let re = Regex::new(r"\.\./([a-z][a-z0-9-]*)/proto\b").expect("regex válida");
    let mut deps: Vec<String> = re
        .captures_iter(&build)
        .map(|c| c[1].to_owned())
        .filter(|m| {
            dir.parent()
                .is_some_and(|p| p.join(m).join("proto").is_dir())
        })
        .collect();
    deps.sort();
    deps.dedup();
    deps
}

/// `<SERVICIO>_GRPC_ADDR`, igual que Ship.
pub fn grpc_addr_var(module: &str) -> String {
    format!(
        "{}_GRPC_ADDR",
        module.to_ascii_uppercase().replace('-', "_")
    )
}

/// Prepara un módulo desde su carpeta en la copia: reglas → IR → casos.
pub fn prepare(scratch: &Path, id: &str, name: &str, kind_is_api: bool) -> Result<Module, String> {
    let dir = scratch.join(name);
    let cargo = std::fs::read_to_string(dir.join("Cargo.toml"))
        .map_err(|_| "no tiene Cargo.toml: solo se validan módulos Rust".to_owned())?;
    let bin = binary_name(&cargo).ok_or("Cargo.toml sin nombre de paquete")?;
    let rules = dir.join("rules");
    if !rules.is_dir() {
        return Err("no tiene reglas (rules/): no hay casos que probar".into());
    }
    let (set, issues) = myfactory_rules::RuleSet::load_dir(&rules)
        .map_err(|e| format!("no se pudieron leer sus reglas: {e}"))?;
    if let Some(e) = issues
        .iter()
        .find(|i| i.severity == myfactory_rules::Severity::Error)
    {
        return Err(format!("sus reglas tienen errores: {e}"));
    }
    let ir = myfactory_ir::lower(name, &set).map_err(|is| {
        format!(
            "sus reglas tienen problemas de tipos: {}",
            is.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        )
    })?;
    let transport = if kind_is_api {
        Transport::Http
    } else {
        Transport::Grpc
    };
    let openapi = std::fs::read_to_string(dir.join("src/generated/openapi.json")).ok();
    let cases = cases::cases(&ir, transport, openapi.as_deref());
    Ok(Module {
        id: id.to_owned(),
        name: name.to_owned(),
        transport,
        binary: format!("{WORKDIR}/{name}/target/debug/{bin}"),
        proto_deps: proto_deps(&dir),
        cases,
        ir: Some(ir),
    })
}

pub struct Runner {
    pub docker: DockerClient,
    pub sandbox: Sandbox,
    pub logs: Option<LogsServiceClient<Channel>>,
}

/// Contenedores arrancados de una fase (nombre del módulo → id).
type Running = BTreeMap<String, String>;

impl Runner {
    #[allow(clippy::too_many_arguments)]
    fn base_spec(
        &self,
        image: &str,
        subpath: &str,
        workdir: &str,
        phase: &str,
        network: &str,
        cmd: Vec<String>,
        env: Vec<String>,
    ) -> Value {
        json!({
            "Image": image,
            "Cmd": cmd,
            "Env": env,
            "WorkingDir": workdir,
            "User": "10001:10001",
            "Labels": {LABEL: "true", PHASE_LABEL: phase, "myfactory.validation": "true"},
            "HostConfig": {
                "Mounts": [{"Type": "volume", "Source": self.sandbox.volume, "Target": WORKDIR,
                            "VolumeOptions": {"Subpath": subpath}}],
                "NetworkMode": network,
                "Memory": self.sandbox.memory_bytes,
                "MemorySwap": self.sandbox.memory_bytes,
                "NanoCpus": self.sandbox.nano_cpus,
                "PidsLimit": self.sandbox.pids,
                "CapDrop": ["ALL"],
                "SecurityOpt": ["no-new-privileges"],
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_spec(
        &self,
        image: &str,
        subpath: &str,
        workdir: &str,
        network: &str,
        alias: Option<&str>,
        cmd: Vec<String>,
        env: Vec<String>,
    ) -> Value {
        let mut spec = self.base_spec(image, subpath, workdir, "validate", network, cmd, env);
        if let Some(a) = alias {
            spec["NetworkingConfig"] = json!({"EndpointsConfig": {network: {"Aliases": [a]}}});
        }
        spec
    }

    /// Compila un módulo en la copia. Devuelve (ok, salida).
    pub async fn build(
        &self,
        scratch: &Path,
        subpath: &str,
        module: &str,
        binary: &str,
    ) -> (bool, String) {
        let dir = scratch.join(module);
        // El binario en la copia (`binary` es su ruta dentro del contenedor).
        let local_bin = binary
            .strip_prefix(&format!("{WORKDIR}/"))
            .map(|rel| scratch.join(rel));
        // Un binario a medio escribir (Docker parado mientras enlazaba) queda
        // con ceros, y Cargo lo da por bueno: se borra para que lo enlace otra vez.
        if let Some(b) = &local_bin
            && b.exists()
            && !is_executable(b)
        {
            let _ = std::fs::remove_file(b);
        }
        let workdir = format!("{WORKDIR}/{module}");
        let eco = Ecosystem::Rust;
        let mut out = String::new();
        if let Some((cmd, inputs)) = myfactory_sandbox::install_command(&eco, &dir) {
            let hash = myfactory_sandbox::hash_inputs(&dir, &inputs);
            let marker = dir.join(myfactory_sandbox::DEPS_MARKER);
            if std::fs::read_to_string(&marker).ok().as_deref() != Some(hash.as_str()) {
                let spec = self.base_spec(
                    myfactory_sandbox::image(&eco),
                    subpath,
                    &workdir,
                    "deps",
                    &self.sandbox.egress_network,
                    cmd.iter().map(|s| s.to_string()).collect(),
                    myfactory_sandbox::env(&eco, module, true),
                );
                match self.docker.run(spec, self.sandbox.build_timeout).await {
                    Ok((0, _)) => {
                        let _ = std::fs::write(&marker, &hash);
                    }
                    Ok((_, o)) => return (false, format!("cargo fetch falló:\n{}", tail(&o))),
                    Err(e) => return (false, format!("sandbox: {e:#}")),
                }
            }
        }
        let spec = self.base_spec(
            myfactory_sandbox::image(&eco),
            subpath,
            &workdir,
            "check",
            "none",
            vec!["sh".into(), "-c".into(), "cargo build --offline".into()],
            myfactory_sandbox::env(&eco, module, false),
        );
        match self.docker.run(spec, self.sandbox.build_timeout).await {
            Ok((0, o)) => match &local_bin {
                Some(b) if !is_executable(b) => (
                    false,
                    format!(
                        "cargo build terminó, pero {binary} no es un ejecutable de Linux\n{}",
                        tail(&o)
                    ),
                ),
                _ => (true, tail(&o)),
            },
            Ok((_, o)) => {
                out.push_str(&tail(&o));
                (false, out)
            }
            Err(e) => (false, format!("sandbox: {e:#}")),
        }
    }

    /// Arranca un módulo en la red, con su nombre como alias.
    async fn start(
        &self,
        id: &str,
        subpath: &str,
        network: &str,
        m: &Module,
        phase: &str,
        extra_env: &[String],
    ) -> anyhow::Result<String> {
        let port = match m.transport {
            Transport::Grpc => GRPC_PORT,
            Transport::Http => HTTP_PORT,
        };
        let mut env = vec![
            "HOME=/tmp".to_owned(),
            format!("PORT={port}"),
            "RUST_LOG=info".to_owned(),
        ];
        env.extend(extra_env.iter().cloned());
        let spec = self.validate_spec(
            myfactory_sandbox::image(&Ecosystem::Rust),
            subpath,
            &format!("{WORKDIR}/{}", m.name),
            network,
            Some(&m.name),
            vec![m.binary.clone()],
            env,
        );
        let name = container_name(id, &m.name, phase);
        self.docker.start(&name, spec).await
    }

    /// Ejecuta la sonda con `plan` y lee sus resultados.
    async fn probe(
        &self,
        scratch: &Path,
        subpath: &str,
        network: &str,
        plan: &Plan,
    ) -> anyhow::Result<Vec<probe::Outcome>> {
        let dir = scratch.join(".validation");
        std::fs::create_dir_all(&dir)?;
        let plan_file = format!("plan-{}.json", plan.phase);
        let out_file = format!("results-{}.json", plan.phase);
        let _ = std::fs::remove_file(dir.join(&out_file));
        std::fs::write(dir.join(&plan_file), serde_json::to_vec(plan)?)?;
        let spec = self.validate_spec(
            &self.sandbox.probe_image,
            subpath,
            WORKDIR,
            network,
            None,
            vec![
                "probe".into(),
                format!("{WORKDIR}/.validation/{plan_file}"),
                format!("{WORKDIR}/.validation/{out_file}"),
            ],
            vec!["HOME=/tmp".into(), "RUST_LOG=warn".into()],
        );
        let (code, output) = self.docker.run(spec, self.sandbox.probe_timeout).await?;
        let results = std::fs::read_to_string(dir.join(&out_file)).map_err(|_| {
            anyhow::anyhow!(
                "la sonda no dejó resultados (salida {code}): {}",
                tail(&output)
            )
        })?;
        Ok(serde_json::from_str(&results)?)
    }

    /// Logs de los contenedores a myfactory-logs; borra los contenedores.
    async fn collect(
        &self,
        project_id: &str,
        validation_id: &str,
        running: &Running,
        modules: &[Module],
        phase: &str,
    ) -> BTreeMap<String, String> {
        let mut last_lines = BTreeMap::new();
        let mut batches = Vec::new();
        for (name, cid) in running {
            let text = self.docker.logs(cid, true).await.unwrap_or_default();
            let lines: Vec<String> = text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(str::to_owned)
                .collect();
            last_lines.insert(
                name.clone(),
                tail(
                    &lines
                        .iter()
                        .rev()
                        .take(40)
                        .rev()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
            );
            let module_id = modules
                .iter()
                .find(|m| &m.name == name)
                .map(|m| m.id.clone())
                .unwrap_or_default();
            for chunk in lines.chunks(5000) {
                batches.push(RawLogs {
                    project_id: project_id.to_owned(),
                    module_id: module_id.clone(),
                    module: name.clone(),
                    source: LogSource::Validation as i32,
                    source_id: validation_id.to_owned(),
                    container: container_name(validation_id, name, phase),
                    lines: chunk.to_vec(),
                });
            }
        }
        if let Some(c) = &self.logs {
            for b in batches {
                if let Err(e) = c.clone().ingest(IngestRequest { batches: vec![b] }).await {
                    tracing::warn!(error = %e.message(), "no se pudieron enviar los logs a myfactory-logs");
                    break;
                }
            }
        }
        last_lines
    }

    async fn stop_all(&self, running: &Running) {
        for cid in running.values() {
            let _ = self.docker.stop(cid, 2).await;
            self.docker.remove(cid).await;
        }
    }

    /// Una fase: arranca `modules` (con su entorno), pasa la sonda con `cases`,
    /// recoge los logs y lo para todo. `stop_before_probe`: módulos que se
    /// paran antes de la sonda (servicio caído).
    #[allow(clippy::too_many_arguments)]
    async fn phase(
        &self,
        ctx: &Ctx<'_>,
        phase: &str,
        modules: &[&Module],
        env: &(dyn Fn(&Module) -> Vec<String> + Sync),
        stop_before_probe: &[String],
        cases: Vec<Case>,
        out: &mut Outcome,
    ) -> anyhow::Result<()> {
        let mut running = Running::new();
        let mut result = Ok(());
        for m in modules {
            match self
                .start(ctx.id, ctx.subpath, ctx.network, m, phase, &env(m))
                .await
            {
                Ok(cid) => {
                    running.insert(m.name.clone(), cid);
                }
                Err(e) => {
                    if let Some(mo) = out.modules.iter_mut().find(|x| x.module == m.name) {
                        mo.start_output = format!("no arrancó: {e:#}");
                    }
                }
            }
        }
        for name in stop_before_probe {
            if let Some(cid) = running.get(name) {
                let _ = self.docker.stop(cid, 2).await;
            }
        }
        let targets: Vec<Target> = modules
            .iter()
            .filter(|m| !stop_before_probe.contains(&m.name) && running.contains_key(&m.name))
            .map(|m| target(m, ctx.scratch))
            .collect();
        let plan = Plan {
            phase: phase.to_owned(),
            tracking_prefix: ctx.id.to_owned(),
            targets,
            cases: cases.clone(),
            ready_timeout_secs: self.sandbox.ready_timeout_secs,
            request_timeout_secs: self.sandbox.request_timeout_secs,
        };
        match self
            .probe(ctx.scratch, ctx.subpath, ctx.network, &plan)
            .await
        {
            Ok(results) => {
                for (c, r) in cases.iter().zip(results) {
                    out.cases.push(case_out(c, &r));
                }
            }
            Err(e) => {
                for c in &cases {
                    out.cases.push(CaseOut {
                        skipped: true,
                        actual: format!("la sonda falló: {e:#}"),
                        phase: phase.to_owned(),
                        ..case_out(c, &probe::Outcome::default())
                    });
                }
                result = Err(e);
            }
        }
        let last = self
            .collect(ctx.project_id, ctx.id, &running, &ctx.all, phase)
            .await;
        // Un módulo que no llegó a escuchar: sus últimos logs explican por qué.
        if phase == "isolated" {
            for mo in out.modules.iter_mut().filter(|mo| mo.built) {
                let unready = out.cases.iter().any(|c| {
                    c.module == mo.module
                        && c.phase == phase
                        && c.skipped
                        && c.actual.contains("no escucha")
                });
                mo.started = running.contains_key(&mo.module) && !unready;
                if !mo.started && mo.start_output.is_empty() {
                    mo.start_output = last.get(&mo.module).cloned().unwrap_or_default();
                }
            }
        }
        self.stop_all(&running).await;
        result
    }
}

/// Lo común de una validación.
pub struct Ctx<'a> {
    pub id: &'a str,
    pub project_id: &'a str,
    pub scratch: &'a Path,
    pub subpath: &'a str,
    pub network: &'a str,
    pub all: Vec<Module>,
}

fn container_name(validation_id: &str, module: &str, phase: &str) -> String {
    let short: String = validation_id
        .chars()
        .filter(|c| *c != '-')
        .take(12)
        .collect();
    let mut n = format!("mfv-{short}-{module}-{phase}");
    n.truncate(120);
    n.replace('_', "-")
}

/// Red interna de una validación.
pub fn network_name(validation_id: &str) -> String {
    let short: String = validation_id
        .chars()
        .filter(|c| *c != '-')
        .take(24)
        .collect();
    format!("{}{short}", myfactory_sandbox::VALIDATION_NETWORK_PREFIX)
}

fn target(m: &Module, scratch: &Path) -> Target {
    let (port, protos, includes) = match m.transport {
        Transport::Http => (HTTP_PORT, Vec::new(), Vec::new()),
        Transport::Grpc => {
            let dir = scratch.join(&m.name).join("proto");
            let protos = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "proto"))
                .map(|e| {
                    format!(
                        "{WORKDIR}/{}/proto/{}",
                        m.name,
                        e.file_name().to_string_lossy()
                    )
                })
                .collect();
            (
                GRPC_PORT,
                protos,
                vec![format!("{WORKDIR}/{}/proto", m.name)],
            )
        }
    };
    Target {
        module: m.name.clone(),
        transport: m.transport,
        address: format!("{}:{port}", m.name),
        protos,
        includes,
    }
}

fn case_out(c: &Case, r: &probe::Outcome) -> CaseOut {
    CaseOut {
        id: c.id.clone(),
        module: c.module.clone(),
        phase: r.phase.clone(),
        transport: match c.transport {
            Transport::Http => "http".into(),
            Transport::Grpc => "grpc".into(),
        },
        operation: c.operation.clone(),
        kind: c.kind.clone(),
        description: c.description.clone(),
        request: {
            let mut d = c.request.describe();
            d.truncate(2000);
            d
        },
        expected: c.expect.describe(),
        actual: r.actual.clone(),
        passed: r.passed,
        skipped: r.skipped,
        ms: r.ms,
        tracking_id: r.tracking_id.clone(),
    }
}

/// Las fases con los módulos ya compilados. Siempre borra la red.
pub async fn phases(
    runner: &Runner,
    ctx: &Ctx<'_>,
    progress: &impl Progress,
    out: &mut Outcome,
) -> anyhow::Result<()> {
    let built: Vec<&Module> = ctx
        .all
        .iter()
        .filter(|m| out.modules.iter().any(|o| o.module == m.name && o.built))
        .collect();
    if built.is_empty() {
        return Ok(());
    }
    runner.docker.create_internal_network(ctx.network).await?;
    let result = async {
        // 1. Cada uno solo.
        progress.stage("isolated", "Cada módulo por separado").await;
        let cases: Vec<Case> = built.iter().flat_map(|m| m.cases.clone()).collect();
        runner
            .phase(ctx, "isolated", &built, &|_| Vec::new(), &[], cases, out)
            .await?;
        progress.partial(out).await;

        // 2. Las api con sus service.
        let apis: Vec<&Module> = built
            .iter()
            .copied()
            .filter(|m| m.transport == Transport::Http)
            .collect();
        let services: Vec<&Module> = built
            .iter()
            .copied()
            .filter(|m| m.transport == Transport::Grpc)
            .collect();
        if apis.is_empty() || services.is_empty() || progress.cancelled().await {
            return Ok(());
        }
        let deps_of = |m: &Module| -> Vec<String> {
            // Sin dependencias declaradas en build.rs, todos los service.
            let deps: Vec<&Module> = if m.proto_deps.is_empty() {
                services.clone()
            } else {
                services
                    .iter()
                    .copied()
                    .filter(|s| m.proto_deps.contains(&s.name))
                    .collect()
            };
            deps.iter()
                .map(|s| format!("{}=http://{}:{GRPC_PORT}", grpc_addr_var(&s.name), s.name))
                .collect()
        };
        let env = |m: &Module| {
            if m.transport == Transport::Http {
                deps_of(m)
            } else {
                Vec::new()
            }
        };
        progress
            .stage("connected", "Las api con sus servicios internos")
            .await;
        let mut all: Vec<&Module> = services.clone();
        all.extend(apis.iter().copied());
        let api_cases: Vec<Case> = apis.iter().flat_map(|m| m.cases.clone()).collect();
        runner
            .phase(ctx, "connected", &all, &env, &[], api_cases, out)
            .await?;
        progress.partial(out).await;
        if progress.cancelled().await {
            return Ok(());
        }

        // 3. Las api con sus service parados.
        let down: Vec<Case> = apis
            .iter()
            .filter_map(|m| m.ir.as_ref().map(|ir| cases::service_down(&m.cases, ir)))
            .flatten()
            .collect();
        if down.is_empty() {
            return Ok(());
        }
        progress
            .stage("service_down", "Las api con sus servicios internos parados")
            .await;
        let stopped: Vec<String> = services.iter().map(|s| s.name.clone()).collect();
        runner
            .phase(ctx, "service_down", &all, &env, &stopped, down, out)
            .await?;
        progress.partial(out).await;
        Ok(())
    }
    .await;
    runner.docker.remove_network(ctx.network).await;
    result
}

/// Ruta del montaje de la copia (`sandbox/<proyecto>/validation`).
pub fn subpath(project_id: &str) -> String {
    format!("{SANDBOX_DIR}/{project_id}/validation")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_the_proxy() {
        let id = "0193a4b2-7c1d-7e00-8000-123456789abc";
        let n = network_name(id);
        assert!(myfactory_sandbox_proxy_names(&n), "{n}");
        assert!(n.starts_with("mfv-"));
        assert_eq!(
            container_name(id, "tienda-api", "isolated"),
            "mfv-0193a4b27c1d-tienda-api-isolated"
        );
        assert_eq!(grpc_addr_var("pedidos-core"), "PEDIDOS_CORE_GRPC_ADDR");
    }

    fn myfactory_sandbox_proxy_names(n: &str) -> bool {
        n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && n.len() <= 128
    }

    #[test]
    fn half_written_binaries_are_not_executables() {
        let d = tempfile::tempdir().unwrap();
        let (good, zeros, short) = (d.path().join("a"), d.path().join("b"), d.path().join("c"));
        std::fs::write(&good, b"\x7fELF\x02\x01rest").unwrap();
        std::fs::write(&zeros, [0u8; 64]).unwrap();
        std::fs::write(&short, b"\x7f").unwrap();
        assert!(is_executable(&good));
        assert!(!is_executable(&zeros));
        assert!(!is_executable(&short));
        assert!(!is_executable(&d.path().join("no-existe")));
    }

    #[test]
    fn binary_from_cargo_toml() {
        assert_eq!(
            binary_name("[package]\nname = \"pedidos\"\n").as_deref(),
            Some("pedidos")
        );
        assert_eq!(
            binary_name(
                "[package]\nname = \"x\"\n[[bin]]\nname = \"srv\"\npath = \"src/main.rs\"\n"
            )
            .as_deref(),
            Some("srv")
        );
        assert_eq!(binary_name("no es toml ["), None);
    }

    #[test]
    fn specs_pass_the_proxy_policy() {
        let runner = Runner {
            docker: DockerClient::new("/nonexistent"),
            sandbox: Sandbox::default(),
            logs: None,
        };
        let policy = myfactory_sandbox_proxy::policy::Policy::default();
        let net = network_name("0193a4b2-7c1d-7e00-8000-123456789abc");
        let m = Module {
            id: String::new(),
            name: "pedidos".into(),
            transport: Transport::Grpc,
            binary: "/work/pedidos/target/debug/pedidos".into(),
            proto_deps: vec![],
            cases: vec![],
            ir: None,
        };
        let spec = runner.validate_spec(
            "rust:1-slim-bookworm",
            "sandbox/p/validation",
            "/work/pedidos",
            &net,
            Some(&m.name),
            vec![m.binary.clone()],
            vec!["PORT=50051".into()],
        );
        policy.check_create(&spec).unwrap();
        let probe = runner.validate_spec(
            &runner.sandbox.probe_image,
            "sandbox/p/validation",
            WORKDIR,
            &net,
            None,
            vec!["probe".into()],
            vec![],
        );
        policy.check_create(&probe).unwrap();
        let fetch = runner.base_spec(
            "rust:1-slim-bookworm",
            "sandbox/p/validation",
            "/work/pedidos",
            "deps",
            "myfactory_sandbox-egress",
            vec!["cargo".into(), "fetch".into()],
            myfactory_sandbox::env(&Ecosystem::Rust, "pedidos", true),
        );
        policy.check_create(&fetch).unwrap();
        let build = runner.base_spec(
            "rust:1-slim-bookworm",
            "sandbox/p/validation",
            "/work/pedidos",
            "check",
            "none",
            vec!["sh".into()],
            myfactory_sandbox::env(&Ecosystem::Rust, "pedidos", false),
        );
        policy.check_create(&build).unwrap();
        policy
            .check_network_create(&json!({"Name": net, "Driver": "bridge", "Internal": true, "Labels": {LABEL: "true"}}))
            .unwrap();
    }
}
