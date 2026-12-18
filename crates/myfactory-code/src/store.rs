//! Cola de planes y tareas (esquema `code`).

use chrono::{DateTime, Utc};
use myfactory_proto::code::v1::{Plan, PlanStatus, Task, TaskStatus};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

pub fn timestamp(t: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: t.timestamp(),
        nanos: t.timestamp_subsec_nanos() as i32,
    }
}

#[derive(Clone, Debug)]
pub struct PlanRow {
    pub id: Uuid,
    pub project_id: Uuid,
    /// `None` en los planes anteriores a los módulos.
    pub module_id: Option<Uuid>,
    /// Nombre del módulo: también es su carpeta ('' si no hay módulo).
    pub module_name: String,
    pub module_analysis: Option<serde_json::Value>,
    /// frontend, api o service ('' en los planes anteriores).
    pub module_kind: String,
    /// Commit de las reglas aprobadas del módulo ('' si no se escribe desde
    /// reglas).
    pub rules_commit: String,
    pub status: String,
    pub error: String,
    pub base_commit: String,
    pub requested_by: String,
    pub plan_markdown: String,
    pub llm_settings: serde_json::Value,
    pub cost_micros: i64,
    pub tokens_read: i64,
    pub tokens_written: i64,
    pub planning_ms: i64,
    /// Cambio pedido con un prompt ('' = el plan completo del módulo).
    pub request: String,
    /// En una api, los endpoints elegidos cuando se planificó.
    pub endpoints: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

const PLAN_COLUMNS: &str = "id, project_id, module_id, module_name, module_analysis, status, \
    error, base_commit, requested_by, plan_markdown, llm_settings, cost_micros, created_at, \
    updated_at, module_kind, rules_commit, tokens_read, tokens_written, planning_ms, request, endpoints";

impl PlanRow {
    fn from_row(r: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: r.try_get("id")?,
            project_id: r.try_get("project_id")?,
            module_id: r.try_get("module_id")?,
            module_name: r.try_get("module_name")?,
            module_analysis: r.try_get("module_analysis")?,
            module_kind: r.try_get("module_kind")?,
            rules_commit: r.try_get("rules_commit")?,
            status: r.try_get("status")?,
            error: r.try_get("error")?,
            base_commit: r.try_get("base_commit")?,
            requested_by: r.try_get("requested_by")?,
            plan_markdown: r.try_get("plan_markdown")?,
            llm_settings: r.try_get("llm_settings")?,
            cost_micros: r.try_get("cost_micros")?,
            tokens_read: r.try_get("tokens_read")?,
            tokens_written: r.try_get("tokens_written")?,
            planning_ms: r.try_get("planning_ms")?,
            request: r.try_get("request")?,
            endpoints: r.try_get("endpoints")?,
            created_at: r.try_get("created_at")?,
            updated_at: r.try_get("updated_at")?,
        })
    }

    pub fn to_proto(&self, tasks: Vec<Task>) -> Plan {
        let task_cost: i64 = tasks.iter().map(|t| t.cost_micros_usd).sum();
        let task_read: i64 = tasks.iter().map(|t| t.tokens_read).sum();
        let task_written: i64 = tasks.iter().map(|t| t.tokens_written).sum();
        Plan {
            id: self.id.to_string(),
            project_id: self.project_id.to_string(),
            status: match self.status.as_str() {
                "planning" => PlanStatus::Planning,
                "proposed" => PlanStatus::Proposed,
                "running" => PlanStatus::Running,
                "done" => PlanStatus::Done,
                "failed" => PlanStatus::Failed,
                "paused" => PlanStatus::Paused,
                _ => PlanStatus::Unspecified,
            } as i32,
            error: self.error.clone(),
            base_commit: self.base_commit.clone(),
            requested_by: self.requested_by.clone(),
            cost_micros_usd: self.cost_micros + task_cost,
            tokens_read: self.tokens_read + task_read,
            tokens_written: self.tokens_written + task_written,
            planning_ms: self.planning_ms,
            default_cycles: myfactory_llm::settings::LlmSettings::from_json(&self.llm_settings)
                .map(|s| s.limits.cycles_per_task as i32)
                .unwrap_or(0),
            tasks,
            created_at: Some(timestamp(self.created_at)),
            updated_at: Some(timestamp(self.updated_at)),
            module_id: self.module_id.map(|m| m.to_string()).unwrap_or_default(),
            module_name: self.module_name.clone(),
            request: self.request.clone(),
            endpoints: self.endpoints.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct TaskRow {
    pub id: Uuid,
    pub plan_id: Uuid,
    pub project_id: Uuid,
    pub seq: i32,
    pub title: String,
    pub description: String,
    pub files: Vec<String>,
    pub acceptance: Vec<String>,
    pub complexity: String,
    pub depends_on: Vec<i32>,
    pub status: String,
    pub status_reason: String,
    pub cycles: i32,
    /// Ciclos que puede gastar (0 = el límite del proyecto).
    pub max_cycles: i32,
    pub profile: String,
    pub model: String,
    pub cost_micros: i64,
    pub tokens_read: i64,
    pub tokens_written: i64,
    pub times: StageTimes,
    pub extra_budget_micros: i64,
    pub commit: String,
    pub changed_paths: Vec<String>,
    pub cancel_requested: bool,
    /// Se va a quebrar en subtareas (ver [`split`]).
    pub split_requested: bool,
    /// Indicación de la persona sobre cómo quebrarla.
    pub split_hint: String,
    /// seq de la tarea de la que sale, si es una subtarea.
    pub split_from: Option<i32>,
    /// El Student programó algún ciclo.
    pub student_tried: bool,
    /// Perfil elegido a mano para programarla (vacío = el de los ajustes).
    pub profile_override: String,
    /// El trabajo del Student en modo supervisado, si lo hubo.
    pub student_review: Option<StudentReviewRow>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

const TASK_COLUMNS: &str = "id, plan_id, project_id, seq, title, description, files, acceptance, \
    complexity, depends_on, status, status_reason, cycles, profile, model, cost_micros, \
    extra_budget_micros, commit, changed_paths, cancel_requested, started_at, finished_at, \
    tokens_read, tokens_written, program_ms, checks_ms, review_ms, integrate_ms, max_cycles, \
    split_requested, split_hint, split_from, student_tried, profile_override, student_review";

fn strings(v: serde_json::Value) -> Vec<String> {
    serde_json::from_value(v).unwrap_or_default()
}

pub fn task_status(s: &str) -> TaskStatus {
    match s {
        "proposed" => TaskStatus::Proposed,
        "queued" => TaskStatus::Queued,
        "running" => TaskStatus::Running,
        "verifying" => TaskStatus::Verifying,
        "integrated" => TaskStatus::Integrated,
        "blocked" => TaskStatus::Blocked,
        "failed" => TaskStatus::Failed,
        "cancelled" => TaskStatus::Cancelled,
        "skipped" => TaskStatus::Skipped,
        "split" => TaskStatus::Split,
        "awaiting_review" => TaskStatus::AwaitingReview,
        _ => TaskStatus::Unspecified,
    }
}

impl TaskRow {
    fn from_row(r: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: r.try_get("id")?,
            plan_id: r.try_get("plan_id")?,
            project_id: r.try_get("project_id")?,
            seq: r.try_get("seq")?,
            title: r.try_get("title")?,
            description: r.try_get("description")?,
            files: strings(r.try_get("files")?),
            acceptance: strings(r.try_get("acceptance")?),
            complexity: r.try_get("complexity")?,
            depends_on: r.try_get("depends_on")?,
            status: r.try_get("status")?,
            status_reason: r.try_get("status_reason")?,
            cycles: r.try_get("cycles")?,
            max_cycles: r.try_get("max_cycles")?,
            profile_override: r.try_get("profile_override")?,
            profile: r.try_get("profile")?,
            model: r.try_get("model")?,
            cost_micros: r.try_get("cost_micros")?,
            tokens_read: r.try_get("tokens_read")?,
            tokens_written: r.try_get("tokens_written")?,
            times: StageTimes {
                program_ms: r.try_get("program_ms")?,
                checks_ms: r.try_get("checks_ms")?,
                review_ms: r.try_get("review_ms")?,
                integrate_ms: r.try_get("integrate_ms")?,
            },
            extra_budget_micros: r.try_get("extra_budget_micros")?,
            commit: r.try_get("commit")?,
            changed_paths: strings(r.try_get("changed_paths")?),
            cancel_requested: r.try_get("cancel_requested")?,
            split_requested: r.try_get("split_requested")?,
            split_hint: r.try_get("split_hint")?,
            split_from: r.try_get("split_from")?,
            student_tried: r.try_get("student_tried")?,
            student_review: r
                .try_get::<Option<serde_json::Value>, _>("student_review")?
                .and_then(|v| serde_json::from_value(v).ok()),
            started_at: r.try_get("started_at")?,
            finished_at: r.try_get("finished_at")?,
        })
    }

    pub fn to_proto(&self) -> Task {
        Task {
            id: self.id.to_string(),
            plan_id: self.plan_id.to_string(),
            seq: self.seq,
            title: self.title.clone(),
            description: self.description.clone(),
            files: self.files.clone(),
            acceptance_criteria: self.acceptance.clone(),
            complexity: self.complexity.clone(),
            depends_on: self.depends_on.clone(),
            status: task_status(&self.status) as i32,
            status_reason: self.status_reason.clone(),
            cycles: self.cycles,
            max_cycles: self.max_cycles,
            profile_override: self.profile_override.clone(),
            profile: self.profile.clone(),
            model: self.model.clone(),
            cost_micros_usd: self.cost_micros,
            tokens_read: self.tokens_read,
            tokens_written: self.tokens_written,
            program_ms: self.times.program_ms,
            checks_ms: self.times.checks_ms,
            review_ms: self.times.review_ms,
            integrate_ms: self.times.integrate_ms,
            commit: self.commit.clone(),
            changed_paths: self.changed_paths.clone(),
            split_requested: self.split_requested,
            split_from: self.split_from.unwrap_or(0),
            student_tried: self.student_tried,
            student_review: self.student_review.as_ref().map(StudentReviewRow::to_proto),
            started_at: self.started_at.map(timestamp),
            finished_at: self.finished_at.map(timestamp),
        }
    }
}

/// El trabajo del Student en modo supervisado (columna `student_review`).
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct StudentReviewRow {
    /// El fichero que escribió y su contenido completo: aprobar es escribirlo
    /// sobre main, comprobar e integrar, sin IA.
    pub path: String,
    pub content: String,
    pub diff: String,
    /// El veredicto del revisor.
    pub review: String,
    pub version: String,
    /// Vacío mientras espera; `approved` o `rejected`.
    #[serde(default)]
    pub decision: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub decided_by: String,
}

impl StudentReviewRow {
    pub fn to_proto(&self) -> myfactory_proto::code::v1::StudentReview {
        myfactory_proto::code::v1::StudentReview {
            path: self.path.clone(),
            diff: self.diff.clone(),
            review: self.review.clone(),
            version: self.version.clone(),
            decision: self.decision.clone(),
            note: self.note.clone(),
            decided_by: self.decided_by.clone(),
        }
    }

    pub fn approved(&self) -> bool {
        self.decision == "approved"
    }
}

/// El Student pasó el verificador en modo supervisado: la tarea espera a una
/// persona con su trabajo guardado.
pub async fn await_review(pool: &PgPool, id: Uuid, review: &StudentReviewRow) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tasks SET status = 'awaiting_review', \
         status_reason = 'The Student passed the verifier: waiting for your review', \
         student_review = $2 WHERE id = $1",
    )
    .bind(id)
    .bind(serde_json::to_value(review).unwrap_or_default())
    .execute(pool)
    .await?;
    Ok(())
}

/// La persona decide sobre el trabajo del Student: la tarea vuelve a la cola
/// con la decisión guardada. `false` si no estaba esperando revisión.
pub async fn decide_student(
    pool: &PgPool,
    id: Uuid,
    approve: bool,
    note: &str,
    by: &str,
) -> sqlx::Result<bool> {
    let (decision, reason) = if approve {
        (
            "approved",
            "Student approved: checking it on main and integrating",
        )
    } else {
        ("rejected", "Student rejected: Claude programs it")
    };
    let r = sqlx::query(
        "UPDATE tasks SET status = 'queued', status_reason = $5, queued_at = now(), \
         student_review = student_review || jsonb_build_object('decision', $2::text, \
                                                                'note', $3::text, 'decided_by', $4::text) \
         WHERE id = $1 AND status = 'awaiting_review' AND student_review IS NOT NULL",
    )
    .bind(id)
    .bind(decision)
    .bind(note)
    .bind(by)
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Lo aprobado del Student ya no pasa sobre el main de ahora: se olvida la
/// aprobación y la tarea sigue como rechazada (la programa Claude).
pub async fn student_stale(pool: &PgPool, id: Uuid, why: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tasks SET student_review = student_review || \
         jsonb_build_object('decision', 'rejected', 'note', $2::text) WHERE id = $1",
    )
    .bind(id)
    .bind(why)
    .execute(pool)
    .await?;
    Ok(())
}

/// Tiempo de cada etapa de una tarea, sumando sus ciclos (milisegundos).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StageTimes {
    pub program_ms: i64,
    pub checks_ms: i64,
    pub review_ms: i64,
    pub integrate_ms: i64,
}

/// Etapa de una tarea, para sumarle tiempo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Program,
    Checks,
    Review,
    Integrate,
}

impl Stage {
    fn column(self) -> &'static str {
        match self {
            Stage::Program => "program_ms",
            Stage::Checks => "checks_ms",
            Stage::Review => "review_ms",
            Stage::Integrate => "integrate_ms",
        }
    }
}

/// Suma lo que tardó una etapa de la tarea.
pub async fn add_stage_time(pool: &PgPool, id: Uuid, stage: Stage, ms: i64) -> sqlx::Result<()> {
    let col = stage.column();
    // Solo se interpola el nombre de la columna, que es una constante.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE tasks SET {col} = {col} + $2 WHERE id = $1"
    )))
    .bind(id)
    .bind(ms)
    .execute(pool)
    .await?;
    Ok(())
}

/// Guarda lo que tardó la planificación.
pub async fn set_planning_time(pool: &PgPool, id: Uuid, ms: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE plans SET planning_ms = $2 WHERE id = $1")
        .bind(id)
        .bind(ms)
        .execute(pool)
        .await?;
    Ok(())
}

/// Coste y tokens de una llamada al modelo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Used {
    pub micros: i64,
    pub tokens_read: i64,
    pub tokens_written: i64,
}

impl Used {
    pub fn of(u: &myfactory_llm::Usage) -> Self {
        Self {
            micros: u.cost_micros_usd as i64,
            tokens_read: u.tokens_read() as i64,
            tokens_written: u.output_tokens as i64,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.micros == 0 && self.tokens_read == 0 && self.tokens_written == 0
    }
}

// --- Planes -------------------------------------------------------------------

/// Módulo para el que se planifica.
pub struct PlanModule<'a> {
    pub id: Uuid,
    pub name: &'a str,
    pub analysis: Option<&'a serde_json::Value>,
    pub kind: &'a str,
    pub rules_commit: &'a str,
}

/// De qué sale el plan: el plan escrito del módulo y, si es un cambio pedido
/// con un prompt, ese cambio.
pub struct PlanSource<'a> {
    pub plan_markdown: &'a str,
    /// '' = el plan completo del módulo.
    pub request: &'a str,
}

/// Encola un plan. Si el módulo ya tiene uno planificándose, devuelve ese.
pub async fn create_plan(
    pool: &PgPool,
    project_id: Uuid,
    module: &PlanModule<'_>,
    requested_by: &str,
    source: &PlanSource<'_>,
    base_commit: &str,
    llm_settings: &serde_json::Value,
) -> sqlx::Result<(PlanRow, bool)> {
    let inserted = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO plans (id, project_id, status, requested_by, plan_markdown, base_commit, \
         llm_settings, module_id, module_name, module_analysis, module_kind, rules_commit, request) \
         VALUES ($1, $2, 'planning', $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
         ON CONFLICT (module_id) WHERE status = 'planning' DO NOTHING RETURNING {PLAN_COLUMNS}"
    )))
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(requested_by)
    .bind(source.plan_markdown)
    .bind(base_commit)
    .bind(llm_settings)
    .bind(module.id)
    .bind(module.name)
    .bind(module.analysis)
    .bind(module.kind)
    .bind(module.rules_commit)
    .bind(source.request)
    .fetch_optional(pool)
    .await?;
    if let Some(r) = inserted {
        return Ok((PlanRow::from_row(&r)?, true));
    }
    let r = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {PLAN_COLUMNS} FROM plans WHERE module_id = $1 AND status = 'planning'"
    )))
    .bind(module.id)
    .fetch_one(pool)
    .await?;
    Ok((PlanRow::from_row(&r)?, false))
}

/// Último plan del módulo que no ha terminado (propuesto, en marcha o pausado) y sus
/// tareas sin integrar.
pub async fn module_unfinished_plan(
    pool: &PgPool,
    module_id: Uuid,
) -> sqlx::Result<Option<(String, i64)>> {
    sqlx::query_as(
        "SELECT p.status, (SELECT count(*) FROM tasks t WHERE t.plan_id = p.id \
           AND t.status NOT IN ('integrated', 'cancelled', 'skipped')) \
         FROM plans p WHERE p.module_id = $1 AND p.status IN ('proposed', 'running', 'paused') \
         ORDER BY p.created_at DESC LIMIT 1",
    )
    .bind(module_id)
    .fetch_optional(pool)
    .await
}

/// Si el módulo tiene algún plan terminado (ya tiene código).
pub async fn module_has_done_plan(pool: &PgPool, module_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM plans WHERE module_id = $1 AND status = 'done')",
    )
    .bind(module_id)
    .fetch_one(pool)
    .await
}

/// Endpoints elegidos cuando se planificó (una api).
pub async fn set_plan_endpoints(pool: &PgPool, id: Uuid, endpoints: &[String]) -> sqlx::Result<()> {
    sqlx::query("UPDATE plans SET endpoints = $2 WHERE id = $1")
        .bind(id)
        .bind(endpoints)
        .execute(pool)
        .await?;
    Ok(())
}

/// Endpoints ya implementados en el módulo: los de sus otros planes en
/// marcha o terminados.
pub async fn implemented_endpoints(
    pool: &PgPool,
    module_id: Uuid,
    except: Uuid,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT DISTINCT unnest(endpoints) FROM plans \
         WHERE module_id = $1 AND id <> $2 AND status IN ('running', 'done')",
    )
    .bind(module_id)
    .bind(except)
    .fetch_all(pool)
    .await
}

/// Nombre actual del módulo del plan (cambia si se renombra).
pub async fn set_plan_module_name(pool: &PgPool, id: Uuid, name: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE plans SET module_name = $2 WHERE id = $1")
        .bind(id)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_plan(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<PlanRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {PLAN_COLUMNS} FROM plans WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(|r| PlanRow::from_row(&r))
    .transpose()
}

/// Planes del proyecto, o solo los de un módulo.
pub async fn list_plans(
    pool: &PgPool,
    project_id: Uuid,
    module_id: Option<Uuid>,
    limit: i64,
) -> sqlx::Result<Vec<PlanRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {PLAN_COLUMNS} FROM plans WHERE project_id = $1 \
         AND ($3::uuid IS NULL OR module_id = $3) ORDER BY created_at DESC LIMIT $2"
    )))
    .bind(project_id)
    .bind(limit)
    .bind(module_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(PlanRow::from_row)
    .collect()
}

/// El siguiente plan por planificar (el más antiguo). No lo bloquea: hay un
/// solo trabajador de planes por instancia.
pub async fn next_planning(pool: &PgPool, skip: &[Uuid]) -> sqlx::Result<Option<PlanRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {PLAN_COLUMNS} FROM plans WHERE status = 'planning' AND NOT (id = ANY($1)) \
         ORDER BY created_at LIMIT 1"
    )))
    .bind(skip)
    .fetch_optional(pool)
    .await?
    .map(|r| PlanRow::from_row(&r))
    .transpose()
}

pub async fn set_plan_status(
    pool: &PgPool,
    id: Uuid,
    status: &str,
    error: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE plans SET status = $2, error = $3, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(status)
        .bind(error)
        .execute(pool)
        .await?;
    Ok(())
}

/// Suma el coste y los tokens de una llamada al plan.
pub async fn add_plan_cost(pool: &PgPool, id: Uuid, used: Used) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE plans SET cost_micros = cost_micros + $2, tokens_read = tokens_read + $3, \
         tokens_written = tokens_written + $4, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(used.micros)
    .bind(used.tokens_read)
    .bind(used.tokens_written)
    .execute(pool)
    .await?;
    Ok(())
}

/// Tarea propuesta por el planificador.
#[derive(Debug, Clone)]
pub struct NewTask {
    pub seq: i32,
    pub title: String,
    pub description: String,
    pub files: Vec<String>,
    pub acceptance: Vec<String>,
    pub complexity: String,
    pub depends_on: Vec<i32>,
}

/// Guarda las tareas propuestas y deja el plan en `proposed`.
pub async fn propose(pool: &PgPool, plan: &PlanRow, tasks: &[NewTask]) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    for t in tasks {
        sqlx::query(
            "INSERT INTO tasks (id, plan_id, project_id, seq, title, description, files, acceptance, \
             complexity, depends_on, status) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'proposed')",
        )
        .bind(Uuid::now_v7())
        .bind(plan.id)
        .bind(plan.project_id)
        .bind(t.seq)
        .bind(&t.title)
        .bind(&t.description)
        .bind(serde_json::json!(t.files))
        .bind(serde_json::json!(t.acceptance))
        .bind(&t.complexity)
        .bind(&t.depends_on)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE plans SET status = 'proposed', updated_at = now() WHERE id = $1")
        .bind(plan.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

/// Aprueba las tareas (`seqs` vacío = todas) y omite el resto.
pub async fn approve(
    pool: &PgPool,
    plan_id: Uuid,
    seqs: &[i32],
    max_cycles: &std::collections::HashMap<i32, i32>,
) -> sqlx::Result<u64> {
    let mut tx = pool.begin().await?;
    for (seq, cycles) in max_cycles {
        sqlx::query(
            "UPDATE tasks SET max_cycles = $3 WHERE plan_id = $1 AND seq = $2 AND status = 'proposed'",
        )
        .bind(plan_id)
        .bind(seq)
        .bind(cycles)
        .execute(&mut *tx)
        .await?;
    }
    let approved = sqlx::query(
        "UPDATE tasks SET status = 'queued', queued_at = now() \
         WHERE plan_id = $1 AND status = 'proposed' AND (cardinality($2::int[]) = 0 OR seq = ANY($2))",
    )
    .bind(plan_id)
    .bind(seqs)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query("UPDATE tasks SET status = 'skipped' WHERE plan_id = $1 AND status = 'proposed'")
        .bind(plan_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE plans SET status = 'running', updated_at = now() WHERE id = $1")
        .bind(plan_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(approved)
}

// --- Tareas -------------------------------------------------------------------

pub async fn tasks_of(pool: &PgPool, plan_id: Uuid) -> sqlx::Result<Vec<TaskRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM tasks WHERE plan_id = $1 ORDER BY seq"
    )))
    .bind(plan_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(TaskRow::from_row)
    .collect()
}

/// Tareas integradas de los planes desde reglas de un proyecto, con su plan.
pub async fn integrated_from_rules(
    pool: &PgPool,
    project_id: Uuid,
) -> sqlx::Result<Vec<(PlanRow, TaskRow)>> {
    let plans: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM plans WHERE project_id = $1 AND rules_commit <> '' ORDER BY created_at",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::new();
    for id in plans {
        let Some(plan) = get_plan(pool, id).await? else {
            continue;
        };
        for t in tasks_of(pool, id).await? {
            if t.status == "integrated" && !t.commit.is_empty() {
                out.push((plan.clone(), t));
            }
        }
    }
    Ok(out)
}

pub async fn get_task(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<TaskRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM tasks WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .map(|r| TaskRow::from_row(&r))
    .transpose()
}

/// Tareas en cola cuyas dependencias ya están integradas, por orden de llegada.
/// Las de un plan pausado esperan a que se reanude.
pub async fn ready_tasks(pool: &PgPool, limit: i64) -> sqlx::Result<Vec<TaskRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM tasks t WHERE status = 'queued' AND NOT t.split_requested \
         AND NOT EXISTS (SELECT 1 FROM plans p WHERE p.id = t.plan_id AND p.status = 'paused') \
         AND NOT EXISTS ( \
           SELECT 1 FROM tasks d WHERE d.plan_id = t.plan_id AND d.seq = ANY(t.depends_on) \
           AND d.status <> 'integrated') \
         ORDER BY queued_at, seq LIMIT $1"
    )))
    .bind(limit)
    .fetch_all(pool)
    .await?
    .iter()
    .map(TaskRow::from_row)
    .collect()
}

/// Tareas en marcha (para no lanzar a la vez dos que tocan los mismos ficheros).
pub async fn active_tasks(pool: &PgPool) -> sqlx::Result<Vec<TaskRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM tasks WHERE status IN ('running', 'verifying')"
    )))
    .fetch_all(pool)
    .await?
    .iter()
    .map(TaskRow::from_row)
    .collect()
}

/// Los trabajos que pueden tener ahora una copia en el sandbox: las tareas
/// en marcha y los planes que comprueban su base al planificar.
pub async fn sandbox_jobs(pool: &PgPool) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM tasks WHERE status IN ('running', 'verifying') \
         UNION SELECT id FROM plans WHERE status = 'planning'",
    )
    .fetch_all(pool)
    .await
}

/// Pasa una tarea de la cola a en marcha. `false` si otro ya la tomó.
pub async fn start_task(pool: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE tasks SET status = 'running', started_at = now(), finished_at = NULL, \
         status_reason = '' WHERE id = $1 AND status = 'queued'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

pub async fn set_task_status(
    pool: &PgPool,
    id: Uuid,
    status: &str,
    reason: &str,
) -> sqlx::Result<()> {
    let finished = matches!(
        status,
        "integrated" | "blocked" | "failed" | "cancelled" | "skipped" | "split"
    );
    sqlx::query(
        "UPDATE tasks SET status = $2, status_reason = $3, \
         finished_at = CASE WHEN $4 THEN now() ELSE finished_at END WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(reason)
    .bind(finished)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_task_model(
    pool: &PgPool,
    id: Uuid,
    profile: &str,
    model: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE tasks SET profile = $2, model = $3 WHERE id = $1")
        .bind(id)
        .bind(profile)
        .bind(model)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_student_tried(pool: &PgPool, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE tasks SET student_tried = true WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_task_cycles(pool: &PgPool, id: Uuid, cycles: i32) -> sqlx::Result<()> {
    sqlx::query("UPDATE tasks SET cycles = $2 WHERE id = $1")
        .bind(id)
        .bind(cycles)
        .execute(pool)
        .await?;
    Ok(())
}

/// Suma el coste y los tokens de una llamada a la tarea.
pub async fn add_task_cost(pool: &PgPool, id: Uuid, used: Used) -> sqlx::Result<i64> {
    let r = sqlx::query(
        "UPDATE tasks SET cost_micros = cost_micros + $2, tokens_read = tokens_read + $3, \
         tokens_written = tokens_written + $4 WHERE id = $1 RETURNING cost_micros",
    )
    .bind(id)
    .bind(used.micros)
    .bind(used.tokens_read)
    .bind(used.tokens_written)
    .fetch_one(pool)
    .await?;
    r.try_get("cost_micros")
}

pub async fn integrated(
    pool: &PgPool,
    id: Uuid,
    commit: &str,
    changed: &[String],
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tasks SET status = 'integrated', status_reason = '', commit = $2, \
         changed_paths = $3, finished_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(commit)
    .bind(serde_json::json!(changed))
    .execute(pool)
    .await?;
    Ok(())
}

/// La tarea ya estaba hecha: cuenta como integrada, sin commit propio.
pub async fn already_done(pool: &PgPool, id: Uuid, reason: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tasks SET status = 'integrated', status_reason = $2, commit = '', \
         changed_paths = '[]'::jsonb, finished_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(())
}

/// Principio del motivo de espera que guardaban las versiones anteriores
/// (en español): las filas de instalaciones existentes se siguen reconociendo.
const LEGACY_WAITING: &str = "esperando recursos";

/// El motivo por el que esperan las tareas de la cola (p. ej. «esperando
/// recursos: …»); vacío cuando ya no esperan. `start_task` lo borra al
/// arrancar cada una.
pub async fn set_waiting_reason(
    pool: &PgPool,
    ids: &[Uuid],
    reason: &str,
    prefix: &str,
) -> sqlx::Result<()> {
    // `waiting_since` se queda en la primera vez que esperó: las cifras del
    // motivo cambian, pero la espera sigue siendo la misma.
    sqlx::query(
        "UPDATE tasks SET status_reason = $2, \
         waiting_since = CASE WHEN starts_with(status_reason, $3) \
                                   OR starts_with(status_reason, $4) \
                              THEN COALESCE(waiting_since, now()) ELSE now() END \
         WHERE id = ANY($1) AND status = 'queued' AND status_reason IS DISTINCT FROM $2",
    )
    .bind(ids)
    .bind(reason)
    .bind(prefix)
    .bind(LEGACY_WAITING)
    .execute(pool)
    .await?;
    Ok(())
}

/// Tareas de la cola esperando recursos: cuántas, desde cuándo la primera y
/// el motivo de esa.
pub async fn waiting_tasks(
    pool: &PgPool,
    prefix: &str,
) -> sqlx::Result<(i64, Option<DateTime<Utc>>, String)> {
    let row = sqlx::query(
        "SELECT count(*) AS n, min(waiting_since) AS since, \
                (array_agg(status_reason ORDER BY waiting_since))[1] AS reason \
         FROM tasks WHERE status = 'queued' \
           AND (starts_with(status_reason, $1) OR starts_with(status_reason, $2))",
    )
    .bind(prefix)
    .bind(LEGACY_WAITING)
    .fetch_one(pool)
    .await?;
    Ok((
        row.get("n"),
        row.get("since"),
        row.get::<Option<String>, _>("reason").unwrap_or_default(),
    ))
}

/// Una tarea bloqueada por la máquina, no por su código.
#[derive(Clone, Debug)]
pub struct BlockedByMachine {
    pub id: Uuid,
    pub plan_id: Uuid,
    pub project_id: Uuid,
    pub seq: i32,
    pub title: String,
    pub reason: String,
    pub blocked_at: Option<DateTime<Utc>>,
}

/// Tareas bloqueadas en las últimas `hours` horas con un motivo que contiene
/// alguno de `markers` (sin memoria, el sandbox caído), la más reciente
/// primero.
pub async fn blocked_by_machine(
    pool: &PgPool,
    markers: &[&str],
    hours: i32,
) -> sqlx::Result<Vec<BlockedByMachine>> {
    let markers: Vec<String> = markers.iter().map(|m| (*m).to_owned()).collect();
    let rows = sqlx::query(
        "SELECT id, plan_id, project_id, seq, title, status_reason, finished_at FROM tasks \
         WHERE status = 'blocked' AND finished_at > now() - make_interval(hours => $2) \
           AND EXISTS (SELECT 1 FROM unnest($1::text[]) m WHERE strpos(status_reason, m) > 0) \
         ORDER BY finished_at DESC LIMIT 20",
    )
    .bind(&markers)
    .bind(hours)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| BlockedByMachine {
            id: r.get("id"),
            plan_id: r.get("plan_id"),
            project_id: r.get("project_id"),
            seq: r.get("seq"),
            title: r.get("title"),
            reason: r.get("status_reason"),
            blocked_at: r.get("finished_at"),
        })
        .collect())
}

/// Quita «esperando recursos» de las tareas de la cola cuando ya hay sitio
/// (sin tocar otros motivos, como un conflicto al integrar).
pub async fn clear_waiting_reason(pool: &PgPool, prefix: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tasks SET status_reason = '', waiting_since = NULL WHERE status = 'queued' \
         AND (starts_with(status_reason, $1) OR starts_with(status_reason, $2))",
    )
    .bind(prefix)
    .bind(LEGACY_WAITING)
    .execute(pool)
    .await?;
    Ok(())
}

/// Vuelve a encolar (conflicto al integrar, o reintento pedido).
pub async fn requeue(
    pool: &PgPool,
    id: Uuid,
    reason: &str,
    extra_budget_micros: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tasks SET status = 'queued', status_reason = $2, queued_at = now(), \
         cancel_requested = false, extra_budget_micros = extra_budget_micros + $3, finished_at = NULL \
         WHERE id = $1",
    )
    .bind(id)
    .bind(reason)
    .bind(extra_budget_micros)
    .execute(pool)
    .await?;
    Ok(())
}

/// Ciclos que puede gastar una tarea (al reintentarla).
pub async fn set_max_cycles(pool: &PgPool, id: Uuid, cycles: i32) -> sqlx::Result<()> {
    sqlx::query("UPDATE tasks SET max_cycles = $2 WHERE id = $1")
        .bind(id)
        .bind(cycles)
        .execute(pool)
        .await?;
    Ok(())
}

/// Perfil elegido a mano para programar una tarea (vacío = el de los ajustes).
pub async fn set_profile_override(pool: &PgPool, id: Uuid, profile: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE tasks SET profile_override = $2 WHERE id = $1")
        .bind(id)
        .bind(profile)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn profile_override(pool: &PgPool, id: Uuid) -> sqlx::Result<String> {
    sqlx::query_scalar("SELECT profile_override FROM tasks WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
}

/// Los ciclos elegidos para una tarea; `None` si usa el límite del proyecto.
pub async fn max_cycles(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<i32>> {
    let n: i32 = sqlx::query_scalar("SELECT max_cycles FROM tasks WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok((n > 0).then_some(n))
}

/// Pide cancelar: si estaba pendiente o en cola, queda cancelada ya; si
/// está en marcha, el trabajador la para en el siguiente turno.
pub async fn request_cancel(pool: &PgPool, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tasks SET status = 'cancelled', finished_at = now(), status_reason = 'Cancelada' \
         WHERE id = $1 AND status IN ('proposed', 'queued')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    sqlx::query(
        "UPDATE tasks SET cancel_requested = true WHERE id = $1 AND status IN ('running', 'verifying')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn cancel_requested(pool: &PgPool, id: Uuid) -> sqlx::Result<bool> {
    sqlx::query("SELECT cancel_requested FROM tasks WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await?
        .try_get("cancel_requested")
}

// --- Quebrar ---------------------------------------------------------------------

/// Estados en los que se puede pedir quebrar una tarea.
pub const SPLITTABLE: &[&str] = &[
    "proposed",
    "queued",
    "running",
    "verifying",
    "blocked",
    "failed",
    "cancelled",
    "skipped",
];

/// Pide quebrar una tarea: queda marcada (no se despacha) y, si está en
/// marcha, se le pide que pare. El runner la quiebra cuando está parada.
/// `false` si su estado no lo permite o ya estaba pedido.
pub async fn request_split(pool: &PgPool, id: Uuid, hint: &str) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE tasks SET split_requested = true, split_hint = $2, \
         cancel_requested = cancel_requested OR status IN ('running', 'verifying') \
         WHERE id = $1 AND NOT split_requested AND status = ANY($3)",
    )
    .bind(id)
    .bind(hint)
    .bind(SPLITTABLE)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// La siguiente tarea por quebrar que ya está parada.
pub async fn next_split(pool: &PgPool, skip: &[Uuid]) -> sqlx::Result<Option<TaskRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM tasks WHERE split_requested \
         AND status NOT IN ('running', 'verifying') AND NOT (id = ANY($1)) \
         ORDER BY finished_at NULLS FIRST, seq LIMIT 1"
    )))
    .bind(skip)
    .fetch_optional(pool)
    .await?
    .map(|r| TaskRow::from_row(&r))
    .transpose()
}

/// No se quiebra: se quita la marca y se dice por qué.
pub async fn clear_split(pool: &PgPool, id: Uuid, reason: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE tasks SET split_requested = false, split_hint = '', cancel_requested = false, \
         status_reason = $2 WHERE id = $1",
    )
    .bind(id)
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(())
}

/// Numera las subtareas a partir de `base`: sus dependencias entre ellas
/// pasan a los seqs nuevos y todas heredan las de la original (`parent_deps`).
/// Devuelve las subtareas y las «hojas» (las que ninguna otra subtarea
/// espera), de las que pasan a depender las que esperaban a la original.
pub fn layout_split(parent_deps: &[i32], base: i32, subs: &[NewTask]) -> (Vec<NewTask>, Vec<i32>) {
    let new_seq = |local: i32| base + local - 1;
    let tasks: Vec<NewTask> = subs
        .iter()
        .map(|t| {
            let mut deps: Vec<i32> = parent_deps.to_vec();
            for d in &t.depends_on {
                let d = new_seq(*d);
                if !deps.contains(&d) {
                    deps.push(d);
                }
            }
            NewTask {
                seq: new_seq(t.seq),
                depends_on: deps,
                ..t.clone()
            }
        })
        .collect();
    let leaves = subs
        .iter()
        .filter(|t| !subs.iter().any(|o| o.depends_on.contains(&t.seq)))
        .map(|t| new_seq(t.seq))
        .collect();
    (tasks, leaves)
}

/// Quiebra `parent` en `subs` (numeradas 1..n, como las da el planificador):
/// las subtareas se añaden al final del plan, las tareas que dependían de la
/// original pasan a depender de las hojas y la original queda en `split`.
/// Las subtareas quedan propuestas si el plan está pendiente de aprobación,
/// omitidas si la original lo estaba y, si no, en cola. Devuelve los seqs
/// nuevos; `None` si la tarea ya no está para quebrar.
pub async fn split(
    pool: &PgPool,
    parent: &TaskRow,
    subs: &[NewTask],
) -> sqlx::Result<Option<Vec<i32>>> {
    let mut tx = pool.begin().await?;
    let plan_status: String =
        sqlx::query_scalar("SELECT status FROM plans WHERE id = $1 FOR UPDATE")
            .bind(parent.plan_id)
            .fetch_one(&mut *tx)
            .await?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM tasks WHERE id = $1 AND split_requested \
         AND status NOT IN ('running', 'verifying', 'integrated', 'split') FOR UPDATE",
    )
    .bind(parent.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(status) = status else {
        return Ok(None);
    };
    let last: i32 = sqlx::query_scalar(
        "SELECT seq FROM tasks WHERE plan_id = $1 ORDER BY seq DESC LIMIT 1 FOR UPDATE",
    )
    .bind(parent.plan_id)
    .fetch_one(&mut *tx)
    .await?;
    let (tasks, leaves) = layout_split(&parent.depends_on, last + 1, subs);
    let new_status = if plan_status == "proposed" {
        "proposed"
    } else if status == "skipped" {
        "skipped"
    } else {
        "queued"
    };
    for t in &tasks {
        sqlx::query(
            "INSERT INTO tasks (id, plan_id, project_id, seq, title, description, files, acceptance, \
             complexity, depends_on, status, max_cycles, split_from, queued_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, \
             CASE WHEN $11 = 'queued' THEN now() END)",
        )
        .bind(Uuid::now_v7())
        .bind(parent.plan_id)
        .bind(parent.project_id)
        .bind(t.seq)
        .bind(&t.title)
        .bind(&t.description)
        .bind(serde_json::json!(t.files))
        .bind(serde_json::json!(t.acceptance))
        .bind(&t.complexity)
        .bind(&t.depends_on)
        .bind(new_status)
        .bind(parent.max_cycles)
        .bind(parent.seq)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "UPDATE tasks SET depends_on = array_remove(depends_on, $2) || $3::int[] \
         WHERE plan_id = $1 AND $2 = ANY(depends_on) AND id <> $4 AND status <> 'integrated'",
    )
    .bind(parent.plan_id)
    .bind(parent.seq)
    .bind(&leaves)
    .bind(parent.id)
    .execute(&mut *tx)
    .await?;
    let seqs: Vec<i32> = tasks.iter().map(|t| t.seq).collect();
    sqlx::query(
        "UPDATE tasks SET status = 'split', status_reason = $2, split_requested = false, \
         cancel_requested = false, finished_at = now() WHERE id = $1",
    )
    .bind(parent.id)
    .bind(format!(
        "Split into tasks {}",
        seqs.iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
    .execute(&mut *tx)
    .await?;
    if new_status == "queued" {
        sqlx::query(
            "UPDATE plans SET status = 'running', updated_at = now() WHERE id = $1 AND status = 'done'",
        )
        .bind(parent.plan_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Some(seqs))
}

/// Gasto total del proyecto en myfactory-code (planificador y tareas).
pub async fn project_spend(pool: &PgPool, project_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query(
        "SELECT COALESCE((SELECT SUM(cost_micros) FROM plans WHERE project_id = $1), 0)::bigint \
         + COALESCE((SELECT SUM(cost_micros) FROM tasks WHERE project_id = $1), 0)::bigint AS total",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?
    .try_get("total")
}

/// Cierra los planes aprobados (en marcha o pausados) que ya no tienen tareas
/// pendientes. Devuelve los que cerró.
pub async fn finish_plans(pool: &PgPool) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "UPDATE plans p SET status = 'done', updated_at = now() WHERE status IN ('running', 'paused') \
         AND NOT EXISTS (SELECT 1 FROM tasks t WHERE t.plan_id = p.id \
                         AND (t.status IN ('queued', 'running', 'verifying', 'awaiting_review') \
                              OR t.split_requested)) \
         RETURNING id",
    )
    .fetch_all(pool)
    .await
}

/// El último plan terminado de cada módulo.
pub async fn latest_done_plans(pool: &PgPool) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM (SELECT DISTINCT ON (module_id) id, module_id FROM plans \
         WHERE status = 'done' AND module_id IS NOT NULL \
         ORDER BY module_id, updated_at DESC) last",
    )
    .fetch_all(pool)
    .await
}

/// Para un plan: lo devuelve a «propuesto». Las tareas sin integrar vuelven
/// a estar pendientes de aprobación; a las que están en marcha se les pide
/// que paren (vuelven al soltarlas el runner, ver [`back_if_stopped`]).
/// Devuelve (las que vuelven ya, las que se están parando); `None` si el
/// plan no está en marcha, pausado ni terminado.
pub async fn stop_plan(pool: &PgPool, plan_id: Uuid) -> sqlx::Result<Option<(u64, u64)>> {
    let mut tx = pool.begin().await?;
    let plan = sqlx::query(
        "UPDATE plans SET status = 'proposed', updated_at = now() \
         WHERE id = $1 AND status IN ('running', 'paused', 'done')",
    )
    .bind(plan_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if plan == 0 {
        return Ok(None);
    }
    let back = sqlx::query(
        "UPDATE tasks SET status = 'proposed', status_reason = '', cancel_requested = false \
         WHERE plan_id = $1 AND status IN ('queued', 'skipped', 'blocked', 'failed', 'cancelled')",
    )
    .bind(plan_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let stopping = sqlx::query(
        "UPDATE tasks SET cancel_requested = true \
         WHERE plan_id = $1 AND status IN ('running', 'verifying')",
    )
    .bind(plan_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(Some((back, stopping)))
}

/// Pausa un plan en marcha: el runner deja de despachar sus tareas en cola
/// (ver [`ready_tasks`]); las que están en marcha terminan. `false` si no
/// estaba en marcha.
pub async fn pause_plan(pool: &PgPool, plan_id: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE plans SET status = 'paused', updated_at = now() WHERE id = $1 AND status = 'running'",
    )
    .bind(plan_id)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Reanuda un plan pausado: su cola vuelve a despacharse. `false` si no
/// estaba pausado.
pub async fn resume_plan(pool: &PgPool, plan_id: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE plans SET status = 'running', updated_at = now() WHERE id = $1 AND status = 'paused'",
    )
    .bind(plan_id)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Una tarea que el runner acaba de soltar sin integrar vuelve a estar
/// pendiente si su plan se paró mientras tanto.
pub async fn back_if_stopped(pool: &PgPool, task_id: Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE tasks t SET status = 'proposed', status_reason = '', cancel_requested = false, \
         finished_at = COALESCE(t.finished_at, now()) \
         WHERE t.id = $1 AND t.status IN ('cancelled', 'blocked', 'failed', 'queued') \
         AND EXISTS (SELECT 1 FROM plans p WHERE p.id = t.plan_id AND p.status = 'proposed')",
    )
    .bind(task_id)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// Al arrancar: lo que estaba en marcha vuelve a la cola (o, si su plan se
/// paró, a estar pendiente de aprobación).
pub async fn recover(pool: &PgPool) -> sqlx::Result<u64> {
    sqlx::query(
        "UPDATE tasks t SET status = 'proposed', status_reason = '', cancel_requested = false, \
         finished_at = now() \
         WHERE t.status IN ('running', 'verifying') \
         AND EXISTS (SELECT 1 FROM plans p WHERE p.id = t.plan_id AND p.status = 'proposed')",
    )
    .execute(pool)
    .await?;
    let t = sqlx::query(
        "UPDATE tasks SET status = 'queued', queued_at = now(), \
         status_reason = 'Resumed after restarting the service' \
         WHERE status IN ('running', 'verifying')",
    )
    .execute(pool)
    .await?
    .rows_affected();
    Ok(t)
}

/// Vuelve a poner un plan en marcha (al reintentar una de sus tareas).
pub async fn reopen_plan(pool: &PgPool, plan_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE plans SET status = 'running', updated_at = now() WHERE id = $1 AND status = 'done'",
    )
    .bind(plan_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(seq: i32, deps: &[i32]) -> NewTask {
        NewTask {
            seq,
            title: format!("t{seq}"),
            description: String::new(),
            files: vec![],
            acceptance: vec![],
            complexity: "low".into(),
            depends_on: deps.to_vec(),
        }
    }

    #[test]
    fn layout_split_renumbers_and_inherits_dependencies() {
        // 1 y 2 en paralelo, 3 espera a las dos; la original esperaba a la 4.
        let subs = [sub(1, &[]), sub(2, &[]), sub(3, &[1, 2])];
        let (tasks, leaves) = layout_split(&[4], 11, &subs);
        let seqs: Vec<i32> = tasks.iter().map(|t| t.seq).collect();
        assert_eq!(seqs, [11, 12, 13]);
        assert_eq!(tasks[0].depends_on, [4]);
        assert_eq!(tasks[1].depends_on, [4]);
        assert_eq!(tasks[2].depends_on, [4, 11, 12]);
        assert_eq!(leaves, [13]);
    }

    #[test]
    fn layout_split_independent_subtasks_are_all_leaves() {
        let (tasks, leaves) = layout_split(&[], 5, &[sub(1, &[]), sub(2, &[])]);
        assert!(tasks.iter().all(|t| t.depends_on.is_empty()));
        assert_eq!(leaves, [5, 6]);
    }
}
