//! Binario de myfactory-ship.
//!
//! Variables de entorno:
//! - `DATABASE_URL`: conexión con el rol `myfactory_ship`.
//! - `SOCKET_DIR`: carpeta de los sockets (por defecto `/run/myfactory`).
//! - `ANTHROPIC_API_KEY_FILE` (secreto de Docker) o `ANTHROPIC_API_KEY`: clave
//!   de Claude. Sin ella, las plantillas se generan igual y los datos que no
//!   se pueden deducir quedan marcados en el Dockerfile.
//! - `PRICING_FILE`: precios propios (por defecto, los incluidos).
//! - `AGE_PRIVATE_KEY_FILE` (secreto de Docker): clave privada age, para
//!   descifrar los secretos de despliegue. Sin ella no se puede desplegar.
//! - `SSH_BIN`: cliente de SSH (por defecto `ssh`).
//!
//! Subcomandos:
//! - `healthcheck`: comprueba que el servicio responde (Docker Compose).
//! - `generate <carpeta> <módulo:tipo>...`: escribe en la carpeta los mismos
//!   ficheros que el servicio, sin LLM, Postgres ni otros servicios
//!   (diagnóstico y pruebas a mano).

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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    myfactory_rpc::uds::healthcheck_command("myfactory-ship").await;
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("generate") {
        let root = args
            .get(2)
            .context("uso: myfactory-ship generate <carpeta> <módulo:tipo>...")?;
        let modules: Vec<(String, String)> = args[3..]
            .iter()
            .map(|m| {
                m.split_once(':')
                    .map(|(n, k)| (n.to_owned(), k.to_owned()))
                    .context("cada módulo va como nombre:tipo")
            })
            .collect::<anyhow::Result<_>>()?;
        let result = myfactory_ship::worker::generate_local(std::path::Path::new(root), &modules)?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    myfactory_rpc::init_tracing();

    let database_url = env("DATABASE_URL").context("falta DATABASE_URL")?;
    let socket_dir = env("SOCKET_DIR").unwrap_or_else(|| "/run/myfactory".into());
    let socket = |name| myfactory_rpc::uds::socket_path(&socket_dir, name);
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    myfactory_ship::MIGRATOR
        .run(&pool)
        .await
        .context("fallaron las migraciones")?;

    let mut providers = myfactory_llm::Providers::new();
    match api_key()? {
        Some(key) => {
            let mut c = ClaudeConfig::new(key);
            if let Some(path) = env("PRICING_FILE") {
                c.pricing = Pricing::from_json(&std::fs::read_to_string(&path)?)?;
            }
            providers = providers.with("claude", Arc::new(Claude::new(c)?));
        }
        None => tracing::warn!(
            "sin clave de API de Claude: los datos que las plantillas no deducen quedarán sin completar"
        ),
    }

    let providers = myfactory_llm::with_local(myfactory_llm::with_subscription(providers)?)?;

    let identity = match env("AGE_PRIVATE_KEY_FILE") {
        Some(path) => {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("no se pudo leer {path}"))?;
            let line = text
                .lines()
                .map(str::trim)
                .find(|l| l.starts_with("AGE-SECRET-KEY-"))
                .context("AGE_PRIVATE_KEY_FILE no tiene una clave privada age")?;
            Some(
                line.parse::<age::x25519::Identity>()
                    .map_err(|e| anyhow::anyhow!("clave privada age no válida: {e}"))?,
            )
        }
        None => {
            tracing::warn!("sin AGE_PRIVATE_KEY_FILE: no se podrá desplegar");
            None
        }
    };

    let tracker = myfactory_ship::tracker::GrpcTracker::new(myfactory_rpc::uds::channel(socket(
        "myfactory-tracking",
    ))?);
    let ctx = Arc::new(myfactory_ship::Ctx {
        pool,
        config: myfactory_ship::Config::default(),
        memory: myfactory_ship::Memory::new(myfactory_rpc::uds::channel(socket(
            "myfactory-memory",
        ))?),
        tracker: Arc::new(tracker),
        providers,
        identity,
        remote: Arc::new(myfactory_ship::remote::Ssh {
            bin: env("SSH_BIN").unwrap_or_else(|| "ssh".into()),
        }),
        wake: tokio::sync::Notify::new(),
        wake_deploy: tokio::sync::Notify::new(),
    });
    myfactory_ship::serve(
        ctx,
        &socket("myfactory-ship"),
        myfactory_rpc::uds::shutdown_signal(),
    )
    .await
}
