//! Migrar contra un Postgres de verdad (`TEST_DATABASE_URL`, con permiso
//! para crear bases de datos; sin ella no hace nada) y `pg_dump`/`pg_restore`
//! en el PATH.
#![cfg(feature = "connect")]

use myfactory_dbschema::migrate::{self, Check, Restore, Source};
use sqlx::Connection;

fn with_db(url: &str, db: &str) -> String {
    let (base, _) = url.rsplit_once('/').unwrap();
    format!("{base}/{db}")
}

async fn exec(url: &str, sql: &str) {
    let mut c = sqlx::PgConnection::connect(url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut c)
        .await
        .unwrap();
}

async fn scalar(url: &str, sql: &str) -> i64 {
    let mut c = sqlx::PgConnection::connect(url).await.unwrap();
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(&mut c)
        .await
        .unwrap()
}

async fn fresh(admin: &str, db: &str) -> String {
    exec(admin, &format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)")).await;
    exec(admin, &format!("CREATE DATABASE {db}")).await;
    with_db(admin, db)
}

#[tokio::test]
async fn copies_the_legacy_rows_and_leaves_only_the_service_tables() {
    let Ok(admin) = std::env::var("TEST_DATABASE_URL") else {
        return;
    };
    let id = std::process::id();
    let legacy = fresh(&admin, &format!("mf_mig_legacy_{id}")).await;
    let service = fresh(&admin, &format!("mf_mig_service_{id}")).await;

    // El legacy: clientes en public y facturas en otro esquema.
    exec(
        &legacy,
        "CREATE TABLE customers (id int PRIMARY KEY, name text);
         INSERT INTO customers VALUES (1, 'Ana'), (2, 'Luis'), (3, 'Eva');
         CREATE SCHEMA billing;
         CREATE TABLE billing.invoices (id int PRIMARY KEY, customer_id int, total numeric);
         INSERT INTO billing.invoices VALUES (10, 1, 5.5), (11, 3, 7);",
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let dump = dir.path().join("tienda.dump");
    let ok = std::process::Command::new("pg_dump")
        .args(["-Fc", "-f"])
        .arg(&dump)
        .arg(&legacy)
        .status()
        .unwrap();
    assert!(ok.success());

    // El servicio, con sus tablas en su esquema (como los generados).
    exec(
        &service,
        "CREATE SCHEMA clientes;
         CREATE TABLE clientes.customer (_key text PRIMARY KEY, name text);
         CREATE TABLE clientes.invoice (_key text PRIMARY KEY, customer_key text, total numeric);",
    )
    .await;
    let source = Source {
        database: "tienda".into(),
        sql: "BEGIN;
              INSERT INTO clientes.customer (_key, name)
                SELECT l.id::text, l.name FROM legacy__tienda.customers AS l
                ON CONFLICT (_key) DO NOTHING;
              INSERT INTO clientes.invoice (_key, customer_key, total)
                SELECT l.id::text, l.customer_id::text, l.total FROM legacy__tienda__billing.invoices AS l
                ON CONFLICT (_key) DO NOTHING;
              COMMIT;"
            .into(),
        checks: vec![
            Check {
                term: "customer".into(),
                legacy_table: "public.customers".into(),
                query: "SELECT (SELECT count(*) FROM legacy__tienda.customers) AS legacy, \
                        (SELECT count(*) FROM clientes.customer) AS service"
                    .into(),
            },
            Check {
                term: "invoice".into(),
                legacy_table: "billing.invoices".into(),
                query: "SELECT (SELECT count(*) FROM legacy__tienda__billing.invoices) AS legacy, \
                        (SELECT count(*) FROM clientes.invoice) AS service"
                    .into(),
            },
        ],
        skipped: Vec::new(),
        refs: Vec::new(),
        drop: Vec::new(),
    };
    let sources = vec![(source, dump.clone())];

    let report = migrate::migrate(&service, &sources, &Restore::default()).await;
    let d = &report.databases[0];
    assert!(report.ok, "{report:?}");
    assert_eq!(d.tables, 2, "{report:?}");
    assert_eq!(
        d.checks
            .iter()
            .map(|c| (c.legacy, c.service))
            .collect::<Vec<_>>(),
        vec![(Some(3), Some(3)), (Some(2), Some(2))]
    );
    let schemas =
        "SELECT count(*) FROM pg_namespace WHERE nspname LIKE 'legacy%' OR nspname = 'billing'";
    assert_eq!(
        scalar(&service, schemas).await,
        0,
        "no quedan esquemas legacy"
    );
    assert_eq!(
        scalar(
            &service,
            "SELECT count(*) FROM pg_class WHERE relnamespace = 'public'::regnamespace"
        )
        .await,
        0
    );

    // Se puede repetir: lo que ya está no se vuelve a copiar.
    let again = migrate::migrate(&service, &sources, &Restore::default()).await;
    assert!(again.ok, "{again:?}");
    assert_eq!(
        scalar(&service, "SELECT count(*) FROM clientes.customer").await,
        3
    );

    // Una BD sin copia no para las demás.
    let missing = Source {
        database: "otra".into(),
        sql: "SELECT 1".into(),
        checks: Vec::new(),
        skipped: Vec::new(),
        refs: Vec::new(),
        drop: Vec::new(),
    };
    let mixed = vec![(missing, dir.path().join("otra.dump")), sources[0].clone()];
    let r = migrate::migrate(&service, &mixed, &Restore::default()).await;
    assert!(!r.ok);
    assert!(
        r.databases[0]
            .error
            .as_deref()
            .unwrap()
            .contains("no tiene copia"),
        "{r:?}"
    );
    assert!(r.databases[1].ok, "{r:?}");

    // Con algo en public no se mezcla: no se migra y no se toca.
    exec(&service, "CREATE TABLE public.other (x int)").await;
    let blocked = migrate::migrate(&service, &sources, &Restore::default()).await;
    assert!(!blocked.ok);
    let err = blocked.databases[0].error.clone().unwrap();
    assert!(err.contains("public"), "{err}");
    assert!(!err.contains(&service), "sin la URL: {err}");
    assert_eq!(
        scalar(&service, "SELECT count(*) FROM public.other").await,
        0
    );

    drop(dir);
    exec(
        &admin,
        &format!("DROP DATABASE mf_mig_legacy_{id} WITH (FORCE)"),
    )
    .await;
    exec(
        &admin,
        &format!("DROP DATABASE mf_mig_service_{id} WITH (FORCE)"),
    )
    .await;
}

#[tokio::test]
async fn rows_whose_reference_leads_nowhere_are_reported_and_can_be_dropped() {
    let Ok(admin) = std::env::var("TEST_DATABASE_URL") else {
        return;
    };
    let id = std::process::id();
    let legacy = fresh(&admin, &format!("mf_orph_legacy_{id}")).await;
    let service = fresh(&admin, &format!("mf_orph_service_{id}")).await;

    // La factura 11 apunta al cliente 9, que no está.
    exec(
        &legacy,
        "CREATE TABLE customers (id int PRIMARY KEY);
         INSERT INTO customers VALUES (1);
         CREATE TABLE invoices (id int PRIMARY KEY, customer_id int);
         INSERT INTO invoices VALUES (10, 1), (11, 9), (12, NULL);",
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let dump = dir.path().join("tienda.dump");
    assert!(
        std::process::Command::new("pg_dump")
            .args(["-Fc", "-f"])
            .arg(&dump)
            .arg(&legacy)
            .status()
            .unwrap()
            .success()
    );
    exec(
        &service,
        "CREATE SCHEMA s;
         CREATE TABLE s.customer (_key text PRIMARY KEY);
         CREATE TABLE s.invoice (_key text PRIMARY KEY,
           customer_key text REFERENCES s.customer(_key) ON DELETE SET NULL);",
    )
    .await;
    let exists = "SELECT 1 FROM s.customer AS r WHERE r._key = l.customer_id::text";
    let source = Source {
        database: "tienda".into(),
        sql: format!(
            "BEGIN;
             -- customer ← public.customers
             INSERT INTO s.customer (_key) SELECT l.id::text FROM legacy__tienda.customers AS l
               ON CONFLICT (_key) DO NOTHING;
             -- invoice ← public.invoices
             INSERT INTO s.invoice (_key) SELECT l.id::text FROM legacy__tienda.invoices AS l
               ON CONFLICT (_key) DO NOTHING;
             UPDATE s.invoice AS s SET customer_key = l.customer_id::text
               FROM legacy__tienda.invoices AS l
               WHERE s._key = l.id::text AND s.customer_key IS NULL AND l.customer_id IS NOT NULL
               AND EXISTS ({exists});
             COMMIT;"
        ),
        checks: vec![Check {
            term: "invoice".into(),
            legacy_table: "public.invoices".into(),
            query: "SELECT (SELECT count(*) FROM legacy__tienda.invoices), \
                    (SELECT count(*) FROM s.invoice)"
                .into(),
        }],
        skipped: Vec::new(),
        refs: vec![migrate::RefCheck {
            term: "invoice".into(),
            attribute: "customer".into(),
            target: "customer".into(),
            legacy_table: "public.invoices".into(),
            legacy_column: "customer_id".into(),
            query: format!(
                "SELECT count(*), (array_agg(l.id::text ORDER BY l.id::text))[1:1000], \
                 (array_agg(l.customer_id::text ORDER BY l.id::text))[1:1000] \
                 FROM legacy__tienda.invoices AS l \
                 WHERE l.customer_id IS NOT NULL AND NOT EXISTS ({exists})"
            ),
            delete: format!(
                "DELETE FROM s.invoice AS s USING legacy__tienda.invoices AS l \
                 WHERE s._key = l.id::text AND s.customer_key IS NULL \
                 AND l.customer_id IS NOT NULL AND NOT EXISTS ({exists})"
            ),
        }],
        drop: Vec::new(),
    };

    // Se migra todo; la factura 11, sin cliente, y el informe lo dice.
    let r = migrate::migrate(
        &service,
        &[(source.clone(), dump.clone())],
        &Restore::default(),
    )
    .await;
    let d = &r.databases[0];
    assert!(r.ok, "{r:?}");
    assert_eq!(
        (d.checks[0].legacy, d.checks[0].service),
        (Some(3), Some(3))
    );
    assert_eq!(d.orphans.len(), 1, "{r:?}");
    let o = &d.orphans[0];
    assert_eq!((o.orphans, o.dropped), (1, None));
    assert_eq!(
        (o.keys.clone(), o.refs.clone()),
        (vec!["11".to_owned()], vec!["9".to_owned()])
    );

    // Quitarlas: el recuento cuadra con las quitadas.
    let dropping = source.dropping(&["invoice.customer".into(), "otra.cosa".into()]);
    assert_eq!(dropping.drop, vec!["invoice.customer"]);
    let r = migrate::migrate(&service, &[(dropping, dump)], &Restore::default()).await;
    let d = &r.databases[0];
    assert!(r.ok, "{r:?}");
    assert_eq!(
        (d.checks[0].legacy, d.checks[0].service, d.checks[0].dropped),
        (Some(3), Some(2), 1)
    );
    assert_eq!(d.orphans[0].dropped, Some(1));
    assert_eq!(
        scalar(&service, "SELECT count(*) FROM s.invoice WHERE _key = '11'").await,
        0
    );

    drop(dir);
    for db in ["legacy", "service"] {
        exec(
            &admin,
            &format!("DROP DATABASE mf_orph_{db}_{id} WITH (FORCE)"),
        )
        .await;
    }
}
