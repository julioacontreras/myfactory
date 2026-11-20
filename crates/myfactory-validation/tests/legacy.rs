//! La fase legacy contra un Postgres real: restaurar una copia de pg_dump
//! con datos, migrar y contar filas. Necesita `TEST_DATABASE_URL` (con
//! permiso para crear bases de datos) y pg_dump/pg_restore; si no, se salta.

use myfactory_validation::legacy::{Item, Plan, migrate_main, restore_main};
use myfactory_validation::store::CaseOut;
use sqlx::Connection;

/// Una base de datos nueva y su URL.
async fn new_db(admin: &str, prefix: &str) -> (String, String) {
    let name = format!("{prefix}_{}", uuid::Uuid::new_v4().simple());
    let mut c = sqlx::PgConnection::connect(admin).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&mut c)
        .await
        .unwrap();
    let base = admin.rsplit_once('/').unwrap().0;
    (name.clone(), format!("{base}/{name}"))
}

async fn drop_db(admin: &str, name: &str) {
    let mut c = sqlx::PgConnection::connect(admin).await.unwrap();
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&mut c)
    .await;
}

async fn exec(url: &str, sql: &str) {
    let mut c = sqlx::PgConnection::connect(url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut c)
        .await
        .unwrap();
}

fn read(path: &std::path::Path) -> Vec<CaseOut> {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[tokio::test]
async fn restore_migrate_and_count_rows() {
    let Ok(admin) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let tools = ["pg_dump", "pg_restore"].iter().all(|b| {
        std::process::Command::new(b)
            .arg("--version")
            .output()
            .is_ok()
    });
    if !tools {
        eprintln!("sin pg_dump/pg_restore: prueba saltada");
        return;
    }
    let dir = tempfile::tempdir().unwrap();

    // El legacy: dos esquemas, con filas.
    let (src_name, src) = new_db(&admin, "mfv_src").await;
    exec(
        &src,
        "CREATE TABLE public.customers (id bigint PRIMARY KEY, email text NOT NULL);
         CREATE TABLE public.orders (id bigint PRIMARY KEY, customer_id bigint REFERENCES public.customers(id),
                                     total numeric(12,2));
         INSERT INTO public.customers SELECT i, 'c' || i || '@x.es' FROM generate_series(1, 50) i;
         INSERT INTO public.orders SELECT i, 1 + i % 50, i * 1.5 FROM generate_series(1, 120) i;
         CREATE SCHEMA billing;
         CREATE TABLE billing.invoices (id bigint PRIMARY KEY);
         INSERT INTO billing.invoices VALUES (1), (2);",
    )
    .await;
    let dump = dir.path().join("tienda.dump");
    let out = std::process::Command::new("pg_dump")
        .args(["-Fc", "-f"])
        .arg(&dump)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // El servicio: su base de datos, con la copia restaurada antes de que
    // el módulo arranque y cree su esquema.
    let (svc_name, svc) = new_db(&admin, "mfv_svc").await;
    let migration = dir.path().join("pedidos.sql");
    // Se pierde un pedido a propósito: el recuento lo tiene que ver.
    std::fs::write(
        &migration,
        "BEGIN;
         INSERT INTO pedidos.\"order\" (_key, total)
         SELECT l.id::text, l.total FROM legacy.orders AS l WHERE l.id <> 7
         ON CONFLICT (_key) DO NOTHING;
         INSERT INTO pedidos.\"customer\" (_key, email)
         SELECT l.id::text, l.email FROM legacy.customers AS l
         ON CONFLICT (_key) DO NOTHING;
         COMMIT;",
    )
    .unwrap();
    let checks = dir.path().join("pedidos.checks.json");
    std::fs::write(
        &checks,
        serde_json::json!({"checks": [
            {"term": "order", "legacy_table": "public.orders",
             "query": "SELECT (SELECT count(*) FROM \"legacy\".\"orders\") AS legacy, (SELECT count(*) FROM \"pedidos\".\"order\") AS service"},
            {"term": "customer", "legacy_table": "public.customers",
             "query": "SELECT (SELECT count(*) FROM \"legacy\".\"customers\") AS legacy, (SELECT count(*) FROM \"pedidos\".\"customer\") AS service"}
        ]})
        .to_string(),
    )
    .unwrap();
    let plan = Plan {
        items: vec![Item {
            module: "pedidos".into(),
            database: "tienda".into(),
            url: svc.clone(),
            dump: dump.to_string_lossy().into_owned(),
            migration: migration.to_string_lossy().into_owned(),
            checks: checks.to_string_lossy().into_owned(),
        }],
    };
    let plan_path = dir.path().join("plan.json");
    std::fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
    let p = plan_path.to_str().unwrap();

    let restored = dir.path().join("restore.json");
    restore_main(p, restored.to_str().unwrap(), 120)
        .await
        .unwrap();
    let r = read(&restored);
    assert_eq!(r.len(), 1);
    assert!(r[0].passed, "{:?}", r[0]);
    assert_eq!(r[0].actual, "3 tablas");
    // Ni la URL (con su clave) ni datos en el resultado.
    assert!(!serde_json::to_string(&r).unwrap().contains(&svc));

    // Los esquemas, como los lee la migración, y un public vacío.
    let mut c = sqlx::PgConnection::connect(&svc).await.unwrap();
    let schemas: Vec<String> = sqlx::query_scalar(
        "SELECT table_schema || '.' || table_name FROM information_schema.tables \
         WHERE table_schema NOT IN ('pg_catalog', 'information_schema') ORDER BY 1",
    )
    .fetch_all(&mut c)
    .await
    .unwrap();
    assert_eq!(
        schemas,
        [
            "legacy.customers",
            "legacy.orders",
            "legacy_billing.invoices"
        ]
    );

    // El módulo arranca y crea sus tablas.
    exec(
        &svc,
        "CREATE SCHEMA pedidos;
         CREATE TABLE pedidos.\"order\" (_key text PRIMARY KEY, total numeric);
         CREATE TABLE pedidos.\"customer\" (_key text PRIMARY KEY, email text);",
    )
    .await;

    let migrated = dir.path().join("migrate.json");
    migrate_main(p, migrated.to_str().unwrap()).await.unwrap();
    let m = read(&migrated);
    let by_id = |id: &str| {
        m.iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("{id}: {m:?}"))
    };
    let mig = by_id("legacy:pedidos:migration");
    assert!(mig.passed, "{mig:?}");
    let orders = by_id("legacy:pedidos:rows:order");
    assert!(!orders.passed);
    assert_eq!(orders.actual, "legacy 120 · servicio 119");
    let customers = by_id("legacy:pedidos:rows:customer");
    assert!(customers.passed, "{customers:?}");
    assert_eq!(customers.actual, "legacy 50 · servicio 50");

    // Una migración que falla: los recuentos se saltan.
    std::fs::write(&migration, "INSERT INTO pedidos.nada SELECT 1;").unwrap();
    migrate_main(p, migrated.to_str().unwrap()).await.unwrap();
    let m = read(&migrated);
    assert!(!m[0].passed);
    assert!(m[0].actual.contains("nada"), "{}", m[0].actual);
    assert!(m[1..].iter().all(|c| c.skipped));

    drop(c);
    drop_db(&admin, &src_name).await;
    drop_db(&admin, &svc_name).await;
}
