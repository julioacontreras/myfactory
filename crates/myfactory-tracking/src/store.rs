//! Acceso a la tabla `steps` del esquema `tracking`.

use chrono::{DateTime, Utc};
use myfactory_proto::tracking::v1::{LlmUsage, Step, StepStatus};
use sqlx::{AssertSqlSafe, PgPool, Postgres, QueryBuilder, Row, postgres::PgRow};
use uuid::Uuid;

/// Columnas que se leen de `steps`, en el orden que espera `row_to_step`.
const COLUMNS: &str = "id, project_id, service, job_id, parent_step_id, action, status, \
    commit, message, details, llm_purpose, llm_profile, llm_provider, llm_model, \
    llm_input_tokens, llm_output_tokens, llm_cache_read_tokens, llm_cost_micros_usd, occurred_at, \
    module_id, llm_cache_write_tokens";

/// Paso nuevo, ya validado.
#[derive(Debug, Clone)]
pub struct NewStep {
    pub project_id: Option<Uuid>,
    /// Si va vacío y hay `job_id`, se hereda del primer paso de ese trabajo.
    pub module_id: Option<Uuid>,
    pub service: String,
    pub job_id: Option<String>,
    pub parent_step_id: Option<i64>,
    pub action: String,
    pub status: StepStatus,
    pub commit: Option<String>,
    pub message: String,
    pub details: serde_json::Value,
    pub llm_usage: Option<LlmUsage>,
}

/// Filtros para listar pasos.
#[derive(Debug, Clone, Default)]
pub struct StepFilter {
    pub project_id: Option<Uuid>,
    pub service: Option<String>,
    pub job_id: Option<String>,
    pub module_id: Option<Uuid>,
}

#[derive(Clone)]
pub struct Store {
    pool: PgPool,
}

impl Store {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Guarda un paso y lo devuelve con su id y fecha.
    pub async fn insert(&self, step: &NewStep) -> sqlx::Result<Step> {
        let usage = step.llm_usage.as_ref();
        // Solo se interpolan constantes; los valores van como parámetros.
        let row = sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO steps (project_id, service, job_id, parent_step_id, action, status, \
             commit, message, details, llm_purpose, llm_profile, llm_provider, llm_model, \
             llm_input_tokens, llm_output_tokens, llm_cache_read_tokens, llm_cost_micros_usd, \
             module_id, llm_cache_write_tokens) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, \
             COALESCE($18, (SELECT s.module_id FROM steps s \
                            WHERE $3::text IS NOT NULL AND s.job_id = $3 AND s.module_id IS NOT NULL \
                            ORDER BY s.id LIMIT 1)), $19) \
             RETURNING {COLUMNS}"
        )))
        .bind(step.project_id)
        .bind(&step.service)
        .bind(&step.job_id)
        .bind(step.parent_step_id)
        .bind(&step.action)
        .bind(status_to_db(step.status))
        .bind(&step.commit)
        .bind(&step.message)
        .bind(&step.details)
        .bind(usage.map(|u| u.purpose.clone()))
        .bind(usage.map(|u| u.profile.clone()))
        .bind(usage.map(|u| u.provider.clone()))
        .bind(usage.map(|u| u.model.clone()))
        .bind(usage.map(|u| u.input_tokens))
        .bind(usage.map(|u| u.output_tokens))
        .bind(usage.map(|u| u.cache_read_tokens))
        .bind(usage.map(|u| u.cost_micros_usd))
        .bind(step.module_id)
        .bind(usage.map(|u| u.cache_write_tokens))
        .fetch_one(&self.pool)
        .await?;
        row_to_step(&row)
    }

    /// Pasos del más reciente al más antiguo, con id menor que `before_id` (0 = sin límite).
    pub async fn list(
        &self,
        filter: &StepFilter,
        before_id: i64,
        limit: i64,
    ) -> sqlx::Result<Vec<Step>> {
        let mut q =
            QueryBuilder::<Postgres>::new(format!("SELECT {COLUMNS} FROM steps WHERE TRUE"));
        push_filter(&mut q, filter);
        if before_id > 0 {
            q.push(" AND id < ").push_bind(before_id);
        }
        q.push(" ORDER BY id DESC LIMIT ").push_bind(limit);
        let rows = q.build().fetch_all(&self.pool).await?;
        rows.iter().map(row_to_step).collect()
    }

    /// Pasos con id mayor que `after_id`, del más antiguo al más reciente.
    /// Lo usa Subscribe para reanudar.
    pub async fn after(
        &self,
        project_id: Option<Uuid>,
        after_id: i64,
        limit: i64,
    ) -> sqlx::Result<Vec<Step>> {
        let filter = StepFilter {
            project_id,
            ..Default::default()
        };
        let mut q =
            QueryBuilder::<Postgres>::new(format!("SELECT {COLUMNS} FROM steps WHERE id > "));
        q.push_bind(after_id);
        push_filter(&mut q, &filter);
        q.push(" ORDER BY id ASC LIMIT ").push_bind(limit);
        let rows = q.build().fetch_all(&self.pool).await?;
        rows.iter().map(row_to_step).collect()
    }

    /// Uso de IA de un proyecto por servicio, de más a menos tokens.
    pub async fn llm_usage(&self, project_id: Uuid) -> sqlx::Result<Vec<ServiceUse>> {
        let rows = sqlx::query(
            "SELECT * FROM (SELECT service, \
               COALESCE(SUM(llm_cost_micros_usd), 0)::bigint AS cost, \
               COUNT(*)::bigint AS calls, \
               COALESCE(SUM(COALESCE(llm_input_tokens, 0) + COALESCE(llm_cache_read_tokens, 0) \
                 + COALESCE(llm_cache_write_tokens, 0)), 0)::bigint AS tokens_read, \
               COALESCE(SUM(llm_output_tokens), 0)::bigint AS tokens_written FROM steps \
               WHERE project_id = $1 AND llm_model IS NOT NULL GROUP BY service) u \
             ORDER BY tokens_read + tokens_written DESC, cost DESC, service",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(ServiceUse {
                    service: r.try_get("service")?,
                    cost_micros_usd: r.try_get("cost")?,
                    calls: r.try_get("calls")?,
                    tokens_read: r.try_get("tokens_read")?,
                    tokens_written: r.try_get("tokens_written")?,
                })
            })
            .collect()
    }

    /// Comprueba que un paso padre existe.
    pub async fn exists(&self, id: i64) -> sqlx::Result<bool> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM steps WHERE id = $1)")
            .bind(id)
            .fetch_one(&self.pool)
            .await
    }
}

fn push_filter(q: &mut QueryBuilder<Postgres>, filter: &StepFilter) {
    if let Some(p) = filter.project_id {
        q.push(" AND project_id = ").push_bind(p);
    }
    if let Some(s) = &filter.service {
        q.push(" AND service = ").push_bind(s.clone());
    }
    if let Some(j) = &filter.job_id {
        q.push(" AND job_id = ").push_bind(j.clone());
    }
    if let Some(m) = filter.module_id {
        q.push(" AND module_id = ").push_bind(m);
    }
}

pub fn status_to_db(status: StepStatus) -> &'static str {
    match status {
        StepStatus::Started => "started",
        StepStatus::Progress => "progress",
        StepStatus::Succeeded => "succeeded",
        StepStatus::Failed => "failed",
        StepStatus::Blocked => "blocked",
        // Se rechaza antes de llegar aquí.
        StepStatus::Unspecified => "progress",
    }
}

fn status_from_db(s: &str) -> StepStatus {
    match s {
        "started" => StepStatus::Started,
        "progress" => StepStatus::Progress,
        "succeeded" => StepStatus::Succeeded,
        "failed" => StepStatus::Failed,
        "blocked" => StepStatus::Blocked,
        _ => StepStatus::Unspecified,
    }
}

fn row_to_step(row: &PgRow) -> sqlx::Result<Step> {
    let details: serde_json::Value = row.try_get("details")?;
    let occurred_at: DateTime<Utc> = row.try_get("occurred_at")?;
    let llm_model: Option<String> = row.try_get("llm_model")?;
    let llm_usage = match llm_model {
        Some(model) => Some(LlmUsage {
            purpose: row
                .try_get::<Option<String>, _>("llm_purpose")?
                .unwrap_or_default(),
            profile: row
                .try_get::<Option<String>, _>("llm_profile")?
                .unwrap_or_default(),
            provider: row
                .try_get::<Option<String>, _>("llm_provider")?
                .unwrap_or_default(),
            model,
            input_tokens: row
                .try_get::<Option<i64>, _>("llm_input_tokens")?
                .unwrap_or_default(),
            output_tokens: row
                .try_get::<Option<i64>, _>("llm_output_tokens")?
                .unwrap_or_default(),
            cache_read_tokens: row
                .try_get::<Option<i64>, _>("llm_cache_read_tokens")?
                .unwrap_or_default(),
            cost_micros_usd: row
                .try_get::<Option<i64>, _>("llm_cost_micros_usd")?
                .unwrap_or_default(),
            cache_write_tokens: row
                .try_get::<Option<i64>, _>("llm_cache_write_tokens")?
                .unwrap_or_default(),
        }),
        None => None,
    };
    Ok(Step {
        id: row.try_get("id")?,
        project_id: row
            .try_get::<Option<Uuid>, _>("project_id")?
            .map(|u| u.to_string())
            .unwrap_or_default(),
        service: row.try_get("service")?,
        job_id: row
            .try_get::<Option<String>, _>("job_id")?
            .unwrap_or_default(),
        parent_step_id: row
            .try_get::<Option<i64>, _>("parent_step_id")?
            .unwrap_or_default(),
        action: row.try_get("action")?,
        status: status_from_db(row.try_get::<&str, _>("status")?) as i32,
        commit: row
            .try_get::<Option<String>, _>("commit")?
            .unwrap_or_default(),
        message: row.try_get("message")?,
        details: myfactory_rpc::json::json_to_struct(&details),
        llm_usage,
        module_id: row
            .try_get::<Option<Uuid>, _>("module_id")?
            .map(|u| u.to_string())
            .unwrap_or_default(),
        occurred_at: Some(prost_types::Timestamp {
            seconds: occurred_at.timestamp(),
            nanos: occurred_at.timestamp_subsec_nanos() as i32,
        }),
    })
}

/// Uso de IA de un servicio en un proyecto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceUse {
    pub service: String,
    pub cost_micros_usd: i64,
    pub calls: i64,
    /// Entrada + caché (leída y escrita).
    pub tokens_read: i64,
    pub tokens_written: i64,
}
