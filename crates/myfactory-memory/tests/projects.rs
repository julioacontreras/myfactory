//! Pruebas de ProjectService.

mod common;

use myfactory_proto::memory::v1::{
    CreateProjectRequest, DeleteProjectRequest, GetLlmSettingsRequest, GetProjectRequest,
    ListProjectsRequest, UpdateLlmSettingsRequest, UpdateProjectRequest,
    project_service_client::ProjectServiceClient,
};
use myfactory_rpc::json::{json_to_struct, struct_to_json};
use serde_json::json;
use tonic::Code;

#[tokio::test]
async fn project_lifecycle() {
    let Some(h) = common::start().await else {
        return;
    };
    let mut c = ProjectServiceClient::new(h.channel.clone());

    let p = c
        .create_project(CreateProjectRequest {
            name: "  Tienda  ".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(p.name, "Tienda");
    assert_eq!(p.head_commit.len(), 40);
    assert!(p.graph_database.starts_with("p_"));
    let repo = std::path::Path::new(&p.workspace_path);
    assert!(repo.join("HEAD").exists(), "repositorio bare creado");

    // Nombre repetido o vacío.
    let dup = c
        .create_project(CreateProjectRequest {
            name: "Tienda".into(),
        })
        .await;
    assert_eq!(dup.unwrap_err().code(), Code::AlreadyExists);
    let empty = c
        .create_project(CreateProjectRequest { name: " ".into() })
        .await;
    assert_eq!(empty.unwrap_err().code(), Code::InvalidArgument);

    // Actualizar solo el plan conserva el análisis, y al revés.
    let analysis = json!({"languages": ["rust"], "monolith": true});
    c.update_project(UpdateProjectRequest {
        project_id: p.id.clone(),
        analysis: json_to_struct(&analysis),
        plan_markdown: None,
    })
    .await
    .unwrap();
    let updated = c
        .update_project(UpdateProjectRequest {
            project_id: p.id.clone(),
            analysis: None,
            plan_markdown: Some("# Plan".into()),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(updated.plan_markdown, "# Plan");
    assert_eq!(struct_to_json(updated.analysis.as_ref().unwrap()), analysis);

    // Paginación.
    c.create_project(CreateProjectRequest {
        name: "Blog".into(),
    })
    .await
    .unwrap();
    let page = c
        .list_projects(ListProjectsRequest {
            page_size: 1,
            page_token: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(page.projects.len(), 1);
    assert_eq!(page.projects[0].name, "Tienda");
    let page2 = c
        .list_projects(ListProjectsRequest {
            page_size: 1,
            page_token: page.next_page_token,
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(page2.projects[0].name, "Blog");
    assert!(page2.next_page_token.is_empty());

    // Borrar elimina el repositorio y el proyecto.
    c.delete_project(DeleteProjectRequest {
        project_id: p.id.clone(),
    })
    .await
    .unwrap();
    assert!(!repo.exists());
    let gone = c
        .get_project(GetProjectRequest {
            project_id: p.id.clone(),
        })
        .await;
    assert_eq!(gone.unwrap_err().code(), Code::NotFound);
    let bad = c
        .get_project(GetProjectRequest {
            project_id: "x".into(),
        })
        .await;
    assert_eq!(bad.unwrap_err().code(), Code::InvalidArgument);

    let actions = h.actions();
    assert_eq!(
        actions,
        [
            "project.create",
            "project.update",
            "project.update",
            "project.create",
            "project.delete"
        ]
    );
    h.stop().await;
}

#[tokio::test]
async fn llm_settings_merge_and_validation() {
    let Some(h) = common::start().await else {
        return;
    };
    let mut c = ProjectServiceClient::new(h.channel.clone());
    let p = c
        .create_project(CreateProjectRequest { name: "IA".into() })
        .await
        .unwrap()
        .into_inner();

    // Sin cambios: los valores por defecto.
    let s = c
        .get_llm_settings(GetLlmSettingsRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    let eff = struct_to_json(s.effective.as_ref().unwrap());
    assert_eq!(eff["profiles"]["deep"]["model"], "claude-opus-5-5");
    assert_eq!(struct_to_json(s.overrides.as_ref().unwrap()), json!({}));

    // Cambio válido.
    let over = json!({"purposes": {"review": "deep"}, "limits": {"parallel_tasks": 3}});
    let s = c
        .update_llm_settings(UpdateLlmSettingsRequest {
            project_id: p.id.clone(),
            overrides: json_to_struct(&over),
        })
        .await
        .unwrap()
        .into_inner();
    let eff = struct_to_json(s.effective.as_ref().unwrap());
    assert_eq!(eff["purposes"]["review"], "deep");
    assert_eq!(eff["limits"]["parallel_tasks"], 3);
    assert_eq!(eff["limits"]["cycles_per_task"], 3);

    // Cambio no válido: no se guarda.
    let bad = c
        .update_llm_settings(UpdateLlmSettingsRequest {
            project_id: p.id.clone(),
            overrides: json_to_struct(&json!({"profiles": {"fast": {"model": "otro"}}})),
        })
        .await;
    assert_eq!(bad.unwrap_err().code(), Code::InvalidArgument);
    let s = c
        .get_llm_settings(GetLlmSettingsRequest {
            project_id: p.id.clone(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(struct_to_json(s.overrides.as_ref().unwrap()), over);
    h.stop().await;
}
