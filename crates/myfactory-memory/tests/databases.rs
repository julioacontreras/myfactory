//! Bases de datos del legacy: subir el DDL, guardar el reparto revisado y
//! aprobarlo (que escribe el DDL de cada servicio).

mod common;

use myfactory_proto::memory::v1::{
    ApproveDatabaseSplitRequest, CompareDatabasesRequest, CreateModulesRequest,
    CreateProjectRequest, GetDatabaseRequest, ImportDatabaseSchemaRequest, ListDatabasesRequest,
    ListFilesRequest, ModuleKind, NewModule, PlanDatabaseSchemaRequest, ReadFilesRequest,
    SaveDatabaseSchemaRequest, SaveDatabaseSplitRequest, SaveRulesRequest,
    VerifyDatabaseSplitRequest, WriteDatabaseMigrationRequest,
    database_service_client::DatabaseServiceClient, module_service_client::ModuleServiceClient,
    project_service_client::ProjectServiceClient, workspace_service_client::WorkspaceServiceClient,
};
use tonic::Code;

const DDL: &str = "
CREATE TABLE public.customers (id bigint PRIMARY KEY, email text NOT NULL);
CREATE TABLE public.orders (id bigint PRIMARY KEY, customer_id bigint NOT NULL REFERENCES public.customers(id));
CREATE TABLE public.audit_log (id bigint PRIMARY KEY);
CREATE FUNCTION f() RETURNS int LANGUAGE sql AS $$ SELECT 1; $$;
";

#[tokio::test]
async fn import_save_and_approve_split() {
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Tienda".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut modules = ModuleServiceClient::new(h.channel.clone());
    let mut ids = std::collections::BTreeMap::new();
    for name in ["pedidos", "clientes"] {
        let created = modules
            .create_modules(CreateModulesRequest {
                project_id: p.id.clone(),
                modules: vec![NewModule {
                    name: name.into(),
                    kind: ModuleKind::Service as i32,
                    ..Default::default()
                }],
                requested_by: "test".into(),
            })
            .await
            .unwrap()
            .into_inner();
        ids.insert(name, created.modules[0].id.clone());
    }
    // "databases" no puede ser un módulo.
    let err = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![NewModule {
                name: "databases".into(),
                kind: ModuleKind::Service as i32,
                ..Default::default()
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    let mut dbs = DatabaseServiceClient::new(h.channel.clone());
    // Sin tablas, no.
    let err = dbs
        .import_database_schema(ImportDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            sql: b"SET x = 1;".to_vec(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    let db = dbs
        .import_database_schema(ImportDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            sql: DDL.as_bytes().to_vec(),
            source: "upload".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(db.tables, 3);
    assert_eq!(db.path, "databases/tienda");
    assert!(db.split_json.is_empty());
    let list = dbs
        .list_databases(ListDatabasesRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(list.databases.len(), 1);

    // Un reparto con un módulo que no existe: no se guarda.
    let schema = myfactory_dbschema::parse(DDL).schema;
    let usage = vec![
        myfactory_dbschema::ModuleUsage {
            module: "pedidos".into(),
            accesses: vec![myfactory_dbschema::Access {
                entity: "orders".into(),
                operation: "write".into(),
                count: 1,
                example: String::new(),
            }],
        },
        myfactory_dbschema::ModuleUsage {
            module: "clientes".into(),
            accesses: vec![myfactory_dbschema::Access {
                entity: "customers".into(),
                operation: "write".into(),
                count: 1,
                example: String::new(),
            }],
        },
    ];
    let mut split = myfactory_dbschema::split(&schema, &usage);
    let mut bad = split.clone();
    bad.tables[0].owner = Some("facturas".into());
    let err = dbs
        .save_database_split(SaveDatabaseSplitRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            split_json: serde_json::to_string(&bad).unwrap(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    assert!(err.message().contains("facturas"), "{}", err.message());

    // audit_log sin dueño: se aprueba igual y se queda fuera del DDL.
    dbs.save_database_split(SaveDatabaseSplitRequest {
        project_id: p.id.clone(),
        name: "tienda".into(),
        split_json: serde_json::to_string(&split).unwrap(),
        requested_by: "ana".into(),
    })
    .await
    .unwrap();
    let partial = dbs
        .approve_database_split(ApproveDatabaseSplitRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            approved_by: "ana".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(!partial.split_commit.is_empty());
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());
    let ddl = ws
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            paths: partial.ddl_files.clone(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    for f in &ddl.files {
        let sql = String::from_utf8_lossy(&f.content);
        assert!(!sql.contains("CREATE TABLE public.audit_log"), "{sql}");
    }

    // La persona lo asigna y vuelve a aprobar.
    for t in &mut split.tables {
        if t.table == "public.audit_log" {
            t.owner = Some("pedidos".into());
            t.status = myfactory_dbschema::Status::Manual;
        }
    }
    dbs.save_database_split(SaveDatabaseSplitRequest {
        project_id: p.id.clone(),
        name: "tienda".into(),
        split_json: serde_json::to_string(&split).unwrap(),
        requested_by: "ana".into(),
    })
    .await
    .unwrap();
    let db = dbs
        .approve_database_split(ApproveDatabaseSplitRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            approved_by: "ana".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(!db.split_commit.is_empty());
    assert_eq!(db.approved_by, "ana");
    assert_eq!(
        db.ddl_files,
        [
            "databases/tienda/split/clientes.sql",
            "databases/tienda/split/pedidos.sql"
        ]
    );
    // Guardado con las FKs que cruzan, según lo que decidió la persona.
    let saved: myfactory_dbschema::Split = serde_json::from_str(&db.split_json).unwrap();
    assert_eq!(saved.cross_fks.len(), 1);

    let files = ws
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            paths: vec!["databases/tienda/split/pedidos.sql".into()],
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    let pedidos = String::from_utf8_lossy(&files.files[0].content).into_owned();
    assert!(pedidos.contains("CREATE TABLE public.orders"), "{pedidos}");
    assert!(
        pedidos.contains("antes FK a public.customers (servicio clientes)"),
        "{pedidos}"
    );
    let all = ws
        .list_files(ListFilesRequest {
            project_id: p.id.clone(),
            prefix: "databases/tienda".into(),
            recursive: true,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert!(
        all.entries
            .iter()
            .any(|e| e.path == "databases/tienda/schema.sql")
    );

    // Un schema nuevo quita la aprobación.
    let db = dbs
        .import_database_schema(ImportDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            sql: format!("{DDL}\nCREATE TABLE public.extra (id int PRIMARY KEY);").into_bytes(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert!(db.split_commit.is_empty());
    assert_eq!(db.tables, 4);
    let got = dbs
        .get_database(GetDatabaseRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            with_schema: true,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(got.tables, 4);
    assert!(got.schema_sql.contains("CREATE TABLE public.extra"));
    assert!(h.actions().contains(&"database.split_approved".to_owned()));

    // Migración de datos: el schema nuevo quitó la aprobación.
    let err = dbs
        .write_database_migration(WriteDatabaseMigrationRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    for t in &mut split.tables {
        if t.table == "public.orders" || t.table == "public.audit_log" {
            t.owner = Some("pedidos".into());
        }
    }
    split.tables.push(myfactory_dbschema::TableSplit {
        table: "public.extra".into(),
        owner: Some("clientes".into()),
        status: myfactory_dbschema::Status::Manual,
        confidence: myfactory_dbschema::Confidence::High,
        reason: String::new(),
        usage: Default::default(),
        suggestion: None,
    });
    dbs.save_database_split(SaveDatabaseSplitRequest {
        project_id: p.id.clone(),
        name: "tienda".into(),
        split_json: serde_json::to_string(&split).unwrap(),
        requested_by: "ana".into(),
    })
    .await
    .unwrap();
    dbs.approve_database_split(ApproveDatabaseSplitRequest {
        project_id: p.id.clone(),
        name: "tienda".into(),
        approved_by: "ana".into(),
    })
    .await
    .unwrap();
    // pedidos con su vocabulario guiado; clientes sin él.
    let voc = serde_json::json!({"version": "rules/v1", "terms": [
        {"id": "order", "name": "Pedido", "table": "public.orders", "attributes": [
            {"id": "customer_id", "type": "string", "required": true, "column": "customer_id"}
        ], "trace": [], "confidence": "high", "status": "edited"}
    ]});
    modules
        .save_rules(SaveRulesRequest {
            module_id: ids["pedidos"].clone(),
            files: [("vocabulary.json".to_owned(), voc.to_string())].into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap();
    let db = dbs
        .write_database_migration(WriteDatabaseMigrationRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        db.migration_files,
        [
            "databases/tienda/migration/README.md",
            "databases/tienda/migration/pedidos.checks.json",
            "databases/tienda/migration/pedidos.sql"
        ]
    );
    let files = ws
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            paths: db.migration_files.clone(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    let readme = String::from_utf8_lossy(&files.files[0].content).into_owned();
    let checks: serde_json::Value = serde_json::from_slice(&files.files[1].content).unwrap();
    let sql = String::from_utf8_lossy(&files.files[2].content).into_owned();
    assert_eq!(checks["checks"][0]["term"], "order");
    assert_eq!(checks["checks"][0]["legacy_table"], "public.orders");
    assert!(readme.contains("## clientes"), "{readme}");
    assert!(readme.contains("Vuelve a extraer sus reglas"), "{readme}");
    assert!(
        readme.contains("order ← public.orders (1 columnas)"),
        "{readme}"
    );
    assert!(sql.contains("INSERT INTO \"pedidos\".\"order\""), "{sql}");
    assert!(
        sql.contains("FROM \"legacy__tienda\".\"orders\" AS l"),
        "{sql}"
    );
    assert!(readme.contains("`legacy__tienda`"), "{readme}");
    h.stop().await;
}

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        for (name, data) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }
    buf.into_inner()
}

#[tokio::test]
async fn databases_detected_in_the_legacy() {
    use myfactory_proto::memory::v1::{
        DetectLegacyDatabasesRequest, ImportLegacyDatabaseRequest, ImportZipChunk,
        ImportZipMetadata, import_zip_chunk::Payload,
    };
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Legacy".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let prisma = br#"
datasource db { provider = "postgresql" url = env("DATABASE_URL") }
model User {
  id    String @id
  email String @unique
  posts Post[]
  @@map("users")
}
model Post {
  id     Int    @id @default(autoincrement())
  userId String
  user   User   @relation(fields: [userId], references: [id])
}
"#;
    let zip = zip_bytes(&[
        ("prisma/schema.prisma", prisma),
        (
            "prisma/migrations/1_init/migration.sql",
            b"CREATE TABLE \"users\" (\"id\" TEXT PRIMARY KEY, \"old\" INT);",
        ),
        (
            "prisma/migrations/2_drop/migration.sql",
            b"ALTER TABLE \"users\" DROP COLUMN \"old\";",
        ),
        ("README.md", b"# app"),
    ]);
    WorkspaceServiceClient::new(h.channel.clone())
        .import_zip(tokio_stream::iter(vec![
            ImportZipChunk {
                payload: Some(Payload::Metadata(ImportZipMetadata {
                    project_id: p.id.clone(),
                    file_name: "app.zip".into(),
                    size_bytes: zip.len() as i64,
                    import_name: "app".into(),
                    ..Default::default()
                })),
            },
            ImportZipChunk {
                payload: Some(Payload::Data(zip)),
            },
        ]))
        .await
        .unwrap();
    let mut dbs = DatabaseServiceClient::new(h.channel.clone());
    let found = dbs
        .detect_legacy_databases(DetectLegacyDatabasesRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap()
        .into_inner()
        .databases;
    let kinds: Vec<(String, String, i32)> = found
        .iter()
        .map(|d| (d.kind.clone(), d.path.clone(), d.tables))
        .collect();
    assert_eq!(
        kinds,
        [
            (
                "prisma".to_owned(),
                "legacy/app/prisma/schema.prisma".to_owned(),
                2
            ),
            (
                "migrations".to_owned(),
                "legacy/app/prisma/migrations".to_owned(),
                1
            ),
        ]
    );
    assert_eq!(found[0].suggested_name, "app");
    let db = dbs
        .import_legacy_database(ImportLegacyDatabaseRequest {
            project_id: p.id.clone(),
            name: "app".into(),
            kind: "prisma".into(),
            path: "legacy/app/prisma/schema.prisma".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((db.tables, db.source.as_str()), (2, "legacy"));
    let full = dbs
        .get_database(GetDatabaseRequest {
            project_id: p.id.clone(),
            name: "app".into(),
            with_schema: true,
        })
        .await
        .unwrap()
        .into_inner();
    let s = myfactory_dbschema::parse(&full.schema_sql).schema;
    assert_eq!(
        s.table("public.Post").unwrap().foreign_keys[0].ref_table,
        "public.users"
    );
    assert!(
        full.schema_sql
            .starts_with("-- Generado por myfactory desde legacy/app/prisma/schema.prisma.")
    );
    h.stop().await;
}

/// Leer el schema de una base de datos en marcha (la de las pruebas): sale
/// el DDL de su catálogo y la URL no queda en ningún sitio.
#[tokio::test]
async fn schema_read_from_a_running_database() {
    use myfactory_proto::memory::v1::ConnectDatabaseRequest;
    let Some(h) = common::start().await else {
        return;
    };
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Conexión".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut dbs = DatabaseServiceClient::new(h.channel.clone());
    let err = dbs
        .connect_database(ConnectDatabaseRequest {
            project_id: p.id.clone(),
            name: "viva".into(),
            url: "mysql://x@y/z".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let db = dbs
        .connect_database(ConnectDatabaseRequest {
            project_id: p.id.clone(),
            name: "viva".into(),
            url: url.clone(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(db.source, "connection");
    assert!(db.tables > 0);
    let full = dbs
        .get_database(GetDatabaseRequest {
            project_id: p.id.clone(),
            name: "viva".into(),
            with_schema: true,
        })
        .await
        .unwrap()
        .into_inner();
    let pass = url
        .split_once("://")
        .unwrap()
        .1
        .split_once('@')
        .unwrap()
        .0
        .split_once(':')
        .map(|x| x.1)
        .unwrap_or("");
    assert!(!full.schema_sql.contains(&url));
    if !pass.is_empty() {
        assert!(!full.schema_sql.contains(pass));
        let steps = h.tracker.steps.lock().unwrap().clone();
        assert!(steps.iter().all(|s| !s.message.contains(pass)));
    }
    // Una URL que no responde: error sin la clave.
    let err = dbs
        .connect_database(ConnectDatabaseRequest {
            project_id: p.id.clone(),
            name: "viva".into(),
            url: "postgres://ana:clave-secreta@127.0.0.1:1/nada".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert!(
        !err.message().contains("clave-secreta"),
        "{}",
        err.message()
    );
    h.stop().await;
}

#[tokio::test]
async fn compare_two_databases() {
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Tienda".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut dbs = DatabaseServiceClient::new(h.channel.clone());
    for (name, ddl) in [
        ("vieja", DDL.to_owned()),
        (
            "nueva",
            DDL.replace("email text NOT NULL", "email text NOT NULL, phone text")
                .replace("CREATE TABLE public.audit_log (id bigint PRIMARY KEY);", ""),
        ),
    ] {
        dbs.import_database_schema(ImportDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: name.into(),
            sql: ddl.into_bytes(),
            ..Default::default()
        })
        .await
        .unwrap();
    }
    let r = dbs
        .compare_databases(CompareDatabasesRequest {
            project_id: p.id.clone(),
            from: "vieja".into(),
            to: "nueva".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let diff: serde_json::Value = serde_json::from_str(&r.diff_json).unwrap();
    assert_eq!(
        diff["tables_removed"],
        serde_json::json!(["public.audit_log"])
    );
    assert_eq!(
        diff["tables_changed"][0]["columns_added"][0]["name"],
        "phone"
    );
    assert!(
        r.migration_sql.contains("ADD COLUMN phone"),
        "{}",
        r.migration_sql
    );
    assert!(r.migration_sql.contains("-- DROP TABLE public.audit_log;"));

    let err = dbs
        .compare_databases(CompareDatabasesRequest {
            project_id: p.id.clone(),
            from: "vieja".into(),
            to: "no-existe".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::NotFound);
}

/// Una copia de pg_dump en formato propio (`-Fc`) con `pg_restore` y
/// `pg_dump` instalados y `TEST_PG_DUMP_URL` (una BD con tablas).
#[tokio::test]
async fn import_custom_format_dump() {
    let Ok(url) = std::env::var("TEST_PG_DUMP_URL") else {
        return;
    };
    let Some(h) = common::start().await else {
        return;
    };
    let out = std::process::Command::new("pg_dump")
        // Solo `public`: los demás tests crean y borran sus esquemas a la vez.
        .args(["-Fc", "-n", "public", &url])
        .output()
        .expect("pg_dump");
    assert!(out.status.success());
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Copia".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let db = DatabaseServiceClient::new(h.channel.clone())
        .import_database_schema(ImportDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "copia".into(),
            sql: out.stdout,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert!(db.tables > 0);
}

#[tokio::test]
async fn verify_split_with_the_ir() {
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Tienda".into(),
        })
        .await
        .unwrap()
        .into_inner();
    ModuleServiceClient::new(h.channel.clone())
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
        .unwrap();
    let mut dbs = DatabaseServiceClient::new(h.channel.clone());
    dbs.import_database_schema(ImportDatabaseSchemaRequest {
        project_id: p.id.clone(),
        name: "tienda".into(),
        sql: DDL.as_bytes().to_vec(),
        ..Default::default()
    })
    .await
    .unwrap();
    let verify = |split_json: String| {
        let mut dbs = dbs.clone();
        let project_id = p.id.clone();
        async move {
            dbs.verify_database_split(VerifyDatabaseSplitRequest {
                project_id,
                name: "tienda".into(),
                split_json,
            })
            .await
        }
    };
    // Sin reparto guardado ni dado.
    assert_eq!(
        verify(String::new()).await.unwrap_err().code(),
        Code::FailedPrecondition
    );
    assert_eq!(
        verify("{".into()).await.unwrap_err().code(),
        Code::InvalidArgument
    );

    let split = serde_json::json!({
        "version": "dbschema/v1",
        "tables": [
            {"table": "public.customers", "owner": "pedidos", "status": "manual", "confidence": "high", "reason": ""},
            {"table": "public.orders", "owner": "pedidos", "status": "manual", "confidence": "high", "reason": ""},
        ],
    });
    let r = verify(split.to_string()).await.unwrap().into_inner();
    let report: serde_json::Value = serde_json::from_str(&r.report_json).unwrap();
    assert_eq!(report["modules"][0]["module"], "pedidos");
    assert_eq!(report["modules"][0]["owned"].as_array().unwrap().len(), 2);
    // Sin reglas: no hay vocabulario que diga de qué tablas sale nada.
    let kinds: Vec<&str> = report["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"no_vocabulary_tables"), "{kinds:?}");
}

/// Una copia `pg_dump -Fc` de un esquema con dos tablas (con filas si
/// `rows`), hecha en la base de datos de las pruebas. `None` sin pg_dump.
async fn make_dump(rows: bool) -> Option<Vec<u8>> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    if std::process::Command::new("pg_dump")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("sin pg_dump: prueba saltada");
        return None;
    }
    let schema = format!("dump_src_{}", uuid::Uuid::new_v4().simple());
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {schema};
         CREATE TABLE {schema}.customers (id bigint PRIMARY KEY, email text NOT NULL);
         CREATE TABLE {schema}.orders (id bigint PRIMARY KEY, customer_id bigint NOT NULL REFERENCES {schema}.customers(id));
         INSERT INTO {schema}.customers VALUES (1, 'a@x.es'), (2, 'b@x.es');
         INSERT INTO {schema}.orders VALUES (10, 1), (11, 1), (12, 2);"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let mut cmd = std::process::Command::new("pg_dump");
    cmd.args(["-Fc", "-n", &schema]);
    if !rows {
        cmd.arg("--schema-only");
    }
    let out = cmd.arg(&url).output().unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(out.stdout)
}

async fn upload_dump(
    db: &mut DatabaseServiceClient<tonic::transport::Channel>,
    project_id: &str,
    name: &str,
    bytes: &[u8],
) -> Result<myfactory_proto::memory::v1::Database, tonic::Status> {
    use myfactory_proto::memory::v1::{
        DatabaseDumpChunk, DatabaseDumpMetadata, database_dump_chunk::Payload,
    };
    let mut msgs = vec![DatabaseDumpChunk {
        payload: Some(Payload::Metadata(DatabaseDumpMetadata {
            project_id: project_id.into(),
            name: name.into(),
            requested_by: "test".into(),
        })),
    }];
    // Trozos pequeños, para que llegue en varios mensajes.
    for c in bytes.chunks(700) {
        msgs.push(DatabaseDumpChunk {
            payload: Some(Payload::Data(c.to_vec())),
        });
    }
    db.import_database_dump(tokio_stream::iter(msgs))
        .await
        .map(|r| r.into_inner())
}

#[tokio::test]
async fn dump_with_data_is_kept_out_of_git() {
    let Some(h) = common::start().await else {
        return;
    };
    let Some(dump) = make_dump(true).await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Copias".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut db = DatabaseServiceClient::new(h.channel.clone());

    let d = upload_dump(&mut db, &p.id, "tienda", &dump).await.unwrap();
    assert_eq!(d.tables, 2);
    assert_eq!(d.dump_bytes, dump.len() as i64);
    let path =
        myfactory_memory::databases::dump_path(&h.config.data_dir, p.id.parse().unwrap(), "tienda");
    assert_eq!(std::fs::read(&path).unwrap(), dump);
    // Solo queda la copia (ningún temporal de la subida).
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1
    );

    // Fuera de git: el repositorio solo tiene schema.sql.
    let files = WorkspaceServiceClient::new(h.channel.clone())
        .list_files(ListFilesRequest {
            project_id: p.id.clone(),
            prefix: "databases/tienda".into(),
            recursive: true,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner()
        .entries
        .into_iter()
        .map(|e| e.path)
        .collect::<Vec<_>>();
    assert_eq!(files, ["databases/tienda/schema.sql"]);

    // Se devuelve entera, en trozos.
    let listed = db
        .list_databases(ListDatabasesRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(listed.databases[0].dump_bytes, dump.len() as i64);
    let mut stream = db
        .get_database_dump(myfactory_proto::memory::v1::GetDatabaseDumpRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut back = Vec::new();
    while let Some(c) = stream.message().await.unwrap() {
        if let Some(myfactory_proto::memory::v1::database_dump_chunk::Payload::Data(d)) = c.payload
        {
            back.extend(d);
        }
    }
    assert_eq!(back, dump);

    // Otro schema (en SQL) deja la copia sin valor: se borra.
    let d = db
        .import_database_schema(ImportDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            sql: DDL.as_bytes().to_vec(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(d.dump_bytes, 0);
    assert!(!path.exists());
    let err = db
        .get_database_dump(myfactory_proto::memory::v1::GetDatabaseDumpRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::NotFound);

    // Una copia sin filas solo trae la estructura: no se guarda.
    let schema_only = make_dump(false).await.unwrap();
    let d = upload_dump(&mut db, &p.id, "tienda", &schema_only)
        .await
        .unwrap();
    assert_eq!((d.tables, d.dump_bytes), (2, 0));
    assert!(!path.exists());

    // Algo que no es una copia de pg_dump.
    let err = upload_dump(&mut db, &p.id, "otra", b"CREATE TABLE t (id int);")
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    // Por encima del límite.
    drop(h);
    let Some(h) = common::start_with(|c| c.dump_max_bytes = 100).await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Copias".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut db = DatabaseServiceClient::new(h.channel.clone());
    let err = upload_dump(&mut db, &p.id, "tienda", &dump)
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    assert!(
        err.message().contains("DATABASE_DUMP_MAX_BYTES"),
        "{}",
        err.message()
    );
}

/// Editor del schema: leerlo como Schema, planificar un cambio y guardarlo
/// (schema.sql regenerado y la migración en changes/).
#[tokio::test]
async fn edit_schema() {
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Tienda".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut dbs = DatabaseServiceClient::new(h.channel.clone());
    let db = dbs
        .import_database_schema(ImportDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            sql: DDL.as_bytes().to_vec(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    let got = dbs
        .get_database_schema(GetDatabaseRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(got.commit, db.schema_commit);
    let from: myfactory_dbschema::Schema = serde_json::from_str(&got.schema_json).unwrap();
    assert_eq!(from.tables.len(), 3);

    // Un reparto aprobado de antes: se pierde al cambiar el schema.
    sqlx::query(
        "UPDATE databases SET split_commit = 'abc', approved_by = 'ana' WHERE name = 'tienda'",
    )
    .execute(&h.pool)
    .await
    .unwrap();

    // email → correo (renombre) y una tabla nueva.
    let mut to = from.clone();
    let customers = to
        .tables
        .iter_mut()
        .find(|t| t.name == "customers")
        .unwrap();
    customers
        .columns
        .iter_mut()
        .find(|c| c.name == "email")
        .unwrap()
        .name = "correo".into();
    customers.comment = Some("Clientes".into());
    to.tables.push(myfactory_dbschema::Table {
        schema: "public".into(),
        name: "payments".into(),
        columns: vec![myfactory_dbschema::Column {
            name: "id".into(),
            data_type: "uuid".into(),
            nullable: false,
            ..Default::default()
        }],
        primary_key: vec!["id".into()],
        ..Default::default()
    });
    let renames = serde_json::json!({
        "columns": [{"table": "public.customers", "from": "email", "to": "correo"}]
    })
    .to_string();
    let schema_json = serde_json::to_string(&to).unwrap();

    let plan = dbs
        .plan_database_schema(PlanDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            schema_json: schema_json.clone(),
            renames_json: renames.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    let plan: myfactory_dbschema::Plan = serde_json::from_str(&plan.plan_json).unwrap();
    assert!(!plan.destructive);
    assert!(plan.issues.is_empty(), "{:?}", plan.issues);
    assert!(
        plan.migration_sql
            .contains("ALTER TABLE public.customers RENAME COLUMN email TO correo;"),
        "{}",
        plan.migration_sql
    );

    // Con errores, no se guarda.
    let mut bad = to.clone();
    bad.tables[0].primary_key = vec!["nope".into()];
    let err = dbs
        .save_database_schema(SaveDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            base_commit: got.commit.clone(),
            schema_json: serde_json::to_string(&bad).unwrap(),
            renames_json: renames.clone(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    assert!(err.message().contains("nope"), "{}", err.message());

    // Sin cambios, tampoco.
    let err = dbs
        .save_database_schema(SaveDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            base_commit: got.commit.clone(),
            schema_json: got.schema_json.clone(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    let saved = dbs
        .save_database_schema(SaveDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            base_commit: got.commit.clone(),
            schema_json: schema_json.clone(),
            renames_json: renames.clone(),
            message: "pagos".into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(saved.source, "editor");
    assert_eq!(saved.tables, 4);
    assert_ne!(saved.schema_commit, got.commit);
    assert!(saved.split_commit.is_empty());
    assert!(saved.approved_by.is_empty());
    assert!(h.actions().contains(&"database.schema_edited".to_owned()));

    // schema.sql vuelve a dar lo editado; la función de antes sigue ahí.
    let again = dbs
        .get_database_schema(GetDatabaseRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(again.commit, saved.schema_commit);
    let back: myfactory_dbschema::Schema = serde_json::from_str(&again.schema_json).unwrap();
    assert!(myfactory_dbschema::diff(&back, &to).is_empty());
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());
    let all = ws
        .list_files(ListFilesRequest {
            project_id: p.id.clone(),
            prefix: "databases/tienda/changes".into(),
            recursive: true,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(all.entries.len(), 1, "{:?}", all.entries);
    let files = ws
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            paths: vec![
                all.entries[0].path.clone(),
                "databases/tienda/schema.sql".into(),
            ],
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    let text = |path: &str| {
        let f = files.files.iter().find(|f| f.path == path).unwrap();
        String::from_utf8_lossy(&f.content).into_owned()
    };
    let change = text(&all.entries[0].path);
    assert!(change.contains("RENAME COLUMN email TO correo"), "{change}");
    let schema_sql = text("databases/tienda/schema.sql");
    assert!(schema_sql.contains("CREATE FUNCTION f()"), "{schema_sql}");
    assert!(schema_sql.contains("COMMENT ON TABLE public.customers IS 'Clientes';"));

    // Guardar otra vez sobre el commit viejo: conflicto.
    let err = dbs
        .save_database_schema(SaveDatabaseSchemaRequest {
            project_id: p.id.clone(),
            name: "tienda".into(),
            base_commit: got.commit.clone(),
            schema_json,
            renames_json: renames,
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
}
