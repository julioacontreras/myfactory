//! Conectores: las bases de datos legacy y las de los servicios, con su URL
//! (tabla `db_connectors`).
//!
//! - La URL va cifrada con age con la clave de conectores
//!   (`CONNECTORS_AGE_KEY_FILE`), que solo tiene myfactory-memory: no es la
//!   de los secretos de despliegue ni la del token de Jira. Se descifra solo
//!   para leer el schema o probar la conexión, y no sale nunca: ni en las
//!   respuestas, ni en los registros, ni en los errores.
//! - Lo que se enseña es `url_hint` (`usuario@host:puerto/bd`, sin clave).
//! - Un conector `legacy` se llama como la base de datos que se lee de él
//!   (`databases/<nombre>`); guardarlo la lee, como `ConnectDatabase`.
//! - Uno `service` es la base de datos de un módulo (uno por módulo).

use std::io::{Read, Write};
use std::str::FromStr;
use std::time::Duration;

use chrono::{DateTime, Utc};
use myfactory_proto::memory::v1::{
    ConnectDatabaseRequest, Connector, ConnectorRequest, ListConnectorsRequest,
    ListConnectorsResponse, SaveConnectorRequest,
};
use sqlx::Row;
use sqlx::postgres::PgConnectOptions;
use uuid::Uuid;

use crate::databases::Databases;
use crate::error::{Error, Result, invalid, not_found, parse_uuid};
use crate::projects::{load, timestamp};
use crate::workspace::SLUG;

const COLUMNS: &str =
    "project_id, name, kind, module, url_hint, last_ok_at, last_error, updated_at";
const TEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Lo que puede tardar `pg_dump` en copiar una BD legacy.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(3600);

pub const LEGACY: &str = "legacy";
pub const SERVICE: &str = "service";

fn to_proto(r: &sqlx::postgres::PgRow) -> sqlx::Result<Connector> {
    let project_id: Uuid = r.try_get("project_id")?;
    let last_ok_at: Option<DateTime<Utc>> = r.try_get("last_ok_at")?;
    let updated_at: DateTime<Utc> = r.try_get("updated_at")?;
    Ok(Connector {
        project_id: project_id.to_string(),
        name: r.try_get("name")?,
        kind: r.try_get("kind")?,
        module: r.try_get("module")?,
        url_hint: r.try_get("url_hint")?,
        last_ok_at: last_ok_at.map(timestamp),
        last_error: r.try_get("last_error")?,
        updated_at: Some(timestamp(updated_at)),
    })
}

/// La clave de conectores, leída de su fichero.
pub fn identity(path: Option<&std::path::Path>) -> Result<age::x25519::Identity> {
    let path = path.ok_or_else(|| {
        Error::FailedPrecondition(
            "no hay clave de conectores (CONNECTORS_AGE_KEY_FILE): ejecuta scripts/setup.sh".into(),
        )
    })?;
    let text = std::fs::read_to_string(path).map_err(|e| {
        Error::FailedPrecondition(format!("no se pudo leer la clave de conectores: {e}"))
    })?;
    text.lines()
        .map(str::trim)
        .find(|l| l.starts_with("AGE-SECRET-KEY-"))
        .ok_or_else(|| {
            Error::FailedPrecondition("la clave de conectores no es una clave age".into())
        })?
        .parse::<age::x25519::Identity>()
        .map_err(|e| Error::FailedPrecondition(format!("la clave de conectores no es válida: {e}")))
}

pub fn encrypt(identity: &age::x25519::Identity, plaintext: &str) -> Result<Vec<u8>> {
    let recipient = identity.to_public();
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .map_err(|e| Error::Internal(anyhow::anyhow!("no se pudo cifrar: {e}")))?;
    let mut out = Vec::new();
    let mut w = encryptor
        .wrap_output(&mut out)
        .map_err(|e| Error::Internal(e.into()))?;
    w.write_all(plaintext.as_bytes())
        .map_err(|e| Error::Internal(e.into()))?;
    w.finish().map_err(|e| Error::Internal(e.into()))?;
    Ok(out)
}

pub fn decrypt(identity: &age::x25519::Identity, sealed: &[u8]) -> Result<String> {
    let fail = || {
        Error::FailedPrecondition(
            "no se pudo descifrar la URL del conector (¿cambió la clave de conectores?): vuelve a guardarla".into(),
        )
    };
    let decryptor = age::Decryptor::new(sealed).map_err(|_| fail())?;
    let mut reader = decryptor
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .map_err(|_| fail())?;
    let mut out = String::new();
    reader.read_to_string(&mut out).map_err(|_| fail())?;
    Ok(out)
}

/// Comprueba la URL y devuelve lo que se enseña de ella: `usuario@host:puerto/bd`.
pub fn url_hint(url: &str) -> Result<String> {
    let url = url.trim();
    if !(url.starts_with("postgres://") || url.starts_with("postgresql://")) {
        return Err(invalid(
            "la URL debe ser de PostgreSQL: postgres://usuario:clave@host:5432/bd",
        ));
    }
    let o = PgConnectOptions::from_str(url)
        .map_err(|_| invalid("la URL no es válida: postgres://usuario:clave@host:5432/bd"))?;
    Ok(format!(
        "{}@{}:{}/{}",
        o.get_username(),
        o.get_host(),
        o.get_port(),
        o.get_database().unwrap_or_default()
    ))
}

/// Un error sin la URL ni su clave.
pub fn scrub(message: &str, url: &str) -> String {
    myfactory_dbschema::live::scrub(message, url)
}

fn validate_name(name: &str) -> Result<String> {
    let name = name.trim();
    if !SLUG.is_match(name) {
        return Err(invalid(format!(
            "el nombre del conector '{name}' no es válido: usa minúsculas, números y guiones y empieza por una letra"
        )));
    }
    if name == "connect" {
        return Err(invalid("'connect' está reservado: elige otro nombre"));
    }
    Ok(name.to_owned())
}

impl Databases {
    pub(crate) fn connector_identity(&self) -> Result<age::x25519::Identity> {
        identity(self.ctx.config.connectors_key_file.as_deref())
    }

    async fn connector_row(&self, project_id: Uuid, name: &str) -> Result<(Connector, Vec<u8>)> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS}, url_enc FROM db_connectors WHERE project_id = $1 AND name = $2"
        )))
        .bind(project_id)
        .bind(name)
        .fetch_optional(&self.ctx.pool)
        .await?
        .ok_or_else(|| not_found(format!("el conector {name} no existe")))?;
        Ok((to_proto(&row)?, row.try_get("url_enc")?))
    }

    /// Apunta el resultado de usar el conector.
    pub(crate) async fn connector_result(
        &self,
        project_id: Uuid,
        name: &str,
        error: Option<&str>,
    ) -> Result<Connector> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE db_connectors SET \
               last_ok_at = CASE WHEN $3::text IS NULL THEN now() ELSE last_ok_at END, \
               last_error = COALESCE($3, '') \
             WHERE project_id = $1 AND name = $2 RETURNING {COLUMNS}"
        )))
        .bind(project_id)
        .bind(name)
        .bind(error)
        .fetch_one(&self.ctx.pool)
        .await?;
        Ok(to_proto(&row)?)
    }

    pub async fn list_connectors(
        &self,
        req: ListConnectorsRequest,
    ) -> Result<ListConnectorsResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        load(&self.ctx.pool, project_id).await?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM db_connectors WHERE project_id = $1 ORDER BY kind, name"
        )))
        .bind(project_id)
        .fetch_all(&self.ctx.pool)
        .await?;
        Ok(ListConnectorsResponse {
            connectors: rows.iter().map(to_proto).collect::<sqlx::Result<_>>()?,
        })
    }

    pub async fn save_connector(&self, req: SaveConnectorRequest) -> Result<Connector> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        load(&self.ctx.pool, project_id).await?;
        let name = validate_name(&req.name)?;
        let kind = req.kind.trim();
        let module = match kind {
            LEGACY => String::new(),
            SERVICE => {
                let m = req.module.trim().to_owned();
                let exists: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM modules WHERE project_id = $1 AND name = $2)",
                )
                .bind(project_id)
                .bind(&m)
                .fetch_one(&self.ctx.pool)
                .await?;
                if !exists {
                    return Err(invalid(format!("el módulo '{m}' no existe")));
                }
                m
            }
            _ => return Err(invalid("kind debe ser legacy o service")),
        };
        let url = req.url.trim();
        let sealed = if url.is_empty() {
            None
        } else {
            let hint = url_hint(url)?;
            Some((self.encrypt_url(url)?, hint))
        };
        let row = match &sealed {
            Some((enc, hint)) => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "INSERT INTO db_connectors (project_id, name, kind, module, url_enc, url_hint) \
                     VALUES ($1, $2, $3, $4, $5, $6) \
                     ON CONFLICT (project_id, name) DO UPDATE SET kind = $3, module = $4, \
                       url_enc = $5, url_hint = $6, last_ok_at = NULL, last_error = '', updated_at = now() \
                     RETURNING {COLUMNS}"
                )))
                .bind(project_id)
                .bind(&name)
                .bind(kind)
                .bind(&module)
                .bind(enc)
                .bind(hint)
                .fetch_one(&self.ctx.pool)
                .await
            }
            None => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "UPDATE db_connectors SET kind = $3, module = $4, updated_at = now() \
                     WHERE project_id = $1 AND name = $2 RETURNING {COLUMNS}"
                )))
                .bind(project_id)
                .bind(&name)
                .bind(kind)
                .bind(&module)
                .fetch_optional(&self.ctx.pool)
                .await
                .and_then(|r| r.ok_or(sqlx::Error::RowNotFound))
            }
        };
        let row = match row {
            Ok(r) => r,
            Err(sqlx::Error::RowNotFound) => {
                return Err(invalid("falta la URL del conector"));
            }
            Err(sqlx::Error::Database(d)) if d.code().as_deref() == Some("23505") => {
                return Err(Error::AlreadyExists(format!(
                    "{module} ya tiene un conector de servicio"
                )));
            }
            Err(e) => return Err(e.into()),
        };
        let connector = to_proto(&row)?;
        if kind == LEGACY && sealed.is_some() {
            return self
                .refresh_connector(ConnectorRequest {
                    project_id: req.project_id,
                    name,
                    requested_by: req.requested_by,
                })
                .await;
        }
        Ok(connector)
    }

    fn encrypt_url(&self, url: &str) -> Result<Vec<u8>> {
        encrypt(&self.connector_identity()?, url)
    }

    pub async fn delete_connector(&self, req: ConnectorRequest) -> Result<()> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let done = sqlx::query("DELETE FROM db_connectors WHERE project_id = $1 AND name = $2")
            .bind(project_id)
            .bind(req.name.trim())
            .execute(&self.ctx.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(not_found(format!("el conector {} no existe", req.name)));
        }
        Ok(())
    }

    pub async fn test_connector(&self, req: ConnectorRequest) -> Result<Connector> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let (_, sealed) = self.connector_row(project_id, req.name.trim()).await?;
        let url = decrypt(&self.connector_identity()?, &sealed)?;
        let result = async {
            use sqlx::Connection;
            let options = PgConnectOptions::from_str(&url).map_err(|e| e.to_string())?;
            let mut conn =
                tokio::time::timeout(TEST_TIMEOUT, sqlx::PgConnection::connect_with(&options))
                    .await
                    .map_err(|_| format!("no respondió en {} s", TEST_TIMEOUT.as_secs()))?
                    .map_err(|e| e.to_string())?;
            sqlx::query("SELECT 1")
                .execute(&mut conn)
                .await
                .map_err(|e| e.to_string())?;
            let _ = conn.close().await;
            Ok::<(), String>(())
        }
        .await;
        let error = result.err().map(|e| scrub(&e, &url));
        self.connector_result(project_id, req.name.trim(), error.as_deref())
            .await
    }

    pub async fn refresh_connector(&self, req: ConnectorRequest) -> Result<Connector> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = req.name.trim().to_owned();
        let (c, sealed) = self.connector_row(project_id, &name).await?;
        if c.kind != LEGACY {
            return Err(invalid(
                "solo se lee el schema de un conector legacy; el de un servicio sale de su vocabulario",
            ));
        }
        let url = decrypt(&self.connector_identity()?, &sealed)?;
        let result = self
            .connect(ConnectDatabaseRequest {
                project_id: req.project_id,
                name: name.clone(),
                url: url.clone(),
                requested_by: req.requested_by,
            })
            .await;
        let error = result.err().map(|e| scrub(&e.to_string(), &url));
        self.connector_result(project_id, &name, error.as_deref())
            .await
    }

    /// Guarda la copia con datos de la BD del conector legacy `name`
    /// (`pg_dump -Fc`), donde se guardan las subidas: la usan Migrar y la
    /// fase legacy de la validación. La BD tiene que estar ya leída.
    pub async fn snapshot_connector(
        &self,
        req: ConnectorRequest,
    ) -> Result<myfactory_proto::memory::v1::Database> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = req.name.trim().to_owned();
        let (c, sealed) = self.connector_row(project_id, &name).await?;
        if c.kind != LEGACY {
            return Err(invalid(
                "solo se guarda la copia de un conector legacy: la base de datos de un servicio se migra, no se copia",
            ));
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM databases WHERE project_id = $1 AND name = $2)",
        )
        .bind(project_id)
        .bind(&name)
        .fetch_one(&self.ctx.pool)
        .await?;
        if !exists {
            return Err(Error::FailedPrecondition(format!(
                "{name} aún no está leída: pulsa Releer schema primero"
            )));
        }
        let url = decrypt(&self.connector_identity()?, &sealed)?;
        let result = self.dump_to_disk(project_id, &name, &url).await;
        let error = result.as_ref().err().map(|e| scrub(&e.to_string(), &url));
        drop(url);
        let _ = self
            .connector_result(project_id, &name, error.as_deref())
            .await;
        if let Some(e) = error {
            return Err(Error::FailedPrecondition(e));
        }
        self.get(myfactory_proto::memory::v1::GetDatabaseRequest {
            project_id: project_id.to_string(),
            name,
            with_schema: false,
        })
        .await
    }

    async fn dump_to_disk(&self, project_id: Uuid, name: &str, url: &str) -> Result<()> {
        use anyhow::Context;
        let target = crate::databases::dump_path(&self.ctx.config.data_dir, project_id, name);
        let parent = target.parent().expect("dump_path tiene carpeta");
        tokio::fs::create_dir_all(parent)
            .await
            .context("no se pudo crear la carpeta de datos")?;
        let tmp = tempfile::Builder::new()
            .prefix(".snapshot-")
            .tempfile_in(parent)
            .context("no se pudo crear el fichero temporal")?
            .into_temp_path();
        let mut cmd = tokio::process::Command::new(&self.ctx.config.pg_dump_bin);
        cmd.args(["-Fc", "--no-owner", "--no-privileges", "--file"])
            .arg(&*tmp)
            .arg(url)
            .kill_on_drop(true);
        let output = match tokio::time::timeout(SNAPSHOT_TIMEOUT, cmd.output()).await {
            Err(_) => {
                return Err(Error::FailedPrecondition(format!(
                    "pg_dump tardó más de {} s",
                    SNAPSHOT_TIMEOUT.as_secs()
                )));
            }
            Ok(Err(e)) => {
                return Err(Error::FailedPrecondition(format!(
                    "no se pudo ejecutar pg_dump: {e}"
                )));
            }
            Ok(Ok(o)) => o,
        };
        if !output.status.success() {
            let text = String::from_utf8_lossy(&output.stderr);
            return Err(Error::FailedPrecondition(format!(
                "pg_dump falló: {}",
                myfactory_dbschema::migrate::short(&text, 600)
            )));
        }
        let size = tokio::fs::metadata(&tmp)
            .await
            .context("no se pudo leer la copia")?
            .len();
        let max = self.ctx.config.dump_max_bytes;
        if size > max {
            return Err(Error::FailedPrecondition(format!(
                "la copia supera {} MiB (DATABASE_DUMP_MAX_BYTES)",
                max / 1024 / 1024
            )));
        }
        tmp.persist(&target)
            .map_err(|e| Error::Internal(anyhow::anyhow!("no se pudo guardar la copia: {e}")))?;
        sqlx::query("UPDATE databases SET dump_bytes = $3 WHERE project_id = $1 AND name = $2")
            .bind(project_id)
            .bind(name)
            .bind(size as i64)
            .execute(&self.ctx.pool)
            .await?;
        Ok(())
    }

    /// El conector legacy de cada BD del proyecto (nombre → url_hint).
    pub async fn legacy_connectors(
        &self,
        project_id: Uuid,
    ) -> Result<std::collections::BTreeMap<String, String>> {
        let rows = sqlx::query(
            "SELECT name, url_hint FROM db_connectors WHERE project_id = $1 AND kind = 'legacy'",
        )
        .bind(project_id)
        .fetch_all(&self.ctx.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| (r.get("name"), r.get("url_hint")))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_has_no_password() {
        assert_eq!(
            url_hint("postgres://lector:s3cr3t@db.local:5433/erp").unwrap(),
            "lector@db.local:5433/erp"
        );
        assert!(url_hint("mysql://a:b@c/d").is_err());
    }

    #[test]
    fn scrub_removes_url_and_password() {
        let url = "postgres://lector:s3cr3t@db.local:5433/erp";
        let msg = format!("falló {url}: password s3cr3t rechazada");
        let out = scrub(&msg, url);
        assert!(!out.contains("s3cr3t"), "{out}");
        assert!(out.contains("<url>"), "{out}");
    }

    #[test]
    fn encrypt_round_trip() {
        let id = age::x25519::Identity::generate();
        let sealed = encrypt(&id, "postgres://u:p@h/d").unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("u:p@h"));
        assert_eq!(decrypt(&id, &sealed).unwrap(), "postgres://u:p@h/d");
        assert!(decrypt(&age::x25519::Identity::generate(), &sealed).is_err());
    }
}
