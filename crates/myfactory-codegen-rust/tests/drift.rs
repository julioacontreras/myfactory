//! La base de datos de un servicio contra su vocabulario, en un Postgres de
//! verdad (`TEST_DATABASE_URL`; sin ella no hace nada): con el `schema.sql`
//! de antes le falta la columna nueva; el de ahora la añade, aplicarlo otra
//! vez no cambia nada y ya no falta nada.

use std::collections::BTreeMap;

use myfactory_codegen_rust::drift::drift;
use sqlx::Connection;

async fn exec(url: &str, sql: &str) {
    let mut c = sqlx::PgConnection::connect(url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut c)
        .await
        .unwrap();
}

fn rules(with_new_column: bool) -> myfactory_rules::RuleSet {
    let mut attrs = vec![serde_json::json!({"id": "id", "type": "string", "required": true})];
    if with_new_column {
        attrs.push(serde_json::json!({"id": "personal_info_id", "type": "string"}));
    }
    let voc = serde_json::json!({"version": "rules/v1", "terms": [
        {"id": "doctor", "name": "Médico", "attributes": attrs,
         "trace": [], "confidence": "high", "status": "edited"},
        {"id": "booking", "name": "Cita", "attributes": [
            {"id": "status", "type": "enum", "values": ["open", "done"], "required": true},
            {"id": "start_at", "type": "datetime"},
            {"id": "doctor", "type": "ref", "ref": "doctor"},
            {"id": "tags", "type": "string", "many": true}
        ], "trace": [], "confidence": "high", "status": "edited"}
    ]});
    let (set, issues) = myfactory_rules::RuleSet::parse(&BTreeMap::from([(
        "vocabulary.json".to_owned(),
        voc.to_string(),
    )]));
    assert!(issues.is_empty(), "{issues:?}");
    set
}

#[tokio::test]
async fn the_new_schema_sql_adds_what_was_missing_and_is_idempotent() {
    let Ok(admin) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("sin TEST_DATABASE_URL: no se ejecuta");
        return;
    };
    let db = format!("mf_drift_{}", std::process::id());
    exec(
        &admin,
        &format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"),
    )
    .await;
    exec(&admin, &format!("CREATE DATABASE {db}")).await;
    let url = format!("{}/{db}", admin.rsplit_once('/').unwrap().0);
    let read = || async { myfactory_dbschema::live::read_schema(&url).await.unwrap() };

    let module = "drift-test";
    let old = myfactory_ir::lower(module, &rules(false)).unwrap();
    let new_set = rules(true);
    let new = myfactory_ir::lower(module, &new_set).unwrap();
    let voc = new_set.vocabulary.as_ref().unwrap();

    // La BD del código de antes: le falta la columna nueva, nada más (los
    // enums como text con CHECK y las listas no salen como diferencias).
    exec(&url, &myfactory_codegen_rust::pg_schema_sql(&old)).await;
    let d = drift(module, voc, &read().await);
    assert!(d.behind(), "{d:?}");
    assert!(d.missing_tables.is_empty(), "{d:?}");
    assert_eq!(
        d.missing_columns
            .iter()
            .map(|c| format!("{}.{} {}", c.table, c.column, c.data_type))
            .collect::<Vec<_>>(),
        vec!["drift_test.doctor.personal_info_id text"]
    );
    assert!(d.type_mismatches.is_empty(), "{d:?}");

    // El schema.sql de ahora la añade; otra vez no cambia nada.
    let sql = myfactory_codegen_rust::pg_schema_sql(&new);
    exec(&url, &sql).await;
    let after = read().await;
    exec(&url, &sql).await;
    assert_eq!(
        read().await,
        after,
        "aplicar schema.sql dos veces no cambia nada"
    );
    let d = drift(module, voc, &after);
    assert!(d.is_empty(), "{d:?}");

    exec(&admin, &format!("DROP DATABASE {db} WITH (FORCE)")).await;
}
