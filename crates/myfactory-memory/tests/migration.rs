//! Área de migración: el enlace por servicio (de varias BD legacy) guardado
//! en Postgres, los conectores con la URL cifrada y el paso de un
//! `link.json` antiguo a Postgres.

mod common;

use myfactory_proto::memory::v1::{
    ConnectorRequest, CreateModulesRequest, CreateProjectRequest, GetDatabaseRequest,
    GetModuleMigrationRequest, ImportDatabaseSchemaRequest, ListConnectorsRequest, ModuleKind,
    NewModule, SaveConnectorRequest, SaveModuleLinksRequest, SaveRulesRequest,
    database_service_client::DatabaseServiceClient, module_service_client::ModuleServiceClient,
    project_service_client::ProjectServiceClient,
};
use tonic::Code;

async fn project_with_module(h: &common::Harness) -> (String, String) {
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Migración".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut modules = ModuleServiceClient::new(h.channel.clone());
    let created = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![NewModule {
                name: "pedidos".into(),
                kind: ModuleKind::Service as i32,
                ..Default::default()
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let voc = serde_json::json!({"version": "rules/v1", "terms": [
        {"id": "order", "name": "Pedido", "attributes": [
            {"id": "total", "type": "decimal", "required": true}
        ], "trace": [], "confidence": "high", "status": "edited"},
        {"id": "customer", "name": "Cliente", "attributes": [
            {"id": "email", "type": "string", "required": true}
        ], "trace": [], "confidence": "high", "status": "edited"}
    ]});
    modules
        .save_rules(SaveRulesRequest {
            module_id: created.modules[0].id.clone(),
            files: [("vocabulary.json".to_owned(), voc.to_string())].into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap();
    (p.id, created.modules[0].id.clone())
}

async fn import(
    dbs: &mut DatabaseServiceClient<tonic::transport::Channel>,
    p: &str,
    name: &str,
    sql: &str,
) {
    dbs.import_database_schema(ImportDatabaseSchemaRequest {
        project_id: p.into(),
        name: name.into(),
        sql: sql.as_bytes().to_vec(),
        ..Default::default()
    })
    .await
    .unwrap();
}

fn row(db: &str, table: &str, term: &str, col: &str, attr: &str) -> serde_json::Value {
    serde_json::json!({
        "legacy_db": db, "legacy_table": table, "module": "pedidos", "term": term,
        "by": "usuario", "confidence": "high",
        "columns": [{"legacy_column": col, "attribute": attr, "by": "usuario"}]
    })
}

#[tokio::test]
async fn one_service_from_two_legacy_databases() {
    let Some(h) = common::start().await else {
        return;
    };
    let (p, _) = project_with_module(&h).await;
    let mut dbs = DatabaseServiceClient::new(h.channel.clone());
    import(
        &mut dbs,
        &p,
        "erp",
        "CREATE TABLE public.orders (id bigint PRIMARY KEY, total numeric);",
    )
    .await;
    import(
        &mut dbs,
        &p,
        "crm",
        "CREATE TABLE public.clients (id bigint PRIMARY KEY, mail text);",
    )
    .await;

    let link = serde_json::json!({"version": "2", "tables": [
        row("erp", "public.orders", "order", "total", "total"),
        row("crm", "public.clients", "customer", "mail", "email"),
    ]});
    let saved = dbs
        .save_module_links(SaveModuleLinksRequest {
            project_id: p.clone(),
            module: "pedidos".into(),
            link_json: link.to_string(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let body: serde_json::Value = serde_json::from_str(&saved.migration_json).unwrap();
    assert_eq!(body["problems"], serde_json::json!([]), "{body}");
    assert_eq!(
        body["link"]["tables"].as_array().unwrap().len(),
        2,
        "{body}"
    );
    assert_eq!(body["databases"].as_array().unwrap().len(), 2, "{body}");
    assert_eq!(
        body["target"]["terms"].as_array().unwrap().len(),
        2,
        "{body}"
    );

    // Persiste, y cada BD ve sus filas.
    let again = dbs
        .get_module_migration(GetModuleMigrationRequest {
            project_id: p.clone(),
            module: "pedidos".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(again.migration_json, saved.migration_json);
    let erp = dbs
        .get_database(GetDatabaseRequest {
            project_id: p.clone(),
            name: "erp".into(),
            with_schema: false,
        })
        .await
        .unwrap()
        .into_inner();
    let erp_link: myfactory_dbschema::Link = serde_json::from_str(&erp.link_json).unwrap();
    assert_eq!(erp_link.tables.len(), 1);
    assert_eq!(erp_link.tables[0].legacy_db, "erp");
    assert_eq!(erp_link.tables[0].columns[0].attribute, "total");

    // Una columna que no está en esa BD (sí en la otra): no se guarda nada.
    let bad = serde_json::json!({"version": "2", "tables": [
        row("erp", "public.orders", "order", "mail", "total"),
    ]});
    let err = dbs
        .save_module_links(SaveModuleLinksRequest {
            project_id: p.clone(),
            module: "pedidos".into(),
            link_json: bad.to_string(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    assert!(
        err.message().contains("column mail does not exist"),
        "{}",
        err.message()
    );

    // El mismo término desde las dos BD: no.
    let twice = serde_json::json!({"version": "2", "tables": [
        row("erp", "public.orders", "order", "total", "total"),
        row("crm", "public.clients", "order", "mail", "total"),
    ]});
    let err = dbs
        .save_module_links(SaveModuleLinksRequest {
            project_id: p.clone(),
            module: "pedidos".into(),
            link_json: twice.to_string(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert!(
        err.message().contains("comes from several tables"),
        "{}",
        err.message()
    );

    // Quitar una tabla del servicio.
    let one = serde_json::json!({"version": "2", "tables": [
        row("crm", "public.clients", "customer", "mail", "email"),
    ]});
    dbs.save_module_links(SaveModuleLinksRequest {
        project_id: p.clone(),
        module: "pedidos".into(),
        link_json: one.to_string(),
        requested_by: "ana".into(),
    })
    .await
    .unwrap();
    let erp = dbs
        .get_database(GetDatabaseRequest {
            project_id: p.clone(),
            name: "erp".into(),
            with_schema: false,
        })
        .await
        .unwrap()
        .into_inner();
    assert!(erp.link_json.is_empty(), "{}", erp.link_json);
    assert!(
        h.actions()
            .contains(&"database.module_links_saved".to_owned())
    );
    h.stop().await;
}

#[tokio::test]
async fn connectors_keep_the_url_encrypted() {
    let key_dir = tempfile::tempdir().unwrap();
    let key = key_dir.path().join("connectors.key");
    {
        use age::secrecy::ExposeSecret;
        let id = age::x25519::Identity::generate();
        std::fs::write(&key, format!("{}\n", id.to_string().expose_secret())).unwrap();
    }
    let key_path = key.clone();
    let Some(h) = common::start_with(move |c| c.connectors_key_file = Some(key_path)).await else {
        return;
    };
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    let (p, _) = project_with_module(&h).await;
    let mut dbs = DatabaseServiceClient::new(h.channel.clone());

    // Legacy: guardarlo lo lee como la base de datos "viva".
    let c = dbs
        .save_connector(SaveConnectorRequest {
            project_id: p.clone(),
            name: "viva".into(),
            kind: "legacy".into(),
            url: url.clone(),
            requested_by: "ana".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(c.last_error, "", "{c:?}");
    assert!(c.last_ok_at.is_some());
    assert!(!c.url_hint.contains("admin"), "{}", c.url_hint);
    let db = dbs
        .get_database(GetDatabaseRequest {
            project_id: p.clone(),
            name: "viva".into(),
            with_schema: false,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(db.source, "connection");
    assert_eq!(db.dump_bytes, 0);

    // La copia con datos, con pg_dump: la que usan Migrar y la validación.
    let snap = dbs
        .snapshot_connector(ConnectorRequest {
            project_id: p.clone(),
            name: "viva".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(snap.dump_bytes > 0, "{snap:?}");
    let mut stream = dbs
        .get_database_dump(myfactory_proto::memory::v1::GetDatabaseDumpRequest {
            project_id: p.clone(),
            name: "viva".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut head = Vec::new();
    while let Some(chunk) = stream.message().await.unwrap() {
        if let Some(myfactory_proto::memory::v1::database_dump_chunk::Payload::Data(d)) =
            chunk.payload
        {
            head.extend(d);
        }
    }
    assert!(head.starts_with(b"PGDMP"), "formato propio de pg_dump");

    // Del servicio: solo de un módulo que existe, uno por módulo.
    let err = dbs
        .save_connector(SaveConnectorRequest {
            project_id: p.clone(),
            name: "otro".into(),
            kind: "service".into(),
            module: "nope".into(),
            url: url.clone(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    dbs.save_connector(SaveConnectorRequest {
        project_id: p.clone(),
        name: "pedidos-db".into(),
        kind: "service".into(),
        module: "pedidos".into(),
        url: url.clone(),
        requested_by: "ana".into(),
    })
    .await
    .unwrap();
    let tested = dbs
        .test_connector(ConnectorRequest {
            project_id: p.clone(),
            name: "pedidos-db".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(tested.last_error, "");
    let err = dbs
        .refresh_connector(ConnectorRequest {
            project_id: p.clone(),
            name: "pedidos-db".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    // De un servicio no se guarda copia.
    let err = dbs
        .snapshot_connector(ConnectorRequest {
            project_id: p.clone(),
            name: "pedidos-db".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    // Uno por módulo.
    let err = dbs
        .save_connector(SaveConnectorRequest {
            project_id: p.clone(),
            name: "pedidos-db2".into(),
            kind: "service".into(),
            module: "pedidos".into(),
            url: url.clone(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::AlreadyExists);

    // Un conector legacy que no conecta: se guarda con el error, sin la clave.
    let down = dbs
        .save_connector(SaveConnectorRequest {
            project_id: p.clone(),
            name: "caida".into(),
            kind: "legacy".into(),
            url: "postgres://u:clave-secreta@127.0.0.1:1/x".into(),
            requested_by: "ana".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert!(!down.last_error.is_empty());
    assert!(
        !down.last_error.contains("clave-secreta"),
        "{}",
        down.last_error
    );
    assert!(down.last_ok_at.is_none());

    let list = dbs
        .list_connectors(ListConnectorsRequest {
            project_id: p.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(list.connectors.len(), 3);
    assert!(!format!("{list:?}").contains(&url));

    // En Postgres, cifrada.
    let sealed: Vec<Vec<u8>> = sqlx::query_scalar("SELECT url_enc FROM db_connectors")
        .fetch_all(&h.pool)
        .await
        .unwrap();
    assert_eq!(sealed.len(), 3);
    for s in sealed {
        assert!(!String::from_utf8_lossy(&s).contains("admin@"));
    }
    dbs.delete_connector(ConnectorRequest {
        project_id: p.clone(),
        name: "viva".into(),
        requested_by: "ana".into(),
    })
    .await
    .unwrap();
    h.stop().await;
}

#[tokio::test]
async fn connectors_need_their_key() {
    let Some(h) = common::start().await else {
        return;
    };
    let (p, _) = project_with_module(&h).await;
    let err = DatabaseServiceClient::new(h.channel.clone())
        .save_connector(SaveConnectorRequest {
            project_id: p,
            name: "viva".into(),
            kind: "legacy".into(),
            url: "postgres://u:p@h/d".into(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert!(err.message().contains("CONNECTORS_AGE_KEY_FILE"));
    h.stop().await;
}

/// Un `link.json` de antes pasa a Postgres y sale de git.
#[tokio::test]
async fn old_link_file_moves_to_postgres() {
    let Some(h) = common::start().await else {
        return;
    };
    let (p, _) = project_with_module(&h).await;
    let mut dbs = DatabaseServiceClient::new(h.channel.clone());
    import(
        &mut dbs,
        &p,
        "vieja",
        "CREATE TABLE public.orders (id bigint PRIMARY KEY, total numeric);",
    )
    .await;

    // El link.json, como lo dejaba la versión anterior (sin legacy_db).
    let repo = h.config.repos_dir.join(format!("{p}.git"));
    let work = tempfile::tempdir().unwrap();
    let git = |args: &[&str], dir: &std::path::Path| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["clone", repo.to_str().unwrap(), "w"], work.path());
    let w = work.path().join("w");
    std::fs::write(
        w.join("databases/vieja/link.json"),
        serde_json::json!({"version": "1", "tables": [{
            "legacy_table": "public.orders", "module": "pedidos", "term": "order",
            "by": "ia", "confidence": "medium",
            "columns": [{"legacy_column": "total", "attribute": "total", "by": "regla"}]
        }]})
        .to_string(),
    )
    .unwrap();
    git(&["add", "-A"], &w);
    git(&["commit", "-m", "link.json de antes"], &w);
    git(&["push", "origin", "HEAD"], &w);

    let db = dbs
        .get_database(GetDatabaseRequest {
            project_id: p.clone(),
            name: "vieja".into(),
            with_schema: false,
        })
        .await
        .unwrap()
        .into_inner();
    let link: myfactory_dbschema::Link = serde_json::from_str(&db.link_json).unwrap();
    assert_eq!(link.tables[0].legacy_db, "vieja");
    assert_eq!(link.tables[0].by, "ia");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM migration_table_links")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    // Ya no está en git.
    git(&["pull", "origin"], &w);
    assert!(!w.join("databases/vieja/link.json").exists());
    h.stop().await;
}

/// Data: las tablas de la BD de un servicio, en vivo con su conector.
#[tokio::test]
async fn service_tables_and_rows() {
    use myfactory_proto::memory::v1::{GetServiceDataRequest, GetServiceRowsRequest};
    let key_dir = tempfile::tempdir().unwrap();
    let key = key_dir.path().join("connectors.key");
    {
        use age::secrecy::ExposeSecret;
        let id = age::x25519::Identity::generate();
        std::fs::write(&key, format!("{}\n", id.to_string().expose_secret())).unwrap();
    }
    let key_path = key.clone();
    let Some(h) = common::start_with(move |c| c.connectors_key_file = Some(key_path)).await else {
        return;
    };
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    let (p, _) = project_with_module(&h).await;
    let mut dbs = DatabaseServiceClient::new(h.channel.clone());

    // Sin conector: NOT_FOUND con lo que hay que hacer.
    let err = dbs
        .get_service_data(GetServiceDataRequest {
            project_id: p.clone(),
            module: "pedidos".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::NotFound);
    assert!(
        err.message().contains("service connector"),
        "{}",
        err.message()
    );

    let schema = format!("data_{}", uuid::Uuid::new_v4().simple());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {schema}; CREATE TABLE {schema}.orders (id int PRIMARY KEY, total numeric); \
         INSERT INTO {schema}.orders VALUES (2, 20), (1, 10), (3, 30);"
    )))
    .execute(&h.pool)
    .await
    .unwrap();
    dbs.save_connector(SaveConnectorRequest {
        project_id: p.clone(),
        name: "pedidos-db".into(),
        kind: "service".into(),
        module: "pedidos".into(),
        url: url.clone(),
        requested_by: "ana".into(),
    })
    .await
    .unwrap();
    let data = dbs
        .get_service_data(GetServiceDataRequest {
            project_id: p.clone(),
            module: "pedidos".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let body: serde_json::Value = serde_json::from_str(&data.data_json).unwrap();
    let id = format!("{schema}.orders");
    let table = body["tables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id.as_str())
        .unwrap_or_else(|| panic!("{body}"));
    assert_eq!(table["columns"], 2);
    assert!(!data.data_json.contains(&url));

    let rows = dbs
        .get_service_rows(GetServiceRowsRequest {
            project_id: p.clone(),
            module: "pedidos".into(),
            table: id.clone(),
            limit: 2,
            offset: 0,
        })
        .await
        .unwrap()
        .into_inner();
    let page: serde_json::Value = serde_json::from_str(&rows.rows_json).unwrap();
    assert_eq!(page["total"], 3);
    assert_eq!(page["structure"]["primary_key"], serde_json::json!(["id"]));
    assert_eq!(page["rows"][0]["id"], 1);
    assert_eq!(page["rows"].as_array().unwrap().len(), 2);

    // Una tabla que no está: NOT_FOUND, sin tocar nada.
    let err = dbs
        .get_service_rows(GetServiceRowsRequest {
            project_id: p.clone(),
            module: "pedidos".into(),
            table: format!("{schema}.orders; DROP TABLE x"),
            limit: 2,
            offset: 0,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::NotFound);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&h.pool)
        .await
        .unwrap();
    h.stop().await;
}
