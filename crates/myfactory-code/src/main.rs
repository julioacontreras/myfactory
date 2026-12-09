//! Binario de myfactory-code.
//!
//! Variables de entorno:
//! - `DATABASE_URL`: conexión con el rol `myfactory_code`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `ANTHROPIC_API_KEY_FILE` (secreto de Docker) o `ANTHROPIC_API_KEY`: clave
//!   global de Claude. Sin ella, las llamadas a Claude fallan con un aviso.
//! - `CLAUDE_SERVER_FALLBACKS=false`: desactiva el fallback del servidor ante
//!   rechazos de los clasificadores.
//! - `PRICING_FILE`: precios propios (por defecto, los incluidos).
//! - `LOCAL_LLM_URL`, `LOCAL_LLM_MODEL`: modelo local compatible con OpenAI
//!   (el perfil `local`, el Student).
//! - `SANDBOX=docker`: usa myfactory-sandbox-proxy para build y tests; si no,
//!   no se ejecutan (solo para desarrollo).
//! - `SANDBOX_ROOT`, `SANDBOX_VOLUME`, `SANDBOX_EGRESS_NETWORK`,
//!   `SANDBOX_STEP_SECONDS`, `SANDBOX_MEMORY_MB`, `MAX_CONCURRENT_TASKS`.
//! - `SANDBOX_MIN_DISK_GB` (10): disco libre que hace falta para empezar una
//!   tarea; con menos (o sin `SANDBOX_MEMORY_MB` de memoria libre) se limpia
//!   y, si no basta, las tareas esperan en la cola.
//!
//! Subcomandos:
//! - `healthcheck`: comprueba que el servicio responde (Docker Compose).
//! - `sandbox-check <carpeta> <fichero>...`: ejecuta en el sandbox las mismas
//!   comprobaciones que el verificador sobre una carpeta (diagnóstico).

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use myfactory_code::sandbox::{DockerClient, DockerSandbox, NoSandbox, Sandbox};
use myfactory_llm::claude::{Claude, ClaudeConfig};
use myfactory_llm::pricing::Pricing;
use sqlx::postgres::PgPoolOptions;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn api_key() -> anyhow::Result<Option<String>> {
    if let Some(path) = env("ANTHROPIC_API_KEY_FILE") {
        // Sin clave (CLAUDE_KEY vacía), Docker no crea el fichero: no hay
        // clave de API (la IA puede ir por la suscripción de Claude Code).
        if !std::path::Path::new(&path).exists() {
            return Ok(None);
        }
        let key = std::fs::read_to_string(&path)
            .with_context(|| format!("no se pudo leer {path}"))?
            .trim()
            .to_owned();
        return Ok((!key.is_empty()).then_some(key));
    }
    Ok(env("ANTHROPIC_API_KEY"))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    myfactory_rpc::uds::healthcheck_command("myfactory-code").await;
    myfactory_rpc::init_tracing();
    let args: Vec<String> = std::env::args().collect();

    let database_url = env("DATABASE_URL").context("falta DATABASE_URL")?;
    let socket_dir = env("SOCKET_DIR").unwrap_or_else(|| "/run/myfactory".into());
    let socket = |name| myfactory_rpc::uds::socket_path(&socket_dir, name);
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    myfactory_code::MIGRATOR
        .run(&pool)
        .await
        .context("fallaron las migraciones")?;

    let mut config = myfactory_code::Config::default();
    if let Some(v) = env("SANDBOX_ROOT") {
        config.sandbox_root = v.into();
    }
    if let Some(v) = env("MAX_CONCURRENT_TASKS") {
        config.max_concurrent_tasks = v.parse()?;
    }
    if let Some(v) = env("HYGIENE_MINUTES") {
        config.hygiene_interval = Duration::from_secs(v.parse::<u64>()?.max(1) * 60);
    }

    let mut providers = myfactory_llm::Providers::new();
    let key = api_key()?;
    let has_key = key.is_some();
    if let Some(key) = key {
        let mut c = ClaudeConfig::new(key);
        if env("CLAUDE_SERVER_FALLBACKS").as_deref() == Some("false") {
            c.server_fallbacks = false;
        }
        if let Some(path) = env("PRICING_FILE") {
            c.pricing = Pricing::from_json(&std::fs::read_to_string(&path)?)?;
        }
        providers = providers.with("claude", Arc::new(Claude::new(c)?));
    }

    let providers = myfactory_llm::with_local(myfactory_llm::with_subscription(providers)?)?;
    // Sin clave de API se avisa siempre; lo que cambia es lo que supone:
    // con la suscripción de Claude Code el planificador y los agentes
    // trabajan igual.
    if !has_key {
        if providers.get("claude").is_some() {
            tracing::warn!(
                "sin clave de API de Claude: la API por tokens no está disponible; el planificador y los agentes trabajan con la suscripción de Claude Code"
            );
        } else {
            tracing::warn!(
                "sin clave de API de Claude ni suscripción de Claude Code (LLM_PROVIDER=claude-code): el planificador y los agentes no podrán trabajar"
            );
        }
    }

    let sandbox: Arc<dyn Sandbox> = if env("SANDBOX").as_deref() == Some("docker") {
        let needs = myfactory_sandbox::resources::Needs::from_env();
        let builds = myfactory_sandbox::resources::parallel_builds(
            myfactory_sandbox::resources::mem_total(),
            needs.mem_bytes,
        );
        tracing::info!(builds, "builds del sandbox a la vez");
        Arc::new(DockerSandbox {
            docker: DockerClient::new(socket("myfactory-sandbox-proxy")),
            root: config.sandbox_root.clone(),
            volume: env("SANDBOX_VOLUME").unwrap_or_else(|| "myfactory_workspaces".into()),
            egress_network: env("SANDBOX_EGRESS_NETWORK")
                .unwrap_or_else(|| "myfactory_sandbox-egress".into()),
            memory_bytes: myfactory_sandbox::memory_bytes_from_env(),
            nano_cpus: 2_000_000_000,
            pids: 512,
            step_timeout: Duration::from_secs(
                env("SANDBOX_STEP_SECONDS")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(900),
            ),
            needs,
            builds: Arc::new(tokio::sync::Semaphore::new(builds)),
            builds_total: builds,
        })
    } else {
        tracing::warn!("SANDBOX no es docker: no se ejecutarán build ni tests");
        Arc::new(NoSandbox)
    };
    std::fs::create_dir_all(&config.sandbox_root).ok();

    if args.get(1).map(String::as_str) == Some("sandbox-check") {
        let dir = args
            .get(2)
            .context("uso: sandbox-check <carpeta> <fichero>...")?;
        let changed: Vec<String> = args[3..].to_vec();
        let report = sandbox
            .check(myfactory_code::sandbox::CheckRequest {
                project_id: "diagnostico",
                task_id: "sandbox-check",
                worktree: std::path::Path::new(dir),
                changed: &changed,
            })
            .await;
        println!("{}", report.render());
        myfactory_code::sandbox::cleanup(&config.sandbox_root, "diagnostico", "sandbox-check");
        std::process::exit(if report.passed { 0 } else { 1 });
    }

    let tracker = myfactory_code::tracker::GrpcTracker::new(myfactory_rpc::uds::channel(socket(
        "myfactory-tracking",
    ))?);
    let ctx = Arc::new(myfactory_code::Ctx {
        pool,
        config,
        memory: myfactory_code::Memory::new(myfactory_rpc::uds::channel(socket(
            "myfactory-memory",
        ))?),
        tracker: Arc::new(tracker),
        providers,
        sandbox,
        wake: tokio::sync::Notify::new(),
        ship: Some(
            myfactory_proto::ship::v1::ship_service_client::ShipServiceClient::new(
                myfactory_rpc::uds::channel(socket("myfactory-ship"))?,
            ),
        ),
        // El canal es perezoso: si myfactory-distill no está, capturar falla
        // con un aviso y la tarea sigue.
        distill: Some(
            myfactory_proto::distill::v1::distill_service_client::DistillServiceClient::new(
                myfactory_rpc::uds::channel(socket("myfactory-distill"))?,
            ),
        ),
    });
    myfactory_code::serve(
        ctx,
        &socket("myfactory-code"),
        myfactory_rpc::uds::shutdown_signal(),
    )
    .await
}
