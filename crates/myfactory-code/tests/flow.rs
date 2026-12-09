//! Prueba de punta a punta de myfactory-code con myfactory-memory real
//! (Postgres y git) y un proveedor de IA guionizado. Necesita
//! `TEST_DATABASE_URL`; sin ella, se salta.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use myfactory_code::sandbox::{
    CheckReport, CheckRequest, Ecosystem, ModuleCheck, Sandbox, StepResult,
};
use myfactory_code::tracker::MemoryTracker;
use myfactory_llm::scripted::{self, Scripted};
use myfactory_llm::{Block, StopReason};
use myfactory_proto::code::v1::{
    ApprovePlanRequest, CreatePlanRequest, GetPlanRequest, PlanStatus, RetryTaskRequest,
    SetTaskCyclesRequest, TaskStatus, code_service_client::CodeServiceClient,
};
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, ApproveRulesRequest, CreateModulesRequest, CreateProjectRequest,
    ImportZipChunk, ImportZipMetadata, IntegrateRequest, ModuleKind, NewModule, ReadFilesRequest,
    UpdateLlmSettingsRequest, UpdateModuleRequest, WorktreeMode, import_zip_chunk::Payload,
    module_service_client::ModuleServiceClient, project_service_client::ProjectServiceClient,
    workspace_service_client::WorkspaceServiceClient,
};
use serde_json::json;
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
        .max_connections(10)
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

/// Sandbox con resultados guionizados (por defecto, todo pasa). La
/// comprobación de la base al empezar cada tarea (una ruta `<módulo>/_`) va
/// por su propio guion.
#[derive(Default)]
struct FakeSandbox {
    results: Mutex<Vec<bool>>,
    base_results: Mutex<Vec<bool>>,
    calls: Mutex<Vec<Vec<String>>>,
}

#[tonic::async_trait]
impl Sandbox for FakeSandbox {
    async fn check(&self, req: CheckRequest<'_>) -> CheckReport {
        self.calls.lock().unwrap().push(req.changed.to_vec());
        let base = req.changed.iter().any(|c| c == "_" || c.ends_with("/_"));
        let passed = {
            let mut r = if base {
                self.base_results.lock().unwrap()
            } else {
                self.results.lock().unwrap()
            };
            if r.is_empty() { true } else { r.remove(0) }
        };
        CheckReport {
            passed,
            infra_error: false,
            note: String::new(),
            modules: vec![ModuleCheck {
                dir: "web".into(),
                ecosystem: Ecosystem::Node,
                steps: vec![StepResult {
                    name: "tests".into(),
                    ok: passed,
                    output: if passed {
                        String::new()
                    } else {
                        "FAIL suma.test.ts: esperado 3".into()
                    },
                }],
            }],
        }
    }
}

const SONNET: &str = "claude-sonnet-5-5";
const OPUS: &str = "claude-opus-5-5";

fn review(approved: bool, issues: &[&str]) -> myfactory_llm::Response {
    scripted::text(
        SONNET,
        &json!({"approved": approved, "issues": issues, "summary": if approved {"Correcto"} else {"Faltan cosas"}}).to_string(),
        1_000,
    )
}

#[tokio::test]
async fn plan_approve_program_verify_integrate() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // myfactory-memory real.
    let mem_pool = pool(&url, "memory_test").await;
    myfactory_memory::MIGRATOR.run(&mem_pool).await.unwrap();
    let mem_ctx = Arc::new(myfactory_memory::Ctx {
        pool: mem_pool,
        config: myfactory_memory::Config::with_workspaces(dir.path().join("workspaces")),
        tracker: Arc::new(myfactory_memory::tracker::MemoryTracker::default()),
        graph: Arc::new(myfactory_memory::graph::NoGraph),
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

    // Proyecto con código importado y plan.
    let mut projects = ProjectServiceClient::new(mem_channel.clone());
    let p = projects
        .create_project(CreateProjectRequest {
            name: format!("Código {}", uuid::Uuid::new_v4()),
        })
        .await
        .unwrap()
        .into_inner();
    let bytes = zip(&[
        (
            "app/package.json",
            r#"{"name":"app","scripts":{"test":"jest"}}"#,
        ),
        (
            "app/src/suma.ts",
            "export const suma = (a: number, b: number) => a - b;\n",
        ),
    ]);
    WorkspaceServiceClient::new(mem_channel.clone())
        .import_zip(tokio_stream::iter(vec![
            ImportZipChunk {
                payload: Some(Payload::Metadata(ImportZipMetadata {
                    project_id: p.id.clone(),
                    file_name: "app.zip".into(),
                    size_bytes: bytes.len() as i64,
                    import_name: String::new(),
                    ..Default::default()
                })),
            },
            ImportZipChunk {
                payload: Some(Payload::Data(bytes)),
            },
        ]))
        .await
        .unwrap();
    // El módulo `web` sale de la importación y tiene su propio plan.
    let mut modules = ModuleServiceClient::new(mem_channel.clone());
    let module = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![NewModule {
                name: "web".into(),
                kind: ModuleKind::Frontend as i32,
                source_path: "legacy/app".into(),
                plan_markdown: "# Plan\n\n- Corregir suma\n- Añadir resta".into(),
                ..Default::default()
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules
        .remove(0);
    // El módulo empieza vacío (el legacy no se copia): esta prueba parte de
    // un módulo que ya tiene código, así que se lo pone una integración.
    {
        let mut ws = WorkspaceServiceClient::new(mem_channel.clone());
        let w = ws
            .acquire_worktree(AcquireWorktreeRequest {
                project_id: p.id.clone(),
                mode: WorktreeMode::Write as i32,
                base_commit: String::new(),
                holder: "test".into(),
                job_id: String::new(),
                ttl_seconds: 0,
            })
            .await
            .unwrap()
            .into_inner();
        let root = std::path::Path::new(&w.path).join("web");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{"name":"app","scripts":{"test":"jest"}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("src/suma.ts"),
            "export const suma = (a: number, b: number) => a - b;\n",
        )
        .unwrap();
        // Todo módulo se genera desde sus reglas aprobadas: unas mínimas.
        std::fs::create_dir_all(root.join("rules")).unwrap();
        std::fs::write(
            root.join("rules/vocabulary.json"),
            json!({"version": "rules/v1", "terms": [{
                "id": "calculation", "name": "Cálculo",
                "attributes": [{"id": "result", "type": "integer", "required": true}],
                "trace": [], "confidence": "high", "status": "edited"
            }]})
            .to_string(),
        )
        .unwrap();
        ws.integrate(IntegrateRequest {
            worktree_id: w.id,
            commit_message: "Código de partida del módulo".into(),
            job_id: String::new(),
        })
        .await
        .unwrap();
    }
    modules
        .approve_rules(ApproveRulesRequest {
            module_id: module.id.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap();
    // Límites pequeños para probar el bloqueo.
    projects
        .update_llm_settings(UpdateLlmSettingsRequest {
            project_id: p.id.clone(),
            overrides: myfactory_rpc::json::json_to_struct(
                &json!({"limits": {"cycles_per_task": 2}}),
            ),
        })
        .await
        .unwrap();

    // myfactory-code con IA guionizada.
    let llm = Arc::new(Scripted::new());
    let sandbox = Arc::new(FakeSandbox::default());
    let tracker = Arc::new(MemoryTracker::default());
    let code_pool = pool(&url, "code_test").await;
    myfactory_code::MIGRATOR.run(&code_pool).await.unwrap();
    let ctx = Arc::new(myfactory_code::Ctx {
        pool: code_pool,
        config: myfactory_code::Config {
            poll_interval: Duration::from_millis(100),
            max_concurrent_tasks: 3,
            sandbox_root: dir.path().join("sandbox"),
            ..Default::default()
        },
        memory: myfactory_code::Memory::new(mem_channel.clone()),
        tracker: tracker.clone(),
        providers: myfactory_llm::Providers::new().with("claude", llm.clone()),
        sandbox: sandbox.clone(),
        wake: tokio::sync::Notify::new(),
        ship: None,
        distill: None,
    });
    let socket = dir.path().join("myfactory-code.sock");
    let (stop, rx) = tokio::sync::oneshot::channel::<()>();
    let s = socket.clone();
    let code_pool = ctx.pool.clone();
    let server = tokio::spawn(async move {
        myfactory_code::serve(ctx, &s, async {
            let _ = rx.await;
        })
        .await
    });
    wait_for(&socket).await;
    let mut code = CodeServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());

    // --- Guion ---------------------------------------------------------------
    // Planificador (perfil deep): dos tareas, la 2 depende de la 1.
    llm.push(scripted::text(
        OPUS,
        &json!({"tasks": [
            {"title": "Corregir suma", "description": "suma resta en vez de sumar",
             "files": ["web/src/suma.ts"], "acceptance_criteria": ["suma(1,2) == 3"],
             "complexity": "medium", "depends_on": []},
            {"title": "Añadir resta", "description": "nueva función resta",
             "files": ["web/src/resta.ts"], "acceptance_criteria": ["resta(3,1) == 2"],
             "complexity": "medium", "depends_on": [1]}
        ]})
        .to_string(),
        50_000,
    ));
    // Tarea 1: lee, edita, termina; las comprobaciones fallan una vez; corrige; revisión aprueba.
    llm.push(scripted::tool_calls(
        SONNET,
        &[(
            "t1",
            "read_file",
            json!({"path": "web/src/suma.ts", "start_line": 0, "end_line": 0}),
        )],
        2_000,
    ));
    llm.push(scripted::tool_calls(
        SONNET,
        &[(
            "t2",
            "edit_file",
            json!({"path": "web/src/suma.ts", "old_text": "a - b", "new_text": "a + b"}),
        )],
        2_000,
    ));
    llm.push(scripted::text(SONNET, "Corregida la suma.", 1_000));
    llm.push(scripted::text(
        SONNET,
        "Revisado: los tests ya pasan.",
        1_000,
    ));
    llm.push(review(true, &[]));
    // Tarea 2: la revisión rechaza dos veces y agota los 2 ciclos → bloqueada.
    llm.push(scripted::tool_calls(
        SONNET,
        &[(
            "t3",
            "write_file",
            json!({"path": "web/src/resta.ts", "content": "export const resta = 1;\n"}),
        )],
        2_000,
    ));
    llm.push(scripted::text(SONNET, "Añadida resta.", 1_000));
    llm.push(review(false, &["resta no es una función"]));
    // Segundo ciclo con el perfil superior (subida tras dos rechazos: aún no).
    llm.push(scripted::text(SONNET, "Creo que está bien.", 1_000));
    llm.push(review(false, &["sigue sin ser una función"]));
    sandbox.results.lock().unwrap().extend([false, true]);
    // El plan parte de una base sana; la tarea 1 también; la 2, de una que ya
    // no pasa los tests.
    sandbox
        .base_results
        .lock()
        .unwrap()
        .extend([true, true, false]);

    // --- Flujo ---------------------------------------------------------------
    // Un cambio pedido necesita código: el módulo aún no tiene ningún plan terminado.
    let early = code
        .create_plan(CreatePlanRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            module_id: module.id.clone(),
            request: "Arregla la suma".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(early.code(), tonic::Code::FailedPrecondition);
    assert!(
        early.message().contains("aún no tiene código"),
        "{}",
        early.message()
    );
    let plan = code
        .create_plan(CreatePlanRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            module_id: module.id.clone(),
            request: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(plan.module_id, module.id);
    assert_eq!(plan.module_name, "web");
    // Sin módulo no hay plan.
    let no_module = code
        .create_plan(CreatePlanRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            module_id: String::new(),
            request: String::new(),
        })
        .await;
    assert_eq!(no_module.unwrap_err().code(), tonic::Code::InvalidArgument);
    let plan = wait(&mut code, &plan.id, |pl| {
        pl.status() == PlanStatus::Proposed
    })
    .await;
    assert_eq!(plan.tasks.len(), 2);
    assert_eq!(plan.tasks[1].depends_on, [1]);
    assert!(
        plan.tasks
            .iter()
            .all(|t| t.status() == TaskStatus::Proposed)
    );

    // Aprobar solo la 2 no se puede: depende de la 1.
    let e = code
        .approve_plan(ApprovePlanRequest {
            plan_id: plan.id.clone(),
            approved_seqs: vec![2],
            approved_by: "test".into(),
            max_cycles: Default::default(),
        })
        .await
        .unwrap_err();
    assert!(e.message().contains("depende"), "{}", e.message());
    // Los ciclos de cada tarea van de 1 a 20.
    let e = code
        .approve_plan(ApprovePlanRequest {
            plan_id: plan.id.clone(),
            approved_seqs: vec![],
            approved_by: "test".into(),
            max_cycles: [(1, 0)].into(),
        })
        .await
        .unwrap_err();
    assert!(e.message().contains("de 1 a 20"), "{}", e.message());
    code.approve_plan(ApprovePlanRequest {
        plan_id: plan.id.clone(),
        approved_seqs: vec![],
        approved_by: "test".into(),
        max_cycles: [(1, 5)].into(),
    })
    .await
    .unwrap();

    let plan = wait(&mut code, &plan.id, |pl| pl.status() == PlanStatus::Done).await;
    let (t1, t2) = (&plan.tasks[0], &plan.tasks[1]);
    assert_eq!(t1.status(), TaskStatus::Integrated, "{}", t1.status_reason);
    assert_eq!(
        (t1.max_cycles, t2.max_cycles),
        (5, 0),
        "la 2 usa el límite del proyecto"
    );
    assert!(plan.default_cycles > 0);
    assert_eq!(t1.changed_paths, ["web/src/suma.ts"]);
    assert_eq!(t1.cycles, 2, "las comprobaciones fallaron una vez");
    assert!(!t1.commit.is_empty());
    assert_eq!(t2.status(), TaskStatus::Blocked);
    assert!(
        t2.status_reason.contains("2 ciclos"),
        "{}",
        t2.status_reason
    );
    assert_eq!(llm.remaining(), 0, "se usó todo el guion");

    // El código integrado está en main; lo de la tarea bloqueada no.
    let files = WorkspaceServiceClient::new(mem_channel.clone())
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            commit: String::new(),
            paths: vec!["web/src/suma.ts".into()],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        String::from_utf8_lossy(&files.files[0].content),
        "export const suma = (a: number, b: number) => a + b;\n"
    );
    let missing = WorkspaceServiceClient::new(mem_channel.clone())
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            commit: String::new(),
            paths: vec!["web/src/resta.ts".into()],
        })
        .await;
    assert!(missing.is_err());

    // El programador vio el fallo de las comprobaciones y el revisor el diff.
    let requests = llm.requests.lock().unwrap().clone();
    let has_text = |r: &myfactory_llm::Request, needle: &str| {
        r.messages.iter().flat_map(|m| &m.content).any(|b| match b {
            Block::Text(t) => t.contains(needle),
            Block::ToolResult { content, .. } => content.contains(needle),
            _ => false,
        })
    };
    assert!(requests.iter().any(|r| has_text(r, "FAIL suma.test.ts")));
    assert!(
        requests
            .iter()
            .any(|r| has_text(r, "+export const suma = (a: number, b: number) => a + b;"))
    );
    assert!(
        requests
            .iter()
            .any(|r| has_text(r, "resta no es una función"))
    );
    // La base rota de la tarea 2: la ven el programador desde el primer
    // turno y el revisor, que acepta los arreglos fuera de lo previsto.
    let broken: Vec<_> = requests
        .iter()
        .filter(|r| has_text(r, "<base_rota>"))
        .collect();
    assert!(broken.iter().any(|r| !r.tools.is_empty()), "el programador");
    assert!(broken.iter().any(|r| r.json_schema.is_some()), "el revisor");
    assert!(
        !has_text(&requests[1], "<base_rota>"),
        "la tarea 1 partió de una base sana"
    );
    assert_eq!(
        requests[0].model, OPUS,
        "el planificador usa el perfil deep"
    );
    assert!(requests[0].json_schema.is_some());
    assert!(requests[1].tools.iter().any(|t| t.name == "edit_file"));
    assert_eq!(requests[1].model, SONNET, "complejidad media → standard");

    // Costes y pasos con uso de IA.
    let total: i64 = 50_000 + 2_000 * 3 + 1_000 * 7;
    assert_eq!(plan.cost_micros_usd, total);
    let steps = tracker.steps.lock().unwrap().clone();
    let llm_steps: Vec<_> = steps.iter().filter(|s| s.action == "llm.call").collect();
    assert_eq!(llm_steps.len(), 11);
    assert!(llm_steps.iter().all(|s| s.llm_usage.is_some()));
    assert!(steps.iter().any(|s| s.action == "task.blocked"));
    assert_eq!(
        steps.iter().filter(|s| s.action == "task.base").count(),
        1,
        "solo la base de la tarea 2 estaba rota"
    );
    assert!(
        !steps.iter().any(|s| s.action == "plan.base"),
        "al planificar la base estaba sana: no hay tarea de arreglo"
    );
    assert!(
        steps
            .iter()
            .any(|s| s.action == "task.integrated" && !s.commit.is_empty())
    );
    // Etapas en Tracking: el planificador, cada ciclo del programador y la
    // revisión; y los tiempos guardados (la planificación y lo que programó
    // la tarea integrada).
    for action in ["plan.planner", "task.program", "task.reviewing"] {
        assert!(steps.iter().any(|s| s.action == action), "falta {action}");
    }
    assert!(
        plan.planning_ms > 0,
        "se guarda lo que tardó la planificación"
    );
    let integrated = plan
        .tasks
        .iter()
        .find(|t| t.status() == TaskStatus::Integrated)
        .unwrap();
    assert!(integrated.program_ms + integrated.checks_ms + integrated.review_ms > 0);

    // Mientras la tarea 2 espera, el módulo se renombra: al reintentarla
    // escribe en la carpeta nueva.
    modules
        .rename_module(myfactory_proto::memory::v1::RenameModuleRequest {
            module_id: module.id.clone(),
            name: "tienda".into(),
            requested_by: "test".into(),
        })
        .await
        .unwrap();

    // Reintentar la bloqueada: vuelve a la cola con más presupuesto y el plan se reabre.
    llm.push(scripted::tool_calls(SONNET, &[("t9", "write_file", json!({"path": "tienda/src/resta.ts", "content": "export const resta = (a: number, b: number) => a - b;\n"}))], 1_000));
    llm.push(scripted::text(SONNET, "Ahora es una función.", 1_000));
    llm.push(review(true, &[]));
    // Fuera de rango, no; con 2 ciclos, la tarea los guarda.
    let e = code
        .retry_task(RetryTaskRequest {
            task_id: t2.id.clone(),
            requested_by: "test".into(),
            max_cycles: 21,
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), tonic::Code::InvalidArgument);
    let retried = code
        .retry_task(RetryTaskRequest {
            task_id: t2.id.clone(),
            requested_by: "test".into(),
            max_cycles: 2,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(retried.max_cycles, 2, "el reintento elige sus ciclos");
    let plan = wait(&mut code, &plan.id, |pl| {
        pl.status() == PlanStatus::Done && pl.tasks[1].status() == TaskStatus::Integrated
    })
    .await;
    assert_eq!(plan.tasks[1].changed_paths, ["tienda/src/resta.ts"]);
    // Una tarea terminada ya no cambia sus ciclos.
    let e = code
        .set_task_cycles(SetTaskCyclesRequest {
            task_id: t2.id.clone(),
            max_cycles: 10,
            requested_by: "test".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), tonic::Code::FailedPrecondition, "{}", e.message());
    assert_eq!(
        plan.module_name, "tienda",
        "la copia del plan sigue al módulo"
    );

    // Refusal: la tarea queda bloqueada y no se ejecuta nada de ese turno.
    let refusal = myfactory_llm::scripted::response(
        SONNET,
        StopReason::Refusal {
            category: Some("cyber".into()),
        },
        vec![],
        0,
    );
    modules
        .update_module(UpdateModuleRequest {
            module_id: module.id.clone(),
            kind: None,
            plan_markdown: Some("# Otro".into()),
            analysis: None,
        })
        .await
        .unwrap();
    llm.push(scripted::text(
        OPUS,
        &json!({"tasks": [{"title": "X", "description": "", "files": ["tienda/x.ts"],
        "acceptance_criteria": [], "complexity": "medium", "depends_on": []}]})
        .to_string(),
        1_000,
    ));
    llm.push(refusal);
    let plan2 = code
        .create_plan(CreatePlanRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            module_id: module.id.clone(),
            request: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    wait(&mut code, &plan2.id, |pl| {
        pl.status() == PlanStatus::Proposed
    })
    .await;
    code.approve_plan(ApprovePlanRequest {
        plan_id: plan2.id.clone(),
        approved_seqs: vec![],
        approved_by: "test".into(),
        max_cycles: Default::default(),
    })
    .await
    .unwrap();
    let plan2 = wait(&mut code, &plan2.id, |pl| pl.status() == PlanStatus::Done).await;
    assert_eq!(plan2.tasks[0].status(), TaskStatus::Blocked);
    assert!(plan2.tasks[0].status_reason.contains("cyber"));

    // Parar el plan lo vuelve a dejar propuesto: la bloqueada vuelve a estar
    // pendiente de aprobación. Un plan ya propuesto no se para.
    let stopped = code
        .stop_plan(myfactory_proto::code::v1::StopPlanRequest {
            plan_id: plan2.id.clone(),
            stopped_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(stopped.status(), PlanStatus::Proposed);
    assert_eq!(stopped.tasks[0].status(), TaskStatus::Proposed);
    assert!(stopped.tasks[0].status_reason.is_empty());
    let again = code
        .stop_plan(myfactory_proto::code::v1::StopPlanRequest {
            plan_id: plan2.id.clone(),
            stopped_by: "test".into(),
        })
        .await;
    assert_eq!(again.unwrap_err().code(), tonic::Code::FailedPrecondition);
    // Una tarea pendiente de aprobación no se empieza suelta: se aprueba.
    let start = code
        .start_task(myfactory_proto::code::v1::StartTaskRequest {
            task_id: stopped.tasks[0].id.clone(),
            requested_by: "test".into(),
        })
        .await;
    assert_eq!(start.unwrap_err().code(), tonic::Code::FailedPrecondition);
    assert!(
        tracker
            .steps
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.action == "plan.stopped" && s.job_id == plan2.id)
    );

    // Pausar: solo un plan en marcha. Un plan pausado no despacha su cola, y
    // se puede parar (vuelve a propuesto) o reanudar.
    use myfactory_proto::code::v1::{PausePlanRequest, ResumePlanRequest};
    let pause = |id: String| PausePlanRequest {
        plan_id: id,
        paused_by: "test".into(),
    };
    let resume = |id: String| ResumePlanRequest {
        plan_id: id,
        resumed_by: "test".into(),
    };
    let r = code.pause_plan(pause(plan2.id.clone())).await;
    assert_eq!(r.unwrap_err().code(), tonic::Code::FailedPrecondition);
    let r = code.resume_plan(resume(plan2.id.clone())).await;
    assert_eq!(r.unwrap_err().code(), tonic::Code::FailedPrecondition);
    let plan2_id: uuid::Uuid = plan2.id.parse().unwrap();
    sqlx::query("UPDATE plans SET status = 'paused' WHERE id = $1")
        .bind(plan2_id)
        .execute(&code_pool)
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET status = 'queued', queued_at = now() WHERE plan_id = $1")
        .bind(plan2_id)
        .execute(&code_pool)
        .await
        .unwrap();
    let ready = myfactory_code::store::ready_tasks(&code_pool, 100)
        .await
        .unwrap();
    assert!(ready.iter().all(|t| t.plan_id != plan2_id));
    // Sigue pausado (el runner no lo cierra: le queda cola) y no se pausa dos veces.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let paused = code
        .get_plan(GetPlanRequest {
            plan_id: plan2.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(paused.status(), PlanStatus::Paused);
    assert_eq!(paused.tasks[0].status(), TaskStatus::Queued);
    let r = code.pause_plan(pause(plan2.id.clone())).await;
    assert_eq!(r.unwrap_err().code(), tonic::Code::FailedPrecondition);
    let stopped = code
        .stop_plan(myfactory_proto::code::v1::StopPlanRequest {
            plan_id: plan2.id.clone(),
            stopped_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(stopped.status(), PlanStatus::Proposed);
    assert_eq!(stopped.tasks[0].status(), TaskStatus::Proposed);
    // Reanudar uno pausado despacha su cola donde la dejó.
    llm.push(myfactory_llm::scripted::response(
        SONNET,
        StopReason::Refusal {
            category: Some("cyber".into()),
        },
        vec![],
        0,
    ));
    let mut tx = code_pool.begin().await.unwrap();
    sqlx::query("UPDATE plans SET status = 'paused' WHERE id = $1")
        .bind(plan2_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET status = 'queued', queued_at = now() WHERE plan_id = $1")
        .bind(plan2_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let resumed = code
        .resume_plan(resume(plan2.id.clone()))
        .await
        .unwrap()
        .into_inner();
    assert_ne!(resumed.status(), PlanStatus::Paused);
    let done = wait(&mut code, &plan2.id, |pl| pl.status() == PlanStatus::Done).await;
    assert_eq!(done.tasks[0].status(), TaskStatus::Blocked);
    code.stop_plan(myfactory_proto::code::v1::StopPlanRequest {
        plan_id: plan2.id.clone(),
        stopped_by: "test".into(),
    })
    .await
    .unwrap();
    assert!(
        tracker
            .steps
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.action == "plan.resumed")
    );

    // Un cambio pedido con un prompt, ya con código: el planificador propone
    // sus tareas y el plan guarda el cambio.
    llm.push(scripted::text(
        OPUS,
        &json!({"tasks": [{"title": "Notas en la suma", "description": "Cambio pedido: añade notas",
        "files": ["tienda/src/suma.ts"], "acceptance_criteria": ["test de notas"],
        "complexity": "low", "depends_on": []}]})
        .to_string(),
        1_000,
    ));
    let change = code
        .create_plan(CreatePlanRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            module_id: module.id.clone(),
            request: "  Añade notas a la suma  ".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(change.request, "Añade notas a la suma");
    let change = wait(&mut code, &change.id, |pl| {
        pl.status() == PlanStatus::Proposed
    })
    .await;
    assert_eq!(change.tasks.len(), 1);
    assert_eq!(change.tasks[0].title, "Notas en la suma");
    assert!(
        tracker
            .steps
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.action == "plan.queued"
                && s.job_id == change.id
                && s.message.contains("Cambio en"))
    );
    // Demasiado largo: no se encola.
    let long = code
        .create_plan(CreatePlanRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            module_id: module.id.clone(),
            request: "x".repeat(8001),
        })
        .await
        .unwrap_err();
    assert_eq!(long.code(), tonic::Code::InvalidArgument);

    // El presupuesto del proyecto es común: lo que gasta myfactory-ship con el
    // LLM también cuenta, y el planificador ya no llama al modelo.
    projects
        .update_llm_settings(UpdateLlmSettingsRequest {
            project_id: p.id.clone(),
            overrides: myfactory_rpc::json::json_to_struct(
                &json!({"limits": {"cycles_per_task": 2, "project_budget_usd": 1.0}}),
            ),
        })
        .await
        .unwrap();
    tracker
        .steps
        .lock()
        .unwrap()
        .push(myfactory_proto::tracking::v1::RecordStepRequest {
            project_id: p.id.clone(),
            service: "myfactory-ship".into(),
            action: "llm.call".into(),
            llm_usage: Some(myfactory_proto::tracking::v1::LlmUsage {
                cost_micros_usd: 1_000_000,
                ..Default::default()
            }),
            ..Default::default()
        });
    let pending_before = llm.remaining();
    let plan3 = code
        .create_plan(CreatePlanRequest {
            project_id: p.id.clone(),
            requested_by: "test".into(),
            module_id: module.id.clone(),
            request: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    let plan3 = wait(&mut code, &plan3.id, |pl| pl.status() == PlanStatus::Failed).await;
    assert!(
        plan3.error.contains("presupuesto del proyecto"),
        "{}",
        plan3.error
    );
    assert_eq!(llm.remaining(), pending_before, "no se llamó al modelo");

    let _ = stop.send(());
    server.await.unwrap().unwrap();
    let _ = mem_stop.send(());
    mem.await.unwrap().unwrap();
}

async fn wait(
    code: &mut CodeServiceClient<tonic::transport::Channel>,
    id: &str,
    done: impl Fn(&myfactory_proto::code::v1::Plan) -> bool,
) -> myfactory_proto::code::v1::Plan {
    let mut last = None;
    for _ in 0..300 {
        let p = code
            .get_plan(GetPlanRequest { plan_id: id.into() })
            .await
            .unwrap()
            .into_inner();
        if done(&p) {
            return p;
        }
        last = Some(p);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("el plan no llegó al estado esperado: {last:#?}");
}
