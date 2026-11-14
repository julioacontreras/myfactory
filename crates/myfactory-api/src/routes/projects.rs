//! Proyectos y ajustes de IA.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use myfactory_proto::memory::v1 as mem;
use serde::Deserialize;
use utoipa::IntoParams;

use crate::error::{ApiResult, ErrorBody};
use crate::models::{
    LlmSettings, LlmSettingsIn, LlmUsageSummary, Project, ProjectIn, ProjectPage, to_struct,
};
use crate::state::AppState;

const TAG: &str = "projects";

#[derive(Deserialize, IntoParams)]
pub struct PageQuery {
    /// Entre 1 y 200 (por defecto 50).
    page_size: Option<i32>,
    page_token: Option<String>,
}

#[utoipa::path(get, path = "/api/projects", tag = TAG, params(PageQuery),
    responses((status = 200, body = ProjectPage)))]
pub async fn list_projects(
    State(s): State<AppState>,
    Query(q): Query<PageQuery>,
) -> ApiResult<Json<ProjectPage>> {
    let r = s
        .projects
        .clone()
        .list_projects(mem::ListProjectsRequest {
            page_size: q.page_size.unwrap_or(50).clamp(1, 200),
            page_token: q.page_token.unwrap_or_default(),
        })
        .await?
        .into_inner();
    Ok(Json(ProjectPage {
        projects: r.projects.into_iter().map(Into::into).collect(),
        next_page_token: (!r.next_page_token.is_empty()).then_some(r.next_page_token),
    }))
}

#[utoipa::path(post, path = "/api/projects", tag = TAG, request_body = ProjectIn,
    responses((status = 201, body = Project), (status = 409, body = ErrorBody)))]
pub async fn create_project(
    State(s): State<AppState>,
    Json(body): Json<ProjectIn>,
) -> ApiResult<(StatusCode, Json<Project>)> {
    let p = s
        .projects
        .clone()
        .create_project(mem::CreateProjectRequest { name: body.name })
        .await?
        .into_inner();
    Ok((StatusCode::CREATED, Json(p.into())))
}

#[utoipa::path(get, path = "/api/projects/{project_id}", tag = TAG,
    responses((status = 200, body = Project), (status = 404, body = ErrorBody)))]
pub async fn get_project(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<Project>> {
    let p = s
        .projects
        .clone()
        .get_project(mem::GetProjectRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(p.into()))
}

#[utoipa::path(delete, path = "/api/projects/{project_id}", tag = TAG,
    responses((status = 204)))]
pub async fn delete_project(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<StatusCode> {
    s.projects
        .clone()
        .delete_project(mem::DeleteProjectRequest { project_id })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/projects/{project_id}/settings/llm", tag = TAG,
    responses((status = 200, body = LlmSettings)))]
pub async fn get_llm_settings(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<LlmSettings>> {
    let r = s
        .projects
        .clone()
        .get_llm_settings(mem::GetLlmSettingsRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

#[utoipa::path(put, path = "/api/projects/{project_id}/settings/llm", tag = TAG,
    request_body = LlmSettingsIn,
    responses((status = 200, body = LlmSettings), (status = 400, body = ErrorBody)))]
pub async fn update_llm_settings(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<LlmSettingsIn>,
) -> ApiResult<Json<LlmSettings>> {
    let r = s
        .projects
        .clone()
        .update_llm_settings(mem::UpdateLlmSettingsRequest {
            project_id,
            overrides: Some(to_struct(&body.overrides)),
        })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// Gasto real de IA del proyecto (todas las llamadas a modelos de todos los
/// servicios, según myfactory-tracking). Es lo que cuenta para el presupuesto.
#[utoipa::path(get, path = "/api/projects/{project_id}/settings/llm/usage", tag = TAG,
    responses((status = 200, body = LlmUsageSummary)))]
pub async fn get_llm_usage(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<LlmUsageSummary>> {
    let r = s
        .tracking
        .clone()
        .get_llm_usage(myfactory_proto::tracking::v1::GetLlmUsageRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}
