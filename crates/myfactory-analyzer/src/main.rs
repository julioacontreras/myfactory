//! Binario de myfactory-analyzer.
//!
//! Subcomandos:
//! - `healthcheck`: comprueba que el servicio responde (Docker Compose).
//! - `analyze <carpeta>`: analiza una carpeta y escribe el informe en JSON en
//!   la salida estándar, sin Postgres ni otros servicios (pruebas a mano).
//!
//! Variables de entorno del servicio:
//! - `DATABASE_URL`: conexión con el rol `myfactory_analyzer`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `DATABASE_MAX_CONNECTIONS`: tamaño del pool (por defecto 5).
//! - `ANTHROPIC_API_KEY_FILE` (secreto de Docker) o `ANTHROPIC_API_KEY`: clave
//!   de Claude para extraer las reglas. Sin ella, el análisis funciona igual y
//!   las extracciones quedan bloqueadas con un aviso.
//! - `PRICING_FILE` y `CLAUDE_SERVER_FALLBACKS`: como en myfactory-code.
//! - El resto, en [`myfactory_analyzer::Config::from_env`].

use std::sync::Arc;

use anyhow::Context;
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

fn providers() -> anyhow::Result<myfactory_llm::Providers> {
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
    // con la suscripción de Claude Code las reglas se extraen igual.
    if !has_key {
        if providers.get("claude").is_some() {
            tracing::warn!(
                "sin clave de API de Claude: la API por tokens no está disponible; las reglas se extraen con la suscripción de Claude Code"
            );
        } else {
            tracing::warn!(
                "sin clave de API de Claude ni suscripción de Claude Code (LLM_PROVIDER=claude-code): no se podrán extraer reglas"
            );
        }
    }
    Ok(providers)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    myfactory_rpc::uds::healthcheck_command("myfactory-analyzer").await;
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("analyze") {
        let dir = args
            .get(2)
            .context("uso: myfactory-analyzer analyze <carpeta>")?;
        let out = myfactory_analyzer::analysis::analyze(std::path::Path::new(dir), |stage| {
            eprintln!("· {stage}")
        })?;
        println!("{}", serde_json::to_string_pretty(&out.report)?);
        return Ok(());
    }
    myfactory_rpc::init_tracing();

    let database_url = std::env::var("DATABASE_URL").context("falta DATABASE_URL")?;
    let socket_dir = std::env::var("SOCKET_DIR").unwrap_or_else(|_| "/run/myfactory".into());
    let max_connections = std::env::var("DATABASE_MAX_CONNECTIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    let config = myfactory_analyzer::Config::from_env()?;

    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    myfactory_analyzer::MIGRATOR
        .run(&pool)
        .await
        .context("fallaron las migraciones")?;

    let socket = |name| myfactory_rpc::uds::socket_path(&socket_dir, name);
    let tracker = myfactory_analyzer::tracker::GrpcTracker::new(myfactory_rpc::uds::channel(
        socket("myfactory-tracking"),
    )?);
    let memory =
        myfactory_analyzer::Memory::new(myfactory_rpc::uds::channel(socket("myfactory-memory"))?);
    let ctx = Arc::new(myfactory_analyzer::Ctx {
        pool,
        config,
        memory,
        tracker: Arc::new(tracker),
        wake: tokio::sync::Notify::new(),
        providers: providers()?,
        wake_rules: tokio::sync::Notify::new(),
    });
    myfactory_analyzer::serve(
        ctx,
        &socket("myfactory-analyzer"),
        myfactory_rpc::uds::shutdown_signal(),
    )
    .await
}
