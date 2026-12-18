//! El enlace de las tablas y columnas legacy con los términos y atributos de
//! los servicios, en Postgres (`migration_table_links`,
//! `migration_column_links` y `migration_unlinked`).
//!
//! Se lee y se guarda de dos formas:
//! - por base de datos legacy ([`Scope::Database`]): el enlace que propone la
//!   IA para una BD (`databases/<nombre>/link`), como antes `link.json`;
//! - por módulo ([`Scope::Module`]): lo que recibe un servicio, de todas las
//!   BD legacy (la página de migración por servicio).
//!
//! Las filas llevan siempre su `legacy_db`.

use std::collections::BTreeMap;

use myfactory_dbschema::{ColumnLink, Confidence, Link, TableLink, Unlinked};
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use crate::error::{Error, Result, invalid};

#[derive(Debug, Clone, Copy)]
pub enum Scope<'a> {
    /// Las tablas de una BD legacy.
    Database(&'a str),
    /// Las tablas que van a un módulo, de cualquier BD legacy.
    Module(&'a str),
}

fn confidence_text(c: Confidence) -> &'static str {
    match c {
        Confidence::High => "high",
        Confidence::Medium => "medium",
        Confidence::Low => "low",
    }
}

fn confidence(s: &str) -> Confidence {
    match s {
        "high" => Confidence::High,
        "medium" => Confidence::Medium,
        _ => Confidence::Low,
    }
}

/// El enlace guardado de `scope` (vacío si no hay nada).
pub async fn load(conn: &mut PgConnection, project_id: Uuid, scope: Scope<'_>) -> Result<Link> {
    let (filter, value) = match scope {
        Scope::Database(db) => ("legacy_db", db),
        Scope::Module(m) => ("module", m),
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT id, legacy_db, legacy_table, module, term, set_by, confidence, reason \
         FROM migration_table_links WHERE project_id = $1 AND {filter} = $2 \
         ORDER BY module, legacy_db, legacy_table"
    )))
    .bind(project_id)
    .bind(value)
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.get("id")).collect();
    let mut columns: BTreeMap<Uuid, Vec<ColumnLink>> = BTreeMap::new();
    if !ids.is_empty() {
        for r in sqlx::query(
            "SELECT table_link_id, legacy_column, attribute, set_by, reason \
             FROM migration_column_links WHERE table_link_id = ANY($1) \
             ORDER BY table_link_id, legacy_column",
        )
        .bind(&ids)
        .fetch_all(&mut *conn)
        .await?
        {
            columns
                .entry(r.get("table_link_id"))
                .or_default()
                .push(ColumnLink {
                    legacy_column: r.get("legacy_column"),
                    attribute: r.get("attribute"),
                    by: r.get("set_by"),
                    reason: r.get("reason"),
                });
        }
    }
    let mut link = Link::empty();
    for r in &rows {
        let id: Uuid = r.get("id");
        link.tables.push(TableLink {
            legacy_db: r.get("legacy_db"),
            legacy_table: r.get("legacy_table"),
            module: r.get("module"),
            term: r.get("term"),
            by: r.get("set_by"),
            confidence: confidence(r.get::<&str, _>("confidence")),
            reason: r.get("reason"),
            columns: columns.remove(&id).unwrap_or_default(),
        });
    }
    let unlinked = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT legacy_db, legacy_table, module, reason FROM migration_unlinked \
         WHERE project_id = $1 AND {filter} = $2 ORDER BY legacy_db, legacy_table"
    )))
    .bind(project_id)
    .bind(value)
    .fetch_all(&mut *conn)
    .await?;
    for r in unlinked {
        let module: String = r.get("module");
        link.unlinked.push(Unlinked {
            legacy_db: r.get("legacy_db"),
            legacy_table: r.get("legacy_table"),
            module: (!module.is_empty()).then_some(module),
            reason: r.get("reason"),
        });
    }
    Ok(link)
}

/// Pone a cada fila la BD de `scope` o comprueba que la traen y que van al
/// módulo de `scope`.
pub fn normalize(link: &mut Link, scope: Scope<'_>) -> Result<()> {
    match scope {
        Scope::Database(db) => {
            for t in &mut link.tables {
                if !t.legacy_db.is_empty() && t.legacy_db != db {
                    return Err(invalid(format!(
                        "{}.{}: does not belong to database {db}",
                        t.legacy_db, t.legacy_table
                    )));
                }
                t.legacy_db = db.to_owned();
            }
            for u in &mut link.unlinked {
                u.legacy_db = db.to_owned();
            }
        }
        Scope::Module(m) => {
            for t in &link.tables {
                if t.legacy_db.is_empty() {
                    return Err(invalid(format!(
                        "{}: missing legacy_db (which legacy database it belongs to)",
                        t.legacy_table
                    )));
                }
                if t.module != m {
                    return Err(invalid(format!(
                        "{}.{}: goes to {}, not to {m}",
                        t.legacy_db, t.legacy_table, t.module
                    )));
                }
            }
            // Por servicio solo se guardan tablas enlazadas.
            link.unlinked.clear();
        }
    }
    Ok(())
}

/// Sustituye el enlace de `scope` por `link` (ya normalizado y comprobado).
/// Por módulo, una tabla que estaba enlazada con otro módulo pasa a este.
pub async fn replace(
    conn: &mut PgConnection,
    project_id: Uuid,
    scope: Scope<'_>,
    link: &Link,
    who: &str,
) -> Result<()> {
    match scope {
        Scope::Database(db) => {
            sqlx::query(
                "DELETE FROM migration_table_links WHERE project_id = $1 AND legacy_db = $2",
            )
            .bind(project_id)
            .bind(db)
            .execute(&mut *conn)
            .await?;
            sqlx::query("DELETE FROM migration_unlinked WHERE project_id = $1 AND legacy_db = $2")
                .bind(project_id)
                .bind(db)
                .execute(&mut *conn)
                .await?;
        }
        Scope::Module(m) => {
            sqlx::query("DELETE FROM migration_table_links WHERE project_id = $1 AND module = $2")
                .bind(project_id)
                .bind(m)
                .execute(&mut *conn)
                .await?;
            let dbs: Vec<&str> = link.tables.iter().map(|t| t.legacy_db.as_str()).collect();
            let tables: Vec<&str> = link
                .tables
                .iter()
                .map(|t| t.legacy_table.as_str())
                .collect();
            for table in ["migration_table_links", "migration_unlinked"] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DELETE FROM {table} WHERE project_id = $1 \
                     AND (legacy_db, legacy_table) IN (SELECT * FROM unnest($2::text[], $3::text[]))"
                )))
                .bind(project_id)
                .bind(&dbs)
                .bind(&tables)
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    for t in &link.tables {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO migration_table_links \
             (id, project_id, legacy_db, legacy_table, module, term, set_by, confidence, reason, updated_by) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(id)
        .bind(project_id)
        .bind(&t.legacy_db)
        .bind(&t.legacy_table)
        .bind(&t.module)
        .bind(&t.term)
        .bind(&t.by)
        .bind(confidence_text(t.confidence))
        .bind(&t.reason)
        .bind(who)
        .execute(&mut *conn)
        .await
        .map_err(|e| conflict(e, t))?;
        for c in &t.columns {
            sqlx::query(
                "INSERT INTO migration_column_links \
                 (table_link_id, legacy_column, attribute, set_by, reason) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(id)
            .bind(&c.legacy_column)
            .bind(&c.attribute)
            .bind(&c.by)
            .bind(&c.reason)
            .execute(&mut *conn)
            .await?;
        }
    }
    for u in &link.unlinked {
        sqlx::query(
            "INSERT INTO migration_unlinked (project_id, legacy_db, legacy_table, module, reason) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(project_id)
        .bind(&u.legacy_db)
        .bind(&u.legacy_table)
        .bind(u.module.as_deref().unwrap_or_default())
        .bind(&u.reason)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Un enlace que choca con lo guardado de otra BD legacy o de otro módulo.
fn conflict(e: sqlx::Error, t: &TableLink) -> Error {
    match &e {
        sqlx::Error::Database(d) if d.code().as_deref() == Some("23505") => invalid(format!(
            "{}.{} → {}.{}: that term already comes from another legacy table; remove that link first",
            t.legacy_db, t.legacy_table, t.module, t.term
        )),
        sqlx::Error::Database(d) if d.code().as_deref() == Some("23503") => invalid(format!(
            "{}: the legacy database does not exist",
            t.legacy_db
        )),
        _ => Error::Database(e),
    }
}

/// Si una BD legacy tiene algo guardado (enlazado o revisado sin término).
pub async fn has_any(conn: &mut PgConnection, project_id: Uuid, db: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM migration_table_links WHERE project_id = $1 AND legacy_db = $2) \
             OR EXISTS (SELECT 1 FROM migration_unlinked WHERE project_id = $1 AND legacy_db = $2)",
    )
    .bind(project_id)
    .bind(db)
    .fetch_one(&mut *conn)
    .await?)
}

/// Los módulos que reciben alguna tabla de la BD legacy `db`.
pub async fn modules_of(
    conn: &mut PgConnection,
    project_id: Uuid,
    db: &str,
) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT module FROM migration_table_links \
         WHERE project_id = $1 AND legacy_db = $2 ORDER BY 1",
    )
    .bind(project_id)
    .bind(db)
    .fetch_all(&mut *conn)
    .await?)
}

/// Los enlaces de varias BD legacy, por nombre (para el grafo).
pub async fn by_database(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    dbs: &[String],
) -> Result<BTreeMap<String, Link>> {
    let mut conn = pool.acquire().await?;
    let mut out = BTreeMap::new();
    for db in dbs {
        out.insert(
            db.clone(),
            load(&mut conn, project_id, Scope::Database(db)).await?,
        );
    }
    Ok(out)
}
