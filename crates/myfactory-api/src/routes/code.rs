//! Generación de código: planes, aprobación y tareas (myfactory-code).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use myfactory_proto::code::v1 as code;

use crate::error::{ApiResult, ErrorBody};
use crate::models::{ApproveIn, CodePlan, CodePlanList, CodeTask};
use crate::state::AppState;

const TAG: &str = "code";
const USER: &str = "usuario";

/// Encola el planificador sobre el plan actual del proyecto. Las tareas
/// quedan propuestas hasta que se aprueban.
#[utoipa::path(post, path = "/api/projects/{project_id}/plans", tag = TAG,
    responses((status = 202, body = CodePlan), (status = 409, body = ErrorBody)))]
pub async fn create_plan(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<(StatusCode, Json<CodePlan>)> {
    let p = s
        .code
        .clone()
        .create_plan(code::CreatePlanRequest {
            project_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(p.into())))
}

/// Planes del proyecto, del más reciente al más antiguo, sin tareas.
#[utoipa::path(get, path = "/api/projects/{project_id}/plans", tag = TAG,
    responses((status = 200, body = CodePlanList)))]
pub async fn list_plans(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<CodePlanList>> {
    let r = s
        .code
        .clone()
        .list_plans(code::ListPlansRequest {
            project_id,
            page_size: 20,
        })
        .await?
        .into_inner();
    Ok(Json(CodePlanList {
        plans: r.plans.into_iter().map(Into::into).collect(),
    }))
}

/// Un plan con sus tareas.
#[utoipa::path(get, path = "/api/plans/{plan_id}", tag = TAG,
    responses((status = 200, body = CodePlan), (status = 404, body = ErrorBody)))]
pub async fn get_plan(
    State(s): State<AppState>,
    Path(plan_id): Path<String>,
) -> ApiResult<Json<CodePlan>> {
    let p = s
        .code
        .clone()
        .get_plan(code::GetPlanRequest { plan_id })
        .await?
        .into_inner();
    Ok(Json(p.into()))
}

/// Aprueba las tareas propuestas (todas o algunas) y las pone en cola.
#[utoipa::path(post, path = "/api/plans/{plan_id}/approve", tag = TAG,
    request_body(content = Option<ApproveIn>),
    responses((status = 200, body = CodePlan), (status = 400, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn approve_plan(
    State(s): State<AppState>,
    Path(plan_id): Path<String>,
    body: Option<Json<ApproveIn>>,
) -> ApiResult<Json<CodePlan>> {
    let body = body.map(|b| b.0).unwrap_or_default();
    let p = s
        .code
        .clone()
        .approve_plan(code::ApprovePlanRequest {
            plan_id,
            approved_seqs: body.approved_seqs,
            approved_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(p.into()))
}

/// Vuelve a encolar una tarea bloqueada, fallida o cancelada, con otro
/// presupuesto de tarea.
#[utoipa::path(post, path = "/api/tasks/{task_id}/retry", tag = TAG,
    responses((status = 200, body = CodeTask), (status = 409, body = ErrorBody)))]
pub async fn retry_task(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
) -> ApiResult<Json<CodeTask>> {
    let t = s
        .code
        .clone()
        .retry_task(code::RetryTaskRequest {
            task_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(t.into()))
}

/// Cancela una tarea (si está en marcha, se para en el siguiente turno).
#[utoipa::path(post, path = "/api/tasks/{task_id}/cancel", tag = TAG,
    responses((status = 200, body = CodeTask), (status = 404, body = ErrorBody)))]
pub async fn cancel_task(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
) -> ApiResult<Json<CodeTask>> {
    let t = s
        .code
        .clone()
        .cancel_task(code::CancelTaskRequest {
            task_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(t.into()))
}
