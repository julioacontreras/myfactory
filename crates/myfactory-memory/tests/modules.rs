//! Pruebas de ModuleService con git real.

mod common;

use std::io::Write;

use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, ApproveRulesRequest, CreateModulesRequest, CreateProjectRequest,
    DeleteModuleRequest, GetModuleRequest, GetProjectRequest, GetServiceSchemaRequest,
    ImportZipChunk, ImportZipMetadata, IntegrateRequest, ListFilesRequest, ListModulesRequest,
    ModuleKind, NewModule, PlanServiceSchemaRequest, ReadFilesRequest, RenameModuleRequest,
    SaveRulesRequest, SaveServiceSchemaRequest, UpdateModuleRequest, WorktreeMode,
    import_zip_chunk::Payload, module_service_client::ModuleServiceClient,
    project_service_client::ProjectServiceClient, workspace_service_client::WorkspaceServiceClient,
};
use myfactory_rpc::json::{json_to_struct, struct_to_json};
use serde_json::json;
use tonic::{Code, transport::Channel};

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

async fn files(ws: &mut WorkspaceServiceClient<Channel>, project: &str) -> Vec<String> {
    ws.list_files(ListFilesRequest {
        project_id: project.into(),
        commit: String::new(),
        prefix: String::new(),
        recursive: true,
    })
    .await
    .unwrap()
    .into_inner()
    .entries
    .into_iter()
    .filter(|e| !e.is_dir)
    .map(|e| e.path)
    .collect()
}

fn new(name: &str, kind: ModuleKind, source: &str) -> NewModule {
    NewModule {
        name: name.into(),
        kind: kind as i32,
        source_path: source.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn imported_module_keeps_legacy_code() {
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Importar".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());
    let mut modules = ModuleServiceClient::new(h.channel.clone());
    let zip = zip_bytes(&[
        ("web/package.json", b"{\"name\":\"web\"}"),
        ("web/src/app.tsx", b"export {}"),
        ("api/main.go", b"package main"),
    ]);
    ws.import_zip(tokio_stream::iter(vec![
        ImportZipChunk {
            payload: Some(Payload::Metadata(ImportZipMetadata {
                project_id: p.id.clone(),
                file_name: "app.zip".into(),
                size_bytes: zip.len() as i64,
                import_name: "app".into(),
                ..Default::default()
            })),
        },
        ImportZipChunk {
            payload: Some(Payload::Data(zip)),
        },
    ]))
    .await
    .unwrap();

    // Importado sin origen: no hay qué copiar.
    let err = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![NewModule {
                imported: true,
                ..new("suelto", ModuleKind::Api, "")
            }],
            requested_by: "test".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    // Uno importado (copia del legacy, tal cual) y uno migrado (vacío).
    let created = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![
                NewModule {
                    imported: true,
                    ..new("web", ModuleKind::Frontend, "legacy/app/web")
                },
                new("api", ModuleKind::Api, "legacy/app/api"),
            ],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(created.modules[0].imported);
    assert!(!created.modules[1].imported);
    assert_eq!(
        files(&mut ws, &p.id).await,
        [
            "api/.gitkeep",
            "legacy/app/api/main.go",
            "legacy/app/web/package.json",
            "legacy/app/web/src/app.tsx",
            "web/package.json",
            "web/src/app.tsx",
        ]
    );
    let copied = ws
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            commit: String::new(),
            paths: vec!["web/package.json".into()],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(copied.files[0].content, b"{\"name\":\"web\"}");
    let got = modules
        .get_module(GetModuleRequest {
            module_id: created.modules[0].id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(got.imported);
    let steps = h.tracker.steps.lock().unwrap().clone();
    assert!(
        steps
            .iter()
            .any(|s| s.action == "module.create" && s.message.contains("sin migrar"))
    );
}

fn zip_chunks(project: &str, meta: ImportZipMetadata, zip: Vec<u8>) -> Vec<ImportZipChunk> {
    vec![
        ImportZipChunk {
            payload: Some(Payload::Metadata(ImportZipMetadata {
                project_id: project.into(),
                size_bytes: zip.len() as i64,
                ..meta
            })),
        },
        ImportZipChunk {
            payload: Some(Payload::Data(zip)),
        },
    ]
}

#[tokio::test]
async fn module_imported_from_zip_without_legacy() {
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Sin legacy".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());
    let zip = zip_bytes(&[
        ("repo-main/package.json", b"{\"name\":\"web\"}"),
        ("repo-main/src/app.tsx", b"export {}"),
    ]);
    let meta = ImportZipMetadata {
        file_name: "repo-main.zip".into(),
        module_name: "web".into(),
        module_kind: ModuleKind::Frontend as i32,
        ..Default::default()
    };
    let r = ws
        .import_zip(tokio_stream::iter(zip_chunks(
            &p.id,
            meta.clone(),
            zip.clone(),
        )))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(r.path, "web");
    let m = r.module.expect("crea el módulo");
    assert_eq!(m.name, "web");
    assert_eq!(m.kind(), ModuleKind::Frontend);
    assert!(m.imported);
    assert_eq!(m.source_path, "");
    // El código va directo a su carpeta: no hay legacy/.
    assert_eq!(
        files(&mut ws, &p.id).await,
        ["web/package.json", "web/src/app.tsx"]
    );
    let listed = ModuleServiceClient::new(h.channel.clone())
        .list_modules(ListModulesRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules;
    assert_eq!(listed.len(), 1);
    assert!(listed[0].imported);
    let steps = h.tracker.steps.lock().unwrap().clone();
    assert!(
        steps
            .iter()
            .any(|s| s.action == "module.create" && s.module_id == m.id)
    );

    // Otra vez con el mismo nombre: no pisa la carpeta ni crea otro módulo.
    let err = ws
        .import_zip(tokio_stream::iter(zip_chunks(
            &p.id,
            meta.clone(),
            zip.clone(),
        )))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::AlreadyExists);
    // Nombre reservado o tipo que no existe.
    for bad in [
        ImportZipMetadata {
            module_name: "legacy".into(),
            ..meta.clone()
        },
        ImportZipMetadata {
            module_name: "otro".into(),
            module_kind: ModuleKind::Unspecified as i32,
            ..meta.clone()
        },
    ] {
        let err = ws
            .import_zip(tokio_stream::iter(zip_chunks(&p.id, bad, zip.clone())))
            .await
            .unwrap_err();
        assert_eq!(err.code(), Code::InvalidArgument);
    }
    assert_eq!(
        files(&mut ws, &p.id).await,
        ["web/package.json", "web/src/app.tsx"]
    );
}

#[tokio::test]
async fn module_lifecycle() {
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Tienda".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());
    let mut modules = ModuleServiceClient::new(h.channel.clone());

    // Un zip con dos partes, importado con nombre.
    let zip = zip_bytes(&[
        ("web/package.json", b"{}"),
        ("web/src/app.tsx", b"export {}"),
        ("api/main.go", b"package main"),
    ]);
    let imported = ws
        .import_zip(tokio_stream::iter(vec![
            ImportZipChunk {
                payload: Some(Payload::Metadata(ImportZipMetadata {
                    project_id: p.id.clone(),
                    file_name: "Tienda vieja.zip".into(),
                    size_bytes: zip.len() as i64,
                    import_name: "shop".into(),
                    ..Default::default()
                })),
            },
            ImportZipChunk {
                payload: Some(Payload::Data(zip)),
            },
        ]))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(imported.path, "legacy/shop");

    // Varios módulos en un solo commit: dos que salen de legacy y uno a mano.
    // Todos empiezan vacíos: el código legacy no se copia.
    let analysis = json!({"totals": {"files": 2}});
    let created = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![
                NewModule {
                    analysis: json_to_struct(&analysis),
                    plan_markdown: "# Plan de web".into(),
                    ..new("web", ModuleKind::Frontend, "legacy/shop/web")
                },
                new("pagos-api", ModuleKind::Api, "legacy/shop/api"),
                new("worker", ModuleKind::Service, ""),
            ],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_ne!(created.commit, imported.commit);
    let names: Vec<_> = created.modules.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["web", "pagos-api", "worker"]);
    // Puerto según el tipo: frontend 9000, api 7000, service 6000.
    let ports: Vec<_> = created.modules.iter().map(|m| m.port).collect();
    assert_eq!(ports, [9000, 7000, 6000]);
    let web = &created.modules[0];
    assert_eq!(web.path, "web");
    assert_eq!(web.kind(), ModuleKind::Frontend);
    assert_eq!(web.source_path, "legacy/shop/web");
    assert_eq!(web.plan_markdown, "# Plan de web");
    assert_eq!(struct_to_json(web.analysis.as_ref().unwrap()), analysis);
    let head = ProjectServiceClient::new(h.channel.clone())
        .get_project(GetProjectRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap()
        .into_inner()
        .head_commit;
    assert_eq!(head, created.commit);
    // legacy/ no cambia y cada módulo tiene su carpeta, vacía.
    assert_eq!(
        files(&mut ws, &p.id).await,
        [
            "legacy/shop/api/main.go",
            "legacy/shop/web/package.json",
            "legacy/shop/web/src/app.tsx",
            "pagos-api/.gitkeep",
            "web/.gitkeep",
            "worker/.gitkeep",
        ]
    );
    let empty = ws
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            commit: String::new(),
            paths: vec!["web/.gitkeep".into()],
        })
        .await
        .unwrap()
        .into_inner();
    assert!(empty.files[0].content.is_empty());
    assert_eq!(web.rules_commit, "", "sin reglas aprobadas");
    let steps = h.tracker.steps.lock().unwrap().clone();
    let create_steps: Vec<_> = steps
        .iter()
        .filter(|s| s.action == "module.create")
        .collect();
    assert_eq!(create_steps.len(), 3);
    assert_eq!(create_steps[0].module_id, web.id);
    assert_eq!(create_steps[0].commit, created.commit);

    // Nombres no válidos, repetidos o que ya existen; orígenes fuera de legacy.
    for (module, code) in [
        (new("Web", ModuleKind::Api, ""), Code::InvalidArgument),
        (new("legacy", ModuleKind::Api, ""), Code::InvalidArgument),
        (new("a/b", ModuleKind::Api, ""), Code::InvalidArgument),
        (new("x", ModuleKind::Unspecified, ""), Code::InvalidArgument),
        (new("x", ModuleKind::Api, "web"), Code::InvalidArgument),
        (new("x", ModuleKind::Api, "legacy/nada"), Code::NotFound),
        (new("web", ModuleKind::Api, ""), Code::AlreadyExists),
    ] {
        let name = module.name.clone();
        let err = modules
            .create_modules(CreateModulesRequest {
                project_id: p.id.clone(),
                modules: vec![module],
                requested_by: "test".into(),
            })
            .await
            .unwrap_err();
        assert_eq!(err.code(), code, "{name}: {}", err.message());
    }
    let dup = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![
                new("uno", ModuleKind::Api, ""),
                new("uno", ModuleKind::Api, ""),
            ],
            requested_by: "test".into(),
        })
        .await;
    assert_eq!(dup.unwrap_err().code(), Code::InvalidArgument);
    // Nada de lo rechazado dejó rastro.
    assert_eq!(files(&mut ws, &p.id).await.len(), 6);

    // Cambiar el tipo y el plan; el análisis se conserva.
    let updated = modules
        .update_module(UpdateModuleRequest {
            module_id: web.id.clone(),
            kind: Some(ModuleKind::Api as i32),
            plan_markdown: Some("# Otro".into()),
            analysis: None,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(updated.kind(), ModuleKind::Api);
    // Al pasar a api toma el siguiente puerto de las api.
    assert_eq!(updated.port, 7001);
    assert_eq!(updated.plan_markdown, "# Otro");
    assert_eq!(struct_to_json(updated.analysis.as_ref().unwrap()), analysis);
    let only_plan = modules
        .update_module(UpdateModuleRequest {
            module_id: web.id.clone(),
            kind: None,
            plan_markdown: Some(String::new()),
            analysis: None,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(only_plan.kind(), ModuleKind::Api);
    assert_eq!(only_plan.port, 7001);
    assert_eq!(only_plan.plan_markdown, "");

    // Renombrar mueve la carpeta en un commit; el resto no cambia.
    let renamed = modules
        .rename_module(RenameModuleRequest {
            module_id: created.modules[1].id.clone(),
            name: "cobros".into(),
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let cobros = renamed.module.unwrap();
    assert_eq!(
        (cobros.name.as_str(), cobros.path.as_str()),
        ("cobros", "cobros")
    );
    assert_eq!(cobros.kind(), ModuleKind::Api);
    let all = files(&mut ws, &p.id).await;
    assert!(all.contains(&"cobros/.gitkeep".to_owned()), "{all:?}");
    assert!(!all.iter().any(|f| f.starts_with("pagos-api/")), "{all:?}");
    assert!(all.contains(&"legacy/shop/api/main.go".to_owned()));
    let rename_step = h
        .tracker
        .steps
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|s| s.action == "module.rename")
        .cloned()
        .unwrap();
    assert_eq!(rename_step.commit, renamed.commit);
    for (name, code) in [
        ("cobros", Code::InvalidArgument),
        ("web", Code::AlreadyExists),
        ("legacy", Code::InvalidArgument),
        ("Mal Nombre", Code::InvalidArgument),
    ] {
        let e = modules
            .rename_module(RenameModuleRequest {
                module_id: cobros.id.clone(),
                name: name.into(),
                requested_by: "test".into(),
            })
            .await
            .unwrap_err();
        assert_eq!(e.code(), code, "{name}: {}", e.message());
    }

    // Borrar quita la fila y la carpeta, en un commit.
    let worker = created.modules[2].id.clone();
    let deleted = modules
        .delete_module(DeleteModuleRequest {
            module_id: worker.clone(),
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_ne!(deleted.commit, created.commit);
    assert!(
        !files(&mut ws, &p.id)
            .await
            .contains(&"worker/.gitkeep".to_owned())
    );
    let gone = modules
        .get_module(GetModuleRequest { module_id: worker })
        .await;
    assert_eq!(gone.unwrap_err().code(), Code::NotFound);
    let list = modules
        .list_modules(ListModulesRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    let names: Vec<_> = list.modules.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["web", "cobros"]);

    h.stop().await;
}

/// El plan de un proyecto anterior a los módulos pasa al módulo al que una
/// persona le pone nombre.
#[tokio::test]
async fn adopts_the_project_plan() {
    let Some(h) = common::start().await else {
        return;
    };
    let mut projects = ProjectServiceClient::new(h.channel.clone());
    let p = projects
        .create_project(CreateProjectRequest {
            name: "Antiguo".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut modules = ModuleServiceClient::new(h.channel.clone());
    let adopt = |name: &str| CreateModulesRequest {
        project_id: p.id.clone(),
        modules: vec![NewModule {
            from_project_plan: true,
            ..new(name, ModuleKind::Api, "")
        }],
        requested_by: "test".into(),
    };

    // Sin plan pendiente no hay nada que asignar.
    let none = modules.create_modules(adopt("api")).await;
    assert_eq!(none.unwrap_err().code(), Code::FailedPrecondition);

    sqlx::query("UPDATE projects SET pending_plan_markdown = '# Plan viejo' WHERE id = $1::uuid")
        .bind(&p.id)
        .execute(&h.pool)
        .await
        .unwrap();
    let created = modules
        .create_modules(adopt("api"))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(created.modules[0].plan_markdown, "# Plan viejo");
    let after = projects
        .get_project(GetProjectRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(after.pending_plan_markdown.is_empty());

    h.stop().await;
}

/// Escribe ficheros en un worktree de escritura y los integra en main.
async fn write_files(
    ws: &mut WorkspaceServiceClient<Channel>,
    project: &str,
    files: &[(&str, String)],
) -> String {
    let w = ws
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: project.into(),
            mode: WorktreeMode::Write as i32,
            base_commit: String::new(),
            holder: "myfactory-analyzer".into(),
            job_id: String::new(),
            ttl_seconds: 0,
        })
        .await
        .unwrap()
        .into_inner();
    for (path, content) in files {
        let path = std::path::Path::new(&w.path).join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let r = ws
        .integrate(IntegrateRequest {
            worktree_id: w.id.clone(),
            commit_message: "rules".into(),
            job_id: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    match r.result.unwrap() {
        myfactory_proto::memory::v1::integrate_response::Result::Success(s) => s.commit,
        other => panic!("conflicto: {other:?}"),
    }
}

/// Reglas del ejemplo de myfactory-rules (una tienda), por fichero.
fn shop_rules() -> Vec<(String, String)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../myfactory-rules/tests/fixtures/shop/rules");
    let mut out: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn rules_are_approved_and_lose_approval_when_they_change() {
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Reglas".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());
    let mut modules = ModuleServiceClient::new(h.channel.clone());
    let m = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![new("pedidos", ModuleKind::Service, "")],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules
        .remove(0);
    let approve = |modules: &mut ModuleServiceClient<Channel>| {
        let mut modules = modules.clone();
        let id = m.id.clone();
        async move {
            modules
                .approve_rules(ApproveRulesRequest {
                    module_id: id,
                    requested_by: "Ana".into(),
                })
                .await
        }
    };

    // Sin reglas no hay nada que aprobar.
    let err = approve(&mut modules).await.unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert!(
        err.message().contains("no tiene reglas"),
        "{}",
        err.message()
    );

    // Con reglas válidas se aprueban con el commit de main.
    let rules = shop_rules();
    let files: Vec<(String, String)> = rules
        .iter()
        .map(|(n, c)| (format!("pedidos/rules/{n}"), c.clone()))
        .collect();
    let refs: Vec<(&str, String)> = files.iter().map(|(p, c)| (p.as_str(), c.clone())).collect();
    let commit = write_files(&mut ws, &p.id, &refs).await;
    let approved = approve(&mut modules).await.unwrap().into_inner();
    assert_eq!(approved.rules_commit, commit);
    assert_eq!(approved.rules_approved_by, "Ana");
    assert!(approved.rules_approved_at.is_some());
    assert!(h.actions().contains(&"module.rules_approved".to_owned()));

    // Un cambio fuera de rules/ no quita la aprobación.
    write_files(
        &mut ws,
        &p.id,
        &[("pedidos/src/main.rs", "fn main() {}".into())],
    )
    .await;
    let get = |modules: &mut ModuleServiceClient<Channel>| {
        let mut modules = modules.clone();
        let id = m.id.clone();
        async move {
            modules
                .get_module(GetModuleRequest { module_id: id })
                .await
                .unwrap()
                .into_inner()
        }
    };
    assert_eq!(get(&mut modules).await.rules_commit, commit);

    // Un cambio en rules/ sí: hay que volver a aprobar.
    let mut vocab: serde_json::Value = serde_json::from_str(
        &rules
            .iter()
            .find(|(n, _)| n == "vocabulary.json")
            .unwrap()
            .1,
    )
    .unwrap();
    vocab["terms"][0]["name"] = "Clienta".into();
    write_files(
        &mut ws,
        &p.id,
        &[("pedidos/rules/vocabulary.json", vocab.to_string())],
    )
    .await;
    let after = get(&mut modules).await;
    assert_eq!(after.rules_commit, "");
    assert_eq!(after.rules_approved_by, "");
    assert!(after.rules_approved_at.is_none());
    assert!(h.actions().contains(&"module.rules_unapproved".to_owned()));

    // Reglas que no pasan el validador no se aprueban, y se dice por qué.
    vocab["terms"][0]["id"] = "Customer".into();
    write_files(
        &mut ws,
        &p.id,
        &[("pedidos/rules/vocabulary.json", vocab.to_string())],
    )
    .await;
    let err = approve(&mut modules).await.unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert!(err.message().contains("snake_case"), "{}", err.message());
    assert_eq!(get(&mut modules).await.rules_commit, "");

    // Una persona corrige el vocabulario desde la interfaz.
    let save = |files: Vec<(String, String)>| {
        let mut modules = modules.clone();
        let id = m.id.clone();
        async move {
            modules
                .save_rules(SaveRulesRequest {
                    module_id: id,
                    files: files.into_iter().collect(),
                    requested_by: "Ana".into(),
                })
                .await
        }
    };
    // Si no es válido, no se guarda nada.
    let err = save(vec![("vocabulary.json".to_owned(), vocab.to_string())])
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    assert!(
        err.message().contains("no se ha guardado nada"),
        "{}",
        err.message()
    );
    let err = save(vec![("code.json".to_owned(), "{}".into())])
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    // Válido: se guarda con el formato de siempre, en un commit.
    vocab["terms"][0]["id"] = "customer".into();
    vocab["terms"][0]["status"] = "edited".into();
    let saved = save(vec![("vocabulary.json".to_owned(), vocab.to_string())])
        .await
        .unwrap()
        .into_inner();
    assert_eq!(saved.module.unwrap().rules_commit, "");
    let content = ws
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            commit: saved.commit.clone(),
            paths: vec!["pedidos/rules/vocabulary.json".into()],
        })
        .await
        .unwrap()
        .into_inner();
    let text = String::from_utf8(content.files[0].content.clone()).unwrap();
    assert!(text.starts_with("{\n  \"version\": \"rules/v1\""), "{text}");
    assert!(text.contains("\"status\": \"edited\""));
    assert!(h.actions().contains(&"module.rules_edited".to_owned()));
    // Y ya se puede aprobar.
    let approved = approve(&mut modules).await.unwrap().into_inner();
    assert_eq!(approved.rules_commit, saved.commit);
}

#[tokio::test]
async fn module_folder_is_exported_as_a_zip() {
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Exportar".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());
    let commit = write_files(
        &mut ws,
        &p.id,
        &[
            (
                "pedidos/Cargo.toml",
                "[package]\nname = \"pedidos\"\n".into(),
            ),
            ("pedidos/src/main.rs", "fn main() {}\n".into()),
            ("pedidos/rules/rules.json", "{}".into()),
            ("legacy/tienda/a.php", "<?php".into()),
            ("otro/x.rs", "".into()),
        ],
    )
    .await;
    let export = |prefix: &str| {
        let mut ws = ws.clone();
        let req = myfactory_proto::memory::v1::ExportZipRequest {
            project_id: p.id.clone(),
            commit: String::new(),
            prefix: prefix.into(),
        };
        async move { ws.export_zip(req).await }
    };
    let mut stream = export("pedidos").await.unwrap().into_inner();
    let mut bytes = Vec::new();
    let mut first_commit = None;
    while let Some(chunk) = stream.message().await.unwrap() {
        first_commit.get_or_insert(chunk.commit.clone());
        bytes.extend(chunk.data);
    }
    assert_eq!(
        first_commit.unwrap(),
        commit,
        "el primer trozo lleva el commit"
    );
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut names: Vec<String> = zip
        .file_names()
        .map(|n| n.unwrap().into_owned())
        .filter(|n| !n.ends_with('/'))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "pedidos/Cargo.toml",
            "pedidos/rules/rules.json",
            "pedidos/src/main.rs"
        ]
    );
    let mut main = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("pedidos/src/main.rs").unwrap(), &mut main)
        .unwrap();
    assert_eq!(main, "fn main() {}\n");

    let err = export("nada").await.unwrap_err();
    assert_eq!(err.code(), Code::NotFound);
    let err = export("").await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let err = export("../x").await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn the_service_schema_is_edited_as_its_vocabulary() {
    let Some(h) = common::start().await else {
        return;
    };
    let p = ProjectServiceClient::new(h.channel.clone())
        .create_project(CreateProjectRequest {
            name: "Schema de servicio".into(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut ws = WorkspaceServiceClient::new(h.channel.clone());
    let mut modules = ModuleServiceClient::new(h.channel.clone());
    let m = modules
        .create_modules(CreateModulesRequest {
            project_id: p.id.clone(),
            modules: vec![new("pedidos", ModuleKind::Service, "")],
            requested_by: "test".into(),
        })
        .await
        .unwrap()
        .into_inner()
        .modules
        .remove(0);
    let files: Vec<(String, String)> = shop_rules()
        .into_iter()
        .map(|(n, c)| (format!("pedidos/rules/{n}"), c))
        .collect();
    let refs: Vec<(&str, String)> = files.iter().map(|(p, c)| (p.as_str(), c.clone())).collect();
    write_files(&mut ws, &p.id, &refs).await;
    modules
        .approve_rules(ApproveRulesRequest {
            module_id: m.id.clone(),
            requested_by: "Ana".into(),
        })
        .await
        .unwrap();

    // Las tablas salen del vocabulario.
    let got = modules
        .get_service_schema(GetServiceSchemaRequest {
            module_id: m.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    let mut schema: serde_json::Value = serde_json::from_str(&got.schema_json).unwrap();
    let names: Vec<&str> = schema["tables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "customer",
            "order",
            "order__lines",
            "order_line",
            "settings"
        ]
    );
    let plan = |schema: &serde_json::Value| {
        let mut modules = modules.clone();
        let req = PlanServiceSchemaRequest {
            module_id: m.id.clone(),
            schema_json: schema.to_string(),
            renames_json: String::new(),
        };
        async move {
            let r = modules.plan_service_schema(req).await.unwrap().into_inner();
            serde_json::from_str::<serde_json::Value>(&r.plan_json).unwrap()
        }
    };
    // Sin cambios, el plan está vacío.
    assert_eq!(plan(&schema).await["empty"], true);

    // Una columna nueva es un atributo nuevo.
    schema["tables"][0]["columns"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "vip", "type": "boolean", "nullable": true}));
    let pl = plan(&schema).await;
    assert_eq!(pl["empty"], false);
    let errors: Vec<&serde_json::Value> = pl["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["level"] == "error")
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let save = |schema: &serde_json::Value, base: &str| {
        let mut modules = modules.clone();
        let req = SaveServiceSchemaRequest {
            module_id: m.id.clone(),
            base_commit: base.into(),
            schema_json: schema.to_string(),
            renames_json: String::new(),
            message: "cliente vip".into(),
            requested_by: "Ana".into(),
        };
        async move { modules.save_service_schema(req).await }
    };
    let saved = save(&schema, &got.commit).await.unwrap().into_inner();
    // Cambian las reglas: pierden la aprobación.
    assert_eq!(saved.module.unwrap().rules_commit, "");
    let content = ws
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            commit: saved.commit.clone(),
            paths: vec!["pedidos/rules/vocabulary.json".into()],
        })
        .await
        .unwrap()
        .into_inner();
    let voc: serde_json::Value = serde_json::from_slice(&content.files[0].content).unwrap();
    let customer = &voc["terms"][0];
    assert_eq!(customer["status"], "edited");
    assert!(
        customer["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == "vip" && a["type"] == "boolean")
    );

    // Con el commit de antes el vocabulario ya cambió: no se guarda.
    schema["tables"][0]["columns"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "notes", "type": "text", "nullable": true}));
    let err = save(&schema, &got.commit).await.unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition, "{}", err.message());
    // Lo que no cabe en el vocabulario no se guarda.
    schema["tables"][0]["uniques"] = json!([["email"]]);
    let err = save(&schema, &saved.commit).await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    assert!(err.message().contains("UNIQUE"), "{}", err.message());
    // Un commit que no es un commit no llega a git.
    let err = save(&schema, "--help").await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
}
