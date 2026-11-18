//! Prueba de punta a punta: myfactory-memory real (Postgres y git reales) y
//! myfactory-ship con su cola y un LLM guionizado. Necesita
//! `TEST_DATABASE_URL`; sin ella, se salta.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use myfactory_llm::scripted::{self, Scripted};
use myfactory_proto::memory::v1::{
    CreateModulesRequest, CreateProjectRequest, ImportZipChunk, ImportZipMetadata,
    ListFilesRequest, ModuleKind, NewModule, ReadFilesRequest, import_zip_chunk::Payload,
    module_service_client::ModuleServiceClient, project_service_client::ProjectServiceClient,
    workspace_service_client::WorkspaceServiceClient,
};
use myfactory_proto::ship::v1::{
    GetShipRequest, ListShipsRequest, ShipRun, ShipStatus, StartShipRequest,
    ship_service_client::ShipServiceClient,
};
use myfactory_ship::tracker::MemoryTracker;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tonic::transport::Channel;

const SONNET: &str = "claude-sonnet-5-5";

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

async fn wait_done(ship: &mut ShipServiceClient<Channel>, id: &str) -> ShipRun {
    for _ in 0..300 {
        let r = ship
            .get_ship(GetShipRequest {
                ship_id: id.to_owned(),
            })
            .await
            .unwrap()
            .into_inner();
        if matches!(r.status(), ShipStatus::Succeeded | ShipStatus::Failed) {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("la ejecución {id} no terminó");
}

async fn read(ws: &mut WorkspaceServiceClient<Channel>, project: &str, path: &str) -> String {
    let r = ws
        .read_files(ReadFilesRequest {
            project_id: project.into(),
            commit: String::new(),
            paths: vec![path.into()],
        })
        .await
        .unwrap()
        .into_inner();
    String::from_utf8(r.files[0].content.clone()).unwrap()
}

#[tokio::test]
async fn generates_deploy_files_for_each_module() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return;
    };
    let dir = tempfile::tempdir().unwrap();

    // myfactory-memory.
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

    // myfactory-ship con IA guionizada.
    let ship_pool = pool(&url, "ship_test").await;
    myfactory_ship::MIGRATOR.run(&ship_pool).await.unwrap();
    let llm = Arc::new(Scripted::new());
    let tracker = Arc::new(MemoryTracker::default());
    let ctx = Arc::new(myfactory_ship::Ctx {
        pool: ship_pool,
        config: myfactory_ship::Config {
            poll_interval: Duration::from_millis(100),
            ..Default::default()
        },
        memory: myfactory_ship::Memory::new(mem_channel.clone()),
        tracker: tracker.clone(),
        providers: myfactory_llm::Providers::new().with("claude", llm.clone()),
        identity: None,
        remote: Arc::new(myfactory_ship::remote::Ssh::default()),
        wake: tokio::sync::Notify::new(),
        wake_deploy: tokio::sync::Notify::new(),
    });
    let socket = dir.path().join("myfactory-ship.sock");
    let (stop, rx) = tokio::sync::oneshot::channel::<()>();
    let s = socket.clone();
    let server = tokio::spawn(async move {
        myfactory_ship::serve(ctx, &s, async {
            let _ = rx.await;
        })
        .await
    });
    wait_for(&socket).await;
    let mut ship = ShipServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());

    // Proyecto con tres módulos que salen de un zip.
    let p = ProjectServiceClient::new(mem_channel.clone())
        .create_project(CreateProjectRequest {
            name: "Mi Tienda".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let code = [
        (
            "web/package.json",
            r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"5"}}"#,
        ),
        ("web/package-lock.json", "{}"),
        ("web/index.html", "<div id=app></div>"),
        // Sin script start ni main: el LLM completa la orden de arranque.
        ("pagos/package.json", r#"{"dependencies":{"koa":"2"}}"#),
        ("pagos/server.js", "new Koa().listen(4000)"),
        // Sin ecosistema reconocible: sin plantilla.
        ("motor/main.c", "int main(){}"),
    ];
    let bytes = zip(&code);
    let mut ws = WorkspaceServiceClient::new(mem_channel.clone());
    ws.import_zip(tokio_stream::iter(vec![
        ImportZipChunk {
            payload: Some(Payload::Metadata(ImportZipMetadata {
                project_id: p.id.clone(),
                file_name: "tienda.zip".into(),
                size_bytes: bytes.len() as i64,
                import_name: "tienda".into(),
                ..Default::default()
            })),
        },
        ImportZipChunk {
            payload: Some(Payload::Data(bytes)),
        },
    ]))
    .await
    .unwrap();
    let new = |name: &str, kind: ModuleKind, source: &str| NewModule {
        name: name.into(),
        kind: kind as i32,
        source_path: source.into(),
        ..Default::default()
    };
    ModuleServiceClient::new(mem_channel.clone())
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![
                new("web", ModuleKind::Frontend, "legacy/tienda/web"),
                new("pagos", ModuleKind::Api, "legacy/tienda/pagos"),
                new("motor", ModuleKind::Service, "legacy/tienda/motor"),
            ],
            requested_by: "test".into(),
        })
        .await
        .unwrap();
    seed_modules(mem_channel.clone(), &p.id, &code).await;

    llm.push(scripted::text(
        SONNET,
        &json!({"start_command": "node server.js", "output_dir": null, "go_main": null,
                "rust_bin": null, "port": 4000, "notes": ""})
        .to_string(),
        2_000,
    ));

    // --- Primera ejecución ---------------------------------------------------
    let run = ship
        .start_ship(StartShipRequest {
            module_id: String::new(),
            project_id: p.id.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let done = wait_done(&mut ship, &run.id).await;
    assert_eq!(done.status(), ShipStatus::Succeeded, "{}", done.error);
    assert_eq!(done.commit.len(), 40);
    assert_eq!(done.cost_micros_usd, 2_000);
    assert_eq!(llm.remaining(), 0, "solo pagos tenía huecos");

    let by_name = |n: &str| done.modules.iter().find(|m| m.name == n).unwrap().clone();
    let web = by_name("web");
    assert_eq!(
        (
            web.ecosystem.as_str(),
            web.framework.as_str(),
            web.route.as_str(),
            web.port
        ),
        ("node", "vite", "/", 8080)
    );
    assert_eq!(
        web.files,
        [
            "web/Dockerfile",
            "web/.dockerignore",
            "web/nginx.spa.conf",
            "web/compose.yaml"
        ]
    );
    assert!(!web.used_llm);
    let pagos = by_name("pagos");
    assert!(pagos.used_llm);
    assert_eq!((pagos.route.as_str(), pagos.port), ("/api/pagos/", 4000));
    let motor = by_name("motor");
    assert!(motor.skipped);
    assert!(motor.files.is_empty());
    assert!(motor.warnings[0].contains("No se reconoce"));
    assert_eq!(
        done.files,
        [
            "deploy/compose.yaml",
            "deploy/gateway/compose.yaml",
            "deploy/gateway/nginx.conf",
            ".github/workflows/images.yml"
        ]
    );

    // El LLM solo vio el módulo con huecos y lo que se le pedía.
    let requests = llm.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].json_schema.is_some());

    // Los ficheros están en main.
    let dockerfile = read(&mut ws, &p.id, "pagos/Dockerfile").await;
    assert!(
        dockerfile.contains(r#"CMD ["sh", "-c", "exec node server.js"]"#),
        "{dockerfile}"
    );
    let compose = read(&mut ws, &p.id, "deploy/compose.yaml").await;
    assert!(compose.contains("name: \"mi-tienda\""), "{compose}");
    assert!(!compose.contains("motor"), "sin plantilla, no entra");

    // Pasos registrados: cada módulo con su module_id.
    let steps = tracker.steps.lock().unwrap().clone();
    let actions: Vec<_> = steps
        .iter()
        .filter(|s| s.job_id == run.id)
        .map(|s| s.action.as_str())
        .collect();
    assert_eq!(actions.first(), Some(&"ship.queued"));
    assert_eq!(actions.last(), Some(&"ship.finish"));
    // Un paso por módulo; el que no tiene plantilla, como fallido.
    assert_eq!(actions.iter().filter(|a| **a == "ship.module").count(), 3);
    let motor_step = steps
        .iter()
        .find(|s| s.action == "ship.module" && s.module_id == motor.module_id)
        .unwrap();
    assert_eq!(
        motor_step.status,
        myfactory_proto::tracking::v1::StepStatus::Failed as i32
    );
    let llm_step = steps.iter().find(|s| s.action == "llm.call").unwrap();
    assert_eq!(llm_step.module_id, pagos.module_id);
    assert_eq!(llm_step.llm_usage.as_ref().unwrap().purpose, "ship");

    // --- Una persona edita el Dockerfile de web ------------------------------
    // (en un worktree, como cualquier servicio; aquí directamente sobre main)
    let wt = ws
        .acquire_worktree(myfactory_proto::memory::v1::AcquireWorktreeRequest {
            project_id: p.id.clone(),
            mode: myfactory_proto::memory::v1::WorktreeMode::Write as i32,
            base_commit: String::new(),
            holder: "persona".into(),
            job_id: String::new(),
            ttl_seconds: 0,
        })
        .await
        .unwrap()
        .into_inner();
    std::fs::write(
        std::path::Path::new(&wt.path).join("web/Dockerfile"),
        "FROM mi-imagen\n",
    )
    .unwrap();
    ws.integrate(myfactory_proto::memory::v1::IntegrateRequest {
        worktree_id: wt.id,
        commit_message: "Dockerfile propio".into(),
        job_id: String::new(),
    })
    .await
    .unwrap();

    // --- Segunda ejecución: respeta lo editado -------------------------------
    llm.push(scripted::text(
        SONNET,
        &json!({"start_command": "node server.js", "output_dir": null, "go_main": null,
                "rust_bin": null, "port": null, "notes": ""})
        .to_string(),
        1_000,
    ));
    let run2 = ship
        .start_ship(StartShipRequest {
            module_id: String::new(),
            project_id: p.id.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_ne!(run2.id, run.id);
    let done2 = wait_done(&mut ship, &run2.id).await;
    assert_eq!(done2.status(), ShipStatus::Succeeded, "{}", done2.error);
    let web2 = done2.modules.iter().find(|m| m.name == "web").unwrap();
    assert_eq!(web2.kept, ["web/Dockerfile"]);
    assert_eq!(
        web2.files,
        [
            "web/.dockerignore",
            "web/nginx.spa.conf",
            "web/compose.yaml"
        ]
    );
    assert_eq!(
        read(&mut ws, &p.id, "web/Dockerfile").await,
        "FROM mi-imagen\n"
    );

    // Nada de lo generado queda fuera de los módulos o de deploy/ y .github/.
    let all = ws
        .list_files(ListFilesRequest {
            project_id: p.id.clone(),
            commit: String::new(),
            prefix: String::new(),
            recursive: true,
        })
        .await
        .unwrap()
        .into_inner()
        .entries;
    assert!(
        all.iter().filter(|e| !e.is_dir).all(|e| [
            "legacy/", "web/", "pagos/", "motor/", "deploy/", ".github/"
        ]
        .iter()
        .any(|p| e.path.starts_with(p))),
        "{all:?}"
    );

    let list = ship
        .list_ships(ListShipsRequest {
            project_id: p.id.clone(),
            page_size: 0,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(list.runs.len(), 2);
    assert!(list.runs.iter().all(|r| r.modules.is_empty()));

    // --- Presupuesto del proyecto agotado -----------------------------------
    // Las dos ejecuciones gastaron 3000 millonésimas (lo suma Tracking).
    // Con un presupuesto menor, los huecos no se preguntan al LLM.
    ProjectServiceClient::new(mem_channel.clone())
        .update_llm_settings(myfactory_proto::memory::v1::UpdateLlmSettingsRequest {
            project_id: p.id.clone(),
            overrides: myfactory_rpc::json::json_to_struct(
                &json!({"limits": {"project_budget_usd": 0.002}}),
            ),
        })
        .await
        .unwrap();
    let requests_before = llm.requests.lock().unwrap().len();
    let run3 = ship
        .start_ship(StartShipRequest {
            module_id: String::new(),
            project_id: p.id.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let done3 = wait_done(&mut ship, &run3.id).await;
    assert_eq!(done3.status(), ShipStatus::Succeeded, "{}", done3.error);
    let pagos3 = done3.modules.iter().find(|m| m.name == "pagos").unwrap();
    assert!(!pagos3.used_llm);
    assert!(
        pagos3
            .warnings
            .iter()
            .any(|w| w.contains("presupuesto de IA del proyecto")),
        "{:?}",
        pagos3.warnings
    );
    assert_eq!(llm.requests.lock().unwrap().len(), requests_before);

    // --- Solo un módulo: su Docker, y los ficheros del proyecto al día --------
    let run4 = ship
        .start_ship(StartShipRequest {
            module_id: pagos.module_id.clone(),
            project_id: p.id.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(run4.module_id, pagos.module_id);
    let done4 = wait_done(&mut ship, &run4.id).await;
    assert_eq!(done4.status(), ShipStatus::Succeeded, "{}", done4.error);
    let files_of = |n: &str| {
        done4
            .modules
            .iter()
            .find(|m| m.name == n)
            .unwrap()
            .files
            .clone()
    };
    assert_eq!(
        files_of("pagos"),
        [
            "pagos/Dockerfile",
            "pagos/.dockerignore",
            "pagos/compose.yaml"
        ]
    );
    assert!(files_of("web").is_empty(), "los demás no se tocan");
    assert!(done4.files.contains(&"deploy/compose.yaml".to_string()));
    // Los demás se miran (para el compose del proyecto), sin LLM.
    assert_eq!(done4.modules.len(), 3);
    assert_eq!(llm.requests.lock().unwrap().len(), requests_before);
    // Un módulo de otro proyecto, no.
    let other = ship
        .start_ship(StartShipRequest {
            module_id: uuid::Uuid::new_v4().to_string(),
            project_id: p.id.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(other.code(), tonic::Code::NotFound);

    let _ = stop.send(());
    server.await.unwrap().unwrap();
    let _ = mem_stop.send(());
    mem.await.unwrap().unwrap();
}

/// Sin módulos no hay nada que generar.
#[tokio::test]
async fn fails_without_modules() {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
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
    let mem_channel = myfactory_rpc::uds::channel(&mem_socket).unwrap();

    let ship_pool = pool(&url, "ship_test").await;
    myfactory_ship::MIGRATOR.run(&ship_pool).await.unwrap();
    let ctx = Arc::new(myfactory_ship::Ctx {
        pool: ship_pool,
        config: myfactory_ship::Config {
            poll_interval: Duration::from_millis(100),
            ..Default::default()
        },
        memory: myfactory_ship::Memory::new(mem_channel.clone()),
        tracker: Arc::new(MemoryTracker::default()),
        providers: myfactory_llm::Providers::new(),
        identity: None,
        remote: Arc::new(myfactory_ship::remote::Ssh::default()),
        wake: tokio::sync::Notify::new(),
        wake_deploy: tokio::sync::Notify::new(),
    });
    let socket = dir.path().join("myfactory-ship.sock");
    let s = socket.clone();
    tokio::spawn(async move { myfactory_ship::serve(ctx, &s, std::future::pending()).await });
    wait_for(&socket).await;
    let mut ship = ShipServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());

    let p = ProjectServiceClient::new(mem_channel)
        .create_project(CreateProjectRequest {
            name: "Vacío".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let run = ship
        .start_ship(StartShipRequest {
            module_id: String::new(),
            project_id: p.id,
            requested_by: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    let done = wait_done(&mut ship, &run.id).await;
    assert_eq!(done.status(), ShipStatus::Failed);
    assert!(done.error.contains("no tiene módulos"), "{}", done.error);
}

/// Pone código en las carpetas de los módulos con una integración. Los
/// módulos empiezan vacíos (el legacy no se copia); en la realidad su código
/// lo escribe la generación desde sus reglas.
async fn seed_modules(channel: Channel, project: &str, files: &[(&str, &str)]) {
    use myfactory_proto::memory::v1::{AcquireWorktreeRequest, IntegrateRequest, WorktreeMode};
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
        let p = std::path::Path::new(&w.path).join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    ws.integrate(IntegrateRequest {
        worktree_id: w.id,
        commit_message: "Código de los módulos".into(),
        job_id: String::new(),
    })
    .await
    .unwrap();
}
