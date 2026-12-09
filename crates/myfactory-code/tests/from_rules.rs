//! Un módulo `service` que sale de un análisis se escribe desde sus reglas,
//! en Rust y con gRPC: myfactory-memory real (Postgres y git reales) y
//! myfactory-code con IA guionizada y un sandbox falso. Necesita
//! `TEST_DATABASE_URL`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use myfactory_code::sandbox::{
    CheckReport, CheckRequest, Ecosystem, ModuleCheck, Sandbox, StepResult,
};
use myfactory_code::tracker::MemoryTracker;
use myfactory_llm::Block;
use myfactory_llm::scripted::{self, Scripted};
use myfactory_proto::code::v1::{
    ApprovePlanRequest, CreatePlanRequest, GetPlanRequest, PlanStatus, TaskStatus,
    code_service_client::CodeServiceClient,
};
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, ApproveRulesRequest, CreateModulesRequest, CreateProjectRequest,
    GetModuleRequest, IntegrateRequest, ModuleKind, NewModule, ReadFilesRequest, WorktreeMode,
    module_service_client::ModuleServiceClient, project_service_client::ProjectServiceClient,
    workspace_service_client::WorkspaceServiceClient,
};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tonic::transport::Channel;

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

async fn wait_for(path: &Path) {
    for _ in 0..200 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no apareció {}", path.display());
}

/// Sandbox en el que todo compila y pasa: lo que se prueba aquí es lo que
/// añade escribir desde reglas.
#[derive(Default)]
struct PassingSandbox {
    calls: Mutex<u32>,
}

#[tonic::async_trait]
impl Sandbox for PassingSandbox {
    async fn check(&self, _req: CheckRequest<'_>) -> CheckReport {
        *self.calls.lock().unwrap() += 1;
        CheckReport {
            passed: true,
            infra_error: false,
            note: String::new(),
            modules: vec![ModuleCheck {
                dir: "pedidos".into(),
                ecosystem: Ecosystem::Rust,
                steps: vec![StepResult {
                    name: "tests".into(),
                    ok: true,
                    output: String::new(),
                }],
            }],
        }
    }
}

const SONNET: &str = "claude-sonnet-5-5";
const OPUS: &str = "claude-opus-5-5";

fn approve() -> myfactory_llm::Response {
    scripted::text(
        SONNET,
        &json!({"approved": true, "issues": [], "summary": "Correcto"}).to_string(),
        1_000,
    )
}

/// Escribe ficheros en main con una integración.
async fn integrate(channel: Channel, project: &str, files: &[(String, String)]) -> String {
    let mut ws = WorkspaceServiceClient::new(channel);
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
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    let r = ws
        .integrate(IntegrateRequest {
            worktree_id: w.id,
            commit_message: "test".into(),
            job_id: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    match r.result.unwrap() {
        myfactory_proto::memory::v1::integrate_response::Result::Success(s) => s.commit,
        other => panic!("{other:?}"),
    }
}

async fn read(channel: Channel, project: &str, path: &str) -> String {
    let r = WorkspaceServiceClient::new(channel)
        .read_files(ReadFilesRequest {
            project_id: project.into(),
            commit: String::new(),
            paths: vec![path.into()],
        })
        .await
        .unwrap()
        .into_inner();
    String::from_utf8_lossy(
        &r.files
            .first()
            .map(|f| f.content.clone())
            .unwrap_or_default(),
    )
    .into_owned()
}

/// Como `read`, pero vacío si el fichero no existe (todavía).
async fn try_read(channel: Channel, project: &str, path: &str) -> String {
    let Ok(r) = WorkspaceServiceClient::new(channel)
        .read_files(ReadFilesRequest {
            project_id: project.into(),
            commit: String::new(),
            paths: vec![path.into()],
        })
        .await
    else {
        return String::new();
    };
    r.into_inner()
        .files
        .first()
        .map(|f| String::from_utf8_lossy(&f.content).into_owned())
        .unwrap_or_default()
}

#[tokio::test]
async fn service_module_is_written_from_its_rules_in_rust() {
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
    let s = mem_socket.clone();
    tokio::spawn(async move { myfactory_memory::serve(mem_ctx, &s, std::future::pending()).await });
    wait_for(&mem_socket).await;
    let mem = myfactory_rpc::uds::channel(&mem_socket).unwrap();

    // myfactory-code con IA guionizada.
    let llm = Arc::new(Scripted::new());
    let tracker = Arc::new(MemoryTracker::default());
    let code_pool = pool(&url, "code_test").await;
    myfactory_code::MIGRATOR.run(&code_pool).await.unwrap();
    let ctx = Arc::new(myfactory_code::Ctx {
        pool: code_pool,
        config: myfactory_code::Config {
            poll_interval: Duration::from_millis(100),
            max_concurrent_tasks: 2,
            sandbox_root: dir.path().join("sandbox"),
            ..Default::default()
        },
        memory: myfactory_code::Memory::new(mem.clone()),
        tracker: tracker.clone(),
        providers: myfactory_llm::Providers::new().with("claude", llm.clone()),
        sandbox: Arc::new(PassingSandbox::default()),
        wake: tokio::sync::Notify::new(),
        ship: None,
        distill: None,
    });
    let socket = dir.path().join("myfactory-code.sock");
    let s = socket.clone();
    tokio::spawn(async move { myfactory_code::serve(ctx, &s, std::future::pending()).await });
    wait_for(&socket).await;
    let mut code = CodeServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());

    // Proyecto con código legacy en PHP y un módulo `service` que sale de él.
    let p = ProjectServiceClient::new(mem.clone())
        .create_project(CreateProjectRequest {
            name: format!("Reglas {}", uuid::Uuid::new_v4()),
        })
        .await
        .unwrap()
        .into_inner();
    integrate(
        mem.clone(),
        &p.id,
        &[(
            "legacy/tienda/app/OrderController.php".into(),
            "<?php if ($order->total < MIN) { throw new BelowMinimum(); }".into(),
        )],
    )
    .await;
    let mut modules = ModuleServiceClient::new(mem.clone());
    let module = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![NewModule {
                name: "pedidos".into(),
                kind: ModuleKind::Service as i32,
                source_path: "legacy/tienda".into(),
                analysis_id: uuid::Uuid::new_v4().to_string(),
                plan_markdown: "# Plan de pedidos\n\n- Confirmar pedidos.".into(),
                ..Default::default()
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules
        .remove(0);
    let plan_request = || CreatePlanRequest {
        project_id: p.id.clone(),
        requested_by: "test".into(),
        module_id: module.id.clone(),
        request: String::new(),
    };

    // Vacío y sin reglas: no hay nada desde lo que escribir.
    let e = code.create_plan(plan_request()).await.unwrap_err();
    assert_eq!(e.code(), tonic::Code::FailedPrecondition);
    assert!(
        e.message().contains("aún no tiene reglas"),
        "{}",
        e.message()
    );

    // Con reglas sin aprobar, tampoco.
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../myfactory-rules/tests/fixtures/shop/rules");
    let rules: Vec<(String, String)> = std::fs::read_dir(&fixture)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let mut text = std::fs::read_to_string(e.path()).unwrap();
            // ConfirmOrder con un paso `call` (lo escribe el programador) y
            // GetOrder sin flujo (se escribe entera).
            if name == "operations.json" {
                let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
                for op in v["operations"].as_array_mut().unwrap() {
                    match op["id"].as_str() {
                        Some("ConfirmOrder") => {
                            let flow = op["flow"].as_array_mut().unwrap();
                            let at = flow.len() - 2;
                            flow.insert(
                                at,
                                json!({"step": "call", "name": "reserve_stock",
                                       "description": "Reserva el stock de las líneas."}),
                            );
                        }
                        Some("GetOrder") => {
                            op.as_object_mut().unwrap().remove("flow");
                        }
                        _ => {}
                    }
                }
                text = v.to_string();
            }
            (format!("pedidos/rules/{name}"), text)
        })
        .collect();
    integrate(mem.clone(), &p.id, &rules).await;
    let e = code.create_plan(plan_request()).await.unwrap_err();
    assert_eq!(e.code(), tonic::Code::FailedPrecondition);
    assert!(
        e.message().contains("no están aprobadas"),
        "{}",
        e.message()
    );
    modules
        .approve_rules(ApproveRulesRequest {
            module_id: module.id.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap();

    // --- Guion ---------------------------------------------------------------
    // La 2 depende de la 1: sin dependencias correrían a la vez y se
    // repartirían este único guion en un orden que no se puede prever.
    llm.push(scripted::text(
        OPUS,
        &json!({"tasks": [
            {"title": "Operación ConfirmOrder",
             "description": "Implementa ConfirmOrder con R-002 y la decisión D-001 generadas.",
             "files": ["pedidos/src/ops/confirm_order.rs"],
             "acceptance_criteria": ["cargo test pasa"],
             "complexity": "medium", "depends_on": []},
            {"title": "Operación GetOrder",
             "description": "Implementa GetOrder.",
             "files": ["pedidos/src/ops/get_order.rs"],
             "acceptance_criteria": ["cargo test pasa"],
             "complexity": "low", "depends_on": [1]}
        ]})
        .to_string(),
        50_000,
    ));
    // Tarea 1: intenta cambiar una regla y el código generado (no puede) y
    // escribe su operación.
    llm.push(scripted::tool_calls(
        SONNET,
        &[(
            "a",
            "write_file",
            json!({"path": "pedidos/rules/rules.json", "content": "{}"}),
        )],
        1_000,
    ));
    llm.push(scripted::tool_calls(
        SONNET,
        &[(
            "b",
            "write_file",
            json!({"path": "pedidos/src/generated/rules.rs", "content": "// otra cosa\n"}),
        )],
        1_000,
    ));
    llm.push(scripted::tool_calls(
        SONNET,
        &[(
            "c",
            "write_file",
            json!({"path": "pedidos/src/ops/confirm_order.rs",
                   "content": "// ConfirmOrder con crate::generated::rules::r_002\npub async fn handle() {}\n"}),
        )],
        1_000,
    ));
    llm.push(scripted::text(SONNET, "ConfirmOrder hecha.", 1_000));
    llm.push(approve());
    // Tarea 2.
    llm.push(scripted::tool_calls(
        SONNET,
        &[(
            "d",
            "write_file",
            json!({"path": "pedidos/src/ops/get_order.rs",
                   "content": "// GetOrder\npub async fn handle() {}\n"}),
        )],
        1_000,
    ));
    llm.push(scripted::text(SONNET, "GetOrder hecha.", 1_000));
    llm.push(approve());

    // --- Flujo ---------------------------------------------------------------
    let plan = code.create_plan(plan_request()).await.unwrap().into_inner();
    let plan = {
        let mut pl = plan;
        for _ in 0..300 {
            if pl.status() != PlanStatus::Planning {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            pl = code
                .get_plan(GetPlanRequest {
                    plan_id: pl.id.clone(),
                })
                .await
                .unwrap()
                .into_inner();
        }
        pl
    };
    assert_eq!(plan.status(), PlanStatus::Proposed, "{}", plan.error);

    // Lo que sale de las reglas se generó antes de planificar: el .proto,
    // el código de src/generated y el esqueleto.
    let proto = read(mem.clone(), &p.id, "pedidos/proto/pedidos.proto").await;
    let rules_rs = read(mem.clone(), &p.id, "pedidos/src/generated/rules.rs").await;
    assert!(rules_rs.contains("pub fn r_002("), "{rules_rs}");
    assert!(
        read(mem.clone(), &p.id, "pedidos/src/server.rs")
            .await
            .contains("Generado por myfactory-codegen")
    );
    // ConfirmOrder: su flujo generado y, para el programador, solo su paso
    // `call`; el servidor llama al flujo. GetOrder, sin flujo: `handle`.
    let flows = read(mem.clone(), &p.id, "pedidos/src/generated/flows.rs").await;
    assert!(flows.contains("pub async fn confirm_order("), "{flows}");
    assert!(
        read(mem.clone(), &p.id, "pedidos/src/server.rs")
            .await
            .contains("crate::generated::grpc::confirm_order(")
    );
    let stub = read(mem.clone(), &p.id, "pedidos/src/ops/confirm_order.rs").await;
    assert!(stub.contains("pub async fn reserve_stock("), "{stub}");
    let stub = read(mem.clone(), &p.id, "pedidos/src/ops/get_order.rs").await;
    assert!(stub.contains("pub async fn handle("), "{stub}");
    assert!(proto.contains("service PedidosService {"), "{proto}");
    assert!(
        proto.contains("rpc ConfirmOrder(ConfirmOrderRequest)"),
        "{proto}"
    );
    // El planificador recibió el stack y las reglas.
    {
        let requests = llm.requests.lock().unwrap();
        let planner = requests[0].messages[0]
            .content
            .iter()
            .find_map(|b| match b {
                Block::Text(t) => Some(t.clone()),
                _ => None,
            });
        let planner = planner.unwrap();
        assert!(
            planner.contains("<stack>") && planner.contains("tonic"),
            "{planner}"
        );
        assert!(planner.contains("pedidos/proto/pedidos.proto"), "{planner}");
        assert!(planner.contains("pedidos/src/generated/"), "{planner}");
        assert!(
            planner.contains("<generado>") && planner.contains("`reserve_stock`"),
            "{planner}"
        );
        assert!(
            planner.contains("<reglas>") && planner.contains("\"R-002\""),
            "{planner}"
        );
    }

    code.approve_plan(ApprovePlanRequest {
        plan_id: plan.id.clone(),
        approved_seqs: vec![],
        approved_by: "test".into(),
        max_cycles: Default::default(),
    })
    .await
    .unwrap();
    let plan = {
        let mut pl = plan;
        for _ in 0..400 {
            if pl.status() == PlanStatus::Done || pl.status() == PlanStatus::Failed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            pl = code
                .get_plan(GetPlanRequest {
                    plan_id: pl.id.clone(),
                })
                .await
                .unwrap()
                .into_inner();
        }
        pl
    };
    assert_eq!(plan.status(), PlanStatus::Done, "{plan:#?}");
    let (t1, t2) = (&plan.tasks[0], &plan.tasks[1]);
    assert_eq!(t1.status(), TaskStatus::Integrated, "{}", t1.status_reason);
    assert_eq!(t2.status(), TaskStatus::Integrated, "{}", t2.status_reason);
    assert_eq!(
        t1.cycles, 1,
        "las reglas que cita están en el código generado"
    );
    assert_eq!(llm.remaining(), 0, "se usó todo el guion");

    // El programador no pudo tocar rules/ y supo por qué; el brief llevaba el stack.
    {
        let requests = llm.requests.lock().unwrap();
        let denied = requests.iter().flat_map(|r| &r.messages).flat_map(|m| &m.content).any(|b| {
            matches!(b, Block::ToolResult { is_error: true, content, .. } if content.contains("solo lectura"))
        });
        assert!(denied, "la escritura en rules/ se rechazó");
        let denied_generated = requests
            .iter()
            .flat_map(|r| &r.messages)
            .flat_map(|m| &m.content)
            .filter_map(|b| match b {
                Block::ToolResult {
                    tool_use_id,
                    is_error: true,
                    content,
                } if content.contains("solo lectura") => Some(tool_use_id.clone()),
                _ => None,
            })
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        assert_eq!(
            denied_generated, 2,
            "rules/ y src/generated/ son de solo lectura"
        );
        let brief = requests[1].messages[0]
            .content
            .iter()
            .find_map(|b| match b {
                Block::Text(t) => Some(t.clone()),
                _ => None,
            });
        assert!(brief.unwrap().contains("<stack>"));
    }
    assert!(
        !tracker
            .steps
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.action == "task.rules"),
        "no faltan tests de reglas: están generados"
    );
    assert!(
        tracker
            .steps
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.action == "plan.codegen")
    );

    // En main: las operaciones escritas, lo generado intacto; las reglas,
    // intactas y aún aprobadas.
    assert!(
        read(mem.clone(), &p.id, "pedidos/Cargo.toml")
            .await
            .contains("edition = \"2024\"")
    );
    assert!(
        read(mem.clone(), &p.id, "pedidos/src/ops/confirm_order.rs")
            .await
            .contains("r_002")
    );
    assert_eq!(
        read(mem.clone(), &p.id, "pedidos/src/generated/rules.rs").await,
        rules_rs
    );
    // Al terminar el plan, el README.md del módulo, generado sin LLM.
    let mut readme = String::new();
    for _ in 0..100 {
        readme = try_read(mem.clone(), &p.id, "pedidos/README.md").await;
        if !readme.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        readme.contains("Generado por myfactory-codegen"),
        "{readme}"
    );
    assert!(readme.contains("PedidosService/ConfirmOrder"), "{readme}");
    let rules_now = read(mem.clone(), &p.id, "pedidos/rules/rules.json").await;
    assert!(rules_now.contains("R-002"), "rules.json no cambió");
    let module = modules
        .get_module(GetModuleRequest {
            module_id: module.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(
        !module.rules_commit.is_empty(),
        "las reglas siguen aprobadas"
    );
}
