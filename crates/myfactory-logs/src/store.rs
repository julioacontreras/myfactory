//! Acceso a las tablas `log_lines` y `collections` del esquema `logs`.

use chrono::{DateTime, Utc};
use myfactory_proto::logs::v1::{Collection, LogLine, LogSource};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, QueryBuilder, Row, postgres::PgRow};
use uuid::Uuid;

use crate::parse::{LEVELS, Parsed, rank};

const COLUMNS: &str = "id, project_id, module_id, module, source, source_id, container, ts, \
    level, tracking_id, operation, message, fields";

/// De dónde viene un lote.
#[derive(Clone, Debug)]
pub struct Origin {
    pub project_id: Uuid,
    pub module_id: Option<Uuid>,
    pub module: String,
    pub source: LogSource,
    pub source_id: String,
    pub container: String,
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub project_id: Option<Uuid>,
    pub module_id: Option<Uuid>,
    pub source: Option<LogSource>,
    pub source_id: Option<String>,
    pub tracking_id: Option<String>,
    pub min_level: Option<String>,
    pub text: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
}

pub fn source_to_db(s: LogSource) -> &'static str {
    match s {
        LogSource::Deploy => "deploy",
        _ => "validation",
    }
}

fn source_from_db(s: &str) -> LogSource {
    match s {
        "deploy" => LogSource::Deploy,
        _ => LogSource::Validation,
    }
}

pub fn ts(t: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: t.timestamp(),
        nanos: t.timestamp_subsec_nanos() as i32,
    }
}

fn row_to_line(r: &PgRow) -> sqlx::Result<LogLine> {
    let source: String = r.try_get("source")?;
    let module_id: Option<Uuid> = r.try_get("module_id")?;
    let fields: serde_json::Value = r.try_get("fields")?;
    Ok(LogLine {
        id: r.try_get("id")?,
        project_id: r.try_get::<Uuid, _>("project_id")?.to_string(),
        module_id: module_id.map(|m| m.to_string()).unwrap_or_default(),
        module: r.try_get("module")?,
        source: source_from_db(&source) as i32,
        source_id: r.try_get("source_id")?,
        container: r.try_get("container")?,
        ts: Some(ts(r.try_get("ts")?)),
        level: r.try_get("level")?,
        tracking_id: r
            .try_get::<Option<String>, _>("tracking_id")?
            .unwrap_or_default(),
        message: r.try_get("message")?,
        fields_json: fields.to_string(),
        operation: r
            .try_get::<Option<String>, _>("operation")?
            .unwrap_or_default(),
    })
}

fn push_filter(q: &mut QueryBuilder<Postgres>, f: &Filter) {
    if let Some(p) = f.project_id {
        q.push(" AND project_id = ").push_bind(p);
    }
    if let Some(m) = f.module_id {
        q.push(" AND module_id = ").push_bind(m);
    }
    if let Some(s) = f.source {
        q.push(" AND source = ").push_bind(source_to_db(s));
    }
    if let Some(s) = &f.source_id {
        q.push(" AND source_id = ").push_bind(s.clone());
    }
    if let Some(t) = &f.tracking_id {
        q.push(" AND tracking_id = ").push_bind(t.clone());
    }
    if let Some(l) = &f.min_level {
        let allowed: Vec<String> = LEVELS[..=rank(l)].iter().map(|s| s.to_string()).collect();
        q.push(" AND level = ANY(").push_bind(allowed).push(")");
    }
    if let Some(t) = &f.text {
        let like = format!(
            "%{}%",
            t.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        q.push(" AND (message ILIKE ")
            .push_bind(like.clone())
            .push(" OR fields::text ILIKE ")
            .push_bind(like)
            .push(")");
    }
    if let Some(s) = f.since {
        q.push(" AND ts >= ").push_bind(s);
    }
    if let Some(u) = f.until {
        q.push(" AND ts <= ").push_bind(u);
    }
}

#[derive(Clone)]
pub struct Store {
    pool: PgPool,
}

impl Store {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Guarda las líneas de un lote; devuelve las guardadas (sin las que ya
    /// estaban), en orden.
    pub async fn insert(
        &self,
        origin: &Origin,
        lines: &[(String, Parsed)],
    ) -> sqlx::Result<Vec<LogLine>> {
        let mut out = Vec::new();
        let mut tx = self.pool.begin().await?;
        for (raw, p) in lines {
            let hash = format!("{:x}", Sha256::digest(raw.as_bytes()));
            let container = p
                .container
                .clone()
                .unwrap_or_else(|| origin.container.clone());
            let row = sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO log_lines (project_id, module_id, module, source, source_id, container, \
                 ts, level, tracking_id, operation, message, fields, line_hash, raw) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
                 ON CONFLICT DO NOTHING RETURNING {COLUMNS}"
            )))
            .bind(origin.project_id)
            .bind(origin.module_id)
            .bind(&origin.module)
            .bind(source_to_db(origin.source))
            .bind(&origin.source_id)
            .bind(&container)
            .bind(p.ts)
            .bind(&p.level)
            .bind(&p.tracking_id)
            .bind(&p.operation)
            .bind(&p.message)
            .bind(&p.fields)
            .bind(hash)
            .bind(raw)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(r) = row {
                out.push(row_to_line(&r)?);
            }
        }
        tx.commit().await?;
        Ok(out)
    }

    /// Las líneas tal cual llegaron de un módulo desde `since` (incluida), de
    /// la más antigua a la más reciente, `limit` como mucho. Para `export`.
    pub async fn raw_since(
        &self,
        project_id: Uuid,
        module_id: Uuid,
        since: DateTime<Utc>,
        limit: i64,
    ) -> sqlx::Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT raw FROM log_lines WHERE project_id = $1 AND module_id = $2 AND ts >= $3 \
             AND raw IS NOT NULL ORDER BY ts, id LIMIT $4",
        )
        .bind(project_id)
        .bind(module_id)
        .bind(since)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Si un módulo ha enviado alguna línea.
    pub async fn has_lines(&self, project_id: Uuid, module_id: Uuid) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM log_lines WHERE project_id = $1 AND module_id = $2)",
        )
        .bind(project_id)
        .bind(module_id)
        .fetch_one(&self.pool)
        .await
    }

    /// De la más reciente a la más antigua, con id menor que `before_id`.
    pub async fn list(&self, f: &Filter, before_id: i64, limit: i64) -> sqlx::Result<Vec<LogLine>> {
        let mut q =
            QueryBuilder::<Postgres>::new(format!("SELECT {COLUMNS} FROM log_lines WHERE TRUE"));
        push_filter(&mut q, f);
        if before_id > 0 {
            q.push(" AND id < ").push_bind(before_id);
        }
        q.push(" ORDER BY id DESC LIMIT ").push_bind(limit);
        q.build()
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(row_to_line)
            .collect()
    }

    /// Todas las líneas de un trackingId, por tiempo.
    pub async fn flow(
        &self,
        project_id: Uuid,
        tracking_id: &str,
        limit: i64,
    ) -> sqlx::Result<Vec<LogLine>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM log_lines WHERE project_id = $1 AND tracking_id = $2 \
             ORDER BY ts, id LIMIT $3"
        )))
        .bind(project_id)
        .bind(tracking_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_line).collect()
    }

    /// Líneas con id mayor que `after_id`, en orden (reanudar TailLogs).
    pub async fn after(&self, f: &Filter, after_id: i64, limit: i64) -> sqlx::Result<Vec<LogLine>> {
        let mut q =
            QueryBuilder::<Postgres>::new(format!("SELECT {COLUMNS} FROM log_lines WHERE id > "));
        q.push_bind(after_id);
        push_filter(&mut q, f);
        q.push(" ORDER BY id LIMIT ").push_bind(limit);
        q.build()
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(row_to_line)
            .collect()
    }

    /// Borra lo anterior a `before`; devuelve cuántas líneas.
    pub async fn prune_older(&self, before: DateTime<Utc>) -> sqlx::Result<u64> {
        Ok(sqlx::query("DELETE FROM log_lines WHERE ts < $1")
            .bind(before)
            .execute(&self.pool)
            .await?
            .rows_affected())
    }

    /// Deja como mucho `keep` líneas por módulo (las más recientes).
    pub async fn prune_per_module(&self, keep: i64) -> sqlx::Result<u64> {
        Ok(sqlx::query(
            "DELETE FROM log_lines l USING ( \
               SELECT id FROM ( \
                 SELECT id, row_number() OVER (PARTITION BY project_id, module_id ORDER BY id DESC) AS n \
                 FROM log_lines) x WHERE x.n > $1) old \
             WHERE l.id = old.id",
        )
        .bind(keep)
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    // --- Recogida de lo desplegado ------------------------------------------

    pub async fn set_collection(
        &self,
        project_id: Uuid,
        module_id: Uuid,
        enabled: bool,
    ) -> sqlx::Result<Collection> {
        let r = sqlx::query(
            "INSERT INTO collections (project_id, module_id, enabled) VALUES ($1, $2, $3) \
             ON CONFLICT (project_id, module_id) DO UPDATE SET enabled = EXCLUDED.enabled, \
               last_error = CASE WHEN EXCLUDED.enabled THEN '' ELSE collections.last_error END \
             RETURNING *",
        )
        .bind(project_id)
        .bind(module_id)
        .bind(enabled)
        .fetch_one(&self.pool)
        .await?;
        row_to_collection(&r)
    }

    pub async fn collections(
        &self,
        project_id: Option<Uuid>,
        only_enabled: bool,
    ) -> sqlx::Result<Vec<Collection>> {
        let rows = sqlx::query(
            "SELECT * FROM collections WHERE ($1::uuid IS NULL OR project_id = $1) \
             AND (NOT $2 OR enabled) ORDER BY project_id, module",
        )
        .bind(project_id)
        .bind(only_enabled)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_collection).collect()
    }

    /// Resultado de una recogida: hasta dónde llegó y el error, si lo hubo.
    pub async fn collected(
        &self,
        project_id: Uuid,
        module_id: Uuid,
        module: &str,
        last_ts: Option<DateTime<Utc>>,
        error: &str,
    ) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE collections SET last_fetch = now(), last_error = $4, \
               module = CASE WHEN $3 = '' THEN module ELSE $3 END, \
               last_ts = GREATEST(last_ts, $5) \
             WHERE project_id = $1 AND module_id = $2",
        )
        .bind(project_id)
        .bind(module_id)
        .bind(module)
        .bind(error)
        .bind(last_ts)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn row_to_collection(r: &PgRow) -> sqlx::Result<Collection> {
    Ok(Collection {
        project_id: r.try_get::<Uuid, _>("project_id")?.to_string(),
        module_id: r.try_get::<Uuid, _>("module_id")?.to_string(),
        module: r.try_get("module")?,
        enabled: r.try_get("enabled")?,
        last_ts: r.try_get::<Option<DateTime<Utc>>, _>("last_ts")?.map(ts),
        last_fetch: r.try_get::<Option<DateTime<Utc>>, _>("last_fetch")?.map(ts),
        last_error: r.try_get("last_error")?,
    })
}
