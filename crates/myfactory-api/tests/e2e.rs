//! Pruebas de extremo a extremo: myfactory-tracking y myfactory-memory reales
//! (en el mismo proceso) sobre UDS, Postgres real y la API en un puerto libre.
//! Necesitan `TEST_DATABASE_URL`; sin ella, se saltan.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use myfactory_proto::memory::v1::{GetSecretRequest, value_service_client::ValueServiceClient};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

struct Env {
    base: String,
    http: reqwest::Client,
    socket_dir: std::path::PathBuf,
    /// Esquema de myfactory-code (para simular una generación en marcha).
    code_pool: sqlx::PgPool,
    identity: age::x25519::Identity,
    _dir: tempfile::TempDir,
}

impl Env {
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    async fn new_project(&self) -> Value {
        let r = self
            .http
            .post(self.url("/api/projects"))
            .json(&json!({"name": format!("Proyecto {}", uuid::Uuid::new_v4())}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201);
        r.json().await.unwrap()
    }
}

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

/// Espera a que un servicio cree su socket (hasta 15 s: las pruebas levantan
/// todos los servicios a la vez).
async fn wait_for(path: &std::path::Path) {
    for _ in 0..750 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no apareció {}", path.display());
}

async fn start() -> Option<Env> {
    start_with(|_| {}).await
}

async fn start_with(tune: impl FnOnce(&mut myfactory_api::Config)) -> Option<Env> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return None;
    };
    let dir = tempfile::tempdir().unwrap();
    let socket_dir = dir.path().join("run");
    let never = std::future::pending::<()>;

    // myfactory-tracking
    let trk_pool = pool(&url, "api_trk").await;
    myfactory_tracking::MIGRATOR.run(&trk_pool).await.unwrap();
    let trk_socket = myfactory_rpc::uds::socket_path(&socket_dir, "myfactory-tracking");
    let s = trk_socket.clone();
    tokio::spawn(async move { myfactory_tracking::serve(trk_pool, &s, never()).await });
    wait_for(&trk_socket).await;

    // myfactory-memory, que registra en el tracking real
    let mem_pool = pool(&url, "api_mem").await;
    myfactory_memory::MIGRATOR.run(&mem_pool).await.unwrap();
    let ctx = Arc::new(myfactory_memory::Ctx {
        pool: mem_pool,
        config: myfactory_memory::Config::with_workspaces(dir.path().join("workspaces")),
        tracker: Arc::new(myfactory_memory::tracker::GrpcTracker::new(
            myfactory_rpc::uds::channel(&trk_socket).unwrap(),
        )),
        graph: Arc::new(myfactory_memory::graph::NoGraph),
    });
    let mem_socket = myfactory_rpc::uds::socket_path(&socket_dir, "myfactory-memory");
    let s = mem_socket.clone();
    tokio::spawn(async move { myfactory_memory::serve(ctx, &s, never()).await });
    wait_for(&mem_socket).await;

    // myfactory-analyzer, con su cola (sin Trivy ni Typst el análisis sigue)
    let an_pool = pool(&url, "api_an").await;
    myfactory_analyzer::MIGRATOR.run(&an_pool).await.unwrap();
    let an_ctx = Arc::new(myfactory_analyzer::Ctx {
        pool: an_pool,
        config: myfactory_analyzer::Config {
            poll_interval: Duration::from_millis(100),
            ..Default::default()
        },
        memory: myfactory_analyzer::Memory::new(myfactory_rpc::uds::channel(&mem_socket).unwrap()),
        tracker: Arc::new(myfactory_analyzer::tracker::GrpcTracker::new(
            myfactory_rpc::uds::channel(&trk_socket).unwrap(),
        )),
        wake: tokio::sync::Notify::new(),
        // Sin proveedores: esta prueba no extrae reglas.
        providers: Default::default(),
        wake_rules: tokio::sync::Notify::new(),
    });
    let an_socket = myfactory_rpc::uds::socket_path(&socket_dir, "myfactory-analyzer");
    let s = an_socket.clone();
    tokio::spawn(async move { myfactory_analyzer::serve(an_ctx, &s, never()).await });
    wait_for(&an_socket).await;

    // myfactory-ship, sin LLM: lo que no se deduce queda marcado en el Dockerfile.
    let ship_pool = pool(&url, "api_ship").await;
    myfactory_ship::MIGRATOR.run(&ship_pool).await.unwrap();
    let ship_ctx = Arc::new(myfactory_ship::Ctx {
        pool: ship_pool,
        config: myfactory_ship::Config {
            poll_interval: Duration::from_millis(100),
            ..Default::default()
        },
        memory: myfactory_ship::Memory::new(myfactory_rpc::uds::channel(&mem_socket).unwrap()),
        tracker: Arc::new(myfactory_ship::tracker::GrpcTracker::new(
            myfactory_rpc::uds::channel(&trk_socket).unwrap(),
        )),
        providers: myfactory_llm::Providers::new(),
        identity: None,
        remote: Arc::new(myfactory_ship::remote::Ssh::default()),
        wake: tokio::sync::Notify::new(),
        wake_deploy: tokio::sync::Notify::new(),
    });
    let ship_socket = myfactory_rpc::uds::socket_path(&socket_dir, "myfactory-ship");
    let s = ship_socket.clone();
    tokio::spawn(async move { myfactory_ship::serve(ship_ctx, &s, never()).await });
    wait_for(&ship_socket).await;

    // myfactory-code, sin modelos ni sandbox: basta para sus planes.
    let code_pool = pool(&url, "api_code").await;
    myfactory_code::MIGRATOR.run(&code_pool).await.unwrap();
    let code_ctx = Arc::new(myfactory_code::Ctx {
        pool: code_pool.clone(),
        config: myfactory_code::Config {
            sandbox_root: dir.path().join("sandbox"),
            ..Default::default()
        },
        memory: myfactory_code::Memory::new(myfactory_rpc::uds::channel(&mem_socket).unwrap()),
        tracker: Arc::new(myfactory_code::tracker::GrpcTracker::new(
            myfactory_rpc::uds::channel(&trk_socket).unwrap(),
        )),
        providers: myfactory_llm::Providers::new(),
        sandbox: Arc::new(myfactory_code::sandbox::NoSandbox),
        wake: tokio::sync::Notify::new(),
        ship: None,
        distill: None,
    });
    let code_socket = myfactory_rpc::uds::socket_path(&socket_dir, "myfactory-code");
    let s = code_socket.clone();
    tokio::spawn(async move { myfactory_code::serve(code_ctx, &s, never()).await });
    wait_for(&code_socket).await;

    // myfactory-ticket.
    let ticket_pool = pool(&url, "api_ticket").await;
    myfactory_ticket::MIGRATOR.run(&ticket_pool).await.unwrap();
    let ticket_ctx = Arc::new(myfactory_ticket::Ctx {
        pool: ticket_pool,
        config: myfactory_ticket::Config::default(),
        memory: myfactory_ticket::Memory::new(myfactory_rpc::uds::channel(&mem_socket).unwrap()),
        code: myfactory_proto::code::v1::code_service_client::CodeServiceClient::new(
            myfactory_rpc::uds::channel(&code_socket).unwrap(),
        ),
        tracking:
            myfactory_proto::tracking::v1::tracking_service_client::TrackingServiceClient::new(
                myfactory_rpc::uds::channel(&trk_socket).unwrap(),
            ),
        tracker: Arc::new(myfactory_ticket::tracker::GrpcTracker::new(
            myfactory_rpc::uds::channel(&trk_socket).unwrap(),
        )),
        jira: Arc::new(myfactory_ticket::jira::HttpJira::new().unwrap()),
        telegram: Arc::new(myfactory_ticket::telegram::HttpTelegram::new().unwrap()),
        identity: None,
        wake: tokio::sync::Notify::new(),
        board_wake: tokio::sync::Notify::new(),
    });
    let ticket_socket = myfactory_rpc::uds::socket_path(&socket_dir, "myfactory-ticket");
    let s = ticket_socket.clone();
    tokio::spawn(async move { myfactory_ticket::serve(ticket_ctx, &s, never()).await });
    wait_for(&ticket_socket).await;

    // myfactory-api
    let identity = age::x25519::Identity::generate();
    let mut config = myfactory_api::Config {
        socket_dir: socket_dir.clone(),
        age_public_key: Some(identity.to_public().to_string()),
        sse_keep_alive: Duration::from_millis(500),
        ..Default::default()
    };
    tune(&mut config);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = myfactory_api::AppState::new(config).unwrap();
    tokio::spawn(async move { myfactory_api::serve(listener, state, never()).await });

    Some(Env {
        code_pool,
        base,
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap(),
        socket_dir,
        identity,
        _dir: dir,
    })
}

fn make_zip(files: &[(&str, &str)]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        for (name, content) in files {
            w.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(content.as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }
    buf.into_inner()
}

async fn upload(env: &Env, pid: &str, name: &str, bytes: Vec<u8>) -> reqwest::Response {
    let part = reqwest::multipart::Part::bytes(bytes).file_name(name.to_owned());
    env.http
        .post(env.url(&format!("/api/projects/{pid}/import")))
        .multipart(reqwest::multipart::Form::new().part("file", part))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn health_and_openapi() {
    let Some(env) = start().await else { return };
    let r: Value = env
        .http
        .get(env.url("/api/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r, json!({"status": "ok"}));
    let spec: Value = env
        .http
        .get(env.url("/api/openapi.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(spec["paths"].as_object().unwrap().len(), 106);
    assert!(spec["paths"]["/api/distill/jobs/claim"]["post"].is_object());
    assert!(spec["paths"]["/api/projects/{project_id}/git-repos/{name}/sync"]["post"].is_object());
    assert!(
        spec["paths"]["/api/projects/{project_id}/migration/{module}/migrate"]["post"].is_object()
    );
    assert!(
        spec["paths"]["/api/projects/{project_id}/connectors/{name}/snapshot"]["post"].is_object()
    );
    assert!(spec["paths"]["/api/projects/{project_id}/connectors"]["post"].is_object());
    assert!(
        spec["paths"]["/api/projects/{project_id}/migration/{module}/links"]["put"].is_object()
    );
    assert!(spec["paths"]["/api/projects/{project_id}/databases"]["post"].is_object());
    assert!(spec["paths"]["/api/projects/{project_id}/databases/{name}/approve"].is_object());
    assert!(spec["paths"]["/api/projects/{project_id}/validations"]["post"].is_object());
    assert!(spec["paths"]["/api/projects/{project_id}/flows/{tracking_id}"].is_object());
    assert!(spec["paths"]["/api/tasks/{task_id}/start"].is_object());
    assert!(spec["paths"]["/api/plans/{plan_id}/stop"].is_object());
    assert!(spec["components"]["schemas"]["ProjectValue"].is_object());
}

#[tokio::test]
async fn projects_and_errors() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();
    assert_eq!(p["head_commit"].as_str().unwrap().len(), 40);

    let status = |path: String| {
        let http = env.http.clone();
        async move { http.get(path).send().await.unwrap().status().as_u16() }
    };
    let dup = env
        .http
        .post(env.url("/api/projects"))
        .json(&json!({"name": p["name"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(dup.status(), 409);
    assert_eq!(status(env.url("/api/projects/no-es-uuid")).await, 400);
    assert_eq!(
        status(env.url("/api/projects/00000000-0000-0000-0000-000000000000")).await,
        404
    );

    assert_eq!(p["pending_plan_markdown"], "");
    let list: Value = env
        .http
        .get(env.url("/api/projects?page_size=200"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        list["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["id"] == pid)
    );

    let s: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/settings/llm")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        s["effective"]["profiles"]["deep"]["model"],
        "claude-opus-5-5"
    );
    let s: Value = env
        .http
        .put(env.url(&format!("/api/projects/{pid}/settings/llm")))
        .json(&json!({"overrides": {"purposes": {"review": "deep"}}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s["effective"]["purposes"]["review"], "deep");
    let bad = env
        .http
        .put(env.url(&format!("/api/projects/{pid}/settings/llm")))
        .json(&json!({"overrides": {"profiles": {"fast": {"model": "otro"}}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    let body: Value = bad.json().await.unwrap();
    assert!(body["detail"].as_str().unwrap().contains("does not offer"));

    let del = env
        .http
        .delete(env.url(&format!("/api/projects/{pid}")))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 204);
    assert_eq!(status(env.url(&format!("/api/projects/{pid}"))).await, 404);
}

#[tokio::test]
async fn secrets_are_encrypted_with_the_public_key() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();
    let put = |name: &str, body: Value| {
        env.http
            .put(env.url(&format!("/api/projects/{pid}/values/{name}")))
            .json(&body)
            .send()
    };
    let v: Value = put("API_URL", json!({"value": "https://x"}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["value"], "https://x");
    let r = put(
        "DB_PASSWORD",
        json!({"value": "s3cr3t", "is_secret": true,
        "destination": "github", "environment": "production"}),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert!(v["value"].is_null());

    let listed = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/values")))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!listed.contains("s3cr3t"));
    let listed: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed[0]["value"], "https://x");
    assert!(listed[1]["value"].is_null());

    // Un servicio con la clave privada lo descifra; myfactory-memory solo tiene el cifrado.
    let channel = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
        &env.socket_dir,
        "myfactory-memory",
    ))
    .unwrap();
    let got = ValueServiceClient::new(channel)
        .get_secret(GetSecretRequest {
            module_id: String::new(),
            project_id: pid.into(),
            name: "DB_PASSWORD".into(),
            requested_by: "myfactory-ship".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(got.ciphertext.starts_with(b"age-encryption.org/v1\n"));
    assert_eq!(
        age::decrypt(&env.identity, &got.ciphertext).unwrap(),
        b"s3cr3t"
    );

    let del = env
        .http
        .delete(env.url(&format!("/api/projects/{pid}/values/DB_PASSWORD")))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 204);
}

#[tokio::test]
async fn import_files_and_rollback() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();

    let r = upload(
        &env,
        pid,
        "app.zip",
        make_zip(&[
            ("app-main/README.md", "# App"),
            ("app-main/src/main.py", "print('hola')"),
        ]),
    )
    .await;
    assert_eq!(r.status(), 201);
    let first: Value = r.json().await.unwrap();
    assert_eq!(first["file_count"], 2);
    // Sin nombre, la importación toma el del fichero.
    assert_eq!(first["name"], "app");
    assert_eq!(first["path"], "legacy/app");

    let files: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/files?recursive=true")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paths: Vec<_> = files["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(paths, ["legacy/app/README.md", "legacy/app/src/main.py"]);
    let f: Value = env
        .http
        .get(env.url(&format!(
            "/api/projects/{pid}/files/content?path=legacy/app/src/main.py"
        )))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (f["encoding"].as_str(), f["content"].as_str()),
        (Some("utf-8"), Some("print('hola')"))
    );

    // Un zip grande (varios trozos de 1 MiB) también pasa.
    let big = "x".repeat(3 * 1024 * 1024 + 17);
    let r = upload(&env, pid, "big.zip", make_zip(&[("grande.txt", &big)])).await;
    assert_eq!(r.status(), 201);

    let r: Value = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/rollback")))
        .json(&json!({"target_commit": first["commit"], "reason": "volver"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r["head_commit"], first["commit"]);

    let bad = upload(&env, pid, "x.zip", b"no es un zip".to_vec()).await;
    assert_eq!(bad.status(), 400);
    // Con nombre propio, y un nombre que no vale como carpeta.
    let part = |name: &str| {
        reqwest::multipart::Form::new().part(
            "file",
            reqwest::multipart::Part::bytes(make_zip(&[("a.txt", "a")])).file_name(name.to_owned()),
        )
    };
    let named: Value = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/import?name=tienda-vieja")))
        .multipart(part("x.zip"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(named["path"], "legacy/tienda-vieja");
    let bad_name = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/import?name=Mi%20Tienda")))
        .multipart(part("x.zip"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_name.status(), 400);

    let steps: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/steps")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let actions: Vec<_> = steps["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["action"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        &actions[..3],
        ["workspace.import", "workspace.rollback", "workspace.import"]
    );
    assert_eq!(steps["steps"][0]["status"], "succeeded");
}

#[tokio::test]
async fn modules_are_named_by_a_person() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();
    let modules_url = env.url(&format!("/api/projects/{pid}/modules"));

    // A mano: nombre y tipo. Varios en un solo commit.
    let r = env
        .http
        .post(&modules_url)
        .json(&json!({"modules": [
            {"name": "web", "kind": "frontend", "plan_markdown": "# Plan de web\nUn catálogo de productos."},
            {"name": "pagos", "kind": "service"}
        ]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let created: Value = r.json().await.unwrap();
    assert_eq!(created["commit"].as_str().unwrap().len(), 40);
    let web = &created["modules"][0];
    let web_id = web["id"].as_str().unwrap();
    assert_eq!(
        (
            web["name"].as_str(),
            web["kind"].as_str(),
            web["path"].as_str()
        ),
        (Some("web"), Some("frontend"), Some("web"))
    );
    assert_eq!(
        web["plan_markdown"],
        "# Plan de web\nUn catálogo de productos."
    );
    assert_eq!(web["source_path"], "");
    // Con plan, sus reglas se empiezan a escribir desde él; sin plan, no.
    let rules: Value = env
        .http
        .get(env.url(&format!("/api/modules/{web_id}/rules")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(rules["extraction"].is_object(), "{rules}");
    let pagos_id = created["modules"][1]["id"].as_str().unwrap();
    let rules: Value = env
        .http
        .get(env.url(&format!("/api/modules/{pagos_id}/rules")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(rules["extraction"].is_null(), "{rules}");

    // Nombres y tipos no válidos, y nombres repetidos.
    for (body, code) in [
        (
            json!({"modules": [{"name": "Mi Web", "kind": "frontend"}]}),
            400,
        ),
        (json!({"modules": [{"name": "legacy", "kind": "api"}]}), 400),
        (json!({"modules": [{"name": "x", "kind": "monolito"}]}), 400),
        (json!({"modules": []}), 400),
        (json!({"modules": [{"name": "web", "kind": "api"}]}), 409),
        // Copiar de legacy/ necesita el análisis que lo propuso.
        (
            json!({"modules": [{"name": "y", "kind": "api", "source_path": "legacy/app"}]}),
            400,
        ),
    ] {
        let r = env
            .http
            .post(&modules_url)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), code, "{body}");
    }

    // Mientras se escriben sus reglas, el plan no se puede cambiar: se espera
    // a que la extracción termine (aquí, sin LLM, falla).
    for _ in 0..600 {
        let rules: Value = env
            .http
            .get(env.url(&format!("/api/modules/{web_id}/rules")))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let st = rules["extraction"]["status"].as_str().unwrap_or("");
        if !matches!(st, "queued" | "running") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Cambiar el tipo y el plan; el nombre no se puede cambiar.
    let patched: Value = env
        .http
        .patch(env.url(&format!("/api/modules/{web_id}")))
        .json(&json!({"kind": "api", "plan_markdown": "# Otro"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["kind"], "api", "{patched}");
    assert_eq!(patched["plan_markdown"], "# Otro");
    assert_eq!(patched["name"], "web");

    // Cada módulo tiene su carpeta en el repositorio.
    let files: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/files?recursive=true")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paths: Vec<_> = files["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap().to_owned())
        .collect();
    for p in ["pagos/.gitkeep", "web/.gitkeep"] {
        assert!(paths.iter().any(|x| x == p), "{paths:?}");
    }
    // Y nada más que sus carpetas (con su Docker, si ya se generó) y los
    // ficheros de despliegue del proyecto.
    assert!(
        paths
            .iter()
            .all(|x| ["pagos/", "web/", "deploy/", ".github/"]
                .iter()
                .any(|d| x.starts_with(d))),
        "{paths:?}"
    );

    // Los pasos se pueden filtrar por módulo.
    let steps: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/steps?module_id={web_id}")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let actions: Vec<_> = steps["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["action"].as_str().unwrap().to_owned())
        .collect();
    // Crear el módulo también genera su Docker (ship.module).
    assert_eq!(actions, ["module.update", "ship.module", "module.create"]);
    assert_eq!(steps["steps"][0]["module_id"], web_id);

    // Borrar quita el módulo y su carpeta.
    let pagos_id = created["modules"][1]["id"].as_str().unwrap();
    let r = env
        .http
        .delete(env.url(&format!("/api/modules/{pagos_id}")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let list: Value = env
        .http
        .get(&modules_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<_> = list["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["web"]);
    assert_eq!(
        env.http
            .get(env.url(&format!("/api/modules/{pagos_id}")))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
}

/// Lee `n` eventos `step` de un stream SSE: (id, datos).
async fn read_events(resp: reqwest::Response, n: usize) -> Vec<(i64, Value)> {
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut out = Vec::new();
    while out.len() < n {
        let chunk = tokio::time::timeout(Duration::from_secs(10), stream.next())
            .await
            .expect("no llegaron eventos")
            .expect("stream cerrado")
            .unwrap();
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(end) = buf.find("\n\n") {
            let block: String = buf.drain(..end + 2).collect();
            let (mut id, mut data) = (None, None);
            for line in block.lines() {
                if let Some(v) = line
                    .strip_prefix("id: ")
                    .or_else(|| line.strip_prefix("id:"))
                {
                    id = v.trim().parse().ok();
                } else if let Some(v) = line
                    .strip_prefix("data: ")
                    .or_else(|| line.strip_prefix("data:"))
                {
                    data = serde_json::from_str(v.trim()).ok();
                }
            }
            if let (Some(i), Some(d)) = (id, data) {
                out.push((i, d));
            }
        }
    }
    out
}

#[tokio::test]
async fn sse_progress_and_resume() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap().to_owned();
    let url = env.url(&format!("/api/projects/{pid}/events"));
    let put = |name: &'static str| {
        let (http, u) = (
            env.http.clone(),
            env.url(&format!("/api/projects/{pid}/values/{name}")),
        );
        async move {
            http.put(u)
                .json(&json!({"value": "1"}))
                .send()
                .await
                .unwrap()
        }
    };

    let resp = env.http.get(&url).send().await.unwrap();
    assert!(
        resp.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let reader = tokio::spawn(read_events(resp, 2));
    tokio::time::sleep(Duration::from_millis(300)).await;
    put("A").await;
    put("B").await;
    let events = reader.await.unwrap();
    assert!(
        events
            .iter()
            .all(|(_, d)| d["action"] == "value.set" && d["project_id"] == pid.as_str())
    );

    // Paso mientras no hay conexión: al reconectar con Last-Event-ID, llega.
    put("C").await;
    let resp = env
        .http
        .get(&url)
        .header("Last-Event-ID", events[1].0.to_string())
        .send()
        .await
        .unwrap();
    let missed = read_events(resp, 1).await;
    assert_eq!(missed[0].1["details"]["name"], "C");
}

async fn wait_analysis(env: &Env, id: &str) -> Value {
    for _ in 0..300 {
        let a: Value = env
            .http
            .get(env.url(&format!("/api/analyses/{id}")))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if a["status"] == "succeeded" || a["status"] == "failed" {
            return a;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("el análisis {id} no terminó");
}

/// El flujo completo: un zip con dos partes → el análisis propone dos
/// módulos → la persona pone los nombres → cada módulo tiene su carpeta, su
/// plan y su análisis.
#[tokio::test]
async fn analysis_proposes_modules_and_a_person_names_them() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();

    let zip = make_zip(&[
        (
            "web/package.json",
            r#"{"name":"shop-web","dependencies":{"react":"18","react-dom":"18"}}"#,
        ),
        (
            "web/src/App.jsx",
            "export const App = () => <img src=\"a.png\" />;\n",
        ),
        (
            "api/package.json",
            r#"{"name":"shop-api","dependencies":{"express":"4"}}"#,
        ),
        (
            "api/src/app.js",
            "const app = require('express')();\napp.get('/orders', h);\napp.post('/orders', h);\n",
        ),
    ]);
    let part = reqwest::multipart::Part::bytes(zip).file_name("lo-que-sea.zip");
    let imported: Value = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/import?name=shop")))
        .multipart(reqwest::multipart::Form::new().part("file", part))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imported["path"], "legacy/shop");

    let started: Value = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/analyses")))
        .json(&json!({"path": "legacy/shop"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(started["path"], "legacy/shop");
    let analysis_id = started["id"].as_str().unwrap().to_owned();
    let done = wait_analysis(&env, &analysis_id).await;
    assert_eq!(done["status"], "succeeded", "{}", done["error"]);

    // Una propuesta por parte detectada, con tipo y plan propios, sin nombre.
    let proposed = done["result"]["proposed_modules"].as_array().unwrap();
    let summary: Vec<_> = proposed
        .iter()
        .map(|m| {
            (
                m["source_path"].as_str().unwrap(),
                m["kind"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [("legacy/shop/api", "api"), ("legacy/shop/web", "frontend")]
    );
    // El análisis propone módulos, no planes: el plan lo escribe la persona.
    assert!(proposed.iter().all(|m| m.get("plan_markdown").is_none()));
    assert_eq!(proposed[0]["endpoints"], 2);
    assert!(proposed.iter().all(|m| m.get("name").is_none()));
    let api_plan = "# Plan de pedidos\n<!-- plantilla -->\nLos pedidos se confirman sin cupones.\n";

    // Sin nombre no se crea nada; una carpeta que el análisis no propone, tampoco.
    let modules_url = env.url(&format!("/api/projects/{pid}/modules"));
    for body in [
        json!({"analysis_id": analysis_id, "modules": [
            {"name": "", "kind": "api", "source_path": "legacy/shop/api"}]}),
        json!({"analysis_id": analysis_id, "modules": [
            {"name": "x", "kind": "api", "source_path": "legacy/shop/otra"}]}),
    ] {
        let r = env
            .http
            .post(&modules_url)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400, "{body}");
    }

    // La persona pone los nombres (y cambia un tipo).
    let r = env
        .http
        .post(&modules_url)
        .json(&json!({"analysis_id": analysis_id, "modules": [
            {"name": "pedidos", "kind": "service", "source_path": "legacy/shop/api", "plan_markdown": api_plan},
            {"name": "tienda", "kind": "frontend", "source_path": "legacy/shop/web"}
        ]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let created: Value = r.json().await.unwrap();
    let pedidos = &created["modules"][0];
    assert_eq!(pedidos["name"], "pedidos");
    assert_eq!(pedidos["kind"], "service");
    assert_eq!(pedidos["source_path"], "legacy/shop/api");
    assert_eq!(pedidos["analysis_id"], analysis_id.as_str());
    assert_eq!(pedidos["plan_markdown"], api_plan);
    assert_eq!(
        created["modules"][1]["plan_markdown"], "",
        "sin plan: solo el legacy"
    );
    assert_eq!(pedidos["analysis"]["totals"]["endpoints"], 2);

    // Cada módulo tiene su carpeta, vacía (el legacy no se copia); legacy/
    // queda igual.
    let files: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/files?recursive=true")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paths: Vec<_> = files["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["is_dir"] == false)
        .map(|e| e["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        paths,
        [
            "legacy/shop/api/package.json",
            "legacy/shop/api/src/app.js",
            "legacy/shop/web/package.json",
            "legacy/shop/web/src/App.jsx",
            "pedidos/.gitkeep",
            "tienda/.gitkeep",
        ]
    );

    // Se encola la extracción de las reglas de cada módulo (no un análisis
    // de su carpeta, que está vacía). Sin proveedor de IA queda bloqueada
    // con el motivo.
    let list: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/analyses?limit=10")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let roots: Vec<_> = list["analyses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(roots, ["legacy/shop"]);
    let pedidos_id = pedidos["id"].as_str().unwrap().to_owned();
    let mut rules = Value::Null;
    for _ in 0..200 {
        rules = env
            .http
            .get(env.url(&format!("/api/modules/{pedidos_id}/rules")))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let st = rules["extraction"]["status"].as_str().unwrap_or("");
        if !["", "queued", "running"].contains(&st) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(rules["extraction"]["status"], "blocked", "{rules}");
    assert!(
        rules["extraction"]["error"]
            .as_str()
            .unwrap()
            .contains("provider"),
        "{rules}"
    );
    assert_eq!(rules["approved"], false);
    assert_eq!(rules["files"], json!({}));
    // Sin reglas no hay nada que aprobar.
    let r = env
        .http
        .post(env.url(&format!("/api/modules/{pedidos_id}/rules/approve")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    // Una persona escribe las reglas (las del ejemplo de myfactory-rules).
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../myfactory-rules/tests/fixtures/shop/rules");
    let mut files = serde_json::Map::new();
    for e in std::fs::read_dir(fixture).unwrap() {
        let e = e.unwrap();
        let name = e
            .file_name()
            .to_string_lossy()
            .trim_end_matches(".json")
            .to_owned();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap();
        files.insert(name, v);
    }
    // Inválidas: 400 y no se guarda nada.
    let mut bad = files.clone();
    bad["rules"]["rules"][0]["condition"] = "order.total == 1".into();
    let r = env
        .http
        .put(env.url(&format!("/api/modules/{pedidos_id}/rules")))
        .json(&json!({ "files": bad }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let body: Value = r.json().await.unwrap();
    assert!(
        body["detail"]
            .as_str()
            .unwrap()
            .contains("rules[0].condition"),
        "{body}"
    );
    let r = env
        .http
        .put(env.url(&format!("/api/modules/{pedidos_id}/rules")))
        .json(&json!({ "files": files }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let saved: Value = r.json().await.unwrap();
    assert!(saved["module"]["rules_commit"].is_null());
    // El schema del servicio sale de su vocabulario y se edita como tal.
    let got: Value = env
        .http
        .get(env.url(&format!("/api/modules/{pedidos_id}/schema")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got["schema"]["tables"][0]["name"], "customer", "{got}");
    let mut schema = got["schema"].clone();
    schema["tables"][0]["columns"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "vip", "type": "boolean", "nullable": true}));
    let plan: Value = env
        .http
        .post(env.url(&format!("/api/modules/{pedidos_id}/schema/plan")))
        .json(&json!({ "schema": schema }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(plan["empty"], false, "{plan}");
    let r = env
        .http
        .put(env.url(&format!("/api/modules/{pedidos_id}/schema")))
        .json(&json!({ "base_commit": got["commit"], "schema": schema }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = env
        .http
        .put(env.url(&format!("/api/modules/{pedidos_id}/schema")))
        .json(&json!({ "base_commit": got["commit"], "schema": got["schema"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    let rules: Value = env
        .http
        .get(env.url(&format!("/api/modules/{pedidos_id}/rules")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        rules["files"]["operations"]["operations"][0]["id"],
        "ConfirmOrder"
    );
    assert_eq!(rules["approved"], false);
    let approved: Value = env
        .http
        .post(env.url(&format!("/api/modules/{pedidos_id}/rules/approve")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // Aprueba lo que hay en main: el commit de las reglas guardadas o uno
    // posterior (p. ej. el Docker que se generó al crear los módulos).
    assert_eq!(
        approved["rules_commit"].as_str().map(str::len),
        Some(40),
        "{approved}"
    );
    // Se puede volver a pedir la extracción.
    let r = env
        .http
        .post(env.url(&format!("/api/modules/{pedidos_id}/rules/extract")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 202);

    // Ship trabaja sobre el código de cada módulo, que se escribe después
    // (desde sus reglas). Aquí se le da a cada uno el código que tendría,
    // con una integración, para generar sus ficheros de despliegue.
    {
        use myfactory_proto::memory::v1::{
            AcquireWorktreeRequest, IntegrateRequest, WorktreeMode,
            workspace_service_client::WorkspaceServiceClient,
        };
        let channel = myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
            &env.socket_dir,
            "myfactory-memory",
        ))
        .unwrap();
        let mut ws = WorkspaceServiceClient::new(channel);
        let w = ws
            .acquire_worktree(AcquireWorktreeRequest {
                project_id: pid.to_owned(),
                mode: WorktreeMode::Write as i32,
                base_commit: String::new(),
                holder: "test".into(),
                job_id: String::new(),
                ttl_seconds: 0,
            })
            .await
            .unwrap()
            .into_inner();
        let root = std::path::Path::new(&w.path);
        for (path, content) in [
            (
                "tienda/package.json",
                r#"{"name":"shop-web","dependencies":{"react":"18","react-dom":"18"}}"#,
            ),
            ("tienda/src/App.jsx", "export const App = () => null;\n"),
            (
                "pedidos/package.json",
                r#"{"name":"shop-api","dependencies":{"express":"4"}}"#,
            ),
            (
                "pedidos/src/app.js",
                "const app = require('express')();\napp.get('/orders', h);\n",
            ),
        ] {
            let p = root.join(path);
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

    // El código del módulo se descarga en un zip: su carpeta, nada más.
    let r = env
        .http
        .get(env.url(&format!("/api/modules/{pedidos_id}/export.zip")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "application/zip");
    let disposition = r.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        disposition.starts_with("attachment; filename=\"pedidos-"),
        "{disposition}"
    );
    let bytes = r.bytes().await.unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec())).unwrap();
    let names: Vec<String> = zip
        .file_names()
        .map(|n| n.unwrap().into_owned())
        .filter(|n| !n.ends_with('/'))
        .collect();
    assert!(
        names.contains(&"pedidos/src/app.js".to_owned()),
        "{names:?}"
    );
    assert!(
        names.contains(&"pedidos/rules/rules.json".to_owned()),
        "{names:?}"
    );
    assert!(names.iter().all(|n| n.starts_with("pedidos/")), "{names:?}");
    let _ = zip.by_name("pedidos/package.json").unwrap();

    // Ficheros de despliegue de los dos módulos.
    let run: Value = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/ship")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run_id = run["id"].as_str().unwrap().to_owned();
    let mut done = Value::Null;
    for _ in 0..300 {
        done = env
            .http
            .get(env.url(&format!("/api/ship/{run_id}")))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if done["status"] == "succeeded" || done["status"] == "failed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(done["status"], "succeeded", "{}", done["error"]);
    let routes: Vec<_> = done["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["name"].as_str().unwrap(), m["route"].as_str().unwrap()))
        .collect();
    // pedidos es un servicio interno (la persona cambió el tipo): no se publica.
    assert_eq!(routes, [("pedidos", ""), ("tienda", "/")]);
    let pedidos_ship = &done["modules"][0];
    assert_eq!(pedidos_ship["files"][0], "pedidos/Dockerfile");
    // Sin LLM, la orden de arranque que falta queda como aviso.
    assert!(
        pedidos_ship["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("orden que arranca")),
        "{pedidos_ship}"
    );
    let files: Vec<_> = done["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert_eq!(
        files,
        [
            "deploy/compose.yaml",
            "deploy/gateway/compose.yaml",
            "deploy/gateway/nginx.conf",
            ".github/workflows/images.yml"
        ]
    );
    let list: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/ship")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // La del Docker al crear los módulos y la pedida aquí.
    assert_eq!(list["runs"].as_array().unwrap().len(), 2);
}

/// Tablero de tasks: ajustes, validación de la ruta y rutas del runner.
#[tokio::test]
async fn board_settings_and_runner_routes() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();
    let url = env.url(&format!("/api/projects/{pid}/board"));
    let board: Value = env
        .http
        .get(&url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(board["settings"]["resolve_in"], "internal");
    assert_eq!(board["settings"]["enabled"], false);
    assert_eq!(board["jira_configured"], false);

    // Sin activar el tablero no se puede leer Jira.
    let r = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/board/sync")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);

    // External con ruta relativa: no.
    let r = env
        .http
        .put(&url)
        .json(&json!({"resolve_in": "external", "external_path": "repo"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let board: Value = env
        .http
        .put(&url)
        .json(&json!({"resolve_in": "external", "external_path": "/Users/dev/repo/"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(board["settings"]["enabled"], true);
    assert_eq!(board["settings"]["external_path"], "/Users/dev/repo");
    // Sin Jira, la lectura deja el motivo.
    assert!(board["last_sync_error"].as_str().unwrap().contains("Jira"));

    // El runner no encuentra nada.
    let claim: Value = env
        .http
        .post(env.url("/api/board/claim"))
        .json(&json!({"runner": "test"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(claim["task"].is_null());
    let r = env
        .http
        .post(env.url("/api/board/tasks/no-uuid/finish"))
        .json(&json!({"status": "done"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
}

/// Un proyecto sin valores JIRA_* no usa Jira; con valores a medias, se dice
/// cuál falta.
#[tokio::test]
async fn jira_status_and_check() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();
    let list: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/tickets")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["configured"], false);
    assert_eq!(list["tickets"].as_array().unwrap().len(), 0);
    let check: Value = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/tickets/check")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(check["ok"], false);
    assert!(check["message"].as_str().unwrap().contains("JIRA_URL"));

    let r = env
        .http
        .put(env.url(&format!("/api/projects/{pid}/values/JIRA_URL")))
        .json(&json!({"value": "https://empresa.atlassian.net"}))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
    let check: Value = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/tickets/check")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(check["ok"], false);
    let msg = check["message"].as_str().unwrap();
    assert!(
        msg.contains("missing Jira values") && msg.contains("JIRA_API_TOKEN"),
        "{msg}"
    );
}

/// Gasto de IA del proyecto: lo que suma myfactory-tracking.
#[tokio::test]
async fn llm_usage_of_a_project() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();
    let mut tracking =
        myfactory_proto::tracking::v1::tracking_service_client::TrackingServiceClient::new(
            myfactory_rpc::uds::channel(myfactory_rpc::uds::socket_path(
                &env.socket_dir,
                "myfactory-tracking",
            ))
            .unwrap(),
        );
    for (service, cost) in [("myfactory-code", 250_000), ("myfactory-ship", 50_000)] {
        tracking
            .record_step(myfactory_proto::tracking::v1::RecordStepRequest {
                project_id: pid.into(),
                service: service.into(),
                action: "llm.call".into(),
                status: myfactory_proto::tracking::v1::StepStatus::Progress as i32,
                llm_usage: Some(myfactory_proto::tracking::v1::LlmUsage {
                    model: "claude-sonnet-5-5".into(),
                    cost_micros_usd: cost,
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await
            .unwrap();
    }
    let u: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/settings/llm/usage")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(u["cost_usd"], 0.3);
    assert_eq!(u["calls"], 2);
    assert_eq!(u["by_service"][0]["service"], "myfactory-code");
    assert_eq!(u["by_service"][1]["cost_usd"], 0.05);
}

/// Renombrar mueve la carpeta; con una generación de código en marcha en el
/// módulo no se puede renombrar ni borrar.
#[tokio::test]
async fn rename_and_guard_modules() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();
    let created: Value = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/modules")))
        .json(&json!({"modules": [{"name": "web", "kind": "frontend"}]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mid = created["modules"][0]["id"].as_str().unwrap().to_owned();
    let rename = |name: &str| {
        env.http
            .post(env.url(&format!("/api/modules/{mid}/rename")))
            .json(&json!({ "name": name }))
            .send()
    };

    let r = rename("tienda").await.unwrap();
    assert_eq!(r.status(), 200);
    let m: Value = r.json().await.unwrap();
    assert_eq!(
        (m["name"].as_str(), m["path"].as_str()),
        (Some("tienda"), Some("tienda"))
    );
    let files: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/files?recursive=true")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paths: Vec<&str> = files["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["is_dir"] == false)
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["tienda/.gitkeep"]);
    assert_eq!(rename("Mal Nombre").await.unwrap().status(), 400);

    // Un plan del módulo en marcha: ni renombrar ni borrar.
    sqlx::query(
        "INSERT INTO plans (id, project_id, module_id, module_name, status) \
         VALUES ($1, $2::uuid, $3::uuid, 'tienda', 'running')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(pid)
    .bind(&mid)
    .execute(&env.code_pool)
    .await
    .unwrap();
    let r = rename("otra").await.unwrap();
    assert_eq!(r.status(), 409);
    let body: Value = r.json().await.unwrap();
    assert!(
        body["detail"]
            .as_str()
            .unwrap()
            .contains("code is being generated"),
        "{body}"
    );
    let r = env
        .http
        .delete(env.url(&format!("/api/modules/{mid}")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);

    // Terminado, sí.
    sqlx::query("UPDATE plans SET status = 'done'")
        .execute(&env.code_pool)
        .await
        .unwrap();
    let r = env
        .http
        .delete(env.url(&format!("/api/modules/{mid}")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
}

/// Un módulo importado de un zip, sin legacy: su código va directo a su
/// carpeta, se analiza esa carpeta (el resumen queda en el módulo), se prepara
/// su Docker y no se le extraen reglas.
#[tokio::test]
async fn module_imported_from_zip_without_migration() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();

    let zip = make_zip(&[
        (
            "package.json",
            r#"{"name":"pagos","dependencies":{"express":"4"},"scripts":{"start":"node src/app.js"}}"#,
        ),
        (
            "src/app.js",
            "const app = require('express')();\napp.get('/pagos', h);\napp.listen(3000);\n",
        ),
    ]);
    let import = |zip: Vec<u8>, query: &str| {
        let part = reqwest::multipart::Part::bytes(zip).file_name("pagos.zip");
        env.http
            .post(env.url(&format!("/api/projects/{pid}/modules/import?{query}")))
            .multipart(reqwest::multipart::Form::new().part("file", part))
            .send()
    };
    let bad = import(zip.clone(), "name=pagos&kind=raro").await.unwrap();
    assert_eq!(bad.status(), 400);
    let r = import(zip.clone(), "name=pagos&kind=api").await.unwrap();
    assert_eq!(r.status(), 201);
    let created: Value = r.json().await.unwrap();
    let m = &created["modules"][0];
    let mid = m["id"].as_str().unwrap().to_owned();
    assert_eq!(m["name"], "pagos");
    assert_eq!(m["imported"], true);
    assert_eq!(m["source_path"], "");
    // El mismo nombre otra vez: no pisa su carpeta.
    let again = import(zip, "name=pagos&kind=api").await.unwrap();
    assert_eq!(again.status(), 409);

    let files: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/files?recursive=true")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paths: Vec<&str> = files["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["is_dir"] == false)
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"pagos/src/app.js"), "{paths:?}");
    assert!(!paths.iter().any(|p| p.starts_with("legacy/")), "{paths:?}");

    // Se analizó su carpeta y el resumen quedó en el módulo.
    let analyses: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/analyses")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let a = analyses["analyses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["path"] == "pagos")
        .expect("análisis de la carpeta del módulo");
    let done = wait_analysis(&env, a["id"].as_str().unwrap()).await;
    assert_eq!(done["status"], "succeeded", "{}", done["error"]);
    let got: Value = env
        .http
        .get(env.url(&format!("/api/modules/{mid}")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        got["analysis"]["totals"]["files"].as_u64().unwrap() >= 2,
        "{got}"
    );

    // Sin reglas: está importado y no se le pueden extraer.
    let list: Value = env
        .http
        .get(env.url(&format!("/api/projects/{pid}/modules")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["modules"][0]["status"], "imported");
    let extract = env
        .http
        .post(env.url(&format!("/api/modules/{mid}/rules/extract")))
        .send()
        .await
        .unwrap();
    assert!(extract.status().is_client_error(), "{}", extract.status());

    // Y su Docker: el Dockerfile aparece en su carpeta.
    let mut dockerfile = false;
    for _ in 0..300 {
        let f: Value = env
            .http
            .get(env.url(&format!("/api/projects/{pid}/files?prefix=pagos")))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if f["entries"]
            .as_array()
            .is_some_and(|e| e.iter().any(|e| e["path"] == "pagos/Dockerfile"))
        {
            dockerfile = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(dockerfile, "no apareció pagos/Dockerfile");
}

/// Una copia `pg_dump -Fc` con filas de un esquema de prueba. `None` sin
/// pg_dump.
async fn data_dump(url: &str) -> Option<Vec<u8>> {
    if std::process::Command::new("pg_dump")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("sin pg_dump: prueba saltada");
        return None;
    }
    let schema = format!("api_dump_{}", uuid::Uuid::new_v4().simple());
    let pool = sqlx::PgPool::connect(url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {schema};
         CREATE TABLE {schema}.customers (id bigint PRIMARY KEY, email text NOT NULL);
         INSERT INTO {schema}.customers SELECT i, md5(i::text) || '@x.es' FROM generate_series(1, 20000) i;"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let out = std::process::Command::new("pg_dump")
        .args(["-Fc", "-n", &schema, url])
        .output()
        .unwrap();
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

#[tokio::test]
async fn database_dump_has_its_own_size_limit() {
    // Límite general de 4 KiB (más 64 KiB de margen para el multipart): el
    // zip no pasa, la copia (más grande) sí.
    let Some(env) = start_with(|c| c.max_upload_bytes = 4 * 1024).await else {
        return;
    };
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    let Some(dump) = data_dump(&url).await else {
        return;
    };
    assert!(dump.len() > 128 * 1024, "{}", dump.len());
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();
    let form = |bytes: Vec<u8>, name: &str| {
        reqwest::multipart::Form::new().part(
            "file",
            reqwest::multipart::Part::bytes(bytes).file_name(name.to_owned()),
        )
    };
    let r = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/databases?name=tienda")))
        .multipart(form(dump.clone(), "tienda.dump"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["database"]["tables"], 1);
    assert_eq!(body["database"]["dump_bytes"], dump.len());

    // El SQL sigue funcionando (y la copia de antes deja de valer).
    let r = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/databases?name=tienda")))
        .multipart(form(
            b"CREATE TABLE public.a (id int PRIMARY KEY);".to_vec(),
            "schema.sql",
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["database"]["dump_bytes"], 0);

    // El resto de subidas mantiene el límite general.
    let big = make_zip(&[("a.txt", &"x".repeat(64 * 1024))]);
    let mut noisy = big.clone();
    noisy.extend(std::iter::repeat_n(0u8, 128 * 1024));
    let r = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/import")))
        .multipart(form(noisy, "x.zip"))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error(), "{}", r.status());
    let text = r.text().await.unwrap();
    assert!(text.contains("too large"), "{text}");
    drop(env);

    // Por encima de DATABASE_DUMP_MAX_BYTES.
    let Some(env) = start_with(|c| c.max_dump_bytes = 1024).await else {
        return;
    };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();
    let r = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/databases?name=tienda")))
        .multipart(form(dump, "tienda.dump"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert!(r.text().await.unwrap().contains("DATABASE_DUMP_MAX_BYTES"));
}

/// Editor del schema: leerlo, planificar un cambio, guardarlo y el conflicto
/// al guardar sobre un commit viejo.
#[tokio::test]
async fn edit_database_schema() {
    let Some(env) = start().await else { return };
    let p = env.new_project().await;
    let pid = p["id"].as_str().unwrap();
    let form = reqwest::multipart::Form::new().part(
        "file",
        reqwest::multipart::Part::bytes(
            b"CREATE TABLE public.customers (id bigint PRIMARY KEY, email text NOT NULL);".to_vec(),
        )
        .file_name("schema.sql"),
    );
    let r = env
        .http
        .post(env.url(&format!("/api/projects/{pid}/databases?name=tienda")))
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());

    let base = format!("/api/projects/{pid}/databases/tienda/schema");
    let r = env.http.get(env.url(&base)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let got: Value = r.json().await.unwrap();
    let commit = got["commit"].as_str().unwrap().to_owned();
    let mut schema = got["schema"].clone();
    assert_eq!(schema["tables"][0]["name"], "customers");

    schema["tables"][0]["columns"][1]["name"] = "correo".into();
    let renames = serde_json::json!({
        "columns": [{"table": "public.customers", "from": "email", "to": "correo"}]
    });
    let r = env
        .http
        .post(env.url(&format!("{base}/plan")))
        .json(&serde_json::json!({"schema": schema, "renames": renames}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let plan: Value = r.json().await.unwrap();
    assert_eq!(plan["destructive"], false);
    assert_eq!(plan["empty"], false);
    assert!(
        plan["migration_sql"]
            .as_str()
            .unwrap()
            .contains("RENAME COLUMN email TO correo"),
        "{plan}"
    );

    let save = serde_json::json!({
        "base_commit": commit, "schema": schema, "renames": renames, "message": "correo"
    });
    let r = env
        .http
        .put(env.url(&base))
        .json(&save)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let saved: Value = r.json().await.unwrap();
    assert_eq!(saved["database"]["source"], "editor");
    assert_ne!(saved["database"]["schema_commit"], commit.as_str());
    assert_eq!(saved["analysis"]["path"], "databases/tienda");

    // Otra vez sobre el commit de antes: 409.
    let r = env
        .http
        .put(env.url(&base))
        .json(&save)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);

    let spec: Value = env
        .http
        .get(env.url("/api/openapi.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(spec["paths"]["/api/projects/{project_id}/databases/{name}/schema"]["put"].is_object());
}
