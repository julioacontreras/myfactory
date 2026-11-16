//! Parar la escritura de las reglas de un módulo (cola `rules_extractions`).
//!
//! Necesita `TEST_DATABASE_URL`; sin ella, no hace nada. Usa un esquema
//! propio y ningún trabajador: nadie más toma las extracciones.

use myfactory_analyzer::extraction::store;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

async fn pool(url: &str) -> sqlx::PgPool {
    let schema = format!("analyzer_stop_{}", Uuid::new_v4().simple());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(url)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let options: PgConnectOptions = url.parse().unwrap();
    PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_stopped_extraction_stays_stopped() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("sin TEST_DATABASE_URL: no se prueba");
        return;
    };
    let pool = pool(&url).await;
    myfactory_analyzer::MIGRATOR.run(&pool).await.unwrap();
    let (project, module) = (Uuid::now_v7(), Uuid::now_v7());

    // En cola: se para sin llegar a empezar.
    let (queued, _) = store::enqueue(&pool, project, module, "ana").await.unwrap();
    let stopped = store::stop(&pool, module, "ana").await.unwrap().unwrap();
    assert_eq!(stopped.id, queued.id);
    assert_eq!(stopped.status, "stopped");
    assert_eq!(stopped.error, "Parada por ana");
    assert!(
        store::claim(&pool).await.unwrap().is_none(),
        "ya no está en la cola"
    );
    assert!(
        store::stop(&pool, module, "ana").await.unwrap().is_none(),
        "no hay nada que parar"
    );

    // En marcha: se para y el trabajador ya no la puede cerrar a su manera.
    let (running, created) = store::enqueue(&pool, project, module, "ana").await.unwrap();
    assert!(created, "parada la anterior, se puede lanzar otra");
    assert_eq!(store::claim(&pool).await.unwrap().unwrap().id, running.id);
    assert_eq!(
        store::status(&pool, running.id).await.unwrap().as_deref(),
        Some("running")
    );
    store::stop(&pool, module, "luis").await.unwrap().unwrap();
    assert_eq!(
        store::status(&pool, running.id).await.unwrap().as_deref(),
        Some("stopped")
    );
    store::succeed(&pool, running.id, "abc", &serde_json::json!({}))
        .await
        .unwrap();
    store::finish_with_error(&pool, running.id, "failed", "x", None)
        .await
        .unwrap();
    let row = store::get(&pool, running.id).await.unwrap().unwrap();
    assert_eq!(row.status, "stopped");
    assert_eq!(row.commit, "", "no escribió reglas");
    assert_eq!(row.error, "Parada por luis");
}
