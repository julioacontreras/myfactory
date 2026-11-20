//! Configuración de myfactory-api, leída de variables de entorno.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Config {
    /// Dirección HTTP. Sin autenticación, por defecto solo 127.0.0.1
    /// (no hay autenticación todavía). En Docker, 0.0.0.0 dentro del
    /// contenedor y el puerto publicado solo en 127.0.0.1.
    pub bind: SocketAddr,
    /// Carpeta de los sockets de los servicios internos.
    pub socket_dir: PathBuf,
    /// Clave pública age para cifrar los secretos. myfactory-api puede
    /// cifrar, pero no descifrar.
    pub age_public_key: Option<String>,
    /// Tamaño máximo de un zip importado.
    pub max_upload_bytes: usize,
    /// Tamaño de cada trozo del zip enviado por gRPC.
    pub upload_chunk_bytes: usize,
    /// Tamaño máximo de una copia de pg_dump con datos
    /// (`DATABASE_DUMP_MAX_BYTES`; myfactory-memory lo vuelve a comprobar).
    pub max_dump_bytes: u64,
    /// Orígenes permitidos por CORS (el servidor de desarrollo de Vite).
    pub cors_origins: Vec<String>,
    /// Intervalo de los comentarios que mantienen viva una conexión SSE.
    pub sse_keep_alive: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: ([127, 0, 0, 1], 8000).into(),
            socket_dir: "/run/myfactory".into(),
            age_public_key: None,
            max_upload_bytes: 200 * 1024 * 1024,
            upload_chunk_bytes: 1024 * 1024,
            max_dump_bytes: 5 * 1024 * 1024 * 1024,
            cors_origins: vec![
                "http://localhost:5173".into(),
                "http://127.0.0.1:5173".into(),
            ],
            sse_keep_alive: Duration::from_secs(15),
        }
    }
}

impl Config {
    /// `BIND_ADDR`, `SOCKET_DIR`, `AGE_PUBLIC_KEY` o `AGE_PUBLIC_KEY_FILE`,
    /// `MAX_UPLOAD_BYTES`, `CORS_ORIGINS` (separados por comas) y
    /// `SSE_KEEP_ALIVE_SECONDS`.
    pub fn from_env() -> anyhow::Result<Self> {
        let mut c = Self::default();
        if let Ok(v) = std::env::var("BIND_ADDR") {
            c.bind = v
                .parse()
                .map_err(|_| anyhow::anyhow!("BIND_ADDR no válida: {v}"))?;
        }
        if let Ok(v) = std::env::var("SOCKET_DIR") {
            c.socket_dir = v.into();
        }
        c.age_public_key = match (
            std::env::var("AGE_PUBLIC_KEY"),
            std::env::var("AGE_PUBLIC_KEY_FILE"),
        ) {
            (Ok(k), _) => Some(k.trim().to_owned()),
            (_, Ok(path)) => Some(
                std::fs::read_to_string(&path)
                    .map_err(|e| anyhow::anyhow!("no se pudo leer {path}: {e}"))?
                    .trim()
                    .to_owned(),
            ),
            _ => None,
        };
        if let Some(k) = &c.age_public_key {
            crate::crypto::parse_recipient(k)?;
        }
        if let Ok(v) = std::env::var("MAX_UPLOAD_BYTES") {
            c.max_upload_bytes = v
                .parse()
                .map_err(|_| anyhow::anyhow!("MAX_UPLOAD_BYTES debe ser un número"))?;
        }
        if let Ok(v) = std::env::var("DATABASE_DUMP_MAX_BYTES") {
            c.max_dump_bytes = v
                .parse()
                .map_err(|_| anyhow::anyhow!("DATABASE_DUMP_MAX_BYTES debe ser un número"))?;
        }
        if let Ok(v) = std::env::var("CORS_ORIGINS") {
            c.cors_origins = v
                .split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Ok(v) = std::env::var("SSE_KEEP_ALIVE_SECONDS") {
            c.sse_keep_alive = Duration::from_secs(
                v.parse()
                    .map_err(|_| anyhow::anyhow!("SSE_KEEP_ALIVE_SECONDS debe ser un número"))?,
            );
        }
        Ok(c)
    }
}
