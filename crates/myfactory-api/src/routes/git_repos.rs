//! Repositorios git del proyecto: de dónde se trae el código legacy sin pasar
//! por un zip. El token va cifrado en myfactory-memory y no sale nunca: solo
//! `token_hint`.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use myfactory_proto::memory::v1 as mem;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::{ApiResult, ErrorBody};
use crate::models::Import;
use crate::state::AppState;

const TAG: &str = "workspace";
const USER: &str = "usuario";

/// Un repositorio guardado. El token no sale nunca.
#[derive(Serialize, ToSchema)]
pub struct GitRepo {
    /// También la carpeta: `legacy/<name>/`.
    pub name: String,
    /// `https://…`, sin credenciales.
    pub url: String,
    /// Vacía = la rama por defecto del remoto.
    pub branch: String,
    pub username: String,
    pub has_token: bool,
    /// Principio y final del token (`ghp_…a1b2`).
    pub token_hint: String,
    /// Commit del remoto traído la última vez.
    pub last_commit: String,
    /// Commit del workspace de esa importación.
    pub import_commit: String,
    pub last_ok_at: Option<DateTime<Utc>>,
    /// El último error al usarlo (vacío si fue bien).
    pub last_error: String,
    pub updated_at: Option<DateTime<Utc>>,
}

fn ts(t: Option<prost_types::Timestamp>) -> Option<DateTime<Utc>> {
    t.and_then(|t| DateTime::from_timestamp(t.seconds, t.nanos.max(0) as u32))
}

impl From<mem::GitRepo> for GitRepo {
    fn from(r: mem::GitRepo) -> Self {
        Self {
            name: r.name,
            url: r.url,
            branch: r.branch,
            username: r.username,
            has_token: r.has_token,
            token_hint: r.token_hint,
            last_commit: r.last_commit,
            import_commit: r.import_commit,
            last_ok_at: ts(r.last_ok_at),
            last_error: r.last_error,
            updated_at: ts(r.updated_at),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct GitRepoList {
    pub repos: Vec<GitRepo>,
}

#[derive(Deserialize, ToSchema)]
pub struct GitRepoIn {
    /// Minúsculas, números y guiones; empieza por una letra.
    pub name: String,
    /// `https://github.com/org/repo`.
    pub url: String,
    #[serde(default)]
    pub branch: String,
    /// Opcional: sin él se usa `x-access-token` (vale para GitHub).
    #[serde(default)]
    pub username: String,
    /// Token de acceso (PAT). Se guarda cifrado. Vacío al cambiar uno que
    /// existe: se queda el que tenía.
    #[serde(default)]
    pub token: String,
    /// Quita el token guardado (repositorio público).
    #[serde(default)]
    pub clear_token: bool,
}

fn request(project_id: String, name: String) -> mem::GitRepoRequest {
    mem::GitRepoRequest {
        project_id,
        name,
        requested_by: USER.into(),
    }
}

async fn save(s: &AppState, project_id: String, body: GitRepoIn) -> ApiResult<GitRepo> {
    let r = s
        .workspace
        .clone()
        .save_git_repo(mem::SaveGitRepoRequest {
            project_id,
            name: body.name,
            url: body.url,
            branch: body.branch,
            username: body.username,
            token: body.token,
            clear_token: body.clear_token,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(r.into())
}

/// Los repositorios git del proyecto.
#[utoipa::path(get, path = "/api/projects/{project_id}/git-repos", tag = TAG,
    responses((status = 200, body = GitRepoList), (status = 404, body = ErrorBody)))]
pub async fn list_git_repos(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<GitRepoList>> {
    let r = s
        .workspace
        .clone()
        .list_git_repos(mem::ListGitReposRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(GitRepoList {
        repos: r.repos.into_iter().map(Into::into).collect(),
    }))
}

/// Guarda un repositorio (no lo trae: eso es `sync`).
#[utoipa::path(post, path = "/api/projects/{project_id}/git-repos", tag = TAG,
    request_body = GitRepoIn,
    responses((status = 201, body = GitRepo), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn create_git_repo(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<GitRepoIn>,
) -> ApiResult<(StatusCode, Json<GitRepo>)> {
    Ok((StatusCode::CREATED, Json(save(&s, project_id, body).await?)))
}

/// Cambia un repositorio. Un token vacío conserva el que tenía.
#[utoipa::path(put, path = "/api/projects/{project_id}/git-repos/{name}", tag = TAG,
    request_body = GitRepoIn,
    responses((status = 200, body = GitRepo), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn update_git_repo(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
    Json(mut body): Json<GitRepoIn>,
) -> ApiResult<Json<GitRepo>> {
    body.name = name;
    Ok(Json(save(&s, project_id, body).await?))
}

/// Borra el repositorio guardado (lo traído a `legacy/` se queda).
#[utoipa::path(delete, path = "/api/projects/{project_id}/git-repos/{name}", tag = TAG,
    responses((status = 204), (status = 404, body = ErrorBody)))]
pub async fn delete_git_repo(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    s.workspace
        .clone()
        .delete_git_repo(request(project_id, name))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Comprueba que se llega al remoto, que las credenciales valen y que la
/// rama existe. El resultado queda en `last_ok_at` o `last_error`.
#[utoipa::path(post, path = "/api/projects/{project_id}/git-repos/{name}/test", tag = TAG,
    responses((status = 200, body = GitRepo), (status = 404, body = ErrorBody)))]
pub async fn test_git_repo(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<Json<GitRepo>> {
    let r = s
        .workspace
        .clone()
        .test_git_repo(request(project_id, name))
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// Trae la rama del repositorio a `legacy/<nombre>/` (sin historial) y hace
/// el commit, como una importación de zip. El análisis se pide aparte.
#[utoipa::path(post, path = "/api/projects/{project_id}/git-repos/{name}/sync", tag = TAG,
    responses((status = 201, body = Import), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn sync_git_repo(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<(StatusCode, Json<Import>)> {
    let r = s
        .workspace
        .clone()
        .sync_git_repo(request(project_id, name))
        .await?
        .into_inner();
    Ok((
        StatusCode::CREATED,
        Json(Import {
            commit: r.commit,
            file_count: r.file_count,
            name: r.import_name,
            path: r.path,
        }),
    ))
}
