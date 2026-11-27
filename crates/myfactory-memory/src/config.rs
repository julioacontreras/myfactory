//! Configuración de myfactory-memory, leída de variables de entorno.

use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Config {
    /// Repositorios git (bare), uno por proyecto: `<workspaces>/repos/<id>.git`.
    /// Solo lo monta myfactory-memory con escritura.
    pub repos_dir: PathBuf,
    /// Worktrees entregados a otros servicios: `<workspaces>/worktrees/<id>`.
    pub worktrees_dir: PathBuf,
    /// Caducidad por defecto y máxima de un worktree.
    pub worktree_ttl: Duration,
    pub worktree_max_ttl: Duration,
    /// Cada cuánto se buscan worktrees caducados.
    pub sweep_interval: Duration,
    /// Límites de la importación de zips.
    pub zip: ZipLimits,
    /// Tamaño máximo de un fichero en la lectura directa (ReadFiles).
    pub read_max_bytes: u64,
    /// Valores por defecto de los ajustes de IA (JSON).
    pub llm_defaults: serde_json::Value,
    /// `pg_restore`, para leer copias `.dump` de PostgreSQL.
    pub pg_restore: crate::pgdump::PgRestoreConfig,
    /// `pg_dump` (`PG_DUMP_BIN`), para guardar la copia con datos de un
    /// conector legacy.
    pub pg_dump_bin: String,
    /// Datos de los proyectos que no van en git: `<workspaces>/data/<id>/`
    /// (las copias con datos de sus bases de datos).
    pub data_dir: PathBuf,
    /// Tamaño máximo de una copia con datos (`DATABASE_DUMP_MAX_BYTES`).
    pub dump_max_bytes: u64,
    /// Clave privada age de los conectores (`CONNECTORS_AGE_KEY_FILE`): cifra
    /// y descifra sus URL. Sin ella no se pueden guardar conectores.
    pub connectors_key_file: Option<PathBuf>,
    /// Admite remotos `file://` en los repositorios git. Solo para tests: en
    /// producción solo se traen repositorios por HTTPS.
    pub git_allow_file_urls: bool,
    /// Tiempo máximo de un `git clone` o `git ls-remote` de un remoto.
    pub git_remote_timeout: Duration,
}

#[derive(Debug, Clone, Copy)]
pub struct ZipLimits {
    /// Tamaño máximo del zip.
    pub max_zip_bytes: u64,
    /// Tamaño máximo de todo el contenido descomprimido.
    pub max_total_bytes: u64,
    /// Tamaño máximo de un fichero descomprimido.
    pub max_file_bytes: u64,
    /// Número máximo de ficheros.
    pub max_files: usize,
}

impl Default for ZipLimits {
    fn default() -> Self {
        Self {
            max_zip_bytes: 200 * 1024 * 1024,
            max_total_bytes: 1024 * 1024 * 1024,
            max_file_bytes: 100 * 1024 * 1024,
            max_files: 20_000,
        }
    }
}

/// Valores por defecto de los ajustes de IA incluidos en el binario.
pub const BUILTIN_LLM_DEFAULTS: &str = include_str!("../config/llm-defaults.json");

impl Config {
    /// Configuración a partir de una carpeta de workspaces, con el resto por defecto.
    pub fn with_workspaces(workspaces: impl Into<PathBuf>) -> Self {
        let workspaces = workspaces.into();
        Self {
            repos_dir: workspaces.join("repos"),
            worktrees_dir: workspaces.join("worktrees"),
            worktree_ttl: Duration::from_secs(3600),
            worktree_max_ttl: Duration::from_secs(24 * 3600),
            sweep_interval: Duration::from_secs(60),
            zip: ZipLimits::default(),
            read_max_bytes: 1024 * 1024,
            llm_defaults: serde_json::from_str(BUILTIN_LLM_DEFAULTS)
                .expect("llm-defaults.json es JSON válido"),
            pg_restore: crate::pgdump::PgRestoreConfig::default(),
            pg_dump_bin: "pg_dump".into(),
            data_dir: workspaces.join("data"),
            dump_max_bytes: 5 * 1024 * 1024 * 1024,
            connectors_key_file: None,
            git_allow_file_urls: false,
            git_remote_timeout: Duration::from_secs(600),
        }
    }

    /// Lee la configuración del entorno:
    /// `WORKSPACES_DIR` (por defecto `/workspaces`), `WORKTREE_TTL_SECONDS`,
    /// `WORKTREE_MAX_TTL_SECONDS`, `ZIP_MAX_BYTES`, `ZIP_MAX_TOTAL_BYTES`,
    /// `ZIP_MAX_FILE_BYTES`, `ZIP_MAX_FILES`, `READ_MAX_BYTES` y
    /// `LLM_DEFAULTS_FILE` (si no, los incluidos en el binario),
    /// `PG_RESTORE_BIN`, `PG_RESTORE_TIMEOUT_SECONDS`, `DATABASE_DUMP_MAX_BYTES`,
    /// `GIT_REMOTE_TIMEOUT_SECONDS` y
    /// `CONNECTORS_AGE_KEY_FILE`.
    pub fn from_env() -> anyhow::Result<Self> {
        let workspaces =
            std::env::var("WORKSPACES_DIR").unwrap_or_else(|_| "/workspaces".to_owned());
        let mut c = Self::with_workspaces(workspaces);
        if let Some(v) = env_u64("WORKTREE_TTL_SECONDS")? {
            c.worktree_ttl = Duration::from_secs(v);
        }
        if let Some(v) = env_u64("WORKTREE_MAX_TTL_SECONDS")? {
            c.worktree_max_ttl = Duration::from_secs(v);
        }
        if let Some(v) = env_u64("ZIP_MAX_BYTES")? {
            c.zip.max_zip_bytes = v;
        }
        if let Some(v) = env_u64("ZIP_MAX_TOTAL_BYTES")? {
            c.zip.max_total_bytes = v;
        }
        if let Some(v) = env_u64("ZIP_MAX_FILE_BYTES")? {
            c.zip.max_file_bytes = v;
        }
        if let Some(v) = env_u64("ZIP_MAX_FILES")? {
            c.zip.max_files = v as usize;
        }
        if let Some(v) = env_u64("READ_MAX_BYTES")? {
            c.read_max_bytes = v;
        }
        if let Ok(bin) = std::env::var("PG_RESTORE_BIN") {
            c.pg_restore.bin = bin;
        }
        if let Ok(bin) = std::env::var("PG_DUMP_BIN") {
            c.pg_dump_bin = bin;
        }
        if let Some(v) = env_u64("PG_RESTORE_TIMEOUT_SECONDS")? {
            c.pg_restore.timeout = Duration::from_secs(v);
        }
        if let Some(v) = env_u64("GIT_REMOTE_TIMEOUT_SECONDS")? {
            c.git_remote_timeout = Duration::from_secs(v);
        }
        if let Some(v) = env_u64("DATABASE_DUMP_MAX_BYTES")? {
            c.dump_max_bytes = v;
        }
        if let Ok(path) = std::env::var("LLM_DEFAULTS_FILE") {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| anyhow::anyhow!("no se pudo leer LLM_DEFAULTS_FILE {path}: {e}"))?;
            c.llm_defaults = serde_json::from_str(&text)
                .map_err(|e| anyhow::anyhow!("LLM_DEFAULTS_FILE no es JSON válido: {e}"))?;
        }
        crate::llm::validate_defaults(&c.llm_defaults)?;
        c.connectors_key_file = std::env::var("CONNECTORS_AGE_KEY_FILE")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from);
        if c.connectors_key_file.is_none() {
            tracing::warn!("sin CONNECTORS_AGE_KEY_FILE: no se podrán guardar conectores");
        }
        Ok(c)
    }
}

fn env_u64(name: &str) -> anyhow::Result<Option<u64>> {
    match std::env::var(name) {
        Ok(v) => v
            .parse()
            .map(Some)
            .map_err(|_| anyhow::anyhow!("{name} debe ser un número entero")),
        Err(_) => Ok(None),
    }
}
