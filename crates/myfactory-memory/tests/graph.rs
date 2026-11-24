//! Pruebas del grafo contra un servidor MyGraph real.
//! Necesitan `TEST_DATABASE_URL` y `TEST_MYGRAPH_ADDR`; sin ellas, se saltan.

mod common;

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use myfactory_memory::graph::MyGraph;
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, CodeEndpoint, CodeFile, CodeSymbol, CreateProjectRequest,
    DeleteProjectRequest, GetGraphRequest, ImportZipChunk, ImportZipMetadata, IntegrateRequest,
    RollbackRequest, WorktreeMode, WriteCodeGraphRequest, graph_service_client::GraphServiceClient,
    import_zip_chunk::Payload, project_service_client::ProjectServiceClient,
    workspace_service_client::WorkspaceServiceClient,
};

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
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

/// Consulta el grafo y devuelve la primera columna de cada fila como texto.
fn query(addr: &str, db: &str, cypher: &str) -> Vec<String> {
    let mut c = mygraph_client::Client::connect(addr).unwrap();
    c.use_database(db).unwrap();
    let r = c.run(cypher).unwrap();
    r.records()
        .map(|rec| match rec[0].1 {
            mygraph_client::Value::String(s) => s.clone(),
            mygraph_client::Value::Integer(i) => i.to_string(),
            other => format!("{other:?}"),
        })
        .collect()
}

fn databases(addr: &str) -> Vec<String> {
    let mut c = mygraph_client::Client::connect(addr).unwrap();
    let r = c.run("SHOW DATABASES").unwrap();
    r.records()
        .map(|rec| match rec[0].1 {
            mygraph_client::Value::String(s) => s.clone(),
            other => format!("{other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn graph_follows_the_repository() {
    let Ok(addr) = std::env::var("TEST_MYGRAPH_ADDR") else {
        eprintln!("TEST_MYGRAPH_ADDR no definida: prueba saltada");
        return;
    };
    let Some(h) = common::start_full(|_| {}, Arc::new(MyGraph::new(addr.clone()))).await else {
        return;
    };
    let mut projects = ProjectServiceClient::new(h.channel.clone());
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());
    let p = projects
        .create_project(CreateProjectRequest {
            name: format!("Grafo {}", uuid::Uuid::new_v4()),
        })
        .await
        .unwrap()
        .into_inner();
    let db = p.graph_database.clone();
    assert!(databases(&addr).contains(&db), "base de datos creada");

    // Importación: ficheros, carpetas y relaciones.
    let zip = zip_bytes(&[
        ("README.md", b"# x"),
        ("src/main.rs", b"fn main() {}"),
        ("src/api/routes.rs", b"// rutas"),
        ("src/api/mod.rs", b"mod routes;"),
    ]);
    let msgs = vec![
        ImportZipChunk {
            payload: Some(Payload::Metadata(ImportZipMetadata {
                project_id: p.id.clone(),
                file_name: "x.zip".into(),
                size_bytes: zip.len() as i64,
                import_name: String::new(),
                ..Default::default()
            })),
        },
        ImportZipChunk {
            payload: Some(Payload::Data(zip)),
        },
    ];
    let v1 = ws
        .import_zip(tokio_stream::iter(msgs))
        .await
        .unwrap()
        .into_inner()
        .commit;

    let files = query(&addr, &db, "MATCH (f:File) RETURN f.path AS p ORDER BY p");
    assert_eq!(
        files,
        [
            "legacy/x/README.md",
            "legacy/x/src/api/mod.rs",
            "legacy/x/src/api/routes.rs",
            "legacy/x/src/main.rs"
        ]
    );
    let dirs = query(&addr, &db, "MATCH (d:Dir) RETURN d.path AS p ORDER BY p");
    // El nodo principal del código importado es legacy, como en el workspace.
    assert_eq!(
        dirs,
        ["", "legacy", "legacy/x", "legacy/x/src", "legacy/x/src/api"]
    );
    let top = query(
        &addr,
        &db,
        "MATCH (:Dir {path: ''})-[:CONTAINS]->(d:Dir) RETURN d.name AS n",
    );
    assert_eq!(top, ["legacy"]);
    let inside_api = query(
        &addr,
        &db,
        "MATCH (:Dir {path: 'legacy/x/src/api'})-[:CONTAINS]->(f:File) RETURN f.name AS n ORDER BY n",
    );
    assert_eq!(inside_api, ["mod.rs", "routes.rs"]);
    let ext = query(
        &addr,
        &db,
        "MATCH (f:File {path: 'legacy/x/src/main.rs'}) RETURN f.ext AS e",
    );
    assert_eq!(ext, ["rs"]);
    assert_eq!(
        query(
            &addr,
            &db,
            "MATCH (m:Meta {key: 'head'}) RETURN m.commit AS c"
        ),
        std::slice::from_ref(&v1)
    );

    // Integración: se borra la carpeta api y se añade un fichero.
    let w = ws
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: p.id.clone(),
            mode: WorktreeMode::Write as i32,
            base_commit: String::new(),
            holder: "myfactory-code".into(),
            job_id: String::new(),
            ttl_seconds: 0,
        })
        .await
        .unwrap()
        .into_inner();
    std::fs::remove_dir_all(Path::new(&w.path).join("legacy/x/src/api")).unwrap();
    std::fs::create_dir_all(Path::new(&w.path).join("docs")).unwrap();
    std::fs::write(Path::new(&w.path).join("docs/guia.md"), "# guía").unwrap();
    ws.integrate(IntegrateRequest {
        worktree_id: w.id.clone(),
        commit_message: "Quita api".into(),
        job_id: String::new(),
    })
    .await
    .unwrap();
    let files = query(&addr, &db, "MATCH (f:File) RETURN f.path AS p ORDER BY p");
    assert_eq!(
        files,
        ["docs/guia.md", "legacy/x/README.md", "legacy/x/src/main.rs"]
    );
    let dirs = query(&addr, &db, "MATCH (d:Dir) RETURN d.path AS p ORDER BY p");
    assert_eq!(
        dirs,
        ["", "docs", "legacy", "legacy/x", "legacy/x/src"],
        "la carpeta vacía desaparece"
    );

    // Rollback: el grafo vuelve al estado de v1.
    ws.rollback(RollbackRequest {
        project_id: p.id.clone(),
        target_commit: v1.clone(),
        reason: "prueba".into(),
        requested_by: "test".into(),
    })
    .await
    .unwrap();
    let files = query(&addr, &db, "MATCH (f:File) RETURN f.path AS p ORDER BY p");
    assert_eq!(
        files,
        [
            "legacy/x/README.md",
            "legacy/x/src/api/mod.rs",
            "legacy/x/src/api/routes.rs",
            "legacy/x/src/main.rs"
        ]
    );
    assert_eq!(
        query(
            &addr,
            &db,
            "MATCH (m:Meta {key: 'head'}) RETURN m.commit AS c"
        ),
        std::slice::from_ref(&v1)
    );

    // Información de código del análisis: símbolos, imports, paquetes y endpoints.
    let mut graphs = GraphServiceClient::new(h.channel.clone());
    let code = |imports: Vec<&str>| {
        vec![
            CodeFile {
                path: "legacy/x/src/main.rs".into(),
                language: "Rust".into(),
                lines: 1,
                symbols: vec![CodeSymbol {
                    name: "main".into(),
                    kind: "function".into(),
                    line: 1,
                }],
                imports: imports.into_iter().map(String::from).collect(),
                packages: vec!["tokio".into()],
                endpoints: vec![CodeEndpoint {
                    method: "GET".into(),
                    route: "/health".into(),
                    line: 1,
                    framework: "axum".into(),
                }],
            },
            CodeFile {
                path: "legacy/x/src/api/routes.rs".into(),
                language: "Rust".into(),
                lines: 1,
                ..Default::default()
            },
        ]
    };
    let w = graphs
        .write_code_graph(WriteCodeGraphRequest {
            project_id: p.id.clone(),
            commit: v1.clone(),
            prefix: "legacy".into(),
            files: code(vec!["legacy/x/src/api/routes.rs"]),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        (w.symbols, w.imports, w.packages, w.endpoints),
        (1, 1, 1, 1)
    );
    // Escribir otra vez sustituye (no duplica) y quita lo que ya no está.
    graphs
        .write_code_graph(WriteCodeGraphRequest {
            project_id: p.id.clone(),
            commit: v1.clone(),
            prefix: "legacy".into(),
            files: code(vec![]),
        })
        .await
        .unwrap();
    assert_eq!(
        query(&addr, &db, "MATCH (s:Symbol) RETURN s.name AS n"),
        ["main"]
    );
    assert!(query(&addr, &db, "MATCH ()-[r:IMPORTS]->() RETURN count(r) AS c") == ["0"]);
    assert_eq!(
        query(
            &addr,
            &db,
            "MATCH (f:File {path: 'legacy/x/src/main.rs'}) RETURN f.language AS l"
        ),
        ["Rust"]
    );

    let g = graphs
        .get_graph(GetGraphRequest {
            project_id: p.id.clone(),
            prefix: "legacy".into(),
            include_symbols: true,
            max_nodes: 0,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(g.analyzed_commit, v1);
    let kinds: Vec<_> = g
        .nodes
        .iter()
        .map(|n| (n.kind.as_str(), n.label.as_str()))
        .collect();
    assert!(kinds.contains(&("dir", "legacy")), "{kinds:?}");
    assert!(kinds.contains(&("endpoint", "GET /health")), "{kinds:?}");
    assert!(kinds.contains(&("package", "tokio")), "{kinds:?}");
    assert!(kinds.contains(&("symbol", "main")), "{kinds:?}");
    let has = |kind: &str, src: &str, dst: &str| {
        g.edges
            .iter()
            .any(|e| e.kind == kind && e.source == src && e.target == dst)
    };
    assert!(has("CONTAINS", "dir:legacy/x", "dir:legacy/x/src"));
    assert!(has("USES", "file:legacy/x/src/main.rs", "package:tokio"));
    // Búsqueda de símbolos y endpoints.
    let found = graphs
        .find_symbols(myfactory_proto::memory::v1::FindSymbolsRequest {
            project_id: p.id.clone(),
            query: "MAI".into(),
            limit: 0,
        })
        .await
        .unwrap()
        .into_inner()
        .hits;
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].name.as_str(), found[0].line), ("main", 1));
    let found = graphs
        .find_symbols(myfactory_proto::memory::v1::FindSymbolsRequest {
            project_id: p.id.clone(),
            query: "/health".into(),
            limit: 0,
        })
        .await
        .unwrap()
        .into_inner()
        .hits;
    assert_eq!(found[0].name, "GET /health");
    // Los metacaracteres se buscan como texto.
    let none = graphs
        .find_symbols(myfactory_proto::memory::v1::FindSymbolsRequest {
            project_id: p.id.clone(),
            query: ".*".into(),
            limit: 0,
        })
        .await
        .unwrap()
        .into_inner()
        .hits;
    assert!(none.is_empty());

    // Límite de nodos.
    let small = graphs
        .get_graph(GetGraphRequest {
            project_id: p.id.clone(),
            prefix: "legacy".into(),
            include_symbols: true,
            max_nodes: 2,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(small.nodes.len(), 2);
    assert!(small.truncated);

    // Restricción de unicidad: no puede haber dos File con la misma ruta.
    let mut c = mygraph_client::Client::connect(addr.as_str()).unwrap();
    c.use_database(&db).unwrap();
    let dup = c
        .run("CREATE (:File {path: 'legacy/x/README.md'})")
        .unwrap_err();
    assert!(dup.as_query().unwrap().is_constraint_violation());

    // Borrar el proyecto borra su base de datos.
    projects
        .delete_project(DeleteProjectRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap();
    assert!(!databases(&addr).contains(&db));
    assert!(
        !h.actions().iter().any(|a| a == "graph.sync"),
        "ninguna sincronización falló"
    );
    h.stop().await;
}

/// Integra `files` en main (un worktree de escritura y su integración).
async fn integrate_files(
    ws: &mut WorkspaceServiceClient<tonic::transport::Channel>,
    project: &str,
    files: &[(String, Option<String>)],
) {
    let w = ws
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: project.into(),
            mode: WorktreeMode::Write as i32,
            base_commit: String::new(),
            holder: "test".into(),
            job_id: String::new(),
            ttl_seconds: 0,
        })
        .await
        .unwrap()
        .into_inner();
    for (path, content) in files {
        let p = Path::new(&w.path).join(path);
        match content {
            Some(c) => {
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, c).unwrap();
            }
            None => {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    ws.integrate(IntegrateRequest {
        worktree_id: w.id,
        commit_message: "test".into(),
        job_id: String::new(),
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn module_rules_are_in_the_graph() {
    let Ok(addr) = std::env::var("TEST_MYGRAPH_ADDR") else {
        eprintln!("TEST_MYGRAPH_ADDR no definida: prueba saltada");
        return;
    };
    let Some(h) = common::start_full(|_| {}, Arc::new(MyGraph::new(addr.clone()))).await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: format!("Reglas {}", uuid::Uuid::new_v4()),
        })
        .await
        .unwrap()
        .into_inner();
    let db = p.graph_database.clone();
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());

    // El código legacy al que apuntan las reglas y las reglas del módulo.
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../myfactory-rules/tests/fixtures/shop/rules");
    let mut files: Vec<(String, Option<String>)> = vec![
        (
            "legacy/tienda/app/Http/Controllers/OrderController.php".into(),
            Some("<?php".into()),
        ),
        (
            "legacy/tienda/app/Models/Order.php".into(),
            Some("<?php".into()),
        ),
    ];
    let mut rules_json = String::new();
    for e in std::fs::read_dir(&fixture).unwrap() {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().into_owned();
        let content = std::fs::read_to_string(e.path()).unwrap();
        if name == "rules.json" {
            rules_json = content.clone();
        }
        files.push((format!("pedidos/rules/{name}"), Some(content)));
    }
    integrate_files(&mut ws, &p.id, &files).await;

    let count = |q: &str| query(&addr, &db, q)[0].clone();
    assert_eq!(count("MATCH (x:Rule) RETURN count(x) AS n"), "3");
    assert_eq!(count("MATCH (x:Term) RETURN count(x) AS n"), "4");
    assert_eq!(count("MATCH (x:Operation) RETURN count(x) AS n"), "3");
    assert_eq!(
        query(
            &addr,
            &db,
            "MATCH (o:Operation {id: 'pedidos:ConfirmOrder'})-[:APPLIES]->(x) RETURN x.key AS k ORDER BY k"
        ),
        ["D-001", "R-001", "R-002", "R-003"]
    );
    // R-002 sale del controlador legacy.
    assert_eq!(
        query(
            &addr,
            &db,
            "MATCH (r:Rule {id: 'pedidos:R-002'})-[:TRACES_TO]->(f:File) RETURN f.path AS p"
        ),
        ["legacy/tienda/app/Http/Controllers/OrderController.php"]
    );
    assert_eq!(
        query(
            &addr,
            &db,
            "MATCH (f:File {path: 'pedidos/rules/rules.json'})-[:DEFINES]->(r:Rule) RETURN count(r) AS n"
        ),
        ["3"]
    );
    // Los programadores encuentran las reglas como encuentran símbolos.
    let hits = GraphServiceClient::new(h.channel.clone())
        .find_symbols(myfactory_proto::memory::v1::FindSymbolsRequest {
            project_id: p.id.clone(),
            query: "R-002".into(),
            limit: 10,
        })
        .await
        .unwrap()
        .into_inner()
        .hits;
    assert!(
        hits.iter().any(|h| h.kind == "rule"
            && h.name.starts_with("R-002: ")
            && h.path == "pedidos/rules"),
        "{hits:?}"
    );

    // Cambia rules.json: el grafo se rehace con lo nuevo.
    let mut rules: serde_json::Value = serde_json::from_str(&rules_json).unwrap();
    rules["rules"].as_array_mut().unwrap().truncate(1);
    integrate_files(
        &mut ws,
        &p.id,
        &[("pedidos/rules/rules.json".into(), Some(rules.to_string()))],
    )
    .await;
    assert_eq!(count("MATCH (x:Rule) RETURN count(x) AS n"), "1");
    assert_eq!(count("MATCH (x:Term) RETURN count(x) AS n"), "4");

    // Sin reglas, no queda nada de ellas.
    let gone: Vec<(String, Option<String>)> = std::fs::read_dir(&fixture)
        .unwrap()
        .map(|e| {
            (
                format!("pedidos/rules/{}", e.unwrap().file_name().to_string_lossy()),
                None,
            )
        })
        .collect();
    integrate_files(&mut ws, &p.id, &gone).await;
    for label in ["Rule", "Term", "Decision", "Operation"] {
        assert_eq!(
            count(&format!("MATCH (x:{label}) RETURN count(x) AS n")),
            "0",
            "{label}"
        );
    }
}

#[tokio::test]
async fn legacy_databases_are_in_the_graph() {
    let Ok(addr) = std::env::var("TEST_MYGRAPH_ADDR") else {
        eprintln!("TEST_MYGRAPH_ADDR no definida: prueba saltada");
        return;
    };
    let Some(h) = common::start_full(|_| {}, Arc::new(MyGraph::new(addr.clone()))).await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: format!("Tablas {}", uuid::Uuid::new_v4()),
        })
        .await
        .unwrap()
        .into_inner();
    let db = p.graph_database.clone();
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());

    let schema = "
        CREATE TABLE public.customers (id integer NOT NULL, email text NOT NULL, PRIMARY KEY (id));
        CREATE TABLE public.orders (
            id integer NOT NULL,
            customer_id integer NOT NULL REFERENCES public.customers(id),
            PRIMARY KEY (id)
        );
        CREATE TABLE public.order_lines (
            id integer NOT NULL,
            order_id integer NOT NULL REFERENCES public.orders(id),
            PRIMARY KEY (id)
        );
    ";
    let split = serde_json::json!({
        "version": "dbschema/v1",
        "tables": [
            {"table": "public.customers", "owner": "clientes", "status": "owned", "confidence": "high",
             "reason": "x", "usage": {"clientes": {"reads": 1, "writes": 1}, "pedidos": {"reads": 2, "writes": 0}}},
            {"table": "public.orders", "owner": "pedidos", "status": "owned", "confidence": "high",
             "reason": "x", "usage": {"pedidos": {"reads": 1, "writes": 3}}},
            {"table": "public.order_lines", "owner": "pedidos", "status": "inherited", "confidence": "medium",
             "reason": "x"}
        ]
    });
    // Reglas de pedidos: el término `order` sale de la tabla orders.
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../myfactory-rules/tests/fixtures/shop/rules");
    let mut rules: Vec<(String, Option<String>)> = Vec::new();
    let mut rules_json = String::new();
    for e in std::fs::read_dir(&fixture).unwrap() {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().into_owned();
        let mut content = std::fs::read_to_string(e.path()).unwrap();
        if name == "vocabulary.json" {
            let mut v: serde_json::Value = serde_json::from_str(&content).unwrap();
            for t in v["terms"].as_array_mut().unwrap() {
                if t["id"] == "order" {
                    t["table"] = "orders".into();
                }
            }
            content = v.to_string();
        }
        if name == "rules.json" {
            rules_json = content.clone();
        }
        rules.push((format!("pedidos/rules/{name}"), Some(content)));
    }
    // Primero las reglas y después la base de datos: STORED_IN igual.
    integrate_files(&mut ws, &p.id, &rules).await;
    integrate_files(
        &mut ws,
        &p.id,
        &[
            ("databases/tienda/schema.sql".into(), Some(schema.into())),
            (
                "databases/tienda/split.json".into(),
                Some(split.to_string()),
            ),
        ],
    )
    .await;

    let q = |cypher: &str| query(&addr, &db, cypher);
    assert_eq!(q("MATCH (x:Table) RETURN count(x) AS n"), ["3"]);
    assert_eq!(
        q("MATCH (d:Database {id: 'tienda'})-[:HAS]->(t:Table) RETURN count(t) AS n"),
        ["3"]
    );
    assert_eq!(
        q(
            "MATCH (f:File {path: 'databases/tienda/schema.sql'})-[:DEFINES]->(t:Table) RETURN count(t) AS n"
        ),
        ["3"]
    );
    assert_eq!(
        q("MATCH (m:Module {name: 'pedidos'})-[:OWNS]->(t:Table) RETURN t.key AS k ORDER BY k"),
        ["public.order_lines", "public.orders"]
    );
    assert_eq!(
        q("MATCH (m:Module {name: 'pedidos'})-[:READS]->(t:Table) RETURN t.key AS k ORDER BY k"),
        ["public.customers", "public.orders"]
    );
    // La única FK que cruza servicios: orders → customers.
    assert_eq!(
        q(
            "MATCH (a:Table)-[:REFERENCES {cross: true}]->(b:Table) RETURN a.key + ' → ' + b.key AS k"
        ),
        ["public.orders → public.customers"]
    );
    assert_eq!(
        q("MATCH (t:Term)-[:STORED_IN]->(b:Table) RETURN t.id + ' → ' + b.key AS k"),
        ["pedidos:order → public.orders"]
    );

    // Los agentes encuentran la tabla con su dueño y la FK que cruza.
    let hits = GraphServiceClient::new(h.channel.clone())
        .find_symbols(myfactory_proto::memory::v1::FindSymbolsRequest {
            project_id: p.id.clone(),
            query: "public.orders".into(),
            limit: 10,
        })
        .await
        .unwrap()
        .into_inner()
        .hits;
    assert!(
        hits.iter().any(|h| h.kind == "table"
            && h.path == "databases/tienda"
            && h.name
                == "public.orders: de pedidos (owned); FK: customer_id → public.customers [clientes, otro servicio]"),
        "{hits:?}"
    );

    // Se rehacen las reglas: el enlace con la tabla sigue.
    let mut r: serde_json::Value = serde_json::from_str(&rules_json).unwrap();
    r["rules"].as_array_mut().unwrap().truncate(1);
    let mut changed = rules.clone();
    for f in &mut changed {
        if f.0.ends_with("rules.json") {
            f.1 = Some(r.to_string());
        }
    }
    integrate_files(&mut ws, &p.id, &changed).await;
    assert_eq!(
        q("MATCH (t:Term)-[:STORED_IN]->(b:Table) RETURN count(t) AS n"),
        ["1"]
    );

    // Sin schema.sql no queda nada de la base de datos.
    integrate_files(
        &mut ws,
        &p.id,
        &[
            ("databases/tienda/schema.sql".into(), None),
            ("databases/tienda/split.json".into(), None),
        ],
    )
    .await;
    for label in ["Table", "Database", "Module"] {
        assert_eq!(
            q(&format!("MATCH (x:{label}) RETURN count(x) AS n")),
            ["0"],
            "{label}"
        );
    }
}

/// El enlace guardado en Postgres (sin commit) llega al grafo: LINKED_TO.
#[tokio::test]
async fn saved_links_are_in_the_graph() {
    use myfactory_proto::memory::v1::{
        CreateModulesRequest, ImportDatabaseSchemaRequest, ModuleKind, NewModule,
        SaveModuleLinksRequest, SaveRulesRequest, database_service_client::DatabaseServiceClient,
        module_service_client::ModuleServiceClient,
    };
    let Ok(addr) = std::env::var("TEST_MYGRAPH_ADDR") else {
        eprintln!("TEST_MYGRAPH_ADDR no definida: prueba saltada");
        return;
    };
    let Some(h) = common::start_full(|_| {}, Arc::new(MyGraph::new(addr.clone()))).await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: format!("Enlace {}", uuid::Uuid::new_v4()),
        })
        .await
        .unwrap()
        .into_inner();
    let mut modules = ModuleServiceClient::new(h.channel.clone());
    let m = modules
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
        ], "trace": [], "confidence": "high", "status": "edited"}
    ]});
    modules
        .save_rules(SaveRulesRequest {
            module_id: m.modules[0].id.clone(),
            files: [("vocabulary.json".to_owned(), voc.to_string())].into(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap();
    let mut dbs = DatabaseServiceClient::new(h.channel.clone());
    dbs.import_database_schema(ImportDatabaseSchemaRequest {
        project_id: p.id.clone(),
        name: "erp".into(),
        sql: b"CREATE TABLE public.orders (id bigint PRIMARY KEY, total numeric);".to_vec(),
        ..Default::default()
    })
    .await
    .unwrap();
    let save = |tables: serde_json::Value| SaveModuleLinksRequest {
        project_id: p.id.clone(),
        module: "pedidos".into(),
        link_json: serde_json::json!({"version": "2", "tables": tables}).to_string(),
        requested_by: "ana".into(),
    };
    dbs.save_module_links(save(serde_json::json!([{
        "legacy_db": "erp", "legacy_table": "public.orders", "module": "pedidos",
        "term": "order", "by": "usuario", "confidence": "high"
    }])))
    .await
    .unwrap();
    let db = p.graph_database.clone();
    let q = |cypher: &str| query(&addr, &db, cypher);
    assert_eq!(
        q("MATCH (b:Table)-[r:LINKED_TO]->(t:Term) RETURN b.id + ' → ' + t.id + ' ' + r.by AS k"),
        ["erp:public.orders → pedidos:order usuario"]
    );
    dbs.save_module_links(save(serde_json::json!([])))
        .await
        .unwrap();
    assert_eq!(q("MATCH ()-[r:LINKED_TO]->() RETURN count(r) AS n"), ["0"]);
    assert_eq!(
        q("MATCH (b:Table {id: 'erp:public.orders'}) RETURN b.linked_term AS k"),
        [""]
    );
    h.stop().await;
}
