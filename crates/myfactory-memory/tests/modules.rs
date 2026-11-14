//! Pruebas de ModuleService con git real.

mod common;

use std::io::Write;

use myfactory_proto::memory::v1::{
    CreateModulesRequest, CreateProjectRequest, DeleteModuleRequest, GetModuleRequest,
    GetProjectRequest, ImportZipChunk, ImportZipMetadata, ListFilesRequest, ListModulesRequest,
    ModuleKind, NewModule, ReadFilesRequest, RenameModuleRequest, UpdateModuleRequest,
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

    // Varios módulos en un solo commit: dos copiados de legacy y uno vacío.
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
    // legacy/ no cambia y cada módulo tiene su carpeta.
    assert_eq!(
        files(&mut ws, &p.id).await,
        [
            "legacy/shop/api/main.go",
            "legacy/shop/web/package.json",
            "legacy/shop/web/src/app.tsx",
            "pagos-api/main.go",
            "web/package.json",
            "web/src/app.tsx",
            "worker/.gitkeep",
        ]
    );
    let copy = ws
        .read_files(ReadFilesRequest {
            project_id: p.id.clone(),
            commit: String::new(),
            paths: vec!["web/src/app.tsx".into()],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(copy.files[0].content, b"export {}");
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
    assert_eq!(files(&mut ws, &p.id).await.len(), 7);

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
    assert!(all.contains(&"cobros/main.go".to_owned()), "{all:?}");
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
