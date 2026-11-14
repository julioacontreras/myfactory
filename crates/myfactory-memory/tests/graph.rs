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
