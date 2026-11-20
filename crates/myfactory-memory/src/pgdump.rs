//! Copias de `pg_dump` en formato propio (`-Fc`, ficheros `.dump`) o tar
//! (`-Ft`): se pasan a SQL con `pg_restore --schema-only`, que solo lee la
//! estructura (no restaura nada ni se conecta a ninguna base de datos).

use std::time::Duration;

use anyhow::Context;

use crate::error::{Error, Result, invalid};

#[derive(Debug, Clone)]
pub struct PgRestoreConfig {
    /// Binario (`PG_RESTORE_BIN`, por defecto `pg_restore`).
    pub bin: String,
    pub timeout: Duration,
}

impl Default for PgRestoreConfig {
    fn default() -> Self {
        Self {
            bin: "pg_restore".into(),
            timeout: Duration::from_secs(120),
        }
    }
}

/// Formato de copia que entiende `pg_restore` (no el SQL en texto).
pub fn is_archive(bytes: &[u8]) -> bool {
    // Formato propio: empieza por "PGDMP".
    // Tar: la cabecera POSIX lleva "ustar" en el byte 257.
    bytes.starts_with(b"PGDMP") || bytes.get(257..262) == Some(b"ustar")
}

/// El DDL de la copia, como SQL.
pub async fn to_sql(bytes: &[u8], config: &PgRestoreConfig) -> Result<Vec<u8>> {
    let dir = tempfile::tempdir().context("no se pudo crear la carpeta temporal")?;
    let path = dir.path().join("db.dump");
    tokio::fs::write(&path, bytes)
        .await
        .context("no se pudo escribir la copia")?;
    let mut cmd = tokio::process::Command::new(&config.bin);
    cmd.args(["--schema-only", "--no-owner", "--no-privileges", "-f", "-"])
        .arg(&path)
        .kill_on_drop(true);
    let output = match tokio::time::timeout(config.timeout, cmd.output()).await {
        Err(_) => {
            return Err(invalid(format!(
                "pg_restore tardó más de {} s en leer la copia",
                config.timeout.as_secs()
            )));
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::FailedPrecondition(
                "pg_restore no está instalado en este entorno: sube el DDL en SQL \
                 (pg_restore --schema-only --no-owner --no-privileges -f schema.sql <copia>)"
                    .into(),
            ));
        }
        Ok(r) => r.context("no se pudo ejecutar pg_restore")?,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr: String = stderr.trim().chars().take(1000).collect();
        let hint = if stderr.contains("unsupported version") {
            " (la copia es de un PostgreSQL más nuevo que este pg_restore)"
        } else {
            ""
        };
        return Err(invalid(format!(
            "pg_restore no pudo leer la copia{hint}: {stderr}"
        )));
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_archives() {
        assert!(is_archive(b"PGDMP\x01\x10\x00"));
        let mut tar = vec![0u8; 512];
        tar[257..262].copy_from_slice(b"ustar");
        assert!(is_archive(&tar));
        assert!(!is_archive(b"CREATE TABLE t (id int);"));
        assert!(!is_archive(b""));
    }

    #[tokio::test]
    async fn missing_binary() {
        let r = to_sql(
            b"PGDMP",
            &PgRestoreConfig {
                bin: "pg_restore-que-no-existe".into(),
                ..Default::default()
            },
        )
        .await;
        assert!(matches!(r, Err(Error::FailedPrecondition(_))));
    }

    /// Con `pg_restore` instalado: una copia `-Fc` hecha con `pg_dump` de
    /// `TEST_PG_DUMP_URL` (si está) vuelve como SQL. Si no, se salta.
    #[tokio::test]
    async fn custom_format_roundtrip() {
        let Ok(url) = std::env::var("TEST_PG_DUMP_URL") else {
            return;
        };
        let out = std::process::Command::new("pg_dump")
            .args(["-Fc", "--schema-only", &url])
            .output()
            .expect("pg_dump");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(is_archive(&out.stdout));
        let sql = to_sql(&out.stdout, &PgRestoreConfig::default())
            .await
            .unwrap();
        assert!(
            String::from_utf8(sql)
                .unwrap()
                .contains("PostgreSQL database dump")
        );
    }
}
