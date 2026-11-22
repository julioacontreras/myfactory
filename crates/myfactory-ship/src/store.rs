//! Cola de ejecuciones (tabla `runs` del esquema `ship`).
//!
//! Los trabajadores toman las pendientes con `FOR UPDATE SKIP LOCKED`. Al
//! arrancar, las que quedaron en marcha por un reinicio vuelven a la cola.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use myfactory_proto::ship::v1::{ShipModule, ShipRun, ShipStatus};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

/// Lo generado para un módulo (se guarda en `runs.result`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ModuleResult {
    pub module_id: String,
    pub name: String,
    pub kind: String,
    pub ecosystem: String,
    pub framework: String,
    pub port: u16,
    pub route: String,
    pub files: Vec<String>,
    pub kept: Vec<String>,
    pub warnings: Vec<String>,
    pub used_llm: bool,
    pub skipped: bool,
    /// Servicios de apoyo en su compose.
    #[serde(default)]
    pub backing: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct RunResult {
    pub modules: Vec<ModuleResult>,
    /// Ficheros del proyecto escritos.
    pub files: Vec<String>,
    /// Ficheros del proyecto que una persona editó: no se tocan.
    pub kept: Vec<String>,
}

pub struct RunRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub status: String,
    pub requested_by: String,
    pub error: String,
    pub commit: String,
    pub result: Option<serde_json::Value>,
    pub cost_micros: i64,
    pub tokens_read: i64,
    pub tokens_written: i64,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Solo este módulo (`None`: todos).
    pub module_id: Option<Uuid>,
}

const COLUMNS: &str = "id, project_id, status, requested_by, error, commit, result, cost_micros, \
    created_at, started_at, finished_at, module_id, tokens_read, tokens_written";
const COLUMNS_NO_RESULT: &str = "id, project_id, status, requested_by, error, commit, \
    NULL::jsonb AS result, cost_micros, created_at, started_at, finished_at, module_id, \
    tokens_read, tokens_written";

fn timestamp(t: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: t.timestamp(),
        nanos: t.timestamp_subsec_nanos() as i32,
    }
}

impl RunRow {
    fn from_row(r: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: r.try_get("id")?,
            project_id: r.try_get("project_id")?,
            status: r.try_get("status")?,
            requested_by: r.try_get("requested_by")?,
            error: r.try_get("error")?,
            commit: r.try_get("commit")?,
            result: r.try_get("result")?,
            cost_micros: r.try_get("cost_micros")?,
            tokens_read: r.try_get("tokens_read")?,
            tokens_written: r.try_get("tokens_written")?,
            created_at: r.try_get("created_at")?,
            started_at: r.try_get("started_at")?,
            finished_at: r.try_get("finished_at")?,
            module_id: r.try_get("module_id")?,
        })
    }

    pub fn to_proto(&self) -> ShipRun {
        let result: RunResult = self
            .result
            .clone()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        ShipRun {
            id: self.id.to_string(),
            project_id: self.project_id.to_string(),
            status: match self.status.as_str() {
                "queued" => ShipStatus::Queued,
                "running" => ShipStatus::Running,
                "succeeded" => ShipStatus::Succeeded,
                "failed" => ShipStatus::Failed,
                _ => ShipStatus::Unspecified,
            } as i32,
            error: self.error.clone(),
            requested_by: self.requested_by.clone(),
            commit: self.commit.clone(),
            modules: result
                .modules
                .into_iter()
                .map(|m| ShipModule {
                    module_id: m.module_id,
                    name: m.name,
                    kind: m.kind,
                    ecosystem: m.ecosystem,
                    framework: m.framework,
                    port: m.port.into(),
                    route: m.route,
                    files: m.files,
                    kept: m.kept,
                    warnings: m.warnings,
                    used_llm: m.used_llm,
                    skipped: m.skipped,
                    backing: m.backing,
                })
                .collect(),
            files: result.files,
            cost_micros_usd: self.cost_micros,
            tokens_read: self.tokens_read,
            tokens_written: self.tokens_written,
            created_at: Some(timestamp(self.created_at)),
            started_at: self.started_at.map(timestamp),
            finished_at: self.finished_at.map(timestamp),
            module_id: self.module_id.map(|m| m.to_string()).unwrap_or_default(),
        }
    }
}

/// Encola una ejecución. Si el proyecto ya tiene una pendiente o en marcha,
/// devuelve esa (y `false`).
pub async fn enqueue(
    pool: &PgPool,
    project_id: Uuid,
    module_id: Option<Uuid>,
    requested_by: &str,
) -> sqlx::Result<(RunRow, bool)> {
    let inserted = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO runs (id, project_id, module_id, status, requested_by) \
         VALUES ($1, $2, $4, 'queued', $3) \
         ON CONFLICT (project_id) WHERE status IN ('queued', 'running') DO NOTHING \
         RETURNING {COLUMNS}"
    )))
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(requested_by)
    .bind(module_id)
    .fetch_optional(pool)
    .await?;
    if let Some(r) = inserted {
        return Ok((RunRow::from_row(&r)?, true));
    }
    let r = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM runs WHERE project_id = $1 AND status IN ('queued', 'running')"
    )))
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    Ok((RunRow::from_row(&r)?, false))
}

/// Toma la pendiente más antigua y la marca en marcha.
pub async fn claim(pool: &PgPool) -> sqlx::Result<Option<RunRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE runs SET status = 'running', started_at = now() \
         WHERE id = (SELECT id FROM runs WHERE status = 'queued' \
                     ORDER BY created_at FOR UPDATE SKIP LOCKED LIMIT 1) \
         RETURNING {COLUMNS}"
    )))
    .fetch_optional(pool)
    .await?
    .map(|r| RunRow::from_row(&r))
    .transpose()
}

pub async fn succeed(
    pool: &PgPool,
    id: Uuid,
    commit: &str,
    result: &RunResult,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE runs SET status = 'succeeded', commit = $2, result = $3, finished_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(commit)
    .bind(serde_json::to_value(result).expect("serializable"))
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn fail(pool: &PgPool, id: Uuid, error: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET status = 'failed', error = $2, finished_at = now() WHERE id = $1")
        .bind(id)
        .bind(error)
        .execute(pool)
        .await?;
    Ok(())
}

/// Suma el coste y los tokens (leídos y escritos) de una llamada.
pub async fn add_cost(
    pool: &PgPool,
    id: Uuid,
    micros: i64,
    tokens_read: i64,
    tokens_written: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE runs SET cost_micros = cost_micros + $2, tokens_read = tokens_read + $3, \
         tokens_written = tokens_written + $4 WHERE id = $1",
    )
    .bind(id)
    .bind(micros)
    .bind(tokens_read)
    .bind(tokens_written)
    .execute(pool)
    .await?;
    Ok(())
}

/// Vuelven a la cola las que quedaron en marcha (reinicio del servicio).
pub async fn requeue_running(pool: &PgPool) -> sqlx::Result<u64> {
    Ok(
        sqlx::query(
            "UPDATE runs SET status = 'queued', started_at = NULL WHERE status = 'running'",
        )
        .execute(pool)
        .await?
        .rows_affected(),
    )
}

pub async fn get(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<RunRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM runs WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(|r| RunRow::from_row(&r))
    .transpose()
}

pub async fn list(pool: &PgPool, project_id: Uuid, limit: i64) -> sqlx::Result<Vec<RunRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS_NO_RESULT} FROM runs WHERE project_id = $1 \
         ORDER BY created_at DESC LIMIT $2"
    )))
    .bind(project_id)
    .bind(limit)
    .fetch_all(pool)
    .await?
    .iter()
    .map(RunRow::from_row)
    .collect()
}

/// Lo último generado para cada módulo del proyecto: de cada uno, lo de la
/// generación correcta más reciente que lo tocó (escribió o respetó sus
/// ficheros, o lo saltó). Los que no aparecen no tienen ficheros generados.
pub async fn latest_modules(
    pool: &PgPool,
    project_id: Uuid,
) -> sqlx::Result<BTreeMap<String, ModuleResult>> {
    let rows = sqlx::query(
        "SELECT result FROM runs WHERE project_id = $1 AND status = 'succeeded' \
         AND result IS NOT NULL ORDER BY finished_at DESC LIMIT 200",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut out = BTreeMap::new();
    for r in rows {
        let Ok(result) =
            serde_json::from_value::<RunResult>(r.try_get::<serde_json::Value, _>("result")?)
        else {
            continue;
        };
        for m in result.modules {
            let touched = !m.files.is_empty() || !m.kept.is_empty() || m.skipped;
            if touched && !out.contains_key(&m.module_id) {
                out.insert(m.module_id.clone(), m);
            }
        }
    }
    Ok(out)
}

/// Orden de despliegue de un módulo según su tipo: primero los servicios
/// internos, luego las APIs que los usan y al final los frontends.
pub fn deploy_rank(kind: &str) -> u8 {
    match kind {
        "service" => 0,
        "api" => 1,
        "frontend" => 2,
        _ => 3,
    }
}

// --- Despliegues -----------------------------------------------------------------

pub struct DeployRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub status: String,
    pub requested_by: String,
    pub error: String,
    pub commit: String,
    pub host: String,
    pub release: String,
    pub log: String,
    pub warnings: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub rollback_of: Option<Uuid>,
    /// Variables de entorno por módulo: solo los nombres.
    pub env: BTreeMap<String, Vec<String>>,
    pub module_id: Option<Uuid>,
    /// Nombre del módulo al pedir el despliegue (su carpeta en el servidor).
    pub module: String,
}

const DEPLOY_COLUMNS: &str = "id, project_id, status, requested_by, error, commit, host, release, \
    log, warnings, created_at, started_at, finished_at, rollback_of, env, module_id, module";
const DEPLOY_COLUMNS_NO_LOG: &str = "id, project_id, status, requested_by, error, commit, host, \
    release, '' AS log, warnings, created_at, started_at, finished_at, rollback_of, env, \
    module_id, module";

impl DeployRow {
    fn from_row(r: &PgRow) -> sqlx::Result<Self> {
        let warnings: serde_json::Value = r.try_get("warnings")?;
        Ok(Self {
            id: r.try_get("id")?,
            project_id: r.try_get("project_id")?,
            status: r.try_get("status")?,
            requested_by: r.try_get("requested_by")?,
            error: r.try_get("error")?,
            commit: r.try_get("commit")?,
            host: r.try_get("host")?,
            release: r.try_get("release")?,
            log: r.try_get("log")?,
            warnings: serde_json::from_value(warnings).unwrap_or_default(),
            created_at: r.try_get("created_at")?,
            started_at: r.try_get("started_at")?,
            finished_at: r.try_get("finished_at")?,
            rollback_of: r.try_get("rollback_of")?,
            env: serde_json::from_value(r.try_get("env")?).unwrap_or_default(),
            module_id: r.try_get("module_id")?,
            module: r.try_get("module")?,
        })
    }

    pub fn to_proto(&self) -> myfactory_proto::ship::v1::Deploy {
        myfactory_proto::ship::v1::Deploy {
            id: self.id.to_string(),
            project_id: self.project_id.to_string(),
            status: match self.status.as_str() {
                "queued" => ShipStatus::Queued,
                "running" => ShipStatus::Running,
                "succeeded" => ShipStatus::Succeeded,
                "failed" => ShipStatus::Failed,
                _ => ShipStatus::Unspecified,
            } as i32,
            error: self.error.clone(),
            requested_by: self.requested_by.clone(),
            commit: self.commit.clone(),
            host: self.host.clone(),
            release: self.release.clone(),
            log: self.log.clone(),
            warnings: self.warnings.clone(),
            created_at: Some(timestamp(self.created_at)),
            started_at: self.started_at.map(timestamp),
            finished_at: self.finished_at.map(timestamp),
            rollback_of: self.rollback_of.map(|r| r.to_string()).unwrap_or_default(),
            env: self
                .env
                .iter()
                .map(|(module, names)| myfactory_proto::ship::v1::ModuleEnv {
                    module: module.clone(),
                    names: names.clone(),
                })
                .collect(),
            module_id: self.module_id.map(|m| m.to_string()).unwrap_or_default(),
            module: self.module.clone(),
        }
    }
}

/// Encola el despliegue de un módulo. Si ya tiene uno pendiente o en marcha,
/// devuelve ese (y `false`).
pub async fn enqueue_deploy(
    pool: &PgPool,
    project_id: Uuid,
    module_id: Uuid,
    module: &str,
    requested_by: &str,
    rollback_of: Option<Uuid>,
) -> sqlx::Result<(DeployRow, bool)> {
    let inserted = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO deploys (id, project_id, module_id, module, status, requested_by, rollback_of) \
         VALUES ($1, $2, $5, $6, 'queued', $3, $4) \
         ON CONFLICT (module_id) WHERE status IN ('queued', 'running') DO NOTHING \
         RETURNING {DEPLOY_COLUMNS}"
    )))
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(requested_by)
    .bind(rollback_of)
    .bind(module_id)
    .bind(module)
    .fetch_optional(pool)
    .await?;
    if let Some(r) = inserted {
        return Ok((DeployRow::from_row(&r)?, true));
    }
    let r = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {DEPLOY_COLUMNS} FROM deploys WHERE module_id = $1 AND status IN ('queued', 'running')"
    )))
    .bind(module_id)
    .fetch_one(pool)
    .await?;
    Ok((DeployRow::from_row(&r)?, false))
}

pub async fn claim_deploy(pool: &PgPool) -> sqlx::Result<Option<DeployRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE deploys SET status = 'running', started_at = now() \
         WHERE id = (SELECT id FROM deploys d WHERE status = 'queued' \
                       AND NOT EXISTS (SELECT 1 FROM deploys r \
                                       WHERE r.project_id = d.project_id AND r.status = 'running') \
                     ORDER BY created_at, id FOR UPDATE SKIP LOCKED LIMIT 1) \
         RETURNING {DEPLOY_COLUMNS}"
    )))
    .fetch_optional(pool)
    .await?
    .map(|r| DeployRow::from_row(&r))
    .transpose()
}

/// Servidor, commit y release, en cuanto se conocen.
pub async fn set_deploy_target(
    pool: &PgPool,
    id: Uuid,
    host: &str,
    commit: &str,
    release: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE deploys SET host = $2, commit = $3, release = $4 WHERE id = $1")
        .bind(id)
        .bind(host)
        .bind(commit)
        .bind(release)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn finish_deploy(
    pool: &PgPool,
    id: Uuid,
    ok: bool,
    error: &str,
    log: &str,
    warnings: &[String],
    env: &BTreeMap<String, Vec<String>>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE deploys SET status = $2, error = $3, log = $4, warnings = $5, env = $6, \
         finished_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(if ok { "succeeded" } else { "failed" })
    .bind(error)
    .bind(log)
    .bind(serde_json::to_value(warnings).expect("serializable"))
    .bind(serde_json::to_value(env).expect("serializable"))
    .execute(pool)
    .await?;
    Ok(())
}

/// Un despliegue cortado por un reinicio no se repite solo (puede haber
/// dejado el servidor a medias): se marca como fallido.
pub async fn fail_running_deploys(pool: &PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE deploys SET status = 'failed', \
         error = 'Se interrumpió por un reinicio de myfactory-ship: vuelve a desplegar', \
         finished_at = now() WHERE status = 'running'",
    )
    .execute(pool)
    .await?
    .rows_affected())
}

pub async fn get_deploy(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<DeployRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {DEPLOY_COLUMNS} FROM deploys WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(|r| DeployRow::from_row(&r))
    .transpose()
}

/// Despliegues de un proyecto, de uno de sus módulos si se da.
pub async fn list_deploys(
    pool: &PgPool,
    project_id: Uuid,
    module_id: Option<Uuid>,
    limit: i64,
) -> sqlx::Result<Vec<DeployRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {DEPLOY_COLUMNS_NO_LOG} FROM deploys WHERE project_id = $1 \
         AND ($3::uuid IS NULL OR module_id = $3) \
         ORDER BY created_at DESC LIMIT $2"
    )))
    .bind(project_id)
    .bind(limit)
    .bind(module_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(DeployRow::from_row)
    .collect()
}
