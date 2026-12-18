//! Tablero de tasks (myfactory-ticket): issues de Jira con la etiqueta
//! «to-do» que MyFactory resuelve de uno en uno. Las rutas de `/api/board`
//! son las de myfactory-runner, el que resuelve las tasks external en el host.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use myfactory_proto::ticket::v1 as tk;
use serde::Deserialize;
use utoipa::IntoParams;

use crate::error::{ApiResult, ErrorBody};
use crate::models::{
    AppendBoardLog, Board, BoardClaim, BoardSettings, BoardTask, BoardTaskLog, ClaimBoardTask,
    FinishBoardTask, RepoInstruction, RepoInstructionList,
};
use crate::state::AppState;

const TAG: &str = "board";

/// Tablero del proyecto: «Resolve in» y las tasks por columna.
#[utoipa::path(get, path = "/api/projects/{project_id}/board", tag = TAG,
    responses((status = 200, body = Board), (status = 400, body = ErrorBody)))]
pub async fn get_board(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<Board>> {
    let r = s
        .tickets
        .clone()
        .get_board(tk::GetBoardRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// Guarda «Resolve in» y activa el tablero (la primera vez lee Jira ya).
#[utoipa::path(put, path = "/api/projects/{project_id}/board", tag = TAG, request_body = BoardSettings,
    responses((status = 200, body = Board), (status = 400, body = ErrorBody)))]
pub async fn set_board_settings(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<BoardSettings>,
) -> ApiResult<Json<Board>> {
    let r = s
        .tickets
        .clone()
        .set_board_settings(tk::SetBoardSettingsRequest {
            project_id,
            settings: Some(tk::BoardSettings {
                resolve_in: body.resolve_in,
                external_path: body.external_path,
                enabled: true,
            }),
        })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// Lee Jira ya, sin esperar a la siguiente vuelta de 10 minutos.
#[utoipa::path(post, path = "/api/projects/{project_id}/board/sync", tag = TAG,
    responses((status = 200, body = Board), (status = 409, body = ErrorBody)))]
pub async fn sync_board(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<Board>> {
    let r = s
        .tickets
        .clone()
        .sync_board_now(tk::SyncBoardNowRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// Una task bloqueada vuelve a «To do».
#[utoipa::path(post, path = "/api/projects/{project_id}/board/tasks/{task_id}/requeue", tag = TAG,
    responses((status = 200, body = BoardTask), (status = 409, body = ErrorBody)))]
pub async fn requeue_task(
    State(s): State<AppState>,
    Path((_project_id, task_id)): Path<(String, String)>,
) -> ApiResult<Json<BoardTask>> {
    let r = s
        .tickets
        .clone()
        .requeue_board_task(tk::BoardTaskRequest { task_id })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// «Send to production»: pasa lo que hay en `develop` a `main` y despliega en
/// prod, con todo lo que está en «Done». Lo ejecuta myfactory-runner.
#[utoipa::path(post, path = "/api/projects/{project_id}/board/release", tag = TAG,
    responses((status = 200, body = BoardTask), (status = 409, body = ErrorBody)))]
pub async fn request_release(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<BoardTask>> {
    let r = s
        .tickets
        .clone()
        .request_release(tk::RequestReleaseRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// Quita la task del tablero (no toca Jira).
#[utoipa::path(post, path = "/api/projects/{project_id}/board/tasks/{task_id}/discard", tag = TAG,
    responses((status = 200, body = BoardTask), (status = 409, body = ErrorBody)))]
pub async fn discard_task(
    State(s): State<AppState>,
    Path((_project_id, task_id)): Path<(String, String)>,
) -> ApiResult<Json<BoardTask>> {
    let r = s
        .tickets
        .clone()
        .discard_board_task(tk::BoardTaskRequest { task_id })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

#[derive(Deserialize, IntoParams)]
pub struct LogQuery {
    /// `seq` de la última línea que ya se tiene. Sin él, las últimas líneas.
    #[serde(default)]
    pub after: i64,
}

/// Log de la task: lo que va haciendo quien la resuelve.
#[utoipa::path(get, path = "/api/projects/{project_id}/board/tasks/{task_id}/log", tag = TAG,
    params(LogQuery),
    responses((status = 200, body = BoardTaskLog), (status = 404, body = ErrorBody)))]
pub async fn task_log(
    State(s): State<AppState>,
    Path((_project_id, task_id)): Path<(String, String)>,
    Query(q): Query<LogQuery>,
) -> ApiResult<Json<BoardTaskLog>> {
    let r = s
        .tickets
        .clone()
        .list_board_task_log(tk::ListBoardTaskLogRequest {
            task_id,
            after: q.after,
        })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// myfactory-runner: apunta en el log de la task lo que va haciendo.
#[utoipa::path(post, path = "/api/board/tasks/{task_id}/log", tag = TAG, request_body = AppendBoardLog,
    responses((status = 204), (status = 400, body = ErrorBody), (status = 404, body = ErrorBody)))]
pub async fn append_task_log(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
    Json(body): Json<AppendBoardLog>,
) -> ApiResult<StatusCode> {
    s.tickets
        .clone()
        .append_board_task_log(tk::AppendBoardTaskLogRequest {
            task_id,
            lines: body.lines,
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// myfactory-runner: toma la siguiente task external (si hay).
#[utoipa::path(post, path = "/api/board/claim", tag = TAG, request_body = ClaimBoardTask,
    responses((status = 200, body = BoardClaim)))]
pub async fn claim_task(
    State(s): State<AppState>,
    Json(body): Json<ClaimBoardTask>,
) -> ApiResult<Json<BoardClaim>> {
    let r = s
        .tickets
        .clone()
        .claim_external_task(tk::ClaimExternalTaskRequest {
            runner: body.runner,
        })
        .await?
        .into_inner();
    Ok(Json(BoardClaim {
        github_token: (r.found && !r.github_token.is_empty()).then_some(r.github_token),
        repo_instructions: r.repo_instructions.into_iter().map(Into::into).collect(),
        task: if r.found {
            r.task.map(Into::into)
        } else {
            None
        },
    }))
}

/// myfactory-runner: sigue trabajando en la task.
#[utoipa::path(post, path = "/api/board/tasks/{task_id}/heartbeat", tag = TAG,
    responses((status = 200, body = BoardTask), (status = 409, body = ErrorBody)))]
pub async fn heartbeat_task(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
) -> ApiResult<Json<BoardTask>> {
    let r = s
        .tickets
        .clone()
        .heartbeat_board_task(tk::BoardTaskRequest { task_id })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// myfactory-runner: la task terminó (done) o no pudo terminarse (blocked).
#[utoipa::path(post, path = "/api/board/tasks/{task_id}/finish", tag = TAG, request_body = FinishBoardTask,
    responses((status = 200, body = BoardTask), (status = 400, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn finish_task(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
    Json(body): Json<FinishBoardTask>,
) -> ApiResult<Json<BoardTask>> {
    let r = s
        .tickets
        .clone()
        .finish_board_task(tk::FinishBoardTaskRequest {
            task_id,
            status: body.status,
            result: body.result,
            branch: body.branch,
            commit: body.commit,
            ship_pending: body.ship_pending,
        })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// Instrucciones por repositorio del proyecto (pestaña Repo).
#[utoipa::path(get, path = "/api/projects/{project_id}/repo-instructions", tag = TAG,
    responses((status = 200, body = RepoInstructionList), (status = 400, body = ErrorBody)))]
pub async fn list_repo_instructions(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<RepoInstructionList>> {
    let r = s
        .tickets
        .clone()
        .list_repo_instructions(tk::ListRepoInstructionsRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(RepoInstructionList {
        repos: r.repos.into_iter().map(Into::into).collect(),
    }))
}

/// Crea o cambia las instrucciones de un repositorio. El runner las añade al
/// prompt de Claude Code cuando una task trabaja en él.
#[utoipa::path(put, path = "/api/projects/{project_id}/repo-instructions", tag = TAG,
    request_body = RepoInstruction,
    responses((status = 200, body = RepoInstruction), (status = 400, body = ErrorBody)))]
pub async fn set_repo_instruction(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<RepoInstruction>,
) -> ApiResult<Json<RepoInstruction>> {
    let r = s
        .tickets
        .clone()
        .set_repo_instruction(tk::SetRepoInstructionRequest {
            project_id,
            repo: Some(tk::RepoInstruction {
                repo: body.repo,
                instructions: body.instructions,
            }),
        })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// Quita las instrucciones de un repositorio.
#[utoipa::path(delete, path = "/api/projects/{project_id}/repo-instructions/{repo}", tag = TAG,
    responses((status = 204), (status = 400, body = ErrorBody)))]
pub async fn delete_repo_instruction(
    State(s): State<AppState>,
    Path((project_id, repo)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    s.tickets
        .clone()
        .delete_repo_instruction(tk::DeleteRepoInstructionRequest { project_id, repo })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
