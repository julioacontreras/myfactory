//! Cola de análisis (tabla `analyses` del esquema `analyzer`).
//!
//! Los trabajadores toman los pendientes con `FOR UPDATE SKIP LOCKED`, así
//! varios trabajadores no toman el mismo. Al arrancar, los que quedaron en
//! marcha por un reinicio vuelven a la cola (hay una sola instancia del
//! servicio; con varias habría que usar un latido).

use chrono::{DateTime, Utc};
use myfactory_proto::analyzer::v1::{Analysis, AnalysisStatus};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

pub struct AnalysisRow {
    pub id: Uuid,
    pub project_id: Uuid,
    /// Carpeta analizada (`legacy/<importación>` o la de un módulo).
    pub root: String,
    pub status: String,
    pub commit: String,
    pub requested_by: String,
    pub error: String,
    pub result: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub has_pdf: bool,
}

pub const COLUMNS: &str = "id, project_id, root, status, commit, requested_by, error, result, \
    created_at, started_at, finished_at, pdf IS NOT NULL AS has_pdf";
/// Las mismas columnas sin el informe (listados).
pub const COLUMNS_NO_RESULT: &str = "id, project_id, root, status, commit, requested_by, error, \
    NULL::jsonb AS result, created_at, started_at, finished_at, pdf IS NOT NULL AS has_pdf";

fn timestamp(t: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: t.timestamp(),
        nanos: t.timestamp_subsec_nanos() as i32,
    }
}

impl AnalysisRow {
    pub fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            root: row.try_get("root")?,
            status: row.try_get("status")?,
            commit: row.try_get("commit")?,
            requested_by: row.try_get("requested_by")?,
            error: row.try_get("error")?,
            result: row.try_get("result")?,
            created_at: row.try_get("created_at")?,
            started_at: row.try_get("started_at")?,
            finished_at: row.try_get("finished_at")?,
            has_pdf: row.try_get("has_pdf")?,
        })
    }

    pub fn to_proto(&self) -> Analysis {
        Analysis {
            id: self.id.to_string(),
            project_id: self.project_id.to_string(),
            commit: self.commit.clone(),
            status: match self.status.as_str() {
                "queued" => AnalysisStatus::Queued,
                "running" => AnalysisStatus::Running,
                "succeeded" => AnalysisStatus::Succeeded,
                "failed" => AnalysisStatus::Failed,
                _ => AnalysisStatus::Unspecified,
            } as i32,
            error: self.error.clone(),
            requested_by: self.requested_by.clone(),
            result: self
                .result
                .as_ref()
                .and_then(myfactory_rpc::json::json_to_struct),
            created_at: Some(timestamp(self.created_at)),
            started_at: self.started_at.map(timestamp),
            finished_at: self.finished_at.map(timestamp),
            has_pdf: self.has_pdf,
            path: self.root.clone(),
        }
    }
}

/// Encola un análisis de `root`. Si esa carpeta ya tiene uno pendiente o en
/// marcha, devuelve ese (y `false`).
pub async fn enqueue(
    pool: &PgPool,
    project_id: Uuid,
    root: &str,
    requested_by: &str,
) -> sqlx::Result<(AnalysisRow, bool)> {
    let inserted = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO analyses (id, project_id, root, status, requested_by) \
         VALUES ($1, $2, $3, 'queued', $4) \
         ON CONFLICT (project_id, root) WHERE status IN ('queued', 'running') DO NOTHING \
         RETURNING {COLUMNS}"
    )))
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(root)
    .bind(requested_by)
    .fetch_optional(pool)
    .await?;
    if let Some(row) = inserted {
        return Ok((AnalysisRow::from_row(&row)?, true));
    }
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM analyses \
         WHERE project_id = $1 AND root = $2 AND status IN ('queued', 'running')"
    )))
    .bind(project_id)
    .bind(root)
    .fetch_one(pool)
    .await?;
    Ok((AnalysisRow::from_row(&row)?, false))
}

/// Toma el pendiente más antiguo y lo marca en marcha.
pub async fn claim(pool: &PgPool) -> sqlx::Result<Option<AnalysisRow>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE analyses SET status = 'running', started_at = now() \
         WHERE id = (SELECT id FROM analyses WHERE status = 'queued' \
                     ORDER BY created_at FOR UPDATE SKIP LOCKED LIMIT 1) \
         RETURNING {COLUMNS}"
    )))
    .fetch_optional(pool)
    .await?;
    row.map(|r| AnalysisRow::from_row(&r)).transpose()
}

pub async fn set_commit(pool: &PgPool, id: Uuid, commit: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE analyses SET commit = $2 WHERE id = $1")
        .bind(id)
        .bind(commit)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn succeed(
    pool: &PgPool,
    id: Uuid,
    result: &serde_json::Value,
    pdf: Option<&[u8]>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE analyses SET status = 'succeeded', result = $2, pdf = $3, finished_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(result)
    .bind(pdf)
    .execute(pool)
    .await?;
    Ok(())
}

/// PDF y commit de un análisis (`None` si el análisis no existe).
pub async fn pdf(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<(Option<Vec<u8>>, String, Uuid)>> {
    let row = sqlx::query("SELECT pdf, commit, project_id FROM analyses WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    row.map(|r| {
        Ok((
            r.try_get("pdf")?,
            r.try_get("commit")?,
            r.try_get("project_id")?,
        ))
    })
    .transpose()
}

pub async fn fail(pool: &PgPool, id: Uuid, error: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE analyses SET status = 'failed', error = $2, finished_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// Vuelve a la cola los que quedaron en marcha (reinicio del servicio).
pub async fn requeue_running(pool: &PgPool) -> sqlx::Result<u64> {
    let r = sqlx::query(
        "UPDATE analyses SET status = 'queued', started_at = NULL WHERE status = 'running'",
    )
    .execute(pool)
    .await?;
    Ok(r.rows_affected())
}

pub async fn get(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<AnalysisRow>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM analyses WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(|r| AnalysisRow::from_row(&r)).transpose()
}

pub async fn list(pool: &PgPool, project_id: Uuid, limit: i64) -> sqlx::Result<Vec<AnalysisRow>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS_NO_RESULT} FROM analyses WHERE project_id = $1 \
         ORDER BY created_at DESC LIMIT $2"
    )))
    .bind(project_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(AnalysisRow::from_row).collect()
}

/// Guarda (o sustituye, si el análisis se repite) los hechos de una parte.
pub async fn save_facts(
    pool: &PgPool,
    analysis_id: Uuid,
    part_path: &str,
    source_path: &str,
    facts: &crate::analysis::facts::FactSet,
) -> sqlx::Result<()> {
    let json = serde_json::to_value(facts).expect("los hechos siempre se serializan");
    let counts = serde_json::to_value(facts.counts()).expect("un mapa siempre se serializa");
    sqlx::query(
        "INSERT INTO facts (analysis_id, part_path, source_path, facts, counts) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (analysis_id, part_path) DO UPDATE \
         SET source_path = EXCLUDED.source_path, facts = EXCLUDED.facts, \
             counts = EXCLUDED.counts, created_at = now()",
    )
    .bind(analysis_id)
    .bind(part_path)
    .bind(source_path)
    .bind(json)
    .bind(counts)
    .execute(pool)
    .await?;
    Ok(())
}

/// Hechos de una parte, buscada por su carpeta en el repositorio
/// (`source_path` de un módulo). `None` si no hay.
pub async fn facts_by_source(
    pool: &PgPool,
    analysis_id: Uuid,
    source_path: &str,
) -> sqlx::Result<Option<crate::analysis::facts::FactSet>> {
    let row: Option<(serde_json::Value,)> =
        sqlx::query_as("SELECT facts FROM facts WHERE analysis_id = $1 AND source_path = $2")
            .bind(analysis_id)
            .bind(source_path)
            .fetch_optional(pool)
            .await?;
    row.map(|(v,)| serde_json::from_value(v).map_err(|e| sqlx::Error::Decode(Box::new(e))))
        .transpose()
}

/// Los hechos de una parte del legacy en su último análisis terminado.
pub struct PartFacts {
    pub source_path: String,
    /// El nombre que se propuso para su módulo (`proposed_modules`).
    pub suggested_name: String,
    pub facts: crate::analysis::facts::FactSet,
}

/// Por cada carpeta del legacy con hechos, los de su análisis más reciente.
pub async fn latest_facts_by_source(
    pool: &PgPool,
    project_id: Uuid,
) -> sqlx::Result<Vec<PartFacts>> {
    let rows: Vec<(String, serde_json::Value, Option<serde_json::Value>)> = sqlx::query_as(
        "SELECT DISTINCT ON (f.source_path) f.source_path, f.facts, a.result->'proposed_modules' \
         FROM facts f JOIN analyses a ON a.id = f.analysis_id \
         WHERE a.project_id = $1 AND a.status = 'succeeded' \
         ORDER BY f.source_path, a.finished_at DESC NULLS LAST",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for (source_path, facts, proposed) in rows {
        let facts = serde_json::from_value(facts).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
        let suggested_name = proposed
            .as_ref()
            .and_then(|p| p.as_array())
            .and_then(|a| {
                a.iter()
                    .find(|m| m["source_path"].as_str() == Some(source_path.as_str()))
            })
            .and_then(|m| m["suggested_name"].as_str())
            .unwrap_or_default()
            .to_owned();
        out.push(PartFacts {
            source_path,
            suggested_name,
            facts,
        });
    }
    Ok(out)
}
