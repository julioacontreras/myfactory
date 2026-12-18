//! Tablero de tasks: issues de Jira con la etiqueta «to-do» que MyFactory
//! recoge y resuelve de una en una por proyecto.
//!
//! - **Importar** (cada `board_interval`, 10 minutos): por cada proyecto con
//!   tablero y Jira, busca los issues con la etiqueta, los apunta en «To do»
//!   y después les quita la etiqueta. Si no se puede quitar, se reintenta en
//!   la siguiente vuelta sin duplicar la task.
//! - **Ejecutar** (cada `board_tick`): en un proyecto sin task en curso, la
//!   más antigua de «To do» empieza según «Resolve in»:
//!   - internal: un plan de myfactory-code sobre el módulo cuyo nombre es una
//!     etiqueta del issue (o el único módulo con reglas aprobadas), que se
//!     aprueba solo. La task termina con el plan.
//!   - external: la toma myfactory-runner en el host (`ClaimExternalTask`) y
//!     avisa con `FinishBoardTask`. Si deja de dar señales, se bloquea.
//! - De Jira solo se lee el issue y se le quita la etiqueta: no se comenta
//!   ni se mueve. Desde que entra en el tablero, la task vive en MyFactory.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use myfactory_proto::code::v1::{
    ApprovePlanRequest, CreatePlanRequest, GetPlanRequest, Plan, PlanStatus, TaskStatus,
};
use myfactory_proto::memory::v1::ListModulesRequest;
use myfactory_proto::tracking::v1::StepStatus;
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

use crate::jira::{self, JiraError};
use crate::{Ctx, tracker, worker};

/// Etiqueta de Jira de los issues que hay que recoger.
pub const TODO_LABEL: &str = "to-do";

pub const INTERNAL: &str = "internal";
pub const EXTERNAL: &str = "external";

/// Sin señales del runner durante este tiempo, la task se bloquea.
pub const RUNNER_TIMEOUT_SECS: i64 = 15 * 60;

// --- Almacén ----------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub resolve_in: String,
    pub external_path: String,
    pub enabled: bool,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub last_sync_error: String,
}

#[derive(Clone, Debug)]
pub struct TaskRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub issue_key: String,
    pub url: String,
    pub summary: String,
    pub description: String,
    pub labels: Vec<String>,
    pub column: String,
    pub resolve_in: String,
    pub external_path: String,
    pub plan_id: Option<Uuid>,
    pub branch: String,
    pub commit: String,
    pub result: String,
    pub error: String,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// External: el trabajo está en `branch`; solo falta subirlo.
    pub ship_pending: bool,
    /// `task` (issue de Jira) o `release` («Send to production»).
    pub kind: String,
    /// task: cuándo entró en una release.
    pub released_at: Option<DateTime<Utc>>,
}

pub const RELEASE: &str = "release";

const TASK_COLUMNS: &str = "id, project_id, issue_key, url, summary, description, labels, \
     board_column, resolve_in, external_path, plan_id, branch, commit_sha, result, error, \
     created_at, started_at, finished_at, ship_pending, kind, released_at";

fn ts(t: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: t.timestamp(),
        nanos: t.timestamp_subsec_nanos() as i32,
    }
}

impl TaskRow {
    fn from_row(r: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: r.try_get("id")?,
            project_id: r.try_get("project_id")?,
            issue_key: r.try_get("issue_key")?,
            url: r.try_get("url")?,
            summary: r.try_get("summary")?,
            description: r.try_get("description")?,
            labels: r.try_get("labels")?,
            column: r.try_get("board_column")?,
            resolve_in: r.try_get("resolve_in")?,
            external_path: r.try_get("external_path")?,
            plan_id: r.try_get("plan_id")?,
            branch: r.try_get("branch")?,
            commit: r.try_get("commit_sha")?,
            result: r.try_get("result")?,
            error: r.try_get("error")?,
            created_at: r.try_get("created_at")?,
            started_at: r.try_get("started_at")?,
            finished_at: r.try_get("finished_at")?,
            ship_pending: r.try_get("ship_pending")?,
            kind: r.try_get("kind")?,
            released_at: r.try_get("released_at")?,
        })
    }

    pub fn to_proto(&self) -> myfactory_proto::ticket::v1::BoardTask {
        myfactory_proto::ticket::v1::BoardTask {
            id: self.id.to_string(),
            project_id: self.project_id.to_string(),
            issue_key: self.issue_key.clone(),
            url: self.url.clone(),
            summary: self.summary.clone(),
            description: self.description.clone(),
            labels: self.labels.clone(),
            column: self.column.clone(),
            resolve_in: self.resolve_in.clone(),
            external_path: self.external_path.clone(),
            plan_id: self.plan_id.map(|p| p.to_string()).unwrap_or_default(),
            branch: self.branch.clone(),
            commit: self.commit.clone(),
            result: self.result.clone(),
            error: self.error.clone(),
            created_at: Some(ts(self.created_at)),
            started_at: self.started_at.map(ts),
            finished_at: self.finished_at.map(ts),
            ship_pending: self.ship_pending,
            kind: self.kind.clone(),
            released_at: self.released_at.map(ts),
        }
    }
}

pub async fn settings(pool: &PgPool, project_id: Uuid) -> sqlx::Result<Option<Settings>> {
    sqlx::query(
        "SELECT resolve_in, external_path, enabled, last_sync_at, last_sync_error \
         FROM board_settings WHERE project_id = $1",
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    .map(|r| {
        Ok(Settings {
            resolve_in: r.try_get("resolve_in")?,
            external_path: r.try_get("external_path")?,
            enabled: r.try_get("enabled")?,
            last_sync_at: r.try_get("last_sync_at")?,
            last_sync_error: r.try_get("last_sync_error")?,
        })
    })
    .transpose()
}

pub async fn save_settings(
    pool: &PgPool,
    project_id: Uuid,
    resolve_in: &str,
    external_path: &str,
    enabled: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO board_settings (project_id, resolve_in, external_path, enabled) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (project_id) DO UPDATE SET resolve_in = $2, external_path = $3, \
         enabled = $4, updated_at = now()",
    )
    .bind(project_id)
    .bind(resolve_in)
    .bind(external_path)
    .bind(enabled)
    .execute(pool)
    .await?;
    Ok(())
}

async fn set_sync_result(pool: &PgPool, project_id: Uuid, error: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE board_settings SET last_sync_at = now(), last_sync_error = $2 \
         WHERE project_id = $1",
    )
    .bind(project_id)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

async fn enabled_projects(pool: &PgPool) -> sqlx::Result<Vec<(Uuid, String)>> {
    sqlx::query(
        "SELECT project_id, resolve_in FROM board_settings WHERE enabled ORDER BY project_id",
    )
    .fetch_all(pool)
    .await?
    .iter()
    .map(|r| Ok((r.try_get("project_id")?, r.try_get("resolve_in")?)))
    .collect()
}

/// Apunta un issue en «To do» y devuelve su id. Si ya existía y no está en
/// curso, vuelve a «To do» y repite el flujo (la etiqueta se quita otra vez).
/// Si está en curso, no se toca (`None`), pero se quita la etiqueta.
pub async fn insert_found(
    pool: &PgPool,
    project_id: Uuid,
    issue: &jira::FoundIssue,
    url: &str,
) -> sqlx::Result<Option<Uuid>> {
    let labels: Vec<String> = issue
        .labels
        .iter()
        .filter(|l| *l != TODO_LABEL)
        .cloned()
        .collect();
    let row = sqlx::query(
        "INSERT INTO board_tasks (id, project_id, issue_key, url, summary, description, labels)          VALUES ($1, $2, $3, $4, $5, $6, $7)          ON CONFLICT (project_id, issue_key) DO UPDATE SET            label_removed = false,            summary = CASE WHEN board_tasks.board_column = 'doing' THEN board_tasks.summary ELSE EXCLUDED.summary END,            description = CASE WHEN board_tasks.board_column = 'doing' THEN board_tasks.description ELSE EXCLUDED.description END,            labels = CASE WHEN board_tasks.board_column = 'doing' THEN board_tasks.labels ELSE EXCLUDED.labels END,            plan_id = CASE WHEN board_tasks.board_column = 'doing' THEN board_tasks.plan_id ELSE NULL END,            started_at = CASE WHEN board_tasks.board_column = 'doing' THEN board_tasks.started_at ELSE NULL END,            finished_at = CASE WHEN board_tasks.board_column = 'doing' THEN board_tasks.finished_at ELSE NULL END,            heartbeat_at = CASE WHEN board_tasks.board_column = 'doing' THEN board_tasks.heartbeat_at ELSE NULL END,            released_at = CASE WHEN board_tasks.board_column = 'doing' THEN board_tasks.released_at ELSE NULL END,            error = CASE WHEN board_tasks.board_column = 'doing' THEN board_tasks.error ELSE '' END,            result = CASE WHEN board_tasks.board_column = 'doing' THEN board_tasks.result ELSE '' END,            branch = CASE WHEN board_tasks.board_column = 'doing' OR board_tasks.ship_pending THEN board_tasks.branch ELSE '' END,            commit_sha = CASE WHEN board_tasks.board_column = 'doing' OR board_tasks.ship_pending THEN board_tasks.commit_sha ELSE '' END,            board_column = CASE WHEN board_tasks.board_column = 'doing' THEN 'doing' ELSE 'todo' END          RETURNING id, board_column",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(&issue.key)
    .bind(url)
    .bind(&issue.summary)
    .bind(&issue.description)
    .bind(&labels)
    .fetch_one(pool)
    .await?;
    let column: String = row.try_get("board_column")?;
    Ok((column == "todo").then(|| row.try_get("id")).transpose()?)
}

/// Tasks «Done» del proyecto que aún no han ido a producción.
pub async fn unreleased_done(pool: &PgPool, project_id: Uuid) -> sqlx::Result<Vec<TaskRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM board_tasks WHERE project_id = $1 AND kind = 'task' \
         AND board_column = 'done' AND released_at IS NULL ORDER BY finished_at"
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(TaskRow::from_row)
    .collect()
}

/// Hay una release esperando o en curso (una bloqueada no cuenta: se reintenta).
pub async fn release_open(pool: &PgPool, project_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM board_tasks WHERE project_id = $1 AND kind = 'release' \
         AND board_column IN ('todo', 'doing'))",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
}

/// Apunta en «To do» una release con las tasks que lleva.
pub async fn insert_release(
    pool: &PgPool,
    project_id: Uuid,
    tasks: &[TaskRow],
) -> sqlx::Result<Uuid> {
    let id = Uuid::now_v7();
    let key = format!("RELEASE-{}", Utc::now().format("%Y%m%d-%H%M%S"));
    let keys: Vec<&str> = tasks.iter().map(|t| t.issue_key.as_str()).collect();
    let description = tasks
        .iter()
        .map(|t| format!("{}: {}", t.issue_key, t.summary))
        .collect::<Vec<_>>()
        .join("\n");
    sqlx::query(
        "INSERT INTO board_tasks (id, project_id, issue_key, summary, description, kind, labels, \
         label_removed) VALUES ($1, $2, $3, $4, $5, 'release', $6, true)",
    )
    .bind(id)
    .bind(project_id)
    .bind(key)
    .bind(format!("Send to production ({} tasks)", tasks.len()))
    .bind(description)
    .bind(&keys.iter().map(|k| k.to_string()).collect::<Vec<_>>())
    .execute(pool)
    .await?;
    Ok(id)
}

/// La release salió bien: las tasks «Done» que llevaba quedan como enviadas.
async fn mark_released(pool: &PgPool, project_id: Uuid, keys: &[String]) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE board_tasks SET released_at = now() WHERE project_id = $1 AND kind = 'task' \
         AND board_column = 'done' AND released_at IS NULL AND issue_key = ANY($2)",
    )
    .bind(project_id)
    .bind(keys)
    .execute(pool)
    .await?;
    Ok(())
}

/// Issues del proyecto a los que aún hay que quitar la etiqueta.
async fn labels_to_remove(pool: &PgPool, project_id: Uuid) -> sqlx::Result<Vec<(Uuid, String)>> {
    sqlx::query(
        "SELECT id, issue_key FROM board_tasks WHERE project_id = $1 AND NOT label_removed \
         ORDER BY created_at",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|r| Ok((r.try_get("id")?, r.try_get("issue_key")?)))
    .collect()
}

async fn mark_label_removed(pool: &PgPool, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE board_tasks SET label_removed = true WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Tasks del tablero (sin las descartadas), las más antiguas primero.
pub async fn list(pool: &PgPool, project_id: Uuid) -> sqlx::Result<Vec<TaskRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM board_tasks WHERE project_id = $1 \
         AND board_column <> 'discarded' ORDER BY created_at"
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(TaskRow::from_row)
    .collect()
}

pub async fn get(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<TaskRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM board_tasks WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(|r| TaskRow::from_row(&r))
    .transpose()
}

/// Pasa a «Doing» la task más antigua de «To do» del proyecto, si no hay
/// otra en curso. Copia «Resolve in» de los ajustes.
async fn start_next(pool: &PgPool, project_id: Uuid) -> sqlx::Result<Option<TaskRow>> {
    // El índice único de «doing» impide dos a la vez aunque dos vueltas
    // coincidan: la segunda falla y no empieza nada.
    let r = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE board_tasks t SET board_column = 'doing', started_at = now(), \
         heartbeat_at = now(), resolve_in = s.resolve_in, external_path = s.external_path, \
         error = '', result = '' \
         FROM board_settings s \
         WHERE s.project_id = t.project_id AND t.id = ( \
           SELECT id FROM board_tasks WHERE project_id = $1 AND board_column = 'todo' \
           AND NOT EXISTS (SELECT 1 FROM board_tasks d WHERE d.project_id = $1 \
                           AND d.board_column = 'doing') \
           ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
         RETURNING {}",
        TASK_COLUMNS
            .split(", ")
            .map(|c| format!("t.{}", c.trim()))
            .collect::<Vec<_>>()
            .join(", ")
    )))
    .bind(project_id)
    .fetch_optional(pool)
    .await;
    match r {
        Ok(row) => row.map(|r| TaskRow::from_row(&r)).transpose(),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Ok(None),
        Err(e) => Err(e),
    }
}

/// Para myfactory-runner: la task external más antigua de un proyecto con
/// tablero external y sin ninguna en curso.
pub async fn claim_external(pool: &PgPool) -> sqlx::Result<Option<TaskRow>> {
    let projects: Vec<Uuid> = sqlx::query_scalar(
        "SELECT s.project_id FROM board_settings s \
         WHERE s.enabled AND s.resolve_in = 'external' \
         AND EXISTS (SELECT 1 FROM board_tasks t WHERE t.project_id = s.project_id \
                     AND t.board_column = 'todo') \
         AND NOT EXISTS (SELECT 1 FROM board_tasks t WHERE t.project_id = s.project_id \
                         AND t.board_column = 'doing') \
         ORDER BY (SELECT min(created_at) FROM board_tasks t \
                   WHERE t.project_id = s.project_id AND t.board_column = 'todo')",
    )
    .fetch_all(pool)
    .await?;
    for p in projects {
        if let Some(t) = start_next(pool, p).await? {
            return Ok(Some(t));
        }
    }
    Ok(None)
}

async fn doing(pool: &PgPool) -> sqlx::Result<Vec<TaskRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM board_tasks WHERE board_column = 'doing' ORDER BY started_at"
    )))
    .fetch_all(pool)
    .await?
    .iter()
    .map(TaskRow::from_row)
    .collect()
}

/// Tasks external en curso sin señales del runner desde hace `secs`.
async fn stale_external(pool: &PgPool, secs: i64) -> sqlx::Result<Vec<TaskRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM board_tasks WHERE board_column = 'doing' \
         AND resolve_in = 'external' \
         AND heartbeat_at < now() - make_interval(secs => $1::double precision)"
    )))
    .bind(secs as f64)
    .fetch_all(pool)
    .await?
    .iter()
    .map(TaskRow::from_row)
    .collect()
}

async fn set_plan(pool: &PgPool, id: Uuid, plan_id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE board_tasks SET plan_id = $2 WHERE id = $1")
        .bind(id)
        .bind(plan_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn heartbeat(pool: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE board_tasks SET heartbeat_at = now() WHERE id = $1 AND board_column = 'doing'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Cierra una task en curso en «done» o «blocked». Devuelve si estaba en
/// curso (si no, no cambia nada).
async fn close(
    pool: &PgPool,
    id: Uuid,
    column: &str,
    result: &str,
    error: &str,
    branch: &str,
    commit: &str,
) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE board_tasks SET board_column = $2, result = $3, error = $4, branch = $5, \
         commit_sha = $6, finished_at = now() WHERE id = $1 AND board_column = 'doing'",
    )
    .bind(id)
    .bind(column)
    .bind(result)
    .bind(error)
    .bind(branch)
    .bind(commit)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Una task bloqueada vuelve a «To do».
pub async fn requeue(pool: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query(
        // Con la subida pendiente se conserva la rama: el runner la retoma.
        "UPDATE board_tasks SET board_column = 'todo', plan_id = NULL, started_at = NULL, \
         finished_at = NULL, heartbeat_at = NULL, error = '', result = '', \
         branch = CASE WHEN ship_pending THEN branch ELSE '' END, \
         commit_sha = CASE WHEN ship_pending THEN commit_sha ELSE '' END \
         WHERE id = $1 AND board_column = 'blocked'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Apunta si a la task solo le falta subir lo que ya está en su rama.
pub async fn set_ship_pending(pool: &PgPool, id: Uuid, pending: bool) -> sqlx::Result<()> {
    sqlx::query("UPDATE board_tasks SET ship_pending = $2 WHERE id = $1")
        .bind(id)
        .bind(pending)
        .execute(pool)
        .await?;
    Ok(())
}

/// Quita del tablero una task que no está en curso.
pub async fn discard(pool: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE board_tasks SET board_column = 'discarded' WHERE id = $1 \
         AND board_column IN ('todo', 'blocked', 'done')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Si el plan lo creó el tablero (ya tiene su issue en Jira).
/// Líneas que se devuelven de una vez.
const LOG_PAGE: i64 = 1000;
/// Largo máximo de una línea del log.
pub const LOG_LINE_CHARS: usize = 2000;

/// Apunta líneas en el log de la task.
pub async fn append_log(pool: &PgPool, id: Uuid, lines: &[String]) -> sqlx::Result<()> {
    let lines: Vec<String> = lines
        .iter()
        .map(|l| l.trim_end().replace('\0', ""))
        .filter(|l| !l.is_empty())
        .map(|l| l.chars().take(LOG_LINE_CHARS).collect())
        .collect();
    if lines.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO board_task_log (task_id, text) \
         SELECT $1, t FROM unnest($2::text[]) WITH ORDINALITY AS u(t, n) ORDER BY n",
    )
    .bind(id)
    .bind(&lines)
    .execute(pool)
    .await?;
    Ok(())
}

/// Log de la task: con `after`, lo posterior; sin él, las últimas líneas.
pub async fn list_log(
    pool: &PgPool,
    id: Uuid,
    after: i64,
) -> sqlx::Result<Vec<(i64, DateTime<Utc>, String)>> {
    let sql = if after > 0 {
        "SELECT seq, at, text FROM board_task_log WHERE task_id = $1 AND seq > $2 \
         ORDER BY seq LIMIT $3"
    } else {
        "SELECT seq, at, text FROM (SELECT seq, at, text FROM board_task_log \
         WHERE task_id = $1 AND seq > $2 ORDER BY seq DESC LIMIT $3) l ORDER BY seq"
    };
    sqlx::query_as(sql)
        .bind(id)
        .bind(after)
        .bind(LOG_PAGE)
        .fetch_all(pool)
        .await
}

pub async fn is_board_plan(pool: &PgPool, plan_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM board_tasks WHERE plan_id = $1)")
        .bind(plan_id)
        .fetch_one(pool)
        .await
}

// --- Reglas -----------------------------------------------------------------------

/// Módulo candidato a resolver una task internal.
#[derive(Clone, Debug)]
pub struct ModuleChoice {
    pub id: String,
    pub name: String,
    /// Tiene las reglas aprobadas: admite cambios.
    pub changeable: bool,
}

/// Módulo de una task internal: el que se llama como una etiqueta del issue
/// o, sin ninguna, el único que admite cambios.
pub fn pick_module(labels: &[String], modules: &[ModuleChoice]) -> Result<ModuleChoice, String> {
    let named: Vec<&ModuleChoice> = modules
        .iter()
        .filter(|m| {
            labels
                .iter()
                .any(|l| *l == m.name || *l == jira::label(&m.name))
        })
        .collect();
    match named.as_slice() {
        [m] if m.changeable => return Ok((*m).clone()),
        [m] => {
            return Err(format!(
                "module {} does not have its rules approved: approve them in Modules",
                m.name
            ));
        }
        [] => {}
        many => {
            return Err(format!(
                "the issue has labels of several modules ({}): keep only one",
                many.iter()
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    let changeable: Vec<&ModuleChoice> = modules.iter().filter(|m| m.changeable).collect();
    match changeable.as_slice() {
        [m] => Ok((*m).clone()),
        [] => Err("the project has no module with approved rules".into()),
        _ => Err(format!(
            "the module is unknown: add a label with its name to the issue ({})",
            changeable
                .iter()
                .map(|m| m.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Lo que toca hacer con una task internal según su plan.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanOutcome {
    /// Sigue trabajando.
    Wait,
    /// Tareas propuestas: se aprueban todas.
    Approve,
    Done(String),
    Blocked(String),
}

pub fn plan_outcome(plan: &Plan) -> PlanOutcome {
    use TaskStatus::*;
    let stuck: Vec<String> = plan
        .tasks
        .iter()
        .filter(|t| matches!(t.status(), Blocked | Failed | Cancelled))
        .map(|t| {
            let what = match t.status() {
                Blocked => "blocked",
                Failed => "failed",
                _ => "cancelled",
            };
            format!("task {} ({}) {what}", t.seq, t.title)
        })
        .collect();
    match plan.status() {
        PlanStatus::Proposed => {
            if plan.tasks.is_empty() {
                PlanOutcome::Blocked("the planner proposed no task".into())
            } else {
                PlanOutcome::Approve
            }
        }
        PlanStatus::Failed => PlanOutcome::Blocked(if plan.error.is_empty() {
            "the planner failed".into()
        } else {
            format!("the planner failed: {}", plan.error)
        }),
        _ if !stuck.is_empty() => PlanOutcome::Blocked(stuck.join("; ")),
        PlanStatus::Done => {
            let done = plan
                .tasks
                .iter()
                .filter(|t| t.status() == Integrated)
                .count();
            PlanOutcome::Done(format!(
                "Plan {} finished: {done} task(s) integrated into main in module {}",
                plan.id, plan.module_name
            ))
        }
        _ => PlanOutcome::Wait,
    }
}

/// Prompt de la task para el planificador o para Claude Code.
pub fn prompt(t: &TaskRow) -> String {
    let mut s = format!("{}: {}", t.issue_key, t.summary.trim());
    if !t.description.trim().is_empty() {
        s.push_str("\n\n");
        s.push_str(t.description.trim());
    }
    s.chars().take(8000).collect()
}

// --- Bucles -----------------------------------------------------------------------

/// Importa de Jira cada `board_interval` y ejecuta cada `board_tick`.
pub async fn run(ctx: Arc<Ctx>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    let mut last_import: Option<tokio::time::Instant> = None;
    loop {
        if last_import.is_none_or(|t| t.elapsed() >= ctx.config.board_interval) {
            last_import = Some(tokio::time::Instant::now());
            if let Err(e) = import_all(&ctx).await {
                tracing::warn!(error = %e, "could not read the Jira tasks");
            }
        }
        if let Err(e) = tick(&ctx).await {
            tracing::warn!(error = %e, "could not advance the board");
        }
        tokio::select! {
            _ = tokio::time::sleep(ctx.config.board_tick) => {}
            _ = ctx.board_wake.notified() => {}
            _ = shutdown.changed() => return,
        }
    }
}

async fn import_all(ctx: &Ctx) -> sqlx::Result<()> {
    for (project_id, _) in enabled_projects(&ctx.pool).await? {
        import_project(ctx, project_id).await?;
    }
    Ok(())
}

/// Lee de Jira los issues «to-do» del proyecto y les quita la etiqueta.
pub async fn import_project(ctx: &Ctx, project_id: Uuid) -> sqlx::Result<()> {
    let error = match import_from_jira(ctx, project_id).await {
        Ok(n) => {
            if n > 0 {
                tracing::info!(project = %project_id, nuevas = n, "new tasks from Jira");
                ctx.board_wake.notify_one();
            }
            String::new()
        }
        Err(Failure::Db(e)) => return Err(e),
        Err(Failure::Jira(e)) => e,
    };
    set_sync_result(&ctx.pool, project_id, &error).await
}

enum Failure {
    Db(sqlx::Error),
    Jira(String),
}

impl From<sqlx::Error> for Failure {
    fn from(e: sqlx::Error) -> Self {
        Failure::Db(e)
    }
}

impl From<JiraError> for Failure {
    fn from(e: JiraError) -> Self {
        Failure::Jira(e.to_string())
    }
}

async fn import_from_jira(ctx: &Ctx, project_id: Uuid) -> Result<usize, Failure> {
    let Some(cfg) = worker::config(ctx, project_id).await? else {
        return Err(Failure::Jira(
            "the project has no Jira configured (Ticket → Settings)".into(),
        ));
    };
    let mut new = 0;
    for issue in ctx.jira.search_labeled(&cfg, TODO_LABEL).await? {
        let url = jira::issue_url(&cfg, &issue.key);
        if let Some(id) = insert_found(&ctx.pool, project_id, &issue, &url).await? {
            new += 1;
            tracker::record_best_effort(
                &ctx.tracker,
                tracker::step(
                    &project_id.to_string(),
                    &id.to_string(),
                    "board.imported",
                    StepStatus::Succeeded,
                    format!("Task {} picked up from Jira: {}", issue.key, issue.summary),
                ),
            )
            .await;
        }
    }
    // Primero se apunta y después se quita la etiqueta: si falla, la task ya
    // está y la siguiente vuelta lo vuelve a intentar.
    let mut first_error = None;
    for (id, key) in labels_to_remove(&ctx.pool, project_id).await? {
        match ctx.jira.remove_label(&cfg, &key, TODO_LABEL).await {
            Ok(()) => mark_label_removed(&ctx.pool, id).await?,
            Err(e) => {
                tracing::warn!(issue = %key, error = %e, "could not remove the label");
                first_error.get_or_insert(format!("{key}: could not remove the label: {e}"));
            }
        }
    }
    match first_error {
        Some(e) => Err(Failure::Jira(e)),
        None => Ok(new),
    }
}

/// Una vuelta del ejecutor.
pub async fn tick(ctx: &Ctx) -> sqlx::Result<()> {
    // Tasks external sin señales del runner.
    for t in stale_external(&ctx.pool, RUNNER_TIMEOUT_SECS).await? {
        finish(
            ctx,
            &t,
            "blocked",
            "",
            "myfactory-runner stopped sending signals: did it stop? Move it back to To do",
            "",
            "",
        )
        .await?;
    }
    // Las internal en curso siguen a su plan.
    for t in doing(&ctx.pool).await? {
        if t.resolve_in == INTERNAL {
            follow_plan(ctx, &t).await?;
        }
    }
    // Empezar la siguiente internal de cada proyecto libre.
    for (project_id, resolve_in) in enabled_projects(&ctx.pool).await? {
        if resolve_in != INTERNAL {
            continue;
        }
        if let Some(t) = start_next(&ctx.pool, project_id).await? {
            started(ctx, &t).await;
            start_internal(ctx, &t).await?;
        }
    }
    Ok(())
}

/// Apunta en Tracking que la task empezó. A Jira no se le dice nada: desde
/// que entra en el tablero, la task vive en MyFactory.
pub async fn started(ctx: &Ctx, t: &TaskRow) {
    let how = if t.resolve_in == EXTERNAL {
        format!("with Claude Code in {}", t.external_path)
    } else {
        "with a myfactory-code plan".to_owned()
    };
    record(
        ctx,
        t,
        "board.started",
        StepStatus::Progress,
        format!("{} in progress {how}", t.issue_key),
    )
    .await;
    notify(ctx, t, "doing", "").await;
}

async fn start_internal(ctx: &Ctx, t: &TaskRow) -> sqlx::Result<()> {
    let module = match internal_module(ctx, t).await {
        Ok(m) => m,
        Err(e) => return finish(ctx, t, "blocked", "", &e, "", "").await,
    };
    let plan = ctx
        .code
        .clone()
        .create_plan(CreatePlanRequest {
            project_id: t.project_id.to_string(),
            requested_by: format!("Jira ({})", t.issue_key),
            module_id: module.id.clone(),
            request: prompt(t),
        })
        .await;
    match plan {
        Ok(p) => {
            let p = p.into_inner();
            match Uuid::parse_str(&p.id) {
                Ok(id) => set_plan(&ctx.pool, t.id, id).await,
                Err(_) => {
                    finish(
                        ctx,
                        t,
                        "blocked",
                        "",
                        "myfactory-code did not return the plan",
                        "",
                        "",
                    )
                    .await
                }
            }
        }
        Err(s) => {
            let e = format!("myfactory-code could not create the plan: {}", s.message());
            finish(ctx, t, "blocked", "", &e, "", "").await
        }
    }
}

async fn internal_module(ctx: &Ctx, t: &TaskRow) -> Result<ModuleChoice, String> {
    let modules = ctx
        .memory
        .modules
        .clone()
        .list_modules(ListModulesRequest {
            project_id: t.project_id.to_string(),
        })
        .await
        .map_err(|s| format!("myfactory-memory: {}", s.message()))?
        .into_inner()
        .modules;
    let choices: Vec<ModuleChoice> = modules
        .into_iter()
        .filter(|m| !m.imported)
        .map(|m| ModuleChoice {
            changeable: !m.rules_commit.is_empty(),
            id: m.id,
            name: m.name,
        })
        .collect();
    pick_module(&t.labels, &choices)
}

async fn follow_plan(ctx: &Ctx, t: &TaskRow) -> sqlx::Result<()> {
    let Some(plan_id) = t.plan_id else {
        // Se cortó entre empezar y crear el plan: se crea ahora.
        return start_internal(ctx, t).await;
    };
    let plan = match ctx
        .code
        .clone()
        .get_plan(GetPlanRequest {
            plan_id: plan_id.to_string(),
        })
        .await
    {
        Ok(p) => p.into_inner(),
        Err(s) if s.code() == tonic::Code::NotFound => {
            return finish(
                ctx,
                t,
                "blocked",
                "",
                "the myfactory-code plan no longer exists",
                "",
                "",
            )
            .await;
        }
        Err(s) => {
            tracing::warn!(task = %t.issue_key, error = %s.message(), "myfactory-code is not responding");
            return Ok(());
        }
    };
    match plan_outcome(&plan) {
        PlanOutcome::Wait => Ok(()),
        PlanOutcome::Approve => {
            if let Err(s) = ctx
                .code
                .clone()
                .approve_plan(ApprovePlanRequest {
                    plan_id: plan.id.clone(),
                    approved_seqs: Vec::new(),
                    approved_by: format!("Jira ({})", t.issue_key),
                    max_cycles: Default::default(),
                })
                .await
            {
                let e = format!("could not approve the plan: {}", s.message());
                return finish(ctx, t, "blocked", "", &e, "", "").await;
            }
            Ok(())
        }
        PlanOutcome::Done(summary) => finish(ctx, t, "done", &summary, "", "", "").await,
        PlanOutcome::Blocked(reason) => finish(ctx, t, "blocked", "", &reason, "", "").await,
    }
}

/// Cierra la task en curso y lo apunta en Tracking (Jira no se toca).
pub async fn finish(
    ctx: &Ctx,
    t: &TaskRow,
    column: &str,
    result: &str,
    error: &str,
    branch: &str,
    commit: &str,
) -> sqlx::Result<()> {
    if !close(&ctx.pool, t.id, column, result, error, branch, commit).await? {
        return Ok(());
    }
    if t.kind == RELEASE && column == "done" {
        mark_released(&ctx.pool, t.project_id, &t.labels).await?;
    }
    let (status, message) = if column == "done" {
        (StepStatus::Succeeded, format!("{} resolved", t.issue_key))
    } else {
        (
            StepStatus::Failed,
            format!("{} blocked: {error}", t.issue_key),
        )
    };
    record(ctx, t, &format!("board.{column}"), status, message).await;
    notify(
        ctx,
        t,
        column,
        if column == "done" { result } else { error },
    )
    .await;
    ctx.board_wake.notify_one();
    Ok(())
}

/// Avisa al grupo de Telegram del proyecto, si tiene uno. Un fallo solo se
/// apunta en el log.
async fn notify(ctx: &Ctx, t: &TaskRow, column: &str, detail: &str) {
    let cfg = match worker::telegram_config(ctx, t.project_id).await {
        Ok(Some(cfg)) => cfg,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(task = %t.issue_key, error = %e, "Telegram misconfigured");
            return;
        }
    };
    let text = crate::telegram::message(&t.issue_key, &t.summary, &t.url, column, detail);
    if let Err(e) = ctx.telegram.send(&cfg, &text).await {
        tracing::warn!(task = %t.issue_key, error = %e, "could not notify via Telegram");
    }
}

async fn record(ctx: &Ctx, t: &TaskRow, action: &str, status: StepStatus, message: String) {
    if let Err(e) = append_log(&ctx.pool, t.id, std::slice::from_ref(&message)).await {
        tracing::warn!(task = %t.issue_key, error = %e, "could not write to the log");
    }
    let mut step = tracker::step(
        &t.project_id.to_string(),
        &t.id.to_string(),
        action,
        status,
        message,
    );
    step.details = myfactory_rpc::json::json_to_struct(&serde_json::json!({
        "issue_key": t.issue_key,
        "resolve_in": t.resolve_in,
        "plan_id": t.plan_id.map(|p| p.to_string()).unwrap_or_default(),
    }));
    tracker::record_best_effort(&ctx.tracker, step).await;
}

/// Espera entre vueltas del ejecutor por defecto.
pub fn tick_default() -> Duration {
    Duration::from_secs(10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myfactory_proto::code::v1::Task;

    fn m(name: &str, changeable: bool) -> ModuleChoice {
        ModuleChoice {
            id: format!("id-{name}"),
            name: name.into(),
            changeable,
        }
    }

    #[test]
    fn module_from_labels() {
        let mods = [m("web", true), m("pagos", true), m("viejo", false)];
        let l = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(pick_module(&l(&["web"]), &mods).unwrap().name, "web");
        assert!(
            pick_module(&l(&["web", "pagos"]), &mods)
                .unwrap_err()
                .contains("several")
        );
        assert!(
            pick_module(&l(&["viejo"]), &mods)
                .unwrap_err()
                .contains("rules")
        );
        assert!(
            pick_module(&l(&["otra"]), &mods)
                .unwrap_err()
                .contains("label")
        );
        // Un solo módulo que admite cambios: no hace falta etiqueta.
        assert_eq!(
            pick_module(&[], &[m("web", true), m("viejo", false)])
                .unwrap()
                .name,
            "web"
        );
        assert!(pick_module(&[], &[]).is_err());
        // Etiqueta de Jira de un módulo con espacios.
        assert_eq!(
            pick_module(&l(&["mi-módulo"]), &[m("mi módulo", true), m("b", true)])
                .unwrap()
                .name,
            "mi módulo"
        );
    }

    fn plan(status: PlanStatus, tasks: &[TaskStatus]) -> Plan {
        Plan {
            id: "p1".into(),
            status: status as i32,
            module_name: "web".into(),
            tasks: tasks
                .iter()
                .enumerate()
                .map(|(i, s)| Task {
                    seq: i as i32 + 1,
                    title: format!("t{i}"),
                    status: *s as i32,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn plan_outcomes() {
        use TaskStatus::*;
        assert_eq!(
            plan_outcome(&plan(PlanStatus::Planning, &[])),
            PlanOutcome::Wait
        );
        assert_eq!(
            plan_outcome(&plan(PlanStatus::Proposed, &[Proposed])),
            PlanOutcome::Approve
        );
        assert!(matches!(
            plan_outcome(&plan(PlanStatus::Proposed, &[])),
            PlanOutcome::Blocked(_)
        ));
        assert_eq!(
            plan_outcome(&plan(PlanStatus::Running, &[Integrated, Running])),
            PlanOutcome::Wait
        );
        assert!(matches!(
            plan_outcome(&plan(PlanStatus::Running, &[Integrated, Blocked])),
            PlanOutcome::Blocked(r) if r.contains("task 2")
        ));
        assert!(matches!(
            plan_outcome(&plan(PlanStatus::Done, &[Integrated, Integrated])),
            PlanOutcome::Done(s) if s.contains("2 task")
        ));
        assert!(matches!(
            plan_outcome(&plan(PlanStatus::Failed, &[])),
            PlanOutcome::Blocked(_)
        ));
    }
}

/// Instrucciones por repositorio del proyecto (pestaña Repo), por nombre.
pub async fn repo_instructions(
    pool: &PgPool,
    project_id: Uuid,
) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query(
        "SELECT repo, instructions FROM repo_instructions WHERE project_id = $1 ORDER BY repo",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|r| Ok((r.try_get("repo")?, r.try_get("instructions")?)))
    .collect()
}

pub async fn set_repo_instruction(
    pool: &PgPool,
    project_id: Uuid,
    repo: &str,
    instructions: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO repo_instructions (project_id, repo, instructions) VALUES ($1, $2, $3) \
         ON CONFLICT (project_id, repo) DO UPDATE SET instructions = $3, updated_at = now()",
    )
    .bind(project_id)
    .bind(repo)
    .bind(instructions)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_repo_instruction(
    pool: &PgPool,
    project_id: Uuid,
    repo: &str,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM repo_instructions WHERE project_id = $1 AND repo = $2")
        .bind(project_id)
        .bind(repo)
        .execute(pool)
        .await?;
    Ok(())
}
