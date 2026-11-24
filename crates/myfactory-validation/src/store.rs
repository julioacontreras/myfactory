//! La cola de validaciones (tabla `validations` del esquema `validation`).

use chrono::{DateTime, Utc};
use myfactory_proto::validation::v1::{
    CaseResult, ModuleResult, ScenarioStep, Validation, ValidationStatus,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

const COLUMNS: &str = "id, project_id, module_ids, status, requested_by, commit, error, stage, \
    result, passed, failed, skipped, cancel_requested, created_at, started_at, finished_at";

/// Resultado de un módulo (lo que se guarda en `result`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ModuleOut {
    pub module_id: String,
    pub module: String,
    pub kind: String,
    pub built: bool,
    pub build_output: String,
    pub started: bool,
    pub start_output: String,
}

/// Resultado de un caso.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CaseOut {
    pub id: String,
    pub module: String,
    pub phase: String,
    pub transport: String,
    pub operation: String,
    pub kind: String,
    pub description: String,
    pub request: String,
    pub expected: String,
    pub actual: String,
    pub passed: bool,
    pub skipped: bool,
    pub ms: i64,
    pub tracking_id: String,
    /// Los pasos de un escenario (fase `stack`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<crate::probe::StepOut>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Outcome {
    pub modules: Vec<ModuleOut>,
    pub cases: Vec<CaseOut>,
}

impl Outcome {
    /// Aprobados, fallados y saltados.
    pub fn counts(&self) -> (i32, i32, i32) {
        let p = self.cases.iter().filter(|c| c.passed).count() as i32;
        let s = self.cases.iter().filter(|c| c.skipped).count() as i32;
        let f = self.cases.len() as i32 - p - s;
        (p, f, s)
    }
}

#[derive(Clone, Debug)]
pub struct ValidationRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub module_ids: Vec<Uuid>,
    pub status: String,
    pub requested_by: String,
    pub commit: String,
    pub error: String,
    pub stage: String,
    pub result: Option<Outcome>,
    pub passed: i32,
    pub failed: i32,
    pub skipped: i32,
    pub cancel_requested: bool,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

fn ts(t: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: t.timestamp(),
        nanos: t.timestamp_subsec_nanos() as i32,
    }
}

impl ValidationRow {
    fn from_row(r: &PgRow) -> sqlx::Result<Self> {
        let result: Option<serde_json::Value> = r.try_get("result")?;
        Ok(Self {
            id: r.try_get("id")?,
            project_id: r.try_get("project_id")?,
            module_ids: r.try_get("module_ids")?,
            status: r.try_get("status")?,
            requested_by: r.try_get("requested_by")?,
            commit: r.try_get("commit")?,
            error: r.try_get("error")?,
            stage: r.try_get("stage")?,
            result: result.and_then(|v| serde_json::from_value(v).ok()),
            passed: r.try_get("passed")?,
            failed: r.try_get("failed")?,
            skipped: r.try_get("skipped")?,
            cancel_requested: r.try_get("cancel_requested")?,
            created_at: r.try_get("created_at")?,
            started_at: r.try_get("started_at")?,
            finished_at: r.try_get("finished_at")?,
        })
    }

    /// Al proto; sin los casos si `with_cases` es falso.
    pub fn to_proto(&self, with_cases: bool) -> Validation {
        let result = self.result.clone().unwrap_or_default();
        let count = |m: &str| {
            let cs = result.cases.iter().filter(|c| c.module == m);
            let (mut p, mut f, mut s) = (0, 0, 0);
            for c in cs {
                if c.passed {
                    p += 1
                } else if c.skipped {
                    s += 1
                } else {
                    f += 1
                }
            }
            (p, f, s)
        };
        Validation {
            id: self.id.to_string(),
            project_id: self.project_id.to_string(),
            module_ids: self.module_ids.iter().map(Uuid::to_string).collect(),
            status: match self.status.as_str() {
                "queued" => ValidationStatus::Queued,
                "running" => ValidationStatus::Running,
                "passed" => ValidationStatus::Passed,
                "failed" => ValidationStatus::Failed,
                "error" => ValidationStatus::Error,
                "cancelled" => ValidationStatus::Cancelled,
                _ => ValidationStatus::Unspecified,
            } as i32,
            requested_by: self.requested_by.clone(),
            commit: self.commit.clone(),
            error: self.error.clone(),
            stage: self.stage.clone(),
            created_at: Some(ts(self.created_at)),
            started_at: self.started_at.map(ts),
            finished_at: self.finished_at.map(ts),
            modules: result
                .modules
                .iter()
                .map(|m| {
                    let (passed, failed, skipped) = count(&m.module);
                    ModuleResult {
                        module_id: m.module_id.clone(),
                        module: m.module.clone(),
                        kind: m.kind.clone(),
                        built: m.built,
                        build_output: m.build_output.clone(),
                        started: m.started,
                        start_output: m.start_output.clone(),
                        passed,
                        failed,
                        skipped,
                    }
                })
                .collect(),
            cases: if with_cases {
                result
                    .cases
                    .iter()
                    .map(|c| CaseResult {
                        id: c.id.clone(),
                        module: c.module.clone(),
                        phase: c.phase.clone(),
                        transport: c.transport.clone(),
                        operation: c.operation.clone(),
                        kind: c.kind.clone(),
                        description: c.description.clone(),
                        request: c.request.clone(),
                        expected: c.expected.clone(),
                        actual: c.actual.clone(),
                        passed: c.passed,
                        skipped: c.skipped,
                        ms: c.ms,
                        tracking_id: c.tracking_id.clone(),
                        steps: c
                            .steps
                            .iter()
                            .map(|s| ScenarioStep {
                                label: s.label.clone(),
                                request: s.request.clone(),
                                expected: s.expected.clone(),
                                actual: s.actual.clone(),
                                passed: s.passed,
                                skipped: s.skipped,
                                ms: s.ms,
                            })
                            .collect(),
                    })
                    .collect()
            } else {
                Vec::new()
            },
            passed: self.passed,
            failed: self.failed,
            skipped: self.skipped,
        }
    }
}

/// Encola una validación. Si el proyecto ya tiene una pendiente o en marcha,
/// devuelve esa (y `false`).
pub async fn enqueue(
    pool: &PgPool,
    project_id: Uuid,
    module_ids: &[Uuid],
    requested_by: &str,
) -> sqlx::Result<(ValidationRow, bool)> {
    let inserted = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO validations (id, project_id, module_ids, status, requested_by) \
         VALUES ($1, $2, $3, 'queued', $4) \
         ON CONFLICT (project_id) WHERE status IN ('queued', 'running') DO NOTHING \
         RETURNING {COLUMNS}"
    )))
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(module_ids)
    .bind(requested_by)
    .fetch_optional(pool)
    .await?;
    if let Some(r) = inserted {
        return Ok((ValidationRow::from_row(&r)?, true));
    }
    let r = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM validations WHERE project_id = $1 \
         AND status IN ('queued', 'running') LIMIT 1"
    )))
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    Ok((ValidationRow::from_row(&r)?, false))
}

/// ¿Tiene el proyecto una validación pendiente o en marcha?
pub async fn active(pool: &PgPool, project_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM validations WHERE project_id = $1 \
         AND status IN ('queued', 'running'))",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
}

pub async fn claim(pool: &PgPool) -> sqlx::Result<Option<ValidationRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE validations SET status = 'running', started_at = now() \
         WHERE id = (SELECT id FROM validations WHERE status = 'queued' \
                     ORDER BY created_at FOR UPDATE SKIP LOCKED LIMIT 1) \
         RETURNING {COLUMNS}"
    )))
    .fetch_optional(pool)
    .await?
    .map(|r| ValidationRow::from_row(&r))
    .transpose()
}

pub async fn set_stage(
    pool: &PgPool,
    id: Uuid,
    stage: &str,
    commit: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE validations SET stage = $2, commit = COALESCE($3, commit) WHERE id = $1")
        .bind(id)
        .bind(stage)
        .bind(commit)
        .execute(pool)
        .await?;
    Ok(())
}

/// Guarda lo que va saliendo (se ve mientras corre).
pub async fn save_partial(pool: &PgPool, id: Uuid, result: &Outcome) -> sqlx::Result<()> {
    let (p, f, s) = result.counts();
    sqlx::query(
        "UPDATE validations SET result = $2, passed = $3, failed = $4, skipped = $5 WHERE id = $1",
    )
    .bind(id)
    .bind(serde_json::to_value(result).expect("serializable"))
    .bind(p)
    .bind(f)
    .bind(s)
    .execute(pool)
    .await?;
    Ok(())
}

/// Termina: `passed`, `failed`, `error` o `cancelled`.
pub async fn finish(
    pool: &PgPool,
    id: Uuid,
    status: &str,
    error: &str,
    result: &Outcome,
) -> sqlx::Result<()> {
    let (p, f, s) = result.counts();
    sqlx::query(
        "UPDATE validations SET status = $2, error = $3, result = $4, passed = $5, failed = $6, \
         skipped = $7, stage = '', finished_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(error)
    .bind(serde_json::to_value(result).expect("serializable"))
    .bind(p)
    .bind(f)
    .bind(s)
    .execute(pool)
    .await?;
    Ok(())
}

/// Las que estaban en marcha cuando se paró el servicio: quedan con error.
pub async fn fail_running(pool: &PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE validations SET status = 'error', error = 'myfactory-validation se reinició durante la validación', \
         finished_at = now() WHERE status = 'running'",
    )
    .execute(pool)
    .await?
    .rows_affected())
}

/// Pide parar. Si estaba en cola, queda cancelada ya.
pub async fn cancel(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<ValidationRow>> {
    sqlx::query(
        "UPDATE validations SET cancel_requested = true, \
           status = CASE WHEN status = 'queued' THEN 'cancelled' ELSE status END, \
           finished_at = CASE WHEN status = 'queued' THEN now() ELSE finished_at END \
         WHERE id = $1 AND status IN ('queued', 'running')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    get(pool, id).await
}

pub async fn cancel_requested(pool: &PgPool, id: Uuid) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT cancel_requested FROM validations WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

pub async fn get(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<ValidationRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM validations WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(|r| ValidationRow::from_row(&r))
    .transpose()
}

pub async fn list(
    pool: &PgPool,
    project_id: Uuid,
    module_id: Option<Uuid>,
    limit: i64,
) -> sqlx::Result<Vec<ValidationRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM validations WHERE project_id = $1 \
         AND ($2::uuid IS NULL OR cardinality(module_ids) = 0 OR $2 = ANY(module_ids)) \
         ORDER BY created_at DESC LIMIT $3"
    )))
    .bind(project_id)
    .bind(module_id)
    .bind(limit)
    .fetch_all(pool)
    .await?
    .iter()
    .map(ValidationRow::from_row)
    .collect()
}
