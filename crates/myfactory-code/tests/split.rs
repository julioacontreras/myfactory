//! Quebrar una tarea en la base de datos: renumeración, dependencias, estados
//! y que no se despache ni se cierre el plan mientras está pendiente.
//! Necesita `TEST_DATABASE_URL`; sin ella, se salta.

use myfactory_code::store::{self, NewTask};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

async fn pool(url: &str) -> sqlx::PgPool {
    let schema = format!("split_{}", Uuid::new_v4().simple());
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
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap();
    myfactory_code::MIGRATOR.run(&pool).await.unwrap();
    pool
}

async fn plan(pool: &sqlx::PgPool, status: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO plans (id, project_id, status) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(Uuid::now_v7())
        .bind(status)
        .execute(pool)
        .await
        .unwrap();
    id
}

async fn task(pool: &sqlx::PgPool, plan: Uuid, seq: i32, deps: &[i32], status: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO tasks (id, plan_id, project_id, seq, title, description, complexity, \
         depends_on, status, max_cycles, queued_at) \
         SELECT $1, $2, project_id, $3, 'T' || $3, '', 'high', $4, $5, 5, now() FROM plans WHERE id = $2",
    )
    .bind(id)
    .bind(plan)
    .bind(seq)
    .bind(deps)
    .bind(status)
    .execute(pool)
    .await
    .unwrap();
    id
}

fn sub(seq: i32, deps: &[i32]) -> NewTask {
    NewTask {
        seq,
        title: format!("Sub {seq}"),
        description: String::new(),
        files: vec!["m/a.rs".into()],
        acceptance: vec![],
        complexity: "low".into(),
        depends_on: deps.to_vec(),
    }
}

#[tokio::test]
async fn quebrar_una_tarea() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let pool = pool(&url).await;

    // Plan en marcha: la 1 en cola, la 2 espera a la 1.
    let p = plan(&pool, "running").await;
    let t1 = task(&pool, p, 1, &[], "queued").await;
    let t2 = task(&pool, p, 2, &[1], "queued").await;

    assert!(
        store::request_split(&pool, t1, "separa el hash")
            .await
            .unwrap()
    );
    assert!(!store::request_split(&pool, t1, "otra vez").await.unwrap());
    // Pendiente de quebrar: no se despacha.
    let ready = store::ready_tasks(&pool, 10).await.unwrap();
    assert!(ready.iter().all(|t| t.id != t1));

    let parent = store::next_split(&pool, &[]).await.unwrap().unwrap();
    assert_eq!(parent.id, t1);
    assert_eq!(parent.split_hint, "separa el hash");

    // 1 y 2 en paralelo, 3 espera a las dos.
    let seqs = store::split(&pool, &parent, &[sub(1, &[]), sub(2, &[]), sub(3, &[1, 2])])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seqs, [3, 4, 5]);

    let tasks = store::tasks_of(&pool, p).await.unwrap();
    let by = |seq: i32| tasks.iter().find(|t| t.seq == seq).unwrap();
    assert_eq!(by(1).status, "split");
    assert!(!by(1).split_requested);
    assert_eq!(by(1).status_reason, "Quebrada en las tareas 3, 4, 5");
    assert_eq!(by(2).id, t2);
    assert_eq!(
        by(2).depends_on,
        [5],
        "la que esperaba a la original espera a la hoja"
    );
    for s in [3, 4, 5] {
        assert_eq!(by(s).status, "queued");
        assert_eq!(by(s).split_from, Some(1));
        assert_eq!(by(s).max_cycles, 5);
    }
    assert_eq!(by(5).depends_on, [3, 4]);
    // Ya quebrada: no se quiebra otra vez.
    assert!(
        store::split(&pool, &parent, &[sub(1, &[]), sub(2, &[])])
            .await
            .unwrap()
            .is_none()
    );
    assert!(!store::request_split(&pool, t1, "").await.unwrap());

    // Plan pendiente de aprobación: las subtareas quedan propuestas.
    let q = plan(&pool, "proposed").await;
    let u1 = task(&pool, q, 1, &[], "proposed").await;
    assert!(store::request_split(&pool, u1, "").await.unwrap());
    let parent = store::get_task(&pool, u1).await.unwrap().unwrap();
    store::split(&pool, &parent, &[sub(1, &[]), sub(2, &[1])])
        .await
        .unwrap()
        .unwrap();
    let tasks = store::tasks_of(&pool, q).await.unwrap();
    assert!(
        tasks
            .iter()
            .filter(|t| t.seq > 1)
            .all(|t| t.status == "proposed")
    );

    // Una tarea parada para quebrarla no deja cerrar su plan.
    let r = plan(&pool, "running").await;
    let v1 = task(&pool, r, 1, &[], "cancelled").await;
    assert!(store::request_split(&pool, v1, "").await.unwrap());
    let done = store::finish_plans(&pool).await.unwrap();
    assert!(!done.contains(&r));
    // Si falla, se quita la marca y el plan ya se puede cerrar.
    store::clear_split(&pool, v1, "No se pudo quebrar: x")
        .await
        .unwrap();
    let done = store::finish_plans(&pool).await.unwrap();
    assert!(done.contains(&r));
}
