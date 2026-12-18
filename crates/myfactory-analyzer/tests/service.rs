//! Prueba de punta a punta: myfactory-memory real (Postgres y git reales) y
//! myfactory-analyzer con su cola. Necesita `TEST_DATABASE_URL`; con
//! `TEST_MYGRAPH_ADDR` también comprueba el grafo.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use myfactory_analyzer::tracker::MemoryTracker;
use myfactory_llm::scripted::{self, Scripted};
use myfactory_proto::analyzer::v1::{
    AnalysisStatus, GetAnalysisRequest, GetRulesExtractionRequest, ListAnalysesRequest,
    ListRulesExtractionsRequest, RulesExtractionStatus, StartAnalysisRequest,
    StartRulesExtractionRequest, analyzer_service_client::AnalyzerServiceClient,
};
use myfactory_proto::memory::v1::{
    CreateModulesRequest, CreateProjectRequest, GetGraphRequest, GetModuleRequest, ImportZipChunk,
    ImportZipMetadata, ModuleKind, NewModule, ReadFilesRequest,
    graph_service_client::GraphServiceClient, import_zip_chunk::Payload,
    module_service_client::ModuleServiceClient, project_service_client::ProjectServiceClient,
    workspace_service_client::WorkspaceServiceClient,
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
    // El "modelo" de la extracción de reglas: cuatro respuestas guionizadas
    // (vocabulario, operaciones, reglas y flujos).
    let llm = Arc::new(Scripted::new());
    let model = "claude-opus-5-5";
    // Vocabulario y operaciones van con el modelo rápido (extract_rules_light).
    let light = "claude-sonnet-5-5";
    let tr = |line: u32, fact: &str| serde_json::json!([{"file": "legacy/auth/src/routes.ts", "line": line, "fact": fact}]);
    llm.push(scripted::text(
        light,
        &serde_json::json!({"terms": [{"id": "credentials", "name": "Credenciales",
            "attributes": [{"id": "user", "type": "string", "required": true}],
            "trace": tr(1, "operation:1"), "confidence": "high", "status": "extracted"}]})
        .to_string(),
        1_000,
    ))
    .push(scripted::text(
        light,
        &serde_json::json!({"operations": [{"id": "Login", "kind": "command",
            "description": "Inicia una sesión.", "exposure": "public",
            "input": [{"id": "user", "type": "string", "required": true}],
            "errors": [{"id": "EMPTY_USER", "description": "Falta el usuario."}],
            "reads": ["credentials"],
            "trace": tr(3, "operation:2"), "confidence": "high", "status": "extracted"}]})
        .to_string(),
        1_000,
    ))
    .push(scripted::text(
        model,
        &serde_json::json!({"rules": [{"id": "R-001", "kind": "obligation",
            "statement": "Para iniciar sesión hace falta un usuario.",
            "condition": "credentials.user != \"\"", "terms": ["credentials.user"],
            "applies_to": ["Login"], "trace": tr(5, "branch:1"),
            "confidence": "medium", "status": "extracted"}],
            "error_links": [{"operation": "Login", "error": "EMPTY_USER", "rule": "R-001"}]})
        .to_string(),
        1_000,
    ))
    // Una api también lleva flujos.
    .push(scripted::text(
        model,
        &serde_json::json!({"flows": [{"operation": "Login", "flow": [
            {"step": "fail", "when": "input.user = \"\"", "error": "EMPTY_USER"},
            {"step": "return"}
        ]}]})
        .to_string(),
        1_000,
    ));
    let ctx = Arc::new(myfactory_analyzer::Ctx {
        pool: an_pool,
        config: myfactory_analyzer::Config {
            poll_interval: Duration::from_millis(100),
            ..Default::default()
        },
        memory: myfactory_analyzer::Memory::new(mem_channel.clone()),
        tracker: tracker.clone(),
        wake: tokio::sync::Notify::new(),
        providers: myfactory_llm::Providers::new().with("claude", llm.clone()),
        wake_rules: tokio::sync::Notify::new(),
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
            "export function routes(app: any) {\n  app.post<{ Body: { u: string } }>(\n    '/auth/login',\n    async (req: any) => {\n      if (!req.body.u) { throw new Error('user'); }\n      return {};\n    }\n  );\n}\n",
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
                ..Default::default()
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
            .starts_with("# Plan for auth\n")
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
    // El análisis no escribe planes: el de cada módulo lo escribe la persona.
    assert!(prop.get("plan_markdown").is_none(), "{prop}");
    assert!(prop["notes"].is_array(), "{prop}");
    let plan =
        "# Plan de login\n<!-- instrucciones de la plantilla -->\nNo migres el cierre de sesión.\n";

    // Sus hechos quedan guardados, con rutas del repositorio: la función
    // `routes` y los dos endpoints son operaciones; la guarda, una condición.
    assert_eq!(prop["facts"]["operation"], 3, "{prop}");
    assert_eq!(prop["facts"]["branch"], 1, "{prop}");
    let stored = myfactory_analyzer::store::facts_by_source(
        &facts_pool,
        started.id.parse().unwrap(),
        "legacy/auth",
    )
    .await
    .unwrap()
    .expect("hechos de la parte");
    assert_eq!(stored.version, "facts/v1");
    assert_eq!(stored.facts.len(), 4);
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
    // La carpeta del módulo empieza vacía (solo su .gitkeep): el código
    // legacy no se copia, el módulo se escribirá desde sus reglas.
    assert_eq!(summary["totals"]["files"], 1);

    // Extracción de reglas del módulo, a partir de los hechos de su parte.
    let extraction = analyzer
        .start_rules_extraction(StartRulesExtractionRequest {
            module_id: module.id.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let extraction = {
        let mut e = extraction;
        for _ in 0..300 {
            let s = e.status();
            if s != RulesExtractionStatus::Queued && s != RulesExtractionStatus::Running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            e = analyzer
                .get_rules_extraction(GetRulesExtractionRequest {
                    extraction_id: e.id.clone(),
                })
                .await
                .unwrap()
                .into_inner();
        }
        e
    };
    assert_eq!(
        extraction.status(),
        RulesExtractionStatus::Succeeded,
        "{}",
        extraction.error
    );
    assert_eq!(llm.remaining(), 0, "las cuatro respuestas usadas");
    assert_eq!(extraction.cost_micros_usd, 4_000);
    let report = myfactory_rpc::json::struct_to_json(extraction.report.as_ref().unwrap());
    assert_eq!(report["counts"]["rules"], 1, "{report}");
    assert_eq!(
        report["needs_review"], 1,
        "confianza media: para revisar: {report}"
    );
    assert!(report.get("plan_updated").is_none(), "{report}");

    // Las reglas están en main, en la carpeta del módulo, y son válidas.
    let read = WorkspaceServiceClient::new(mem_channel.clone())
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            commit: String::new(),
            paths: vec![
                "login/rules/vocabulary.json".into(),
                "login/rules/rules.json".into(),
                "login/rules/operations.json".into(),
            ],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(read.commit, extraction.commit);
    let files: std::collections::BTreeMap<String, String> = read
        .files
        .iter()
        .map(|f| {
            (
                f.path.rsplit('/').next().unwrap().to_owned(),
                String::from_utf8(f.content.clone()).unwrap(),
            )
        })
        .collect();
    let (set, issues) = myfactory_rules::RuleSet::parse(&files);
    assert!(issues.is_empty(), "{issues:?}");
    assert!(myfactory_rules::validate(&set, &Default::default()).is_valid());
    let login = set.operation("Login").unwrap();
    assert_eq!(login.errors[0].rules, ["R-001"]);

    // La extracción no toca el plan del módulo: es de la persona.
    let module = modules
        .get_module(GetModuleRequest {
            module_id: module.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(module.plan_markdown, plan);
    let listed = analyzer
        .list_rules_extractions(ListRulesExtractionsRequest {
            module_id: module.id.clone(),
            page_size: 0,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(listed.extractions.len(), 1);
    // Las llamadas quedan en Tracking con su propósito y su modelo.
    let calls: Vec<_> = tracker
        .steps
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.job_id == extraction.id && s.action == "llm.call")
        .filter_map(|s| s.llm_usage.clone())
        .collect();
    let used: Vec<(&str, &str)> = calls
        .iter()
        .map(|u| (u.purpose.as_str(), u.model.as_str()))
        .collect();
    assert_eq!(
        used,
        [
            ("extract_rules_light", light),
            ("extract_rules_light", light),
            ("extract_rules", model),
            ("extract_rules", model),
        ]
    );
    // El texto dice el paso y el modelo de verdad.
    let messages: Vec<String> = tracker
        .steps
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.job_id == extraction.id && s.action == "llm.call")
        .map(|s| s.message.clone())
        .collect();
    assert_eq!(
        messages,
        [
            format!("Rules (vocabulario) with {light}"),
            format!("Rules (operaciones) with {light}"),
            format!("Rules (reglas y decisiones) with {model}"),
            format!("Rules (flujos) with {model}"),
        ]
    );

    // Un módulo creado a mano no tiene de dónde sacar reglas.
    let manual = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![NewModule {
                name: "manual".into(),
                kind: ModuleKind::Service as i32,
                ..Default::default()
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules
        .remove(0);
    let err = analyzer
        .start_rules_extraction(StartRulesExtractionRequest {
            module_id: manual.id,
            requested_by: "test".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), tonic::Code::FailedPrecondition);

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
