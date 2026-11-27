//! La migración de datos contra un Postgres de verdad (`TEST_DATABASE_URL`):
//! tablas legacy con datos en el esquema `legacy`, el schema del servicio
//! generado y la migración, dos veces (es repetible).

use std::collections::BTreeMap;
use std::process::Command;

fn psql(url: &str, sql: &str) -> String {
    let out = Command::new("psql")
        .args([url, "-v", "ON_ERROR_STOP=1", "-q", "-At", "-c", sql])
        .output()
        .expect("psql");
    assert!(
        out.status.success(),
        "{sql}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn copies_legacy_rows_into_the_generated_tables() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("sin TEST_DATABASE_URL: no se ejecuta");
        return;
    };
    // Sin FK en el legacy: el pedido 12 apunta a un cliente que no está.
    let legacy_ddl = "CREATE TABLE legacy.customers (id bigint PRIMARY KEY, email text);
         CREATE TABLE legacy.orders (id bigint PRIMARY KEY, customer_id bigint,
           total numeric(12,2), status text NOT NULL);";
    let tr = serde_json::json!([{"file": "legacy/x", "line": 1}]);
    let voc = serde_json::json!({"version": "rules/v1", "terms": [
        {"id": "order", "name": "Pedido", "table": "public.orders", "attributes": [
            {"id": "customer", "type": "ref", "ref": "customer", "column": "customer_id"},
            {"id": "total", "type": "decimal", "required": true, "column": "total"},
            {"id": "status", "type": "enum", "values": ["draft", "confirmed"], "required": true, "column": "status"}
        ], "trace": tr, "confidence": "high", "status": "extracted"},
        {"id": "customer", "name": "Cliente", "table": "public.customers", "attributes": [
            {"id": "email", "type": "string", "column": "email"}
        ], "trace": tr, "confidence": "high", "status": "extracted"}
    ]});
    let (set, issues) = myfactory_rules::RuleSet::parse(&BTreeMap::from([(
        "vocabulary.json".to_owned(),
        voc.to_string(),
    )]));
    assert!(issues.is_empty());
    let ir = myfactory_ir::lower("mig-test", &set).unwrap();
    // El schema legacy con el nombre `public.*`, como lo daría pg_dump.
    let legacy = myfactory_dbschema::parse(&legacy_ddl.replace("legacy.", "public.")).schema;
    let m = myfactory_codegen_rust::migration::migration_sql(
        &ir,
        set.vocabulary.as_ref().unwrap(),
        &legacy,
        "",
    );

    psql(
        &url,
        "DROP SCHEMA IF EXISTS legacy CASCADE; DROP SCHEMA IF EXISTS mig_test CASCADE; CREATE SCHEMA legacy;",
    );
    psql(&url, legacy_ddl);
    psql(
        &url,
        "INSERT INTO legacy.customers VALUES (1, 'a@x'), (2, NULL);
         INSERT INTO legacy.orders VALUES (10, 1, 99.50, 'CONFIRMED'), (11, NULL, NULL, 'DRAFT'),
           (12, 99, 1, 'DRAFT');",
    );
    psql(&url, &myfactory_codegen_rust::pg_schema_sql(&ir));
    psql(&url, &m.sql);
    psql(&url, &m.sql);
    let rows = psql(
        &url,
        "SELECT o._key || '|' || coalesce(o.customer_key, '-') || '|' || o.total || '|' || o.status || '|' || coalesce(c.email, '-')
         FROM mig_test.\"order\" o LEFT JOIN mig_test.customer c ON c._key = o.customer_key ORDER BY o._key",
    );
    // El huérfano se migra sin el cliente; la consulta lo cuenta y el DELETE
    // lo quita.
    let r = &m.refs[0];
    let orphans = psql(&url, &r.query);
    psql(&url, &r.delete);
    let left = psql(
        &url,
        "SELECT string_agg(_key, ',' ORDER BY _key) FROM mig_test.\"order\"",
    );
    psql(
        &url,
        "DROP SCHEMA legacy CASCADE; DROP SCHEMA mig_test CASCADE;",
    );
    assert_eq!(
        rows,
        "10|1|99.50|confirmed|a@x\n11|-|0|draft|-\n12|-|1.00|draft|-"
    );
    assert_eq!(orphans, "1|{12}|{99}");
    assert_eq!(left, "10,11");
}
