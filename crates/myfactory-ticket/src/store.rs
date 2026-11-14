//! Tablas del esquema `ticket`: tickets, cola de acciones y cursor de Tracking.

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

/// Intentos de una acción antes de darla por fallida.
pub const MAX_ATTEMPTS: i32 = 8;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    CreatePlan,
    Transition,
    Comment,
}

impl Kind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::CreatePlan => "create_plan",
            Kind::Transition => "transition",
            Kind::Comment => "comment",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "create_plan" => Some(Kind::CreatePlan),
            "transition" => Some(Kind::Transition),
            "comment" => Some(Kind::Comment),
            _ => None,
        }
    }
}

/// Acción con Jira que sale de un paso de myfactory-code.
#[derive(Clone, Debug, PartialEq)]
pub struct NewAction {
    pub project_id: Uuid,
    pub kind: Kind,
    pub target_id: Uuid,
    pub payload: String,
    pub step_id: i64,
}

#[derive(Clone, Debug)]
pub struct Action {
    pub id: i64,
    pub project_id: Uuid,
    pub kind: Kind,
    pub target_id: Uuid,
    pub payload: String,
    pub attempts: i32,
}

impl Action {
    fn from_row(r: &PgRow) -> sqlx::Result<Self> {
        let kind: String = r.try_get("kind")?;
        Ok(Self {
            id: r.try_get("id")?,
            project_id: r.try_get("project_id")?,
            kind: Kind::parse(&kind).unwrap_or(Kind::Comment),
            target_id: r.try_get("target_id")?,
            payload: r.try_get("payload")?,
            attempts: r.try_get("attempts")?,
        })
    }
}

/// Encola una acción. Un mismo paso no se encola dos veces.
pub async fn enqueue(pool: &PgPool, a: &NewAction) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO actions (project_id, kind, target_id, payload, status, step_id) \
         VALUES ($1, $2, $3, $4, 'pending', $5) ON CONFLICT (step_id, kind) DO NOTHING",
    )
    .bind(a.project_id)
    .bind(a.kind.as_str())
    .bind(a.target_id)
    .bind(&a.payload)
    .bind(a.step_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// La acción pendiente más antigua que ya toca hacer y que no tiene otra
/// anterior pendiente en su proyecto (las de un proyecto van en orden).
pub async fn next(pool: &PgPool) -> sqlx::Result<Option<Action>> {
    sqlx::query(
        "SELECT id, project_id, kind, target_id, payload, attempts FROM actions a \
         WHERE status = 'pending' AND next_at <= now() \
           AND NOT EXISTS (SELECT 1 FROM actions b WHERE b.project_id = a.project_id \
                           AND b.status = 'pending' AND b.id < a.id) \
         ORDER BY id LIMIT 1",
    )
    .fetch_optional(pool)
    .await?
    .map(|r| Action::from_row(&r))
    .transpose()
}

pub async fn finish(pool: &PgPool, id: i64, status: &str, error: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE actions SET status = $2, error = $3 WHERE id = $1")
        .bind(id)
        .bind(status)
        .bind(error)
        .execute(pool)
        .await?;
    Ok(())
}

/// Espera antes del reintento `attempt` (1, 2...): 10 s, 20 s, 40 s... hasta 30 min.
pub fn backoff_seconds(attempt: i32) -> i64 {
    (10i64 << (attempt.clamp(1, 20) - 1)).min(1800)
}

/// Programa un reintento, o da la acción por fallida si ya no quedan.
pub async fn retry_later(pool: &PgPool, a: &Action, error: &str) -> sqlx::Result<bool> {
    let attempts = a.attempts + 1;
    if attempts >= MAX_ATTEMPTS {
        finish(pool, a.id, "failed", error).await?;
        return Ok(false);
    }
    sqlx::query(
        "UPDATE actions SET attempts = $2, error = $3, \
         next_at = now() + make_interval(secs => $4) WHERE id = $1",
    )
    .bind(a.id)
    .bind(attempts)
    .bind(error)
    .bind(backoff_seconds(attempts) as f64)
    .execute(pool)
    .await?;
    Ok(true)
}

// --- Tickets ----------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct TicketRow {
    pub task_id: Uuid,
    pub project_id: Uuid,
    pub plan_id: Uuid,
    pub module_id: Option<Uuid>,
    pub issue_key: String,
    pub url: String,
    pub state: String,
    pub error: String,
    /// Última categoría de estado de Jira que conoce MyFactory.
    pub category: String,
    pub updated_at: DateTime<Utc>,
}

const TICKET_COLUMNS: &str =
    "task_id, project_id, plan_id, module_id, issue_key, url, state, error, category, updated_at";

impl TicketRow {
    fn from_row(r: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            task_id: r.try_get("task_id")?,
            project_id: r.try_get("project_id")?,
            plan_id: r.try_get("plan_id")?,
            module_id: r.try_get("module_id")?,
            issue_key: r.try_get("issue_key")?,
            url: r.try_get("url")?,
            state: r.try_get("state")?,
            error: r.try_get("error")?,
            category: r.try_get("category")?,
            updated_at: r.try_get("updated_at")?,
        })
    }

    pub fn to_proto(&self) -> myfactory_proto::ticket::v1::Ticket {
        myfactory_proto::ticket::v1::Ticket {
            task_id: self.task_id.to_string(),
            plan_id: self.plan_id.to_string(),
            module_id: self.module_id.map(|m| m.to_string()).unwrap_or_default(),
            issue_key: self.issue_key.clone(),
            url: self.url.clone(),
            state: self.state.clone(),
            error: self.error.clone(),
            updated_at: Some(prost_types::Timestamp {
                seconds: self.updated_at.timestamp(),
                nanos: self.updated_at.timestamp_subsec_nanos() as i32,
            }),
        }
    }
}

pub async fn ticket(pool: &PgPool, task_id: Uuid) -> sqlx::Result<Option<TicketRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TICKET_COLUMNS} FROM tickets WHERE task_id = $1"
    )))
    .bind(task_id)
    .fetch_optional(pool)
    .await?
    .map(|r| TicketRow::from_row(&r))
    .transpose()
}

/// Ticket creado (o el error de no poder crearlo).
pub async fn save_ticket(pool: &PgPool, t: &TicketRow) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO tickets (task_id, project_id, plan_id, module_id, issue_key, url, state, error) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (task_id) DO UPDATE SET issue_key = $5, url = $6, state = $7, error = $8, \
         updated_at = now()",
    )
    .bind(t.task_id)
    .bind(t.project_id)
    .bind(t.plan_id)
    .bind(t.module_id)
    .bind(&t.issue_key)
    .bind(&t.url)
    .bind(&t.state)
    .bind(&t.error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_ticket_error(pool: &PgPool, task_id: Uuid, error: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE tickets SET error = $2, updated_at = now() WHERE task_id = $1")
        .bind(task_id)
        .bind(error)
        .execute(pool)
        .await?;
    Ok(())
}

/// Tickets que se siguen en Jira y que no tienen acciones pendientes (si las
/// tienen, MyFactory está a punto de moverlos: se miran en la siguiente vuelta).
pub async fn watched(pool: &PgPool) -> sqlx::Result<Vec<TicketRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TICKET_COLUMNS} FROM tickets t WHERE watch AND state = 'created' \
         AND NOT EXISTS (SELECT 1 FROM actions a WHERE a.status = 'pending' \
                         AND (a.target_id = t.task_id OR a.target_id = t.plan_id)) \
         ORDER BY project_id, created_at"
    )))
    .fetch_all(pool)
    .await?
    .iter()
    .map(TicketRow::from_row)
    .collect()
}

/// Categoría de estado que tiene ahora el ticket en Jira.
pub async fn set_category(pool: &PgPool, task_id: Uuid, category: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE tickets SET category = $2, updated_at = now() WHERE task_id = $1")
        .bind(task_id)
        .bind(category)
        .execute(pool)
        .await?;
    Ok(())
}

/// Deja de seguir el ticket en Jira (y, si se da, cambia su estado).
pub async fn stop_watching(pool: &PgPool, task_id: Uuid, state: Option<&str>) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tickets SET watch = false, state = COALESCE($2, state), updated_at = now() \
         WHERE task_id = $1",
    )
    .bind(task_id)
    .bind(state)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list(
    pool: &PgPool,
    project_id: Uuid,
    plan_id: Option<Uuid>,
) -> sqlx::Result<Vec<TicketRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TICKET_COLUMNS} FROM tickets WHERE project_id = $1 \
         AND ($2::uuid IS NULL OR plan_id = $2) ORDER BY created_at"
    )))
    .bind(project_id)
    .bind(plan_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(TicketRow::from_row)
    .collect()
}

/// Acciones pendientes y el último error de una acción del proyecto.
pub async fn health(pool: &PgPool, project_id: Uuid) -> sqlx::Result<(i64, String)> {
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM actions WHERE project_id = $1 AND status = 'pending'",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    let error: Option<String> = sqlx::query_scalar(
        "SELECT error FROM actions WHERE project_id = $1 AND error <> '' \
         AND status IN ('pending', 'failed') ORDER BY id DESC LIMIT 1",
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok((pending, error.unwrap_or_default()))
}

// --- Cursor -----------------------------------------------------------------------

pub async fn cursor(pool: &PgPool) -> sqlx::Result<i64> {
    Ok(sqlx::query_scalar("SELECT step_id FROM cursor")
        .fetch_optional(pool)
        .await?
        .unwrap_or(0))
}

pub async fn set_cursor(pool: &PgPool, step_id: i64) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO cursor (id, step_id) VALUES (true, $1) \
         ON CONFLICT (id) DO UPDATE SET step_id = GREATEST(cursor.step_id, $1)",
    )
    .bind(step_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(super::backoff_seconds(1), 10);
        assert_eq!(super::backoff_seconds(2), 20);
        assert_eq!(super::backoff_seconds(5), 160);
        assert_eq!(super::backoff_seconds(15), 1800);
    }
}
