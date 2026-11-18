//! Cola de extracciones de reglas (tabla `rules_extractions`).
//!
//! Igual que la de análisis: se toman con `FOR UPDATE SKIP LOCKED` y, al
//! arrancar, las que quedaron en marcha vuelven a la cola.

use chrono::{DateTime, Utc};
use myfactory_proto::analyzer::v1::{RulesExtraction, RulesExtractionStatus};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

pub struct ExtractionRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub module_id: Uuid,
    pub status: String,
    pub requested_by: String,
    pub error: String,
    pub commit: String,
    pub cost_micros: i64,
    pub tokens_read: i64,
    pub tokens_written: i64,
    pub report: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

const COLUMNS: &str = "id, project_id, module_id, status, requested_by, error, commit, \
    cost_micros, report, created_at, started_at, finished_at, tokens_read, tokens_written";

fn timestamp(t: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: t.timestamp(),
        nanos: t.timestamp_subsec_nanos() as i32,
    }
}

impl ExtractionRow {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            module_id: row.try_get("module_id")?,
            status: row.try_get("status")?,
            requested_by: row.try_get("requested_by")?,
            error: row.try_get("error")?,
            commit: row.try_get("commit")?,
            cost_micros: row.try_get("cost_micros")?,
            tokens_read: row.try_get("tokens_read")?,
            tokens_written: row.try_get("tokens_written")?,
            report: row.try_get("report")?,
            created_at: row.try_get("created_at")?,
            started_at: row.try_get("started_at")?,
            finished_at: row.try_get("finished_at")?,
        })
    }

    pub fn to_proto(&self) -> RulesExtraction {
        RulesExtraction {
            id: self.id.to_string(),
            project_id: self.project_id.to_string(),
            module_id: self.module_id.to_string(),
            status: match self.status.as_str() {
                "queued" => RulesExtractionStatus::Queued,
                "running" => RulesExtractionStatus::Running,
                "succeeded" => RulesExtractionStatus::Succeeded,
                "failed" => RulesExtractionStatus::Failed,
                "blocked" => RulesExtractionStatus::Blocked,
                "stopped" => RulesExtractionStatus::Stopped,
                _ => RulesExtractionStatus::Unspecified,
            } as i32,
            error: self.error.clone(),
            requested_by: self.requested_by.clone(),
            commit: self.commit.clone(),
            cost_micros_usd: self.cost_micros,
            tokens_read: self.tokens_read,
            tokens_written: self.tokens_written,
            report: self
                .report
                .as_ref()
                .and_then(myfactory_rpc::json::json_to_struct),
            created_at: Some(timestamp(self.created_at)),
            started_at: self.started_at.map(timestamp),
            finished_at: self.finished_at.map(timestamp),
        }
    }
}

/// Encola una extracción del módulo. Si ya tiene una pendiente o en marcha,
/// devuelve esa (y `false`).
pub async fn enqueue(
    pool: &PgPool,
    project_id: Uuid,
    module_id: Uuid,
    requested_by: &str,
) -> sqlx::Result<(ExtractionRow, bool)> {
    let inserted = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO rules_extractions (id, project_id, module_id, status, requested_by) \
         VALUES ($1, $2, $3, 'queued', $4) \
         ON CONFLICT (module_id) WHERE status IN ('queued', 'running') DO NOTHING \
         RETURNING {COLUMNS}"
    )))
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(module_id)
    .bind(requested_by)
    .fetch_optional(pool)
    .await?;
    if let Some(row) = inserted {
        return Ok((ExtractionRow::from_row(&row)?, true));
    }
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM rules_extractions \
         WHERE module_id = $1 AND status IN ('queued', 'running')"
    )))
    .bind(module_id)
    .fetch_one(pool)
    .await?;
    Ok((ExtractionRow::from_row(&row)?, false))
}

/// Toma la pendiente más antigua y la marca en marcha.
pub async fn claim(pool: &PgPool) -> sqlx::Result<Option<ExtractionRow>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE rules_extractions SET status = 'running', started_at = now() \
         WHERE id = (SELECT id FROM rules_extractions WHERE status = 'queued' \
                     ORDER BY created_at FOR UPDATE SKIP LOCKED LIMIT 1) \
         RETURNING {COLUMNS}"
    )))
    .fetch_optional(pool)
    .await?;
    row.map(|r| ExtractionRow::from_row(&r)).transpose()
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
        "UPDATE rules_extractions SET cost_micros = cost_micros + $2, \
         tokens_read = tokens_read + $3, tokens_written = tokens_written + $4 WHERE id = $1",
    )
        .bind(id)
        .bind(micros)
        .bind(tokens_read)
        .bind(tokens_written)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn succeed(
    pool: &PgPool,
    id: Uuid,
    commit: &str,
    report: &serde_json::Value,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE rules_extractions SET status = 'succeeded', commit = $2, report = $3, \
         finished_at = now() WHERE id = $1 AND status = 'running'",
    )
    .bind(id)
    .bind(commit)
    .bind(report)
    .execute(pool)
    .await?;
    Ok(())
}

/// Termina mal: `status` es `failed` o `blocked`.
pub async fn finish_with_error(
    pool: &PgPool,
    id: Uuid,
    status: &str,
    error: &str,
    report: Option<&serde_json::Value>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE rules_extractions SET status = $2, error = $3, report = $4, finished_at = now() \
         WHERE id = $1 AND status = 'running'",
    )
    .bind(id)
    .bind(status)
    .bind(error)
    .bind(report)
    .execute(pool)
    .await?;
    Ok(())
}

/// Para la extracción en cola o en marcha de un módulo. `None` si no hay.
pub async fn stop(pool: &PgPool, module_id: Uuid, by: &str) -> sqlx::Result<Option<ExtractionRow>> {
    // COLUMNS es una constante: no hay datos de fuera en el texto.
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE rules_extractions SET status = 'stopped', error = $2, finished_at = now() \
         WHERE module_id = $1 AND status IN ('queued', 'running') RETURNING {COLUMNS}"
    )))
    .bind(module_id)
    .bind(format!("Parada por {by}"))
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(ExtractionRow::from_row).transpose()
}

/// Su estado ahora (para que el trabajador vea si la han parado).
pub async fn status(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT status FROM rules_extractions WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn requeue_running(pool: &PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE rules_extractions SET status = 'queued', started_at = NULL WHERE status = 'running'",
    )
    .execute(pool)
    .await?
    .rows_affected())
}

pub async fn get(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<ExtractionRow>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM rules_extractions WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(|r| ExtractionRow::from_row(&r)).transpose()
}

pub async fn list(pool: &PgPool, module_id: Uuid, limit: i64) -> sqlx::Result<Vec<ExtractionRow>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM rules_extractions WHERE module_id = $1 \
         ORDER BY created_at DESC LIMIT $2"
    )))
    .bind(module_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(ExtractionRow::from_row).collect()
}

/// Duración (segundos) e informe de las últimas extracciones que terminaron
/// bien, para estimar cuánto tarda una nueva.
pub async fn history(pool: &PgPool, limit: i64) -> sqlx::Result<Vec<(f64, serde_json::Value)>> {
    let rows = sqlx::query(
        "SELECT EXTRACT(EPOCH FROM finished_at - started_at)::float8 AS seconds, report \
         FROM rules_extractions \
         WHERE status = 'succeeded' AND started_at IS NOT NULL AND finished_at IS NOT NULL \
           AND report IS NOT NULL \
         ORDER BY finished_at DESC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|r| Ok((r.try_get("seconds")?, r.try_get("report")?)))
        .collect()
}

/// Lo que ha gastado myfactory-analyzer en IA en un proyecto (por si
/// myfactory-tracking no responde).
pub async fn project_spend(pool: &PgPool, project_id: Uuid) -> sqlx::Result<i64> {
    let (sum,): (Option<i64>,) = sqlx::query_as(
        "SELECT SUM(cost_micros)::bigint FROM rules_extractions WHERE project_id = $1",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    Ok(sum.unwrap_or(0))
}
