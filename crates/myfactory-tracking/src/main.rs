//! myfactory-tracking: registra los pasos y resultados de todos los servicios.
//!
//! Paso 1 del plan: solo el esqueleto. Aplica las migraciones de su esquema
//! y termina. Los servicios gRPC se implementan en el paso 2.

use anyhow::Context;

/// Migraciones del esquema `tracking`, incluidas en el binario.
static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let database_url = std::env::var("DATABASE_URL").context("falta DATABASE_URL")?;
    let pool = sqlx::PgPool::connect(&database_url)
        .await
        .context("no se pudo conectar a Postgres")?;
    MIGRATOR
        .run(&pool)
        .await
        .context("fallaron las migraciones")?;
    tracing::info!("migraciones de myfactory-tracking aplicadas");
    Ok(())
}
