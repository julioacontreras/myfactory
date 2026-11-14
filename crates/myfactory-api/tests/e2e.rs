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

async fn wait_for(path: &std::path::Path) {
    for _ in 0..200 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no apareció {}", path.display());
}

async fn start() -> Option<Env> {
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

    // myfactory-api
    let identity = age::x25519::Identity::generate();
    let config = myfactory_api::Config {
        socket_dir: socket_dir.clone(),
        age_public_key: Some(identity.to_public().to_string()),
        sse_keep_alive: Duration::from_millis(500),
        ..Default::default()
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = myfactory_api::AppState::new(config).unwrap();
    tokio::spawn(async move { myfactory_api::serve(listener, state, never()).await });

    Some(Env {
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
    assert_eq!(spec["paths"].as_object().unwrap().len(), 23);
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

    let r: Value = env
        .http
        .patch(env.url(&format!("/api/projects/{pid}")))
        .json(&json!({"plan_markdown": "# Plan"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r["plan_markdown"], "# Plan");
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
    assert!(body["detail"].as_str().unwrap().contains("no ofrece"));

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
    assert_eq!(paths, ["legacy/README.md", "legacy/src/main.py"]);
    let f: Value = env
        .http
        .get(env.url(&format!(
            "/api/projects/{pid}/files/content?path=legacy/src/main.py"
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
    assert_eq!(&actions[..2], ["workspace.rollback", "workspace.import"]);
    assert_eq!(steps["steps"][0]["status"], "succeeded");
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
