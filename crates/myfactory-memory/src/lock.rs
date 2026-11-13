//! Bloqueo por proyecto en Postgres (`pg_advisory_xact_lock`).
//!
//! git no admite dos operaciones de escritura a la vez sobre el mismo
//! repositorio, así que toda operación que cambia un repositorio se hace
//! con este bloqueo. Se libera al terminar la transacción (commit o drop).

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

/// Clave del bloqueo de un proyecto.
fn key(project: Uuid) -> i64 {
    let (hi, lo) = project.as_u64_pair();
    (hi ^ lo) as i64
}

/// Abre una transacción y espera al bloqueo del proyecto.
pub async fn project(pool: &PgPool, project: Uuid) -> sqlx::Result<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(key(project))
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}
