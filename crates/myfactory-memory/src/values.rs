//! Servicio `ValueService`: valores de cada proyecto (tabla `project_values`).
//!
//! Cada valor es del proyecto (compartido por sus módulos) o de un módulo (sus
//! variables de entorno, que mandan sobre las compartidas al desplegarlo).
//!
//! Los secretos llegan ya cifrados con `age` (clave pública) y se guardan tal
//! cual: myfactory-memory no tiene la clave privada y nunca los descifra.
//! Cada lectura y cada cambio de un secreto se registra en myfactory-tracking;
//! si no se puede registrar, la operación no se hace.

use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Utc};
use myfactory_proto::memory::v1::{
    DeleteValueRequest, DeleteValueResponse, GetSecretRequest, GetSecretResponse,
    ListValuesRequest, ListValuesResponse, SetValueRequest, ValueMetadata,
    value_service_server::ValueService,
};
use myfactory_proto::tracking::v1::StepStatus;
use regex::Regex;
use sqlx::{Row, postgres::PgRow};
use tonic::{Request, Response, Status};
use uuid::Uuid;

use crate::error::{Error, Result, invalid, not_found, parse_uuid};
use crate::projects::{load, timestamp};
use crate::{Ctx, tracker};

/// Tamaño máximo de un valor (cifrado o no).
pub const MAX_VALUE_BYTES: usize = 64 * 1024;
const MAX_FIELD_LEN: usize = 200;

static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_.\-]{0,127}$").expect("regex válida"));

/// Cabeceras de un fichero cifrado con `age` (binario o en texto ASCII).
const AGE_BINARY: &[u8] = b"age-encryption.org/v1\n";
const AGE_ARMOR: &[u8] = b"-----BEGIN AGE ENCRYPTED FILE-----";

/// ¿Parece un valor cifrado con age? Evita guardar un secreto en claro por error.
pub fn looks_encrypted(value: &[u8]) -> bool {
    value.starts_with(AGE_BINARY) || value.starts_with(AGE_ARMOR)
}

struct ValueRow {
    module_id: Option<Uuid>,
    name: String,
    is_secret: bool,
    value: Vec<u8>,
    destination: String,
    environment: String,
    updated_at: DateTime<Utc>,
}

impl ValueRow {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            module_id: row.try_get("module_id")?,
            name: row.try_get("name")?,
            is_secret: row.try_get("is_secret")?,
            value: row.try_get("value")?,
            destination: row.try_get("destination")?,
            environment: row.try_get("environment")?,
            updated_at: row.try_get("updated_at")?,
        })
    }

    fn metadata(&self, project_id: Uuid) -> ValueMetadata {
        ValueMetadata {
            project_id: project_id.to_string(),
            name: self.name.clone(),
            is_secret: self.is_secret,
            destination: self.destination.clone(),
            environment: self.environment.clone(),
            updated_at: Some(timestamp(self.updated_at)),
            // El valor de un secreto nunca sale en la metadata.
            plain_value: (!self.is_secret)
                .then(|| String::from_utf8_lossy(&self.value).into_owned()),
            module_id: self.module_id.map(|m| m.to_string()).unwrap_or_default(),
        }
    }
}

fn validate_name(name: &str) -> Result<()> {
    if NAME.is_match(name) {
        Ok(())
    } else {
        Err(invalid(
            "name must start with a letter or _ and contain only letters, digits, _, . or - (max 128)",
        ))
    }
}

fn validate_field(value: &str, field: &str) -> Result<()> {
    if value.chars().count() > MAX_FIELD_LEN || value.chars().any(char::is_control) {
        return Err(invalid(format!("{field} is not valid")));
    }
    Ok(())
}

fn require_requester(requested_by: &str) -> Result<()> {
    if requested_by.trim().is_empty() {
        return Err(invalid("requested_by is required"));
    }
    validate_field(requested_by, "requested_by")
}

pub struct Values {
    pub ctx: Arc<Ctx>,
}

const COLUMNS: &str = "module_id, name, is_secret, value, destination, environment, updated_at";

impl Values {
    /// El ámbito de un valor: `None` (del proyecto) o un módulo del proyecto.
    async fn scope<'e, E>(&self, db: E, project_id: Uuid, module_id: &str) -> Result<Option<Uuid>>
    where
        E: sqlx::PgExecutor<'e>,
    {
        if module_id.is_empty() {
            return Ok(None);
        }
        let id = parse_uuid(module_id, "module_id")?;
        let found: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM modules WHERE id = $1 AND project_id = $2")
                .bind(id)
                .bind(project_id)
                .fetch_optional(db)
                .await?;
        found
            .map(Some)
            .ok_or_else(|| not_found("the module does not exist in this project"))
    }

    /// Registra un paso de auditoría; si falla, la operación no debe seguir.
    async fn audit(
        &self,
        project_id: Uuid,
        action: &str,
        message: String,
        details: serde_json::Value,
    ) -> Result<()> {
        let mut step = tracker::step(
            &project_id.to_string(),
            action,
            StepStatus::Succeeded,
            message,
        );
        step.details = myfactory_rpc::json::json_to_struct(&details);
        self.ctx.tracker.record(step).await.map_err(|e| {
            tracing::error!(error = %e, action, "could not record the audit entry");
            Error::Unavailable("could not record the audit entry in myfactory-tracking".into())
        })
    }

    async fn set(&self, req: SetValueRequest) -> Result<ValueMetadata> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        validate_name(&req.name)?;
        validate_field(&req.destination, "destination")?;
        validate_field(&req.environment, "environment")?;
        if req.value.is_empty() {
            return Err(invalid("value is required"));
        }
        if req.value.len() > MAX_VALUE_BYTES {
            return Err(invalid(format!("value supera {MAX_VALUE_BYTES} bytes")));
        }
        if req.is_secret {
            require_requester(&req.requested_by)?;
            if !looks_encrypted(&req.value) {
                return Err(invalid("a secret must arrive encrypted with age"));
            }
        } else if std::str::from_utf8(&req.value).is_err() {
            return Err(invalid("a non-secret value must be UTF-8 text"));
        }

        let mut tx = self.ctx.pool.begin().await?;
        load(&mut *tx, project_id).await?;
        let module_id = self.scope(&mut *tx, project_id, &req.module_id).await?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO project_values (project_id, module_id, name, is_secret, value, destination, environment) \
             VALUES ($1, $7, $2, $3, $4, $5, $6) \
             ON CONFLICT (project_id, module_id, name) DO UPDATE SET \
               is_secret = EXCLUDED.is_secret, value = EXCLUDED.value, \
               destination = EXCLUDED.destination, environment = EXCLUDED.environment, \
               updated_at = now() \
             RETURNING {COLUMNS}"
        )))
        .bind(project_id)
        .bind(&req.name)
        .bind(req.is_secret)
        .bind(&req.value)
        .bind(&req.destination)
        .bind(&req.environment)
        .bind(module_id)
        .fetch_one(&mut *tx)
        .await?;
        let row = ValueRow::from_row(&row)?;
        let (action, what) = if req.is_secret {
            ("secret.set", "Secreto")
        } else {
            ("value.set", "Valor")
        };
        let details = serde_json::json!({
            "name": req.name,
            "module_id": req.module_id,
            "destination": req.destination,
            "environment": req.environment,
            "requested_by": req.requested_by,
        });
        // Se registra antes de confirmar: si no queda registrado, no se guarda.
        self.audit(
            project_id,
            action,
            format!("{what} {} guardado", req.name),
            details,
        )
        .await?;
        tx.commit().await?;
        Ok(row.metadata(project_id))
    }

    async fn list(&self, req: ListValuesRequest) -> Result<ListValuesResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        load(&self.ctx.pool, project_id).await?;
        let module_id = self
            .scope(&self.ctx.pool, project_id, &req.module_id)
            .await?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM project_values \
             WHERE project_id = $1 AND module_id IS NOT DISTINCT FROM $2 ORDER BY name"
        )))
        .bind(project_id)
        .bind(module_id)
        .fetch_all(&self.ctx.pool)
        .await?;
        let values = rows
            .iter()
            .map(|r| ValueRow::from_row(r).map(|v| v.metadata(project_id)))
            .collect::<sqlx::Result<_>>()?;
        Ok(ListValuesResponse { values })
    }

    async fn get_secret(&self, req: GetSecretRequest) -> Result<GetSecretResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        validate_name(&req.name)?;
        require_requester(&req.requested_by)?;
        let module_id = self
            .scope(&self.ctx.pool, project_id, &req.module_id)
            .await?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM project_values \
             WHERE project_id = $1 AND name = $2 AND module_id IS NOT DISTINCT FROM $3"
        )))
        .bind(project_id)
        .bind(&req.name)
        .bind(module_id)
        .fetch_optional(&self.ctx.pool)
        .await?
        .ok_or_else(|| not_found("the value does not exist"))?;
        let row = ValueRow::from_row(&row)?;
        if !row.is_secret {
            return Err(Error::FailedPrecondition(
                "it is not a secret; its value is in ListValues".into(),
            ));
        }
        // Sin registro de la lectura, no se entrega el secreto.
        self.audit(
            project_id,
            "secret.read",
            format!("Secret {} read by {}", req.name, req.requested_by),
            serde_json::json!({"name": req.name, "module_id": req.module_id, "requested_by": req.requested_by}),
        )
        .await?;
        Ok(GetSecretResponse {
            metadata: Some(row.metadata(project_id)),
            ciphertext: row.value,
        })
    }

    async fn delete(&self, req: DeleteValueRequest) -> Result<()> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        validate_name(&req.name)?;
        let mut tx = self.ctx.pool.begin().await?;
        let module_id = self.scope(&mut *tx, project_id, &req.module_id).await?;
        let is_secret: Option<bool> = sqlx::query_scalar(
            "DELETE FROM project_values WHERE project_id = $1 AND name = $2 \
             AND module_id IS NOT DISTINCT FROM $3 RETURNING is_secret",
        )
        .bind(project_id)
        .bind(&req.name)
        .bind(module_id)
        .fetch_optional(&mut *tx)
        .await?;
        let is_secret = is_secret.ok_or_else(|| not_found("the value does not exist"))?;
        if is_secret {
            require_requester(&req.requested_by)?;
        }
        let action = if is_secret {
            "secret.delete"
        } else {
            "value.delete"
        };
        self.audit(
            project_id,
            action,
            format!("{} borrado", req.name),
            serde_json::json!({"name": req.name, "module_id": req.module_id, "requested_by": req.requested_by}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

#[tonic::async_trait]
impl ValueService for Values {
    async fn set_value(
        &self,
        r: Request<SetValueRequest>,
    ) -> std::result::Result<Response<ValueMetadata>, Status> {
        Ok(Response::new(self.set(r.into_inner()).await?))
    }

    async fn list_values(
        &self,
        r: Request<ListValuesRequest>,
    ) -> std::result::Result<Response<ListValuesResponse>, Status> {
        Ok(Response::new(self.list(r.into_inner()).await?))
    }

    async fn get_secret(
        &self,
        r: Request<GetSecretRequest>,
    ) -> std::result::Result<Response<GetSecretResponse>, Status> {
        Ok(Response::new(self.get_secret(r.into_inner()).await?))
    }

    async fn delete_value(
        &self,
        r: Request<DeleteValueRequest>,
    ) -> std::result::Result<Response<DeleteValueResponse>, Status> {
        self.delete(r.into_inner()).await?;
        Ok(Response::new(DeleteValueResponse {}))
    }
}
