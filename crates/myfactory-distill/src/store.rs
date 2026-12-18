//! Acceso al esquema `distill`.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExampleRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub module: String,
    pub module_kind: String,
    pub operation: String,
    pub task_id: String,
    pub base_commit: String,
    pub commit: String,
    pub origin: String,
    pub status: String,
    pub status_reason: String,
    pub split: String,
    pub system: String,
    pub input: String,
    pub output: String,
    pub model: String,
    pub cycles: i32,
    pub checks: String,
    pub review: String,
    pub content_hash: String,
    pub created_at: DateTime<Utc>,
}

/// Ejemplo nuevo, ya validado y con su estado y reparto.
#[derive(Debug, Clone)]
pub struct NewExample {
    pub project_id: Uuid,
    pub module: String,
    pub module_kind: String,
    pub operation: String,
    pub task_id: String,
    pub base_commit: String,
    pub commit: String,
    pub origin: String,
    pub status: String,
    pub status_reason: String,
    pub split: String,
    pub system: String,
    pub input: String,
    pub output: String,
    pub model: String,
    pub cycles: i32,
    pub checks: String,
    pub review: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FailureRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub module: String,
    pub operation: String,
    pub task_id: String,
    pub base_commit: String,
    pub model_version_id: Option<Uuid>,
    pub input: String,
    pub output: String,
    pub errors: String,
    pub corrected_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DatasetRow {
    pub id: Uuid,
    pub seq: i32,
    pub example_ids: Vec<Uuid>,
    pub train: i32,
    pub valid: i32,
    pub benchmark: i32,
    pub hash: String,
    pub projects: Vec<Uuid>,
    pub created_at: DateTime<Utc>,
    /// `file` (el fichero entero) o `fn` (una función por ejemplo).
    pub format: String,
}

impl DatasetRow {
    pub fn version(&self) -> String {
        format!("d{:04}", self.seq)
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ModelRow {
    pub id: Uuid,
    pub seq: i32,
    pub dataset_id: Uuid,
    pub dataset_seq: i32,
    pub dataset_format: String,
    pub base_model: String,
    pub trained: bool,
    pub hyperparams: Value,
    pub seed: i64,
    pub adapter_path: String,
    pub mlx_version: String,
    pub status: String,
    pub error: String,
    pub metrics: Value,
    pub created_at: DateTime<Utc>,
    pub activated_at: Option<DateTime<Utc>>,
}

impl ModelRow {
    pub fn version(&self) -> String {
        format!("m{:04}", self.seq)
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct JobRow {
    pub id: Uuid,
    pub kind: String,
    pub status: String,
    pub model_version_id: Option<Uuid>,
    pub payload: Value,
    pub result: Value,
    pub error: String,
    pub worker: String,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

const EXAMPLE_COLS: &str = "id, project_id, module, module_kind, operation, task_id, base_commit, \
    commit, origin, status, status_reason, split, system, input, output, model, cycles, checks, \
    review, content_hash, created_at";

/// Columnas de `examples` sin el texto (listados).
const EXAMPLE_COLS_SHORT: &str = "id, project_id, module, module_kind, operation, task_id, \
    base_commit, commit, origin, status, status_reason, split, '' AS system, '' AS input, \
    '' AS output, model, cycles, checks, review, content_hash, created_at";

const MODEL_COLS: &str = "m.id, m.seq, m.dataset_id, d.seq AS dataset_seq, \
    d.format AS dataset_format, m.base_model, \
    m.trained, m.hyperparams, m.seed, m.adapter_path, m.mlx_version, m.status, m.error, m.metrics, \
    m.created_at, m.activated_at";

const JOB_COLS: &str = "id, kind, status, model_version_id, payload, result, error, worker, \
    created_at, finished_at";

#[derive(Debug, Clone, Default)]
pub struct ExampleFilter {
    pub project_id: Option<Uuid>,
    pub status: Option<String>,
    pub split: Option<String>,
}

#[derive(Clone)]
pub struct Store {
    pub pool: PgPool,
}

impl Store {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Guarda un ejemplo. Si ya hay uno con el mismo contenido, devuelve ese
    /// y `true`.
    pub async fn insert_example(&self, e: &NewExample) -> sqlx::Result<(ExampleRow, bool)> {
        let inserted: Option<ExampleRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO examples (id, project_id, module, module_kind, operation, task_id, \
             base_commit, commit, origin, status, status_reason, split, system, input, output, \
             model, cycles, checks, review, content_hash) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, \
             $18, $19, $20) ON CONFLICT (content_hash) DO NOTHING RETURNING {EXAMPLE_COLS}"
        )))
        .bind(Uuid::now_v7())
        .bind(e.project_id)
        .bind(&e.module)
        .bind(&e.module_kind)
        .bind(&e.operation)
        .bind(&e.task_id)
        .bind(&e.base_commit)
        .bind(&e.commit)
        .bind(&e.origin)
        .bind(&e.status)
        .bind(&e.status_reason)
        .bind(&e.split)
        .bind(&e.system)
        .bind(&e.input)
        .bind(&e.output)
        .bind(&e.model)
        .bind(e.cycles)
        .bind(&e.checks)
        .bind(&e.review)
        .bind(&e.content_hash)
        .fetch_optional(&self.pool)
        .await?;
        match inserted {
            Some(row) => Ok((row, false)),
            None => {
                let row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    "SELECT {EXAMPLE_COLS} FROM examples WHERE content_hash = $1"
                )))
                .bind(&e.content_hash)
                .fetch_one(&self.pool)
                .await?;
                Ok((row, true))
            }
        }
    }

    pub async fn get_example(&self, id: Uuid) -> sqlx::Result<Option<ExampleRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EXAMPLE_COLS} FROM examples WHERE id = $1"
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn list_examples(
        &self,
        f: &ExampleFilter,
        limit: i64,
        offset: i64,
        with_text: bool,
    ) -> sqlx::Result<(Vec<ExampleRow>, i64)> {
        let cols = if with_text {
            EXAMPLE_COLS
        } else {
            EXAMPLE_COLS_SHORT
        };
        let filter = "($1::uuid IS NULL OR project_id = $1) AND ($2::text IS NULL OR status = $2) \
             AND ($3::text IS NULL OR split = $3)";
        let rows = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {cols} FROM examples WHERE {filter} ORDER BY created_at DESC LIMIT $4 OFFSET $5"
        )))
        .bind(f.project_id)
        .bind(&f.status)
        .bind(&f.split)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM examples WHERE {filter}"
        )))
        .bind(f.project_id)
        .bind(&f.status)
        .bind(&f.split)
        .fetch_one(&self.pool)
        .await?;
        Ok((rows, total))
    }

    pub async fn set_example_status(
        &self,
        id: Uuid,
        status: &str,
        reason: &str,
    ) -> sqlx::Result<Option<ExampleRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE examples SET status = $2, status_reason = $3 WHERE id = $1 \
             RETURNING {EXAMPLE_COLS}"
        )))
        .bind(id)
        .bind(status)
        .bind(reason)
        .fetch_optional(&self.pool)
        .await
    }

    /// Ejemplos `candidate` (para el bucle: duplicados y secretos).
    pub async fn candidates(&self, limit: i64) -> sqlx::Result<Vec<ExampleRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EXAMPLE_COLS} FROM examples WHERE status = 'candidate' \
             ORDER BY created_at LIMIT $1"
        )))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Aprobados con la misma salida para la misma operación que otro más
    /// antiguo: el mismo código con otro contexto no enseña nada nuevo.
    pub async fn reject_same_output(&self) -> sqlx::Result<u64> {
        let r = sqlx::query(
            "UPDATE examples e SET status = 'rejected', \
             status_reason = 'duplicate: the same output as another example of the operation' \
             WHERE e.status IN ('candidate', 'approved') AND EXISTS ( \
               SELECT 1 FROM examples o WHERE o.status = 'approved' AND o.id < e.id \
               AND o.project_id = e.project_id AND o.module = e.module \
               AND o.operation = e.operation AND o.output = e.output)",
        )
        .execute(&self.pool)
        .await?;
        Ok(r.rows_affected())
    }

    pub async fn insert_failure(&self, f: &FailureRow) -> sqlx::Result<FailureRow> {
        sqlx::query_as(
            "INSERT INTO failures (id, project_id, module, operation, task_id, base_commit, \
             model_version_id, input, output, errors) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
             RETURNING id, project_id, module, operation, task_id, base_commit, \
             model_version_id, input, output, errors, corrected_by, created_at",
        )
        .bind(f.id)
        .bind(f.project_id)
        .bind(&f.module)
        .bind(&f.operation)
        .bind(&f.task_id)
        .bind(&f.base_commit)
        .bind(f.model_version_id)
        .bind(&f.input)
        .bind(&f.output)
        .bind(&f.errors)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn link_failures(&self, ids: &[Uuid], example: Uuid) -> sqlx::Result<()> {
        sqlx::query("UPDATE failures SET corrected_by = $2 WHERE id = ANY($1)")
            .bind(ids)
            .bind(example)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn list_failures(
        &self,
        project_id: Option<Uuid>,
        limit: i64,
    ) -> sqlx::Result<Vec<FailureRow>> {
        sqlx::query_as(
            "SELECT id, project_id, module, operation, task_id, base_commit, model_version_id, \
             input, output, errors, corrected_by, created_at FROM failures \
             WHERE ($1::uuid IS NULL OR project_id = $1) ORDER BY created_at DESC LIMIT $2",
        )
        .bind(project_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Recuentos por una columna (`status`, `origin`, o `split` de los aprobados).
    pub async fn counts(&self, by: &str) -> sqlx::Result<Vec<(String, i64)>> {
        let sql = match by {
            "status" => "SELECT status, count(*) FROM examples GROUP BY 1 ORDER BY 1",
            "origin" => "SELECT origin, count(*) FROM examples GROUP BY 1 ORDER BY 1",
            _ => {
                "SELECT split, count(*) FROM examples WHERE status = 'approved' GROUP BY 1 ORDER BY 1"
            }
        };
        sqlx::query_as(sql).fetch_all(&self.pool).await
    }

    pub async fn failures_count(&self) -> sqlx::Result<i64> {
        sqlx::query_scalar("SELECT count(*) FROM failures")
            .fetch_one(&self.pool)
            .await
    }

    /// Aprobados que no están en el último dataset.
    pub async fn approved_since_last_dataset(&self) -> sqlx::Result<i64> {
        sqlx::query_scalar(
            "SELECT count(*) FROM examples e WHERE e.status = 'approved' AND NOT EXISTS ( \
               SELECT 1 FROM datasets d WHERE d.seq = (SELECT max(seq) FROM datasets) \
               AND e.id = ANY(d.example_ids))",
        )
        .fetch_one(&self.pool)
        .await
    }

    /// Congela los ejemplos aprobados en un dataset nuevo. Devuelve el
    /// dataset y sus ejemplos (con texto), en orden.
    pub async fn freeze_dataset(
        &self,
        requested_by: &str,
        format: &str,
    ) -> sqlx::Result<(DatasetRow, Vec<ExampleRow>)> {
        let mut tx = self.pool.begin().await?;
        // Un dataset a la vez: el número de versión es consecutivo.
        sqlx::query("LOCK TABLE datasets IN EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        let examples: Vec<ExampleRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EXAMPLE_COLS} FROM examples WHERE status = 'approved' ORDER BY id"
        )))
        .fetch_all(&mut *tx)
        .await?;
        let ids: Vec<Uuid> = examples.iter().map(|e| e.id).collect();
        let count = |s: &str| examples.iter().filter(|e| e.split == s).count() as i32;
        let mut projects: Vec<Uuid> = examples.iter().map(|e| e.project_id).collect();
        projects.sort();
        projects.dedup();
        let id_strings: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        let id_refs: Vec<&str> = id_strings.iter().map(String::as_str).collect();
        let hash = crate::split::sha256_hex(&id_refs);
        let seq: i32 = sqlx::query_scalar("SELECT COALESCE(max(seq), 0) + 1 FROM datasets")
            .fetch_one(&mut *tx)
            .await?;
        let row: DatasetRow = sqlx::query_as(
            "INSERT INTO datasets (id, seq, example_ids, train, valid, benchmark, hash, projects, \
             requested_by, format) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
             RETURNING id, seq, example_ids, train, valid, benchmark, hash, projects, created_at, \
             format",
        )
        .bind(Uuid::now_v7())
        .bind(seq)
        .bind(&ids)
        .bind(count("train"))
        .bind(count("valid"))
        .bind(count("benchmark"))
        .bind(&hash)
        .bind(&projects)
        .bind(requested_by)
        .bind(format)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok((row, examples))
    }

    /// Cuántos ejemplos de cada reparto escribió el dataset (con `fn`, uno
    /// por función: no coinciden con los ejemplos de origen).
    pub async fn set_dataset_counts(
        &self,
        id: Uuid,
        train: i32,
        valid: i32,
        benchmark: i32,
    ) -> sqlx::Result<()> {
        sqlx::query("UPDATE datasets SET train = $2, valid = $3, benchmark = $4 WHERE id = $1")
            .bind(id)
            .bind(train)
            .bind(valid)
            .bind(benchmark)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn get_dataset(&self, id: Option<Uuid>) -> sqlx::Result<Option<DatasetRow>> {
        sqlx::query_as(
            "SELECT id, seq, example_ids, train, valid, benchmark, hash, projects, created_at, \
             format FROM datasets WHERE ($1::uuid IS NULL OR id = $1) ORDER BY seq DESC LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn list_datasets(&self, limit: i64) -> sqlx::Result<Vec<DatasetRow>> {
        sqlx::query_as(
            "SELECT id, seq, example_ids, train, valid, benchmark, hash, projects, created_at, \
             format FROM datasets ORDER BY seq DESC LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Ejemplos de un dataset en un reparto, con texto.
    pub async fn dataset_examples(
        &self,
        dataset: &DatasetRow,
        split: &str,
    ) -> sqlx::Result<Vec<ExampleRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EXAMPLE_COLS} FROM examples WHERE id = ANY($1) AND split = $2 ORDER BY id"
        )))
        .bind(&dataset.example_ids)
        .bind(split)
        .fetch_all(&self.pool)
        .await
    }

    /// Versión nueva del modelo y su trabajo de entrenamiento, juntos.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_model(
        &self,
        dataset: &DatasetRow,
        base_model: &str,
        trained: bool,
        hyperparams: &Value,
        seed: i64,
        requested_by: &str,
        job_payload: impl FnOnce(&str) -> Value,
    ) -> sqlx::Result<ModelRow> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("LOCK TABLE model_versions IN EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        let seq: i32 = sqlx::query_scalar("SELECT COALESCE(max(seq), 0) + 1 FROM model_versions")
            .fetch_one(&mut *tx)
            .await?;
        let id = Uuid::now_v7();
        let version = format!("m{seq:04}");
        let adapter_path = if trained {
            format!("adapters/{version}")
        } else {
            String::new()
        };
        sqlx::query(
            "INSERT INTO model_versions (id, seq, dataset_id, base_model, trained, hyperparams, \
             seed, adapter_path, status, requested_by) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'training', $9)",
        )
        .bind(id)
        .bind(seq)
        .bind(dataset.id)
        .bind(base_model)
        .bind(trained)
        .bind(hyperparams)
        .bind(seed)
        .bind(&adapter_path)
        .bind(requested_by)
        .execute(&mut *tx)
        .await?;
        enqueue_in(&mut tx, "train", Some(id), &job_payload(&version)).await?;
        tx.commit().await?;
        Ok(self.get_model(id).await?.expect("recién creada"))
    }

    pub async fn get_model(&self, id: Uuid) -> sqlx::Result<Option<ModelRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {MODEL_COLS} FROM model_versions m JOIN datasets d ON d.id = m.dataset_id \
             WHERE m.id = $1"
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn active_model(&self) -> sqlx::Result<Option<ModelRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {MODEL_COLS} FROM model_versions m JOIN datasets d ON d.id = m.dataset_id \
             WHERE m.status = 'active'"
        )))
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn list_models(&self, limit: i64) -> sqlx::Result<Vec<ModelRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {MODEL_COLS} FROM model_versions m JOIN datasets d ON d.id = m.dataset_id \
             ORDER BY m.seq DESC LIMIT $1"
        )))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn set_model_status(&self, id: Uuid, status: &str, error: &str) -> sqlx::Result<()> {
        sqlx::query("UPDATE model_versions SET status = $2, error = $3 WHERE id = $1")
            .bind(id)
            .bind(status)
            .bind(error)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Mezcla `patch` en las métricas de una versión.
    pub async fn merge_metrics(&self, id: Uuid, patch: &Value) -> sqlx::Result<()> {
        sqlx::query("UPDATE model_versions SET metrics = metrics || $2 WHERE id = $1")
            .bind(id)
            .bind(patch)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_mlx_version(&self, id: Uuid, v: &str) -> sqlx::Result<()> {
        sqlx::query("UPDATE model_versions SET mlx_version = $2 WHERE id = $1")
            .bind(id)
            .bind(v)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Activa una versión: la que estaba activa vuelve a `evaluated`. Encola
    /// el trabajo `serve` para que el entrenador sirva la nueva.
    pub async fn activate(&self, id: Uuid, serve_payload: &Value) -> sqlx::Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE model_versions SET status = 'evaluated' WHERE status = 'active'")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE model_versions SET status = 'active', activated_at = now() WHERE id = $1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        enqueue_in(&mut tx, "serve", Some(id), serve_payload).await?;
        tx.commit().await
    }

    pub async fn enqueue(
        &self,
        kind: &str,
        model: Option<Uuid>,
        payload: &Value,
    ) -> sqlx::Result<Uuid> {
        let mut tx = self.pool.begin().await?;
        let id = enqueue_in(&mut tx, kind, model, payload).await?;
        tx.commit().await?;
        Ok(id)
    }

    /// El trabajo más antiguo de esos tipos, ya marcado `running`.
    pub async fn claim_job(&self, kinds: &[String], worker: &str) -> sqlx::Result<Option<JobRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE jobs SET status = 'running', started_at = now(), worker = $2 \
             WHERE id = (SELECT id FROM jobs WHERE status = 'queued' AND kind = ANY($1) \
                         ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING {JOB_COLS}"
        )))
        .bind(kinds)
        .bind(worker)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn finish_job(
        &self,
        id: Uuid,
        ok: bool,
        error: &str,
        result: &Value,
    ) -> sqlx::Result<Option<JobRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE jobs SET status = $2, error = $3, result = $4, finished_at = now() \
             WHERE id = $1 AND status = 'running' RETURNING {JOB_COLS}"
        )))
        .bind(id)
        .bind(if ok { "done" } else { "failed" })
        .bind(error)
        .bind(result)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn list_jobs(&self, limit: i64) -> sqlx::Result<Vec<JobRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {JOB_COLS} FROM jobs ORDER BY created_at DESC LIMIT $1"
        )))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// ¿Hay trabajos pendientes o en marcha de esos tipos?
    pub async fn busy(&self, kinds: &[&str]) -> sqlx::Result<bool> {
        let kinds: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE kind = ANY($1) \
             AND status IN ('queued', 'running'))",
        )
        .bind(&kinds)
        .fetch_one(&self.pool)
        .await
    }

    /// Trabajos `running` desde hace más de `minutes`: el que los tenía se
    /// cayó. Vuelven a la cola.
    pub async fn requeue_stale(&self, minutes: i64) -> sqlx::Result<u64> {
        let r = sqlx::query(
            "UPDATE jobs SET status = 'queued', worker = '' WHERE status = 'running' \
             AND started_at < now() - make_interval(mins => $1::int)",
        )
        .bind(minutes as i32)
        .execute(&self.pool)
        .await?;
        Ok(r.rows_affected())
    }
}

async fn enqueue_in(
    tx: &mut sqlx::PgConnection,
    kind: &str,
    model: Option<Uuid>,
    payload: &Value,
) -> sqlx::Result<Uuid> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO jobs (id, kind, status, model_version_id, payload) \
         VALUES ($1, $2, 'queued', $3, $4)",
    )
    .bind(id)
    .bind(kind)
    .bind(model)
    .bind(payload)
    .execute(tx)
    .await?;
    Ok(id)
}
