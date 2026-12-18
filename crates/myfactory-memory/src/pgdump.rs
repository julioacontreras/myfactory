//! Copias de `pg_dump` en formato propio (`-Fc`, ficheros `.dump`) o tar
//! (`-Ft`): se pasan a SQL con `pg_restore --schema-only`, que solo lee la
//! estructura (no restaura nada ni se conecta a ninguna base de datos).

use std::path::Path;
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
    let dir = tempfile::tempdir().context("could not create the temporary folder")?;
    let path = dir.path().join("db.dump");
    tokio::fs::write(&path, bytes)
        .await
        .context("could not write the dump")?;
    to_sql_file(&path, config).await
}

/// El DDL de una copia que ya está en disco, como SQL.
pub async fn to_sql_file(path: &Path, config: &PgRestoreConfig) -> Result<Vec<u8>> {
    run(
        config,
        &["--schema-only", "--no-owner", "--no-privileges", "-f", "-"],
        path,
    )
    .await
}

/// Si la copia trae filas (entradas `TABLE DATA` en su índice), no solo la
/// estructura.
pub async fn has_data(path: &Path, config: &PgRestoreConfig) -> Result<bool> {
    let list = run(config, &["--list"], path).await?;
    Ok(lists_data(&String::from_utf8_lossy(&list)))
}

/// `pg_restore --list`: una línea por entrada, como
/// `3345; 0 16390 TABLE DATA public orders postgres`. Las que empiezan por `;`
/// son comentarios.
fn lists_data(list: &str) -> bool {
    list.lines()
        .filter(|l| !l.trim_start().starts_with(';'))
        .any(|l| l.contains(" TABLE DATA "))
}

async fn run(config: &PgRestoreConfig, args: &[&str], path: &Path) -> Result<Vec<u8>> {
    let mut cmd = tokio::process::Command::new(&config.bin);
    cmd.args(args).arg(path).kill_on_drop(true);
    let output = match tokio::time::timeout(config.timeout, cmd.output()).await {
        Err(_) => {
            return Err(invalid(format!(
                "pg_restore took more than {} s to read the dump",
                config.timeout.as_secs()
            )));
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::FailedPrecondition(
                "pg_restore is not installed in this environment: upload the DDL as SQL \
                 (pg_restore --schema-only --no-owner --no-privileges -f schema.sql <dump>)"
                    .into(),
            ));
        }
        Ok(r) => r.context("could not run pg_restore")?,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr: String = stderr.trim().chars().take(1000).collect();
        let hint = if stderr.contains("unsupported version") {
            " (the dump comes from a newer PostgreSQL than this pg_restore)"
        } else {
            ""
        };
        return Err(invalid(format!(
            "pg_restore could not read the dump{hint}: {stderr}"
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

    #[test]
    fn data_entries() {
        let list = ";\n; Archive created at 2026-11-20\n;     TOC Entries: 12\n\
                    215; 1259 16385 TABLE public orders postgres\n\
                    3345; 0 16385 TABLE DATA public orders postgres\n";
        assert!(lists_data(list));
        assert!(!lists_data(
            "215; 1259 16385 TABLE public orders postgres\n; 0 0 TABLE DATA public x\n"
        ));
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
