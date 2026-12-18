//! Modelos propios (docs/llm-plan.md) en el pipeline de myfactory-code:
//! myfactory-memory y myfactory-distill reales (Postgres y git reales),
//! Claude y el Student guionizados y un sandbox falso.
//!
//! - Una tarea baja la programa el Student: el build falla, se le devuelven
//!   los errores una vez y la arregla. Se integra y se guarda como ejemplo
//!   `student`.
//! - Otra la rechaza el revisor dos veces: sube a Claude, que la integra.
//!   Los intentos van a `failures` y la solución de Claude entra como
//!   `teacher_correction`.
//! - El `backfill` vuelve a armar los mismos ejemplos (ya estaban).
//! - Supervisado: lo que el verificador aprueba al Student espera a una
//!   persona. Aprobado, se integra sin IA; rechazado, lo programa Claude
//!   leyendo el motivo.
//!
//! Necesita `TEST_DATABASE_URL`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use myfactory_code::sandbox::{
    CheckReport, CheckRequest, Ecosystem, ModuleCheck, Sandbox, StepResult,
};
use myfactory_code::tracker::MemoryTracker;
use myfactory_llm::scripted::{self, Scripted};
use myfactory_llm::{Block, Role};
use myfactory_proto::code::v1::{
    ApprovePlanRequest, BackfillExamplesRequest, CreatePlanRequest, GetPlanRequest, PlanStatus,
    ReviewStudentTaskRequest, Task, TaskStatus, code_service_client::CodeServiceClient,
};
use myfactory_proto::distill::v1::{
    ClaimJobRequest, CreateModelVersionRequest, ExampleStatus, FinishJobRequest,
    FreezeDatasetRequest, ListExamplesRequest, ListFailuresRequest, ModelVersionRequest, Origin,
    RecordExampleRequest, distill_service_client::DistillServiceClient,
};
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, ApproveRulesRequest, CreateModulesRequest, CreateProjectRequest,
    IntegrateRequest, ModuleKind, NewModule, UpdateLlmSettingsRequest, WorktreeMode,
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

/// Compila todo salvo un fichero que diga `NO_COMPILA`.
struct FakeSandbox;

#[tonic::async_trait]
impl Sandbox for FakeSandbox {
    async fn check(&self, req: CheckRequest<'_>) -> CheckReport {
        let broken = req.changed.iter().any(|p| {
            std::fs::read_to_string(req.worktree.join(p)).is_ok_and(|t| t.contains("NO_COMPILA"))
        });
        CheckReport {
            passed: !broken,
            infra_error: false,
            note: String::new(),
            modules: vec![ModuleCheck {
                dir: "pedidos".into(),
                ecosystem: Ecosystem::Rust,
                steps: vec![StepResult {
                    name: "build".into(),
                    ok: !broken,
                    output: if broken {
                        "error[E0425]: cannot find value `NO_COMPILA`".into()
                    } else {
                        String::new()
                    },
                }],
            }],
        }
    }
}

const SONNET: &str = "claude-sonnet-5-5";
const OPUS: &str = "claude-opus-5-5";

fn verdict(approved: bool, summary: &str) -> myfactory_llm::Response {
    scripted::text(
        SONNET,
        &json!({"approved": approved, "issues": if approved { vec![] } else { vec!["falta validar"] },
                "summary": summary})
        .to_string(),
        1_000,
    )
}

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

/// Una versión activa del Student en myfactory-distill, con un dataset de
/// `format` (`file` o `fn`).
async fn activate_a_version(d: &mut DistillServiceClient<Channel>, format: &str) {
    d.record_example(RecordExampleRequest {
        project_id: uuid::Uuid::now_v7().to_string(),
        module: "otro".into(),
        operation: "op".into(),
        origin: Origin::Teacher as i32,
        input: "x".into(),
        output: "fn x() {}".into(),
        ..Default::default()
    })
    .await
    .unwrap();
    d.freeze_dataset(FreezeDatasetRequest {
        format: format.into(),
        ..Default::default()
    })
    .await
    .unwrap();
    let m = d
        .create_model_version(CreateModelVersionRequest {
            train: false,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    let job = d
        .claim_job(ClaimJobRequest {
            kinds: vec!["train".into()],
            worker: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .job
        .unwrap();
    d.finish_job(FinishJobRequest {
        id: job.id,
        ok: true,
        error: String::new(),
        result: json!({"metrics": {}, "benchmark": []}).to_string(),
    })
    .await
    .unwrap();
    d.activate_model_version(ModelVersionRequest {
        id: m.id,
        requested_by: "test".into(),
    })
    .await
    .unwrap();
}

/// Lo que monta [`setup`]: los tres servicios reales y un proyecto con el
/// módulo `pedidos` y sus reglas aprobadas.
struct Env {
    _dir: tempfile::TempDir,
    code: CodeServiceClient<Channel>,
    code_ctx: Arc<myfactory_code::Ctx>,
    distill: DistillServiceClient<Channel>,
    claude: Arc<Scripted>,
    local: Arc<Scripted>,
    tracker: Arc<MemoryTracker>,
    project_id: String,
    module_id: String,
}

async fn setup(url: &str, supervise: bool) -> Env {
    setup_format(url, supervise, "file").await
}

async fn setup_format(url: &str, supervise: bool, format: &str) -> Env {
    let dir = tempfile::tempdir().unwrap();

    // myfactory-memory real.
    let mem_pool = pool(url, "memory_test").await;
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

    // myfactory-distill real.
    let distill_pool = pool(url, "distill_test").await;
    myfactory_distill::MIGRATOR
        .run(&distill_pool)
        .await
        .unwrap();
    let distill_ctx = Arc::new(myfactory_distill::Ctx {
        store: myfactory_distill::store::Store::new(distill_pool),
        config: myfactory_distill::Config {
            models_dir: dir.path().join("models"),
            ..Default::default()
        },
        tracking: None,
    });
    let distill_socket = dir.path().join("myfactory-distill.sock");
    let s = distill_socket.clone();
    tokio::spawn(
        async move { myfactory_distill::serve(distill_ctx, &s, std::future::pending()).await },
    );
    wait_for(&distill_socket).await;
    let distill_channel = myfactory_rpc::uds::channel(&distill_socket).unwrap();
    let mut distill = DistillServiceClient::new(distill_channel.clone());
    activate_a_version(&mut distill, format).await;

    // myfactory-code: Claude y el Student guionizados.
    let claude = Arc::new(Scripted::new());
    let local = Arc::new(Scripted::new());
    let tracker = Arc::new(MemoryTracker::default());
    let code_pool = pool(url, "code_test").await;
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
        providers: myfactory_llm::Providers::new()
            .with("claude", claude.clone())
            .with("local", local.clone()),
        sandbox: Arc::new(FakeSandbox),
        wake: tokio::sync::Notify::new(),
        ship: None,
        distill: Some(DistillServiceClient::new(distill_channel.clone())),
    });
    let socket = dir.path().join("myfactory-code.sock");
    let s = socket.clone();
    let code_ctx = ctx.clone();
    tokio::spawn(async move { myfactory_code::serve(ctx, &s, std::future::pending()).await });
    wait_for(&socket).await;
    let code = CodeServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());

    // Proyecto con un módulo `service` y sus reglas aprobadas.
    let p = ProjectServiceClient::new(mem.clone())
        .create_project(CreateProjectRequest {
            name: format!("Student {}", uuid::Uuid::new_v4()),
        })
        .await
        .unwrap()
        .into_inner();
    integrate(
        mem.clone(),
        &p.id,
        &[(
            "legacy/tienda/app/OrderController.php".into(),
            "<?php // SECRETO_DEL_LEGACY".into(),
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
                plan_markdown: "# Plan de pedidos".into(),
                ..Default::default()
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules
        .remove(0);
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../myfactory-rules/tests/fixtures/shop/rules");
    let rules: Vec<(String, String)> = std::fs::read_dir(&fixture)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let mut text = std::fs::read_to_string(e.path()).unwrap();
            // GetOrder y ConfirmOrder sin flujo: se escriben enteras.
            if name == "operations.json" {
                let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
                for op in v["operations"].as_array_mut().unwrap() {
                    if matches!(op["id"].as_str(), Some("GetOrder" | "ConfirmOrder")) {
                        op.as_object_mut().unwrap().remove("flow");
                    }
                }
                text = v.to_string();
            }
            (format!("pedidos/rules/{name}"), text)
        })
        .collect();
    integrate(mem.clone(), &p.id, &rules).await;
    modules
        .approve_rules(ApproveRulesRequest {
            module_id: module.id.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap();

    // Permisos: sus tareas entrenan, el Student programa y, si se pide, sus
    // aprobados esperan a una persona.
    ProjectServiceClient::new(mem.clone())
        .update_llm_settings(UpdateLlmSettingsRequest {
            project_id: p.id.clone(),
            overrides: myfactory_rpc::json::json_to_struct(
                &json!({"distill": {"collect": true, "use_student": true, "supervise": supervise}}),
            ),
        })
        .await
        .unwrap();
    Env {
        _dir: dir,
        code,
        code_ctx,
        distill,
        claude,
        local,
        tracker,
        project_id: p.id,
        module_id: module.id,
    }
}

#[tokio::test]
async fn student_programs_low_tasks_and_escalates_to_claude() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let Env {
        _dir,
        mut code,
        code_ctx,
        mut distill,
        claude,
        local,
        tracker,
        project_id,
        module_id,
    } = setup(&url, false).await;

    // --- Guion ---------------------------------------------------------------
    claude.push(scripted::text(
        OPUS,
        &json!({"tasks": [
            {"title": "Operación GetOrder",
             "description": "Implementa GetOrder.",
             "files": ["pedidos/src/ops/get_order.rs"],
             "acceptance_criteria": ["cargo test pasa"],
             "complexity": "low", "depends_on": []},
            {"title": "Operación ConfirmOrder",
             "description": "Implementa ConfirmOrder con R-002.",
             "files": ["pedidos/src/ops/confirm_order.rs"],
             "acceptance_criteria": ["cargo test pasa"],
             "complexity": "low", "depends_on": [1]}
        ]})
        .to_string(),
        50_000,
    ));
    // Tarea 1: el Student no compila a la primera; con los errores, sí.
    local.push(scripted::text("student", "```rust\nNO_COMPILA\n```", 0));
    local.push(scripted::text(
        "student",
        "// GetOrder del Student\npub async fn handle() {}",
        0,
    ));
    claude.push(verdict(true, "Correcto"));
    // Tarea 2: el revisor rechaza al Student dos veces; sube a Claude.
    local.push(scripted::text(
        "student",
        "// ConfirmOrder 1\npub async fn handle() {}",
        0,
    ));
    claude.push(verdict(false, "No valida el pedido"));
    local.push(scripted::text(
        "student",
        "// ConfirmOrder 2\npub async fn handle() {}",
        0,
    ));
    claude.push(verdict(false, "Sigue sin validar"));
    claude.push(scripted::tool_calls(
        SONNET,
        &[(
            "c",
            "write_file",
            json!({"path": "pedidos/src/ops/confirm_order.rs",
                   "content": "// ConfirmOrder de Claude con r_002\npub async fn handle() {}\n"}),
        )],
        1_000,
    ));
    claude.push(scripted::text(SONNET, "ConfirmOrder hecha.", 1_000));
    claude.push(verdict(true, "Correcto"));

    // --- Flujo ---------------------------------------------------------------
    let plan = code
        .create_plan(CreatePlanRequest {
            project_id: project_id.clone(),
            requested_by: "test".into(),
            module_id: module_id.clone(),
            request: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    let waiter = code.clone();
    let wait_plan = |id: String, done: fn(PlanStatus) -> bool| {
        let mut code = waiter.clone();
        async move {
            let mut pl = None;
            for _ in 0..400 {
                let p = code
                    .get_plan(GetPlanRequest {
                        plan_id: id.clone(),
                    })
                    .await
                    .unwrap()
                    .into_inner();
                if done(p.status()) {
                    return p;
                }
                pl = Some(p);
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("el plan no terminó: {pl:#?}");
        }
    };
    let plan = wait_plan(plan.id, |s| s != PlanStatus::Planning).await;
    assert_eq!(plan.status(), PlanStatus::Proposed, "{}", plan.error);
    code.approve_plan(ApprovePlanRequest {
        plan_id: plan.id.clone(),
        approved_seqs: vec![],
        approved_by: "test".into(),
        max_cycles: Default::default(),
    })
    .await
    .unwrap();
    let plan = wait_plan(plan.id, |s| {
        matches!(s, PlanStatus::Done | PlanStatus::Failed)
    })
    .await;
    let (t1, t2) = (&plan.tasks[0], &plan.tasks[1]);
    assert_eq!(t1.status(), TaskStatus::Integrated, "{}", t1.status_reason);
    assert_eq!(t2.status(), TaskStatus::Integrated, "{}", t2.status_reason);
    assert_eq!(t1.profile, "local");
    assert_eq!(t2.profile, "standard", "subió a Claude");
    assert!(t1.student_tried && t2.student_tried);
    assert_eq!(t2.cycles, 3);
    assert_eq!(claude.remaining(), 0, "se usó todo el guion de Claude");
    assert_eq!(local.remaining(), 0, "se usó todo el guion del Student");

    // Lo que vio el Student: la firma generada, el contrato y las reglas,
    // sin el legacy; el segundo intento llevaba los errores del build y el
    // del ciclo siguiente, el rechazo del revisor.
    {
        let requests = local.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        let input = match &requests[0].messages[0].content[0] {
            Block::Text(t) => t.clone(),
            other => panic!("{other:?}"),
        };
        assert!(input.contains("# Firma generada"), "{input}");
        assert!(input.contains("pub async fn handle("), "{input}");
        assert!(input.contains("\"GetOrder\""), "{input}");
        assert!(!input.contains("SECRETO_DEL_LEGACY"), "{input}");
        assert!(!input.contains("\"trace\""), "{input}");
        assert_eq!(requests[1].messages.len(), 3);
        assert_eq!(requests[1].messages[1].role, Role::Assistant);
        let fix = format!("{:?}", requests[1].messages[2].content);
        assert!(fix.contains("E0425"), "{fix}");
        let second_cycle = format!("{:?}", requests[3].messages.last().unwrap().content);
        assert!(
            second_cycle.contains("No valida el pedido"),
            "{second_cycle}"
        );
        let confirm_input = match &requests[2].messages[0].content[0] {
            Block::Text(t) => t.clone(),
            other => panic!("{other:?}"),
        };
        assert!(confirm_input.contains("R-002"), "{confirm_input}");
    }
    let actions: Vec<String> = tracker
        .steps
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.action.clone())
        .collect();
    assert!(actions.iter().any(|a| a == "task.student"));
    assert!(actions.iter().any(|a| a == "task.escalate"));

    // Los ejemplos (la captura va en segundo plano).
    let mut examples = Vec::new();
    for _ in 0..100 {
        examples = distill
            .list_examples(ListExamplesRequest {
                project_id: project_id.clone(),
                with_text: true,
                ..Default::default()
            })
            .await
            .unwrap()
            .into_inner()
            .examples;
        if examples.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(examples.len(), 2, "{examples:#?}");
    let by_op = |op: &str| examples.iter().find(|e| e.operation == op).unwrap();
    let get = by_op("get_order");
    assert_eq!(get.origin, Origin::Student as i32);
    assert_eq!(get.status, ExampleStatus::Approved as i32);
    assert!(get.output.contains("GetOrder del Student"));
    assert!(get.input.contains("# Firma generada"));
    assert_eq!(get.system, myfactory_code::student::SYSTEM);
    let confirm = by_op("confirm_order");
    assert_eq!(confirm.origin, Origin::TeacherCorrection as i32);
    assert!(confirm.output.contains("ConfirmOrder de Claude"));
    let failures = distill
        .list_failures(ListFailuresRequest {
            project_id: project_id.clone(),
            limit: 10,
        })
        .await
        .unwrap()
        .into_inner()
        .failures;
    assert_eq!(failures.len(), 2);
    assert!(failures.iter().all(|f| f.corrected_by == confirm.id));
    assert!(failures.iter().any(|f| f.output.contains("ConfirmOrder 2")));

    // La evaluación de un caso, sin IA: worktree en el commit base, la
    // salida en su fichero y las comprobaciones del sandbox.
    let case = |output: &str| myfactory_code::evaluate::Case {
        example_id: confirm.id.clone(),
        project_id: project_id.clone(),
        module: "pedidos".into(),
        operation: "confirm_order".into(),
        base_commit: confirm.base_commit.clone(),
        output: output.into(),
        latency_ms: 0,
        target: String::new(),
    };
    let bad = myfactory_code::evaluate::check_case(&code_ctx, "m0001", &case("NO_COMPILA")).await;
    assert_eq!(bad["compiled"], false, "{bad}");
    let good = myfactory_code::evaluate::check_case(
        &code_ctx,
        "m0001",
        &case("// con r_002\npub async fn handle() {}\n"),
    )
    .await;
    assert_eq!(
        (
            &good["compiled"],
            &good["tests_passed"],
            &good["rules_tested"]
        ),
        (&json!(true), &json!(true), &json!(true)),
        "{good}"
    );
    assert_eq!(good["implemented"], true, "{good}");
    // Dejar el stub compila, pero no es implementar.
    let lazy = myfactory_code::evaluate::check_case(
        &code_ctx,
        "m0001",
        &case("pub async fn handle() -> Result<(), OpError> {\n    Err(OpError::NotImplemented(String::new()))\n}\n"),
    )
    .await;
    assert_eq!(lazy["implemented"], false, "{lazy}");

    // El backfill arma los mismos ejemplos: ya estaban.
    let r = code
        .backfill_examples(BackfillExamplesRequest {
            project_id: project_id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(r.tasks, 2);
    let mut summary = String::new();
    for _ in 0..100 {
        if let Some(s) = tracker
            .steps
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.action == "distill.backfill")
        {
            summary = s.message.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(summary.contains("0 new, 2 already there"), "{summary}");
}

/// Espera a que la tarea `seq` del plan cumpla `done`.
async fn wait_task(
    code: &mut CodeServiceClient<Channel>,
    plan_id: &str,
    seq: i32,
    done: fn(&Task) -> bool,
) -> Task {
    let mut last = None;
    for _ in 0..400 {
        let p = code
            .get_plan(GetPlanRequest {
                plan_id: plan_id.into(),
            })
            .await
            .unwrap()
            .into_inner();
        if let Some(t) = p.tasks.into_iter().find(|t| t.seq == seq) {
            if done(&t) {
                return t;
            }
            last = Some(t);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("la tarea {seq} no llegó: {last:#?}");
}

#[tokio::test]
async fn supervised_student_waits_for_a_person() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let Env {
        _dir,
        mut code,
        claude,
        local,
        tracker,
        project_id,
        module_id,
        ..
    } = setup(&url, true).await;

    // La segunda depende de la primera: el guion va en orden.
    claude.push(scripted::text(
        OPUS,
        &json!({"tasks": [
            {"title": "Operación GetOrder",
             "description": "Implementa GetOrder.",
             "files": ["pedidos/src/ops/get_order.rs"],
             "acceptance_criteria": ["cargo test pasa"],
             "complexity": "low", "depends_on": []},
            {"title": "Operación ConfirmOrder",
             "description": "Implementa ConfirmOrder con R-002.",
             "files": ["pedidos/src/ops/confirm_order.rs"],
             "acceptance_criteria": ["cargo test pasa"],
             "complexity": "low", "depends_on": [1]}
        ]})
        .to_string(),
        50_000,
    ));
    local.push(scripted::text(
        "student",
        "// GetOrder del Student\npub async fn handle() {}",
        0,
    ));
    claude.push(verdict(true, "Correcto"));
    local.push(scripted::text(
        "student",
        "// ConfirmOrder del Student con r_002\npub async fn handle() {}",
        0,
    ));
    claude.push(verdict(true, "Correcto"));
    // Rechazada la del Student, Claude la programa.
    claude.push(scripted::tool_calls(
        SONNET,
        &[(
            "c",
            "write_file",
            json!({"path": "pedidos/src/ops/confirm_order.rs",
                   "content": "// ConfirmOrder de Claude con r_002\npub async fn handle() {}\n"}),
        )],
        1_000,
    ));
    claude.push(scripted::text(SONNET, "ConfirmOrder hecha.", 1_000));
    claude.push(verdict(true, "Correcto"));

    let plan = code
        .create_plan(CreatePlanRequest {
            project_id: project_id.clone(),
            requested_by: "test".into(),
            module_id: module_id.clone(),
            request: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    for _ in 0..400 {
        let p = code
            .get_plan(GetPlanRequest {
                plan_id: plan.id.clone(),
            })
            .await
            .unwrap()
            .into_inner();
        if p.status() != PlanStatus::Planning {
            assert_eq!(p.status(), PlanStatus::Proposed, "{}", p.error);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    code.approve_plan(ApprovePlanRequest {
        plan_id: plan.id.clone(),
        approved_seqs: vec![],
        approved_by: "test".into(),
        max_cycles: Default::default(),
    })
    .await
    .unwrap();

    // 1. El Student pasa el verificador: espera, con su trabajo a la vista.
    let t1 = wait_task(&mut code, &plan.id, 1, |t| {
        t.status() == TaskStatus::AwaitingReview
    })
    .await;
    let sr = t1.student_review.clone().unwrap();
    assert_eq!(sr.path, "pedidos/src/ops/get_order.rs");
    assert!(sr.diff.contains("GetOrder del Student"), "{}", sr.diff);
    assert_eq!(sr.review, "Correcto");
    assert_eq!(sr.decision, "");
    assert!(t1.commit.is_empty(), "no se integró");

    // Aprobada: se integra sin llamar a ningún modelo.
    code.review_student_task(ReviewStudentTaskRequest {
        task_id: t1.id.clone(),
        approve: true,
        note: String::new(),
        requested_by: "ana".into(),
    })
    .await
    .unwrap();
    let t1 = wait_task(&mut code, &plan.id, 1, |t| {
        t.status() == TaskStatus::Integrated
    })
    .await;
    assert!(!t1.commit.is_empty());
    assert_eq!(t1.profile, "local");
    assert_eq!(t1.student_review.unwrap().decision, "approved");

    // 2. La segunda también espera; rechazada, la programa Claude.
    let t2 = wait_task(&mut code, &plan.id, 2, |t| {
        t.status() == TaskStatus::AwaitingReview
    })
    .await;
    // Una decisión sobre una tarea que no espera revisión se rechaza.
    let err = code
        .review_student_task(ReviewStudentTaskRequest {
            task_id: t1.id.clone(),
            approve: true,
            note: String::new(),
            requested_by: "ana".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), tonic::Code::FailedPrecondition);
    code.review_student_task(ReviewStudentTaskRequest {
        task_id: t2.id.clone(),
        approve: false,
        note: "No comprueba que el pedido exista".into(),
        requested_by: "ana".into(),
    })
    .await
    .unwrap();
    let t2 = wait_task(&mut code, &plan.id, 2, |t| {
        t.status() == TaskStatus::Integrated
    })
    .await;
    assert_eq!(t2.profile, "standard", "la terminó Claude");
    let sr = t2.student_review.unwrap();
    assert_eq!(sr.decision, "rejected");
    assert!(
        sr.diff.contains("ConfirmOrder del Student"),
        "el intento sigue guardado"
    );
    assert_eq!(claude.remaining(), 0, "se usó todo el guion de Claude");
    assert_eq!(local.remaining(), 0, "el Student no repitió");
    // Claude leyó el motivo del rechazo.
    let seen = format!("{:?}", claude.requests.lock().unwrap());
    assert!(seen.contains("No comprueba que el pedido exista"));

    let actions: Vec<String> = tracker
        .steps
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.action.clone())
        .collect();
    for a in [
        "task.awaiting_review",
        "task.student_review",
        "task.student_apply",
    ] {
        assert!(actions.iter().any(|x| x == a), "falta {a}: {actions:?}");
    }
}

#[tokio::test]
async fn a_cut_answer_goes_to_claude_without_compiling() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let Env {
        _dir,
        mut code,
        claude,
        local,
        tracker,
        project_id,
        module_id,
        ..
    } = setup(&url, false).await;

    claude.push(scripted::text(
        OPUS,
        &json!({"tasks": [
            {"title": "Operación GetOrder",
             "description": "Implementa GetOrder.",
             "files": ["pedidos/src/ops/get_order.rs"],
             "acceptance_criteria": ["cargo test pasa"],
             "complexity": "low", "depends_on": []}
        ]})
        .to_string(),
        50_000,
    ));
    // El Student entra en bucle y llega al tope de tokens.
    local.push(scripted::response(
        "student",
        myfactory_llm::StopReason::MaxTokens,
        vec![myfactory_llm::Block::Text(
            "```rust\npub async fn handle() {\n    let x = 1;\n    let x = 1;\n".into(),
        )],
        0,
    ));
    claude.push(scripted::tool_calls(
        SONNET,
        &[(
            "c",
            "write_file",
            json!({"path": "pedidos/src/ops/get_order.rs",
                   "content": "// GetOrder de Claude\npub async fn handle() {}\n"}),
        )],
        1_000,
    ));
    claude.push(scripted::text(SONNET, "GetOrder hecha.", 1_000));
    claude.push(verdict(true, "Correcto"));

    let plan = code
        .create_plan(CreatePlanRequest {
            project_id: project_id.clone(),
            requested_by: "test".into(),
            module_id: module_id.clone(),
            request: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    for _ in 0..400 {
        let p = code
            .get_plan(GetPlanRequest {
                plan_id: plan.id.clone(),
            })
            .await
            .unwrap()
            .into_inner();
        if p.status() != PlanStatus::Planning {
            assert_eq!(p.status(), PlanStatus::Proposed, "{}", p.error);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    code.approve_plan(ApprovePlanRequest {
        plan_id: plan.id.clone(),
        approved_seqs: vec![],
        approved_by: "test".into(),
        max_cycles: Default::default(),
    })
    .await
    .unwrap();

    let t = wait_task(&mut code, &plan.id, 1, |t| {
        t.status() == TaskStatus::Integrated
    })
    .await;
    assert_eq!(t.profile, "standard", "la terminó Claude");
    // Una sola llamada al Student: ni segunda petición con errores de build
    // ni segundo ciclo.
    assert_eq!(local.remaining(), 0);
    let asked = local.requests.lock().unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].max_tokens, 4_000);
    assert_eq!(asked[0].repetition_penalty, Some(1.05));
    drop(asked);
    assert_eq!(claude.remaining(), 0, "se usó todo el guion de Claude");
    // Claude sabe por qué le llega.
    let seen = format!("{:?}", claude.requests.lock().unwrap());
    assert!(seen.contains("tope de 4000 tokens"), "{seen}");

    let actions: Vec<String> = tracker
        .steps
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.action.clone())
        .collect();
    for a in ["task.student_cut", "task.escalate"] {
        assert!(actions.iter().any(|x| x == a), "falta {a}: {actions:?}");
    }
}

#[tokio::test]
async fn a_repeated_answer_goes_to_claude_without_compiling() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let Env {
        _dir,
        mut code,
        claude,
        local,
        tracker,
        project_id,
        module_id,
        ..
    } = setup(&url, false).await;

    claude.push(scripted::text(
        OPUS,
        &json!({"tasks": [
            {"title": "Operación GetOrder",
             "description": "Implementa GetOrder.",
             "files": ["pedidos/src/ops/get_order.rs"],
             "acceptance_criteria": ["cargo test pasa"],
             "complexity": "low", "depends_on": []}
        ]})
        .to_string(),
        50_000,
    ));
    // El Student no compila y, con los errores, devuelve el mismo fichero.
    local.push(scripted::text("student", "```rust\nNO_COMPILA\n```", 0));
    local.push(scripted::text("student", "NO_COMPILA\n", 0));
    claude.push(scripted::tool_calls(
        SONNET,
        &[(
            "c",
            "write_file",
            json!({"path": "pedidos/src/ops/get_order.rs",
                   "content": "// GetOrder de Claude\npub async fn handle() {}\n"}),
        )],
        1_000,
    ));
    claude.push(scripted::text(SONNET, "GetOrder hecha.", 1_000));
    claude.push(verdict(true, "Correcto"));

    let plan = code
        .create_plan(CreatePlanRequest {
            project_id: project_id.clone(),
            requested_by: "test".into(),
            module_id: module_id.clone(),
            request: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    for _ in 0..400 {
        let p = code
            .get_plan(GetPlanRequest {
                plan_id: plan.id.clone(),
            })
            .await
            .unwrap()
            .into_inner();
        if p.status() != PlanStatus::Planning {
            assert_eq!(p.status(), PlanStatus::Proposed, "{}", p.error);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    code.approve_plan(ApprovePlanRequest {
        plan_id: plan.id.clone(),
        approved_seqs: vec![],
        approved_by: "test".into(),
        max_cycles: Default::default(),
    })
    .await
    .unwrap();

    let t = wait_task(&mut code, &plan.id, 1, |t| {
        t.status() == TaskStatus::Integrated
    })
    .await;
    assert_eq!(t.profile, "standard", "la terminó Claude");
    // Dos llamadas al Student: la primera greedy, la corrección con
    // temperatura. Ni tercera petición ni segundo ciclo.
    assert_eq!(local.remaining(), 0);
    let asked = local.requests.lock().unwrap();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0].temperature, None);
    assert_eq!(asked[1].temperature, Some(0.5));
    drop(asked);
    assert_eq!(claude.remaining(), 0, "se usó todo el guion de Claude");
    // Claude sabe por qué le llega.
    let seen = format!("{:?}", claude.requests.lock().unwrap());
    assert!(
        seen.contains("el mismo fichero que ya había fallado"),
        "{seen}"
    );

    let actions: Vec<String> = tracker
        .steps
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.action.clone())
        .collect();
    for a in ["task.student_repeated", "task.escalate"] {
        assert!(actions.iter().any(|x| x == a), "falta {a}: {actions:?}");
    }
}

/// La respuesta del planificador con `tasks`: va primero en la cola de
/// Claude.
fn plan_text(tasks: serde_json::Value) -> myfactory_llm::Response {
    scripted::text(OPUS, &json!({ "tasks": tasks }).to_string(), 50_000)
}

/// Crea el plan (su respuesta ya está en la cola de Claude), lo aprueba y
/// espera a que la primera tarea se integre.
async fn run_one_task(
    code: &mut CodeServiceClient<Channel>,
    project_id: &str,
    module_id: &str,
) -> myfactory_proto::code::v1::Task {
    let plan = code
        .create_plan(CreatePlanRequest {
            project_id: project_id.into(),
            requested_by: "test".into(),
            module_id: module_id.into(),
            request: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    for _ in 0..400 {
        let p = code
            .get_plan(GetPlanRequest {
                plan_id: plan.id.clone(),
            })
            .await
            .unwrap()
            .into_inner();
        if p.status() != PlanStatus::Planning {
            assert_eq!(p.status(), PlanStatus::Proposed, "{}", p.error);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    code.approve_plan(ApprovePlanRequest {
        plan_id: plan.id.clone(),
        approved_seqs: vec![],
        approved_by: "test".into(),
        max_cycles: Default::default(),
    })
    .await
    .unwrap();
    wait_task(code, &plan.id, 1, |t| {
        matches!(
            t.status(),
            TaskStatus::Integrated | TaskStatus::Failed | TaskStatus::Blocked
        )
    })
    .await
}

fn actions(tracker: &MemoryTracker) -> Vec<(String, String)> {
    tracker
        .steps
        .lock()
        .unwrap()
        .iter()
        .map(|s| (s.action.clone(), s.message.clone()))
        .collect()
}

#[tokio::test]
async fn the_patch_student_fills_one_function() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let Env {
        _dir,
        mut code,
        claude,
        local,
        tracker,
        project_id,
        module_id,
        ..
    } = setup_format(&url, false, "fn").await;
    claude.push(plan_text(
        json!([{"title": "Implementa `handle` de GetOrder",
                "description": "En pedidos/src/ops/get_order.rs, implementa `handle`.",
                "files": ["pedidos/src/ops/get_order.rs"],
                "acceptance_criteria": ["Devuelve el pedido", "`cargo test` pasa"],
                "complexity": "low", "depends_on": []}]),
    ));

    // Primero responde algo que no es una función (se le contesta sin
    // compilar); después, la función.
    local.push(scripted::text("student", "pub struct Pedido;", 0));
    local.push(scripted::text(
        "student",
        "```rust\npub async fn handle() {\n    // del Student\n    Ok(GetOrderResponse::default())\n}\n```",
        0,
    ));
    claude.push(verdict(true, "Correcto"));
    let t = run_one_task(&mut code, &project_id, &module_id).await;
    assert_eq!(
        t.status(),
        TaskStatus::Integrated,
        "{t:#?}\n{:#?}",
        actions(&tracker)
    );
    assert_eq!(t.profile, "local", "la integró el Student");
    assert_eq!(local.remaining(), 0);
    let asked = local.requests.lock().unwrap().clone();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0].system, myfactory_patch::SYSTEM_FN);
    assert_eq!(asked[0].max_tokens, 1_500);
    let input = format!("{:?}", asked[0].messages);
    assert!(input.contains("# Función a implementar"), "{input}");
    let retry = format!("{:?}", asked[1].messages);
    assert!(
        retry.contains("solo se admiten líneas `use` y funciones"),
        "{retry}"
    );
    assert_eq!(claude.remaining(), 0, "Claude solo revisó");
    let steps = actions(&tracker);
    assert!(
        steps
            .iter()
            .any(|(a, m)| a == "task.student" && m.contains("`handle`")),
        "{steps:?}"
    );
}

#[tokio::test]
async fn a_task_that_asks_for_tests_is_not_for_the_patch_student() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let Env {
        _dir,
        mut code,
        claude,
        local,
        tracker,
        project_id,
        module_id,
        ..
    } = setup_format(&url, false, "fn").await;
    claude.push(plan_text(
        json!([{"title": "Implementa `handle` de GetOrder",
                "description": "En pedidos/src/ops/get_order.rs, implementa `handle`.",
                "files": ["pedidos/src/ops/get_order.rs"],
                "acceptance_criteria": ["Un test comprueba que lee el pedido", "`cargo test` pasa"],
                "complexity": "low", "depends_on": []}]),
    ));

    claude.push(scripted::tool_calls(
        SONNET,
        &[(
            "c",
            "write_file",
            json!({"path": "pedidos/src/ops/get_order.rs",
                   "content": "// GetOrder de Claude\npub async fn handle() {}\n#[test]\nfn lee() {}\n"}),
        )],
        1_000,
    ));
    claude.push(scripted::text(SONNET, "GetOrder hecha.", 1_000));
    claude.push(verdict(true, "Correcto"));
    let t = run_one_task(&mut code, &project_id, &module_id).await;
    assert_eq!(t.status(), TaskStatus::Integrated, "{t:#?}");
    assert_eq!(t.profile, "standard", "la hizo Claude");
    assert!(
        local.requests.lock().unwrap().is_empty(),
        "no se llamó al Student"
    );
    let steps = actions(&tracker);
    assert!(
        steps
            .iter()
            .any(|(a, m)| a == "task.student_skip" && m.contains("ask for tests")),
        "{steps:?}"
    );
}
