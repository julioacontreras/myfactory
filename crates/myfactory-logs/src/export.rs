//! Subcomando `export`: en el servidor del proyecto, las líneas de un módulo
//! tal cual llegaron, una por línea en stdout. myfactory-ship lo ejecuta por
//! SSH (`docker compose exec`) para traerlas a MyFactory, que las guarda
//! igual que las de `docker compose logs` (`<ts RFC 3339> <texto>`).
//!
//! ```text
//! app export --project-id <uuid> --module-id <uuid> --since <RFC 3339> [--limit N]
//! ```
//!
//! Sale con [`NEVER_SENT`] si el módulo nunca ha enviado nada: así Ship sabe
//! que ese módulo no envía sus logs (generado antes) y los lee de Docker.

use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::store::Store;

/// Código de salida: el módulo nunca ha enviado logs.
pub const NEVER_SENT: i32 = 4;
/// Líneas como mucho por llamada.
pub const MAX_LIMIT: i64 = 20_000;

#[derive(Debug, PartialEq)]
pub struct Args {
    pub project_id: Uuid,
    pub module_id: Uuid,
    pub since: DateTime<Utc>,
    pub limit: i64,
}

/// Los argumentos tras `export`.
pub fn parse_args(args: &[String]) -> anyhow::Result<Args> {
    let mut project_id = None;
    let mut module_id = None;
    let mut since = None;
    let mut limit = 5000i64;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let value = it
            .next()
            .with_context(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--project-id" => project_id = Some(Uuid::parse_str(value).context("--project-id")?),
            "--module-id" => module_id = Some(Uuid::parse_str(value).context("--module-id")?),
            "--since" => {
                since = Some(
                    DateTime::parse_from_rfc3339(value)
                        .context("--since")?
                        .with_timezone(&Utc),
                )
            }
            "--limit" => limit = value.parse().context("--limit")?,
            other => bail!("unknown argument: {other}"),
        }
    }
    Ok(Args {
        project_id: project_id.context("missing --project-id")?,
        module_id: module_id.context("missing --module-id")?,
        since: since.context("missing --since")?,
        limit: limit.clamp(1, MAX_LIMIT),
    })
}

/// Escribe las líneas en stdout. Devuelve `false` si el módulo nunca ha
/// enviado nada.
pub async fn run(store: &Store, a: &Args) -> anyhow::Result<bool> {
    use std::io::Write;
    if !store.has_lines(a.project_id, a.module_id).await? {
        return Ok(false);
    }
    let lines = store
        .raw_since(a.project_id, a.module_id, a.since, a.limit)
        .await?;
    let mut out = std::io::stdout().lock();
    for l in lines {
        // Una línea por evento: lo que traiga saltos de línea va en una.
        writeln!(out, "{}", l.replace(['\r', '\n'], " "))?;
    }
    out.flush()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn args() {
        let p = "0190f3c2-0000-7000-8000-000000000001";
        let m = "0190f3c2-0000-7000-8000-000000000002";
        let a = parse_args(&s(&[
            "--project-id",
            p,
            "--module-id",
            m,
            "--since",
            "2026-11-19T10:00:00.5Z",
            "--limit",
            "999999",
        ]))
        .unwrap();
        assert_eq!(a.project_id.to_string(), p);
        assert_eq!(a.module_id.to_string(), m);
        assert_eq!(a.limit, MAX_LIMIT);
        assert_eq!(a.since.to_rfc3339(), "2026-11-19T10:00:00.500+00:00");
        assert!(parse_args(&s(&["--project-id", p])).is_err());
        assert!(
            parse_args(&s(&[
                "--project-id",
                "x",
                "--module-id",
                m,
                "--since",
                "2026-11-19T10:00:00Z"
            ]))
            .is_err()
        );
        assert!(parse_args(&s(&["--otro", "1"])).is_err());
    }
}
