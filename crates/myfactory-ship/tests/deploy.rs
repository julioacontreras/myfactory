//! Despliegue de punta a punta con myfactory-memory real (Postgres y git
//! reales) y un servidor SSH falso que registra las órdenes. Necesita
//! `TEST_DATABASE_URL`; sin ella, se salta.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use myfactory_proto::memory::v1::{
    CreateModulesRequest, CreateProjectRequest, ImportZipChunk, ImportZipMetadata, ModuleKind,
    NewModule, SetValueRequest, import_zip_chunk::Payload,
    module_service_client::ModuleServiceClient, project_service_client::ProjectServiceClient,
    value_service_client::ValueServiceClient, workspace_service_client::WorkspaceServiceClient,
};
use myfactory_proto::ship::v1::{
    Deploy, GetDeployRequest, GetShipRequest, ListDeploysRequest, ShipStatus,
    StartDeployAllRequest, StartDeployRequest, StartShipRequest,
    ship_service_client::ShipServiceClient,
};
use myfactory_ship::remote::{Output, Remote, Target};
use myfactory_ship::tracker::MemoryTracker;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tonic::transport::Channel;

const SSH_KEY: &str =
    "-----BEGIN OPENSSH PRIVATE KEY-----\nclave-de-prueba\n-----END OPENSSH PRIVATE KEY-----";

/// Orden recibida por el servidor falso.
#[derive(Clone, Debug)]
struct Call {
    host: String,
    user: String,
    key: String,
    script: String,
    stdin: Option<Vec<u8>>,
}

/// Servidor falso: responde según la orden.
#[derive(Default)]
struct FakeServer {
    calls: Mutex<Vec<Call>>,
    /// docker compose up falla.
    up_fails: bool,
    /// Las releases anteriores ya no están (test -f falla).
    missing_releases: bool,
}

#[tonic::async_trait]
impl Remote for FakeServer {
    async fn run(
        &self,
        target: &Target,
        script: &str,
        stdin: Option<Vec<u8>>,
        _timeout: Duration,
    ) -> anyhow::Result<Output> {
        self.calls.lock().unwrap().push(Call {
            host: target.host.clone(),
            user: target.user.clone(),
            key: target.key.clone(),
            script: script.to_owned(),
            stdin,
        });
        let (ok, text) = if script.starts_with("test -f") {
            if self.missing_releases {
                (false, String::new())
            } else {
                (true, "existe".to_owned())
            }
        } else if script.contains("docker compose version") {
            (true, "Docker Compose version v2.29.0".to_owned())
        } else if script.contains("tar -xzf") {
            (true, "subido".to_owned())
        } else if script.contains("up -d --build") {
            if self.up_fails {
                (false, "failed to solve: npm ci exited with 1".to_owned())
            } else {
                (true, "Container web Started".to_owned())
            }
        } else if script.contains("ps --all --format json") {
            (
                true,
                "{\"Service\":\"web\",\"State\":\"running\"}\n{\"Service\":\"gateway\",\"State\":\"running\"}\n"
                    .to_owned(),
            )
        } else if script.contains("127.0.0.1:8080") {
            (true, "200".to_owned())
        } else {
            (true, "ok".to_owned())
        };
        Ok(Output {
            ok,
            text,
            ssh_error: false,
        })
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

async fn wait_deploy(ship: &mut ShipServiceClient<Channel>, id: &str) -> Deploy {
    for _ in 0..300 {
        let d = ship
            .get_deploy(GetDeployRequest {
                deploy_id: id.to_owned(),
            })
            .await
            .unwrap()
            .into_inner();
        if matches!(d.status(), ShipStatus::Succeeded | ShipStatus::Failed) {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("el despliegue {id} no terminó");
}

struct Env {
    ship: ShipServiceClient<Channel>,
    values: ValueServiceClient<Channel>,
    project: String,
    /// El módulo web, que es el que se despliega.
    module: String,
    public_key: age::x25519::Recipient,
    tracker: Arc<MemoryTracker>,
    _dir: tempfile::TempDir,
}

/// memory + ship con el servidor falso, y un proyecto con un módulo web cuyos
/// ficheros de despliegue ya están generados.
async fn start(server: Arc<dyn Remote>, with_identity: bool) -> Option<Env> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL no definida: prueba saltada");
        return None;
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

    let identity = age::x25519::Identity::generate();
    let public_key = identity.to_public();
    let tracker = Arc::new(MemoryTracker::default());
    let ship_pool = pool(&url, "ship_test").await;
    myfactory_ship::MIGRATOR.run(&ship_pool).await.unwrap();
    let ctx = Arc::new(myfactory_ship::Ctx {
        pool: ship_pool,
        config: myfactory_ship::Config {
            poll_interval: Duration::from_millis(100),
            status_interval: Duration::from_millis(10),
            ..Default::default()
        },
        memory: myfactory_ship::Memory::new(mem_channel.clone()),
        tracker: tracker.clone(),
        providers: myfactory_llm::Providers::new(),
        identity: with_identity.then_some(identity),
        remote: server,
        wake: tokio::sync::Notify::new(),
        wake_deploy: tokio::sync::Notify::new(),
    });
    let socket = dir.path().join("myfactory-ship.sock");
    let s = socket.clone();
    tokio::spawn(async move { myfactory_ship::serve(ctx, &s, std::future::pending()).await });
    wait_for(&socket).await;
    let mut ship = ShipServiceClient::new(myfactory_rpc::uds::channel(&socket).unwrap());

    let p = ProjectServiceClient::new(mem_channel.clone())
        .create_project(CreateProjectRequest {
            name: "Tienda".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let bytes = zip(&[("web/index.html", "<h1>hola</h1>"), ("vieja/a.js", "x")]);
    WorkspaceServiceClient::new(mem_channel.clone())
        .import_zip(tokio_stream::iter(vec![
            ImportZipChunk {
                payload: Some(Payload::Metadata(ImportZipMetadata {
                    project_id: p.id.clone(),
                    file_name: "t.zip".into(),
                    size_bytes: bytes.len() as i64,
                    import_name: "t".into(),
                    ..Default::default()
                })),
            },
            ImportZipChunk {
                payload: Some(Payload::Data(bytes)),
            },
        ]))
        .await
        .unwrap();
    let module = ModuleServiceClient::new(mem_channel.clone())
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![NewModule {
                name: "web".into(),
                kind: ModuleKind::Frontend as i32,
                source_path: "legacy/t/web".into(),
                ..Default::default()
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules
        .remove(0)
        .id;
    seed_modules(
        mem_channel.clone(),
        &p.id,
        &[("web/index.html", "<h1>hola</h1>")],
    )
    .await;
    let run = ship
        .start_ship(StartShipRequest {
            module_id: String::new(),
            project_id: p.id.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    for _ in 0..300 {
        let r = ship
            .get_ship(GetShipRequest {
                ship_id: run.id.clone(),
            })
            .await
            .unwrap()
            .into_inner();
        if r.status() == ShipStatus::Succeeded {
            break;
        }
        assert_ne!(r.status(), ShipStatus::Failed, "{}", r.error);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Some(Env {
        ship,
        values: ValueServiceClient::new(mem_channel),
        project: p.id,
        module,
        public_key,
        tracker,
        _dir: dir,
    })
}

impl Env {
    async fn set(&mut self, name: &str, value: &str, secret: bool) {
        self.set_to(name, value, secret, "MyFactory").await;
    }

    async fn set_to(&mut self, name: &str, value: &str, secret: bool, destination: &str) {
        let value = if secret {
            age::encrypt(&self.public_key, value.as_bytes()).unwrap()
        } else {
            value.as_bytes().to_vec()
        };
        self.values
            .set_value(SetValueRequest {
                module_id: String::new(),
                project_id: self.project.clone(),
                name: name.into(),
                is_secret: secret,
                value,
                destination: destination.into(),
                environment: "deploy".into(),
                requested_by: "test".into(),
            })
            .await
            .unwrap();
    }

    /// Variable de entorno del propio módulo.
    async fn set_module(&mut self, name: &str, value: &str, secret: bool) {
        let value = if secret {
            age::encrypt(&self.public_key, value.as_bytes()).unwrap()
        } else {
            value.as_bytes().to_vec()
        };
        self.values
            .set_value(SetValueRequest {
                module_id: self.module.clone(),
                project_id: self.project.clone(),
                name: name.into(),
                is_secret: secret,
                value,
                destination: "deploy".into(),
                environment: String::new(),
                requested_by: "test".into(),
            })
            .await
            .unwrap();
    }

    async fn configure(&mut self) {
        self.set("DEPLOY_HOST", "ec2-1-2-3-4.compute.amazonaws.com", false)
            .await;
        self.set(
            "DEPLOY_HOST_KEY",
            "ec2 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5",
            false,
        )
        .await;
        self.set("DEPLOY_SSH_KEY", SSH_KEY, true).await;
    }

    async fn deploy(&mut self) -> Deploy {
        self.deploy_or_rollback("").await
    }

    async fn deploy_or_rollback(&mut self, rollback_to: &str) -> Deploy {
        let d = self
            .ship
            .start_deploy(StartDeployRequest {
                project_id: self.project.clone(),
                requested_by: "test".into(),
                rollback_to: rollback_to.into(),
                module_id: self.module.clone(),
            })
            .await
            .unwrap()
            .into_inner();
        wait_deploy(&mut self.ship, &d.id).await
    }
}

#[tokio::test]
async fn deploys_over_ssh() {
    let server = Arc::new(FakeServer::default());
    let Some(mut env) = start(server.clone(), true).await else {
        return;
    };

    // Sin valores, falla diciendo qué falta y no se conecta a nada.
    let d = env.deploy().await;
    assert_eq!(d.status(), ShipStatus::Failed);
    assert!(d.error.contains("DEPLOY_HOST"), "{}", d.error);
    assert!(server.calls.lock().unwrap().is_empty());

    // La clave SSH guardada en claro se rechaza.
    env.set("DEPLOY_SSH_KEY", SSH_KEY, false).await;
    let d = env.deploy().await;
    assert!(
        d.error.contains("debe guardarse como secreto"),
        "{}",
        d.error
    );

    env.configure().await;
    // Variables de entorno: una compartida en claro y una secreta del módulo,
    // más la clave de su base de datos.
    env.set_to("LOG_LEVEL", "info", false, "deploy").await;
    env.set_module("API_KEY", "sk-$ecreto", true).await;
    env.set_module("POSTGRES_PASSWORD", "clave-db", true).await;
    // Otro destino: no es una variable de entorno.
    env.set_to("GITHUB_TOKEN", "x", true, "github").await;
    let d = env.deploy().await;
    assert_eq!(d.status(), ShipStatus::Succeeded, "{}", d.error);
    assert_eq!(d.host, "ec2-1-2-3-4.compute.amazonaws.com");
    // Solo los nombres, y solo para los módulos desplegados (no la pasarela).
    let env_names: Vec<(String, Vec<String>)> = d
        .env
        .iter()
        .map(|e| (e.module.clone(), e.names.clone()))
        .collect();
    assert_eq!(
        env_names,
        [(
            "web".to_owned(),
            vec![
                "API_KEY".to_owned(),
                "LOG_LEVEL".to_owned(),
                "POSTGRES_PASSWORD".to_owned()
            ]
        )]
    );
    assert_eq!(d.commit.len(), 40);
    assert!(d.release.ends_with(&d.commit[..12]), "{}", d.release);

    let calls = server.calls.lock().unwrap().clone();
    let scripts: Vec<&str> = calls.iter().map(|c| c.script.as_str()).collect();
    assert_eq!(d.module, "web");
    assert_eq!(d.module_id, env.module);
    assert!(scripts[0].contains("docker compose version"));
    assert!(scripts[1].contains(&format!(
        "'myfactory/tienda/web/releases/{}.tmp'",
        d.release
    )));
    // Los logs del proyecto van antes del módulo.
    assert!(scripts[2].contains("echo sin-logs"), "{}", scripts[2]);
    let up = scripts[3];
    assert!(
        up.contains("docker network create 'tienda-net'"),
        "{}",
        up
    );
    assert!(up.contains(&format!(
        "cd 'myfactory/tienda/web/releases/{}/web'",
        d.release
    )));
    assert!(up.contains("[ -f compose.env.yaml ]"));
    assert!(up.contains("docker compose -p 'tienda-web' $f up -d --build"));
    assert!(up.ends_with("'myfactory/tienda/web/current'"));
    assert!(scripts.iter().any(|s| s.contains("ps --all --format json")));
    // La pasarela, aparte y en su carpeta.
    assert!(
        scripts
            .iter()
            .any(|s| s.contains("'myfactory/tienda/gateway'") && s.contains("nginx -s reload"))
    );
    assert!(
        scripts
            .last()
            .unwrap()
            .contains("'myfactory/tienda/web/releases'")
    );
    assert!(scripts.last().unwrap().contains("tail -n +6"));
    // Credenciales descifradas y usuario por defecto; la clave nunca va en una orden.
    assert!(calls.iter().all(|c| c.key == SSH_KEY
        && c.user == "ubuntu"
        && c.host == "ec2-1-2-3-4.compute.amazonaws.com"));
    assert!(calls.iter().all(|c| !c.script.contains("PRIVATE KEY")));

    // El paquete lleva el módulo y la pasarela, sin legacy/ ni otros módulos.
    let bundle = calls[1].stdin.clone().unwrap();
    let mut names: Vec<String> = Vec::new();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(&bundle[..]));
    for e in archive.entries().unwrap() {
        let mut e = e.unwrap();
        let name = e.path().unwrap().to_string_lossy().into_owned();
        if name == "web/.env" {
            assert_eq!(e.header().mode().unwrap() & 0o777, 0o600);
            let mut s = String::new();
            e.read_to_string(&mut s).unwrap();
            assert_eq!(s, "POSTGRES_PASSWORD='clave-db'\n");
        }
        if name == "web/compose.env.yaml" {
            assert_eq!(e.header().mode().unwrap() & 0o777, 0o600);
            let mut s = String::new();
            e.read_to_string(&mut s).unwrap();
            assert!(s.contains("\"API_KEY\": \"sk-$$ecreto\""), "{s}");
            assert!(s.contains("\"LOG_LEVEL\": \"info\""));
            assert!(!s.contains("GITHUB_TOKEN"));
        }
        if name == "web/index.html" {
            let mut s = String::new();
            e.read_to_string(&mut s).unwrap();
            assert_eq!(s, "<h1>hola</h1>");
        }
        names.push(name);
    }
    names.sort();
    for n in [
        "web/compose.yaml",
        "web/Dockerfile",
        "web/compose.env.yaml",
        "web/.env",
        "deploy/gateway/compose.yaml",
        "deploy/gateway/nginx.conf",
    ] {
        assert!(names.contains(&n.to_owned()), "falta {n} en {names:?}");
    }
    assert!(
        names
            .iter()
            .all(|n| n.starts_with("web/") || n.starts_with("deploy/gateway/")),
        "{names:?}"
    );

    // Registro y avisos; nada secreto.
    let full = env
        .ship
        .get_deploy(GetDeployRequest {
            deploy_id: d.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(
        full.log.contains("$ docker compose up -d --build"),
        "{}",
        full.log
    );
    assert!(!full.log.contains("clave-de-prueba"));
    assert!(
        !full.log.contains("ecreto"),
        "los valores no van al registro"
    );
    assert!(full.warnings.iter().any(|w| w.contains("puerto 8080")));
    let steps = env.tracker.steps.lock().unwrap().clone();
    assert!(steps.iter().all(|s| !s.message.contains("clave-de-prueba")));
    let finish = steps
        .iter()
        .rev()
        .find(|s| s.job_id == d.id && s.action == "deploy.finish")
        .unwrap();
    assert_eq!(finish.commit, d.commit);

    let list = env
        .ship
        .list_deploys(ListDeploysRequest {
            project_id: env.project.clone(),
            page_size: 0,
            module_id: env.module.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(list.deploys.len(), 3);
    assert!(
        list.deploys.iter().all(|d| d.log.is_empty()),
        "sin registro en los listados"
    );

    // --- Otro despliegue y vuelta al primero ---------------------------------
    let second = env.deploy().await;
    assert_eq!(second.status(), ShipStatus::Succeeded, "{}", second.error);
    server.calls.lock().unwrap().clear();
    let back = env.deploy_or_rollback(&d.id).await;
    assert_eq!(back.status(), ShipStatus::Succeeded, "{}", back.error);
    assert_eq!(back.rollback_of, d.id);
    assert_eq!(
        (back.release.as_str(), back.commit.as_str()),
        (d.release.as_str(), d.commit.as_str())
    );
    assert_eq!(back.env.len(), 1, "las variables de entonces");
    let calls = server.calls.lock().unwrap().clone();
    let scripts: Vec<&str> = calls.iter().map(|c| c.script.as_str()).collect();
    assert!(scripts[0].starts_with("test -f"), "{scripts:?}");
    assert!(scripts[0].contains(&d.release));
    let up = scripts
        .iter()
        .find(|s| s.contains("up -d --build"))
        .expect("arranca la release");
    assert!(up.contains(&format!(
        "cd 'myfactory/tienda/web/releases/{}/web'",
        d.release
    )));
    assert!(calls.iter().all(|c| c.stdin.is_none()), "no sube nada");
    assert!(
        scripts.iter().all(|s| !s.contains("tail -n +6")),
        "no borra releases"
    );

    // No se puede volver a un despliegue fallido ni a uno de otro proyecto.
    let failed = &list.deploys[2];
    assert_eq!(failed.status(), ShipStatus::Failed);
    let e = env
        .ship
        .start_deploy(StartDeployRequest {
            project_id: env.project.clone(),
            requested_by: String::new(),
            rollback_to: failed.id.clone(),
            module_id: String::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), tonic::Code::FailedPrecondition);
    let e = env
        .ship
        .start_deploy(StartDeployRequest {
            project_id: uuid::Uuid::new_v4().to_string(),
            requested_by: String::new(),
            rollback_to: d.id.clone(),
            module_id: String::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), tonic::Code::NotFound, "el proyecto no existe");
    // Cada módulo se despliega por separado: sin módulo, no.
    let e = env
        .ship
        .start_deploy(StartDeployRequest {
            project_id: env.project.clone(),
            requested_by: String::new(),
            rollback_to: String::new(),
            module_id: String::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), tonic::Code::InvalidArgument);
}

/// La release a la que se vuelve ya no está en el servidor.
#[tokio::test]
async fn rollback_to_a_pruned_release_fails() {
    let server = Arc::new(FakeServer {
        missing_releases: true,
        ..Default::default()
    });
    let Some(mut env) = start(server.clone(), true).await else {
        return;
    };
    env.configure().await;
    let d = env.deploy().await;
    assert_eq!(d.status(), ShipStatus::Succeeded, "{}", d.error);
    let back = env.deploy_or_rollback(&d.id).await;
    assert_eq!(back.status(), ShipStatus::Failed);
    assert!(
        back.error.contains("ya no está en el servidor"),
        "{}",
        back.error
    );
}

#[tokio::test]
async fn failed_up_keeps_the_previous_release() {
    let server = Arc::new(FakeServer {
        up_fails: true,
        ..Default::default()
    });
    let Some(mut env) = start(server.clone(), true).await else {
        return;
    };
    env.configure().await;
    let d = env.deploy().await;
    assert_eq!(d.status(), ShipStatus::Failed);
    assert!(
        d.error.contains("la release anterior sigue activa"),
        "{}",
        d.error
    );
    let calls = server.calls.lock().unwrap().clone();
    // Después del up fallido no se comprueba ni se borra nada (antes: la
    // comprobación, la subida y los logs del proyecto).
    assert_eq!(calls.len(), 4);
    let full = env
        .ship
        .get_deploy(GetDeployRequest { deploy_id: d.id })
        .await
        .unwrap()
        .into_inner();
    assert!(full.log.contains("npm ci exited with 1"), "{}", full.log);
}

#[tokio::test]
async fn needs_the_private_key() {
    let Some(mut env) = start(Arc::new(FakeServer::default()), false).await else {
        return;
    };
    let e = env
        .ship
        .start_deploy(StartDeployRequest {
            project_id: env.project.clone(),
            requested_by: String::new(),
            rollback_to: String::new(),
            module_id: env.module.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code(), tonic::Code::FailedPrecondition);
    assert!(e.message().contains("clave privada age"));
}

/// Contra un servidor SSH real con Docker. Se salta sin `TEST_SSH_HOST`.
/// Variables: TEST_SSH_HOST, TEST_SSH_PORT, TEST_SSH_USER, TEST_SSH_KEY_FILE,
/// TEST_SSH_HOST_KEY_FILE y TEST_SSH_PATH (carpeta absoluta en el servidor).
#[tokio::test]
async fn deploys_with_real_ssh() {
    let Ok(host) = std::env::var("TEST_SSH_HOST") else {
        eprintln!("TEST_SSH_HOST no definida: prueba saltada");
        return;
    };
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("falta {k}"));
    let Some(mut env) = start(Arc::new(myfactory_ship::remote::Ssh::default()), true).await else {
        return;
    };
    env.set("DEPLOY_HOST", &host, false).await;
    env.set("DEPLOY_PORT", &var("TEST_SSH_PORT"), false).await;
    env.set("DEPLOY_USER", &var("TEST_SSH_USER"), false).await;
    env.set("DEPLOY_PATH", &var("TEST_SSH_PATH"), false).await;
    env.set(
        "DEPLOY_SSH_KEY",
        &std::fs::read_to_string(var("TEST_SSH_KEY_FILE")).unwrap(),
        true,
    )
    .await;

    // Con una clave de servidor que no es la suya, no se conecta.
    env.set(
        "DEPLOY_HOST_KEY",
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBy5rBgdJGQAGBhZDO8xS8UMmhuvAQNjZUdXzD6ndzbL",
        false,
    )
    .await;
    let d = env.deploy().await;
    assert_eq!(d.status(), ShipStatus::Failed);
    assert!(
        d.error.contains("no coincide con DEPLOY_HOST_KEY"),
        "{}",
        d.error
    );

    env.set(
        "DEPLOY_HOST_KEY",
        &std::fs::read_to_string(var("TEST_SSH_HOST_KEY_FILE")).unwrap(),
        false,
    )
    .await;
    let d = env.deploy().await;
    let full = env
        .ship
        .get_deploy(GetDeployRequest {
            deploy_id: d.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        d.status(),
        ShipStatus::Succeeded,
        "{}\n{}",
        d.error,
        full.log
    );
    println!("{}", full.log);
    println!("avisos: {:?}", full.warnings);

    // Variable secreta con caracteres que Compose y la shell interpretarían.
    env.set_to("web.SALUDO", "hola $USER 'x' \"y\"", true, "deploy")
        .await;
    let second = env.deploy().await;
    assert_eq!(second.status(), ShipStatus::Succeeded, "{}", second.error);
    println!("primera release: {}", d.release);
    println!("segunda release: {}", second.release);
    let back = env.deploy_or_rollback(&d.id).await;
    assert_eq!(back.status(), ShipStatus::Succeeded, "{}", back.error);
    println!("vuelta a: {}", back.release);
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

#[tokio::test]
async fn deploys_everything_behind_https() {
    let server = Arc::new(FakeServer::default());
    let Some(mut env) = start(server.clone(), true).await else {
        return;
    };
    env.configure().await;
    env.set("DEPLOY_DOMAIN", "pruebas.ejemplo.com", false).await;
    env.set("DEPLOY_BASIC_AUTH", "cliente:una-clave-larga", true)
        .await;
    let all = env
        .ship
        .start_deploy_all(StartDeployAllRequest {
            project_id: env.project.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    // El único módulo con ficheros generados.
    assert!(all.skipped.is_empty(), "{:?}", all.skipped);
    assert_eq!(all.deploys.len(), 1);
    assert_eq!(all.deploys[0].module_id, env.module);
    let d = wait_deploy(&mut env.ship, &all.deploys[0].id).await;
    assert_eq!(d.status(), ShipStatus::Succeeded, "{}", d.error);
    assert!(
        d.warnings
            .iter()
            .any(|w| w.contains("https://pruebas.ejemplo.com (con usuario y contraseña)")),
        "{:?}",
        d.warnings
    );

    // La pasarela recibe la entrada pública por la entrada estándar: el
    // Caddyfile con el hash, nunca la contraseña.
    let calls = server.calls.lock().unwrap().clone();
    let gw = calls
        .iter()
        .find(|c| c.script.contains("compose.edge.yaml") && c.script.contains("caddy reload"))
        .expect("pasarela con entrada pública");
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(
        &gw.stdin.as_ref().unwrap()[..],
    ));
    let mut caddy = String::new();
    for f in tar.entries().unwrap() {
        let mut f = f.unwrap();
        if f.path().unwrap().ends_with("Caddyfile") {
            f.read_to_string(&mut caddy).unwrap();
        }
    }
    assert!(caddy.contains("pruebas.ejemplo.com {"), "{caddy}");
    assert!(caddy.contains("basic_auth"), "{caddy}");
    assert!(calls.iter().all(|c| {
        !c.script.contains("una-clave-larga")
            && !String::from_utf8_lossy(c.stdin.as_deref().unwrap_or_default())
                .contains("una-clave-larga")
    }));
    let full = env
        .ship
        .get_deploy(GetDeployRequest { deploy_id: d.id })
        .await
        .unwrap()
        .into_inner();
    assert!(!full.log.contains("una-clave-larga"));

    // Otra vez, sin cambios: devuelve los que estén en cola o un despliegue nuevo.
    let again = env
        .ship
        .start_deploy_all(StartDeployAllRequest {
            project_id: env.project.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(again.deploys.len(), 1);
}
