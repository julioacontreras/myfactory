//! Prueba de punta a punta: myfactory-memory real (Postgres y git reales) y
//! myfactory-analyzer con su cola. Necesita `TEST_DATABASE_URL`; con
//! `TEST_MYGRAPH_ADDR` también comprueba el grafo.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use myfactory_analyzer::tracker::MemoryTracker;
use myfactory_proto::analyzer::v1::{
    AnalysisStatus, GetAnalysisRequest, ListAnalysesRequest, StartAnalysisRequest,
    analyzer_service_client::AnalyzerServiceClient,
};
use myfactory_proto::memory::v1::{
    CreateModulesRequest, CreateProjectRequest, GetGraphRequest, GetModuleRequest, ImportZipChunk,
    ImportZipMetadata, ModuleKind, NewModule, graph_service_client::GraphServiceClient,
    import_zip_chunk::Payload, module_service_client::ModuleServiceClient,
    project_service_client::ProjectServiceClient, workspace_service_client::WorkspaceServiceClient,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

async fn pool(url: &str, prefix: &str) -> sqlx::PgPool {
    let schema = format!("{prefix}_{}", uuid::Uuid::new_v4().simple());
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
        .max_connections(5)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap()
}

async fn wait_for(path: &std::path::Path) {
    for _ in 0..200 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no apareció {}", path.display());
}

fn zip(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        for (name, data) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(data.as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }
    buf.into_inner()
}

#[tokio::test]
async fn analyzes_the_imported_code() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let graph_addr = std::env::var("TEST_MYGRAPH_ADDR").ok();
    let dir = tempfile::tempdir().unwrap();

    // myfactory-memory.
    let mem_pool = pool(&url, "memory_test").await;
    myfactory_memory::MIGRATOR.run(&mem_pool).await.unwrap();
    let graph: Arc<dyn myfactory_memory::graph::Graph> = match &graph_addr {
        Some(a) => Arc::new(myfactory_memory::graph::MyGraph::new(a.clone())),
        None => Arc::new(myfactory_memory::graph::NoGraph),
    };
    let mem_ctx = Arc::new(myfactory_memory::Ctx {
        pool: mem_pool,
        config: myfactory_memory::Config::with_workspaces(dir.path().join("workspaces")),
        tracker: Arc::new(myfactory_memory::tracker::MemoryTracker::default()),
        graph,
    });
    let mem_socket = dir.path().join("myfactory-memory.sock");
    let (mem_stop, mem_rx) = tokio::sync::oneshot::channel::<()>();
    let s = mem_socket.clone();
    let mem = tokio::spawn(async move {
        myfactory_memory::serve(mem_ctx, &s, async {
            let _ = mem_rx.await;
        })
        .await
    });
    wait_for(&mem_socket).await;
    let mem_channel = myfactory_rpc::uds::channel(&mem_socket).unwrap();

    // myfactory-analyzer.
    let an_pool = pool(&url, "analyzer_test").await;
    myfactory_analyzer::MIGRATOR.run(&an_pool).await.unwrap();
    let facts_pool = an_pool.clone();
    let tracker = Arc::new(MemoryTracker::default());
    let ctx = Arc::new(myfactory_analyzer::Ctx {
        pool: an_pool,
        config: myfactory_analyzer::Config {
            poll_interval: Duration::from_millis(100),
            ..Default::default()
        },
        memory: myfactory_analyzer::Memory::new(mem_channel.clone()),
        tracker: tracker.clone(),
        wake: tokio::sync::Notify::new(),
    });
    let an_socket = dir.path().join("myfactory-analyzer.sock");
    let (an_stop, an_rx) = tokio::sync::oneshot::channel::<()>();
    let s = an_socket.clone();
    let an = tokio::spawn(async move {
        myfactory_analyzer::serve(ctx, &s, async {
            let _ = an_rx.await;
        })
        .await
    });
    wait_for(&an_socket).await;
    let mut analyzer = AnalyzerServiceClient::new(myfactory_rpc::uds::channel(&an_socket).unwrap());

    let mut projects = ProjectServiceClient::new(mem_channel.clone());
    let p = projects
        .create_project(CreateProjectRequest {
            name: format!("Análisis {}", uuid::Uuid::new_v4()),
        })
        .await
        .unwrap()
        .into_inner();

    // Sin código importado, el análisis falla con un mensaje claro.
    let first = analyzer
        .start_analysis(StartAnalysisRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            path: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(first.path, "legacy");
    let done = wait_done(&mut analyzer, &first.id).await;
    assert_eq!(done.status(), AnalysisStatus::Failed);
    assert!(done.error.contains("legacy"), "{}", done.error);

    // Importación y análisis.
    let bytes = zip(&[
        (
            "auth-main/package.json",
            r#"{"name":"auth","dependencies":{"fastify":"4"}}"#,
        ),
        (
            "auth-main/src/index.ts",
            "import Fastify from 'fastify';\nimport { routes } from './routes';\nconst app = Fastify();\nroutes(app);\napp.get('/health', async () => 'ok');\n",
        ),
        (
            "auth-main/src/routes.ts",
            "export function routes(app: any) {\n  app.post<{ Body: { u: string } }>(\n    '/auth/login',\n    async () => ({})\n  );\n}\n",
        ),
    ]);
    let mut ws = WorkspaceServiceClient::new(mem_channel.clone());
    let msgs = vec![
        ImportZipChunk {
            payload: Some(Payload::Metadata(ImportZipMetadata {
                project_id: p.id.clone(),
                file_name: "auth.zip".into(),
                size_bytes: bytes.len() as i64,
                import_name: String::new(),
            })),
        },
        ImportZipChunk {
            payload: Some(Payload::Data(bytes)),
        },
    ];
    let commit = ws
        .import_zip(tokio_stream::iter(msgs))
        .await
        .unwrap()
        .into_inner()
        .commit;

    let started = analyzer
        .start_analysis(StartAnalysisRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            path: "legacy/auth".into(),
        })
        .await
        .unwrap()
        .into_inner();
    // Pedirlo otra vez mientras está pendiente devuelve el mismo.
    let again = analyzer
        .start_analysis(StartAnalysisRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            path: "legacy/auth".into(),
        })
        .await
        .unwrap()
        .into_inner();
    if again.status() != AnalysisStatus::Succeeded {
        assert_eq!(again.id, started.id);
    }
    let done = wait_done(&mut analyzer, &started.id).await;
    assert_eq!(done.status(), AnalysisStatus::Succeeded, "{}", done.error);
    assert_eq!(done.commit, commit);
    let result = myfactory_rpc::json::struct_to_json(done.result.as_ref().unwrap());
    assert_eq!(done.path, "legacy/auth");
    assert_eq!(result["root"], "legacy/auth");
    assert_eq!(result["totals"]["endpoints"], 2);
    assert_eq!(result["architecture"]["style"], "monolith");
    assert_eq!(result["modules"][0]["frameworks"][0], "Fastify");
    // Sin Trivy ni Typst en el entorno de pruebas, el análisis termina igual.
    assert!(result["security"]["available"].is_boolean());
    assert!(
        result["plan_markdown"]
            .as_str()
            .unwrap()
            .starts_with("# Plan de auth\n")
    );
    assert_eq!(result["has_pdf"].as_bool(), Some(done.has_pdf));

    // Un módulo propuesto por cada parte detectada, con su tipo y su plan.
    let proposed = result["proposed_modules"].as_array().unwrap();
    assert_eq!(proposed.len(), 1, "{proposed:?}");
    let prop = &proposed[0];
    assert_eq!(prop["source_path"], "legacy/auth");
    assert_eq!(prop["kind"], "api", "backend con endpoints");
    assert_eq!(prop["detected_kind"], "backend");
    assert_eq!(prop["suggested_name"], "auth");
    assert_eq!(prop["analysis"]["totals"]["files"], 3);
    let plan = prop["plan_markdown"].as_str().unwrap();
    assert!(plan.contains("de `legacy/auth/`"), "{plan}");

    // Sus hechos quedan guardados, con rutas del repositorio: la función
    // `routes` y los dos endpoints son operaciones.
    assert_eq!(prop["facts"]["operation"], 3, "{prop}");
    let stored = myfactory_analyzer::store::facts_by_source(
        &facts_pool,
        started.id.parse().unwrap(),
        "legacy/auth",
    )
    .await
    .unwrap()
    .expect("hechos de la parte");
    assert_eq!(stored.version, "facts/v1");
    assert_eq!(stored.facts.len(), 3);
    assert!(
        stored
            .facts
            .iter()
            .all(|f| f.file.starts_with("legacy/auth/src/") && !f.id.is_empty()),
        "{:?}",
        stored.facts
    );

    // El analizador no crea módulos: los crea myfactory-memory con el nombre
    // que pone la persona. Analizar después la carpeta del módulo deja su
    // resumen en el módulo y no propone nada.
    let mut modules = ModuleServiceClient::new(mem_channel.clone());
    let module = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![NewModule {
                name: "login".into(),
                kind: ModuleKind::Api as i32,
                source_path: "legacy/auth".into(),
                analysis_id: started.id.clone(),
                plan_markdown: plan.to_owned(),
                ..Default::default()
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules
        .remove(0);
    let of_module = analyzer
        .start_analysis(StartAnalysisRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            path: "login".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_ne!(of_module.id, started.id);
    let of_module = wait_done(&mut analyzer, &of_module.id).await;
    assert_eq!(
        of_module.status(),
        AnalysisStatus::Succeeded,
        "{}",
        of_module.error
    );
    let module_result = myfactory_rpc::json::struct_to_json(of_module.result.as_ref().unwrap());
    assert_eq!(module_result["root"], "login");
    assert_eq!(
        module_result["proposed_modules"].as_array().unwrap().len(),
        0
    );
    let module = modules
        .get_module(GetModuleRequest {
            module_id: module.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    let summary = myfactory_rpc::json::struct_to_json(module.analysis.as_ref().unwrap());
    assert_eq!(summary["analysis_id"], of_module.id.as_str());
    assert_eq!(summary["totals"]["files"], 3);

    // Carpetas no válidas.
    for bad in ["../x", "legacy/../..", ".git"] {
        let r = analyzer
            .start_analysis(StartAnalysisRequest {
                project_id: p.id.clone(),
                requested_by: "test".into(),
                path: bad.into(),
            })
            .await;
        assert_eq!(r.unwrap_err().code(), tonic::Code::InvalidArgument, "{bad}");
    }

    // Listado sin informe.
    let list = analyzer
        .list_analyses(ListAnalysesRequest {
            project_id: p.id.clone(),
            page_size: 0,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(list.analyses.len(), 3);
    assert!(list.analyses.iter().all(|a| a.result.is_none()));

    // Progreso registrado (el último paso llega justo después de guardar el
    // estado en Postgres).
    let actions = || -> Vec<String> {
        tracker
            .steps
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.job_id == started.id)
            .map(|s| s.action.clone())
            .collect()
    };
    for _ in 0..100 {
        if actions().last().map(String::as_str) == Some("analysis.finish") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let actions = actions();
    assert_eq!(actions.first().map(String::as_str), Some("analysis.queued"));
    assert_eq!(actions.last().map(String::as_str), Some("analysis.finish"));
    assert!(actions.iter().filter(|a| *a == "analysis.progress").count() >= 6);

    // Grafo de legacy.
    if graph_addr.is_some() {
        let g = GraphServiceClient::new(mem_channel.clone())
            .get_graph(GetGraphRequest {
                project_id: p.id.clone(),
                prefix: "legacy/auth".into(),
                include_symbols: true,
                max_nodes: 0,
            })
            .await
            .unwrap()
            .into_inner();
        // El último análisis fue el de la carpeta del módulo.
        assert_eq!(g.analyzed_commit, of_module.commit);
        assert_ne!(of_module.commit, commit);
        let has_edge = |kind: &str, s: &str, t: &str| {
            g.edges
                .iter()
                .any(|e| e.kind == kind && e.source == s && e.target == t)
        };
        assert!(has_edge(
            "IMPORTS",
            "file:legacy/auth/src/index.ts",
            "file:legacy/auth/src/routes.ts"
        ));
        assert!(has_edge(
            "USES",
            "file:legacy/auth/src/index.ts",
            "package:fastify"
        ));
        assert!(
            g.nodes
                .iter()
                .any(|n| n.kind == "endpoint" && n.label == "POST /auth/login")
        );
        assert!(
            g.nodes
                .iter()
                .any(|n| n.kind == "symbol" && n.label == "routes")
        );
    }

    let _ = an_stop.send(());
    an.await.unwrap().unwrap();
    let _ = mem_stop.send(());
    mem.await.unwrap().unwrap();
}

async fn wait_done(
    analyzer: &mut AnalyzerServiceClient<tonic::transport::Channel>,
    id: &str,
) -> myfactory_proto::analyzer::v1::Analysis {
    for _ in 0..200 {
        let a = analyzer
            .get_analysis(GetAnalysisRequest {
                analysis_id: id.to_owned(),
            })
            .await
            .unwrap()
            .into_inner();
        if matches!(
            a.status(),
            AnalysisStatus::Succeeded | AnalysisStatus::Failed
        ) {
            return a;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("el análisis no terminó");
}
