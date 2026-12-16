//! Generación de código: planes, aprobación y tareas (myfactory-code).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use myfactory_proto::code::v1 as code;
use myfactory_proto::memory::v1 as mem;

use crate::error::{ApiResult, ErrorBody};
use crate::models::{
    ApproveIn, CodePlan, CodePlanList, CodeTask, CreatePlanIn, CyclesIn, FactoryHealth,
    FreedMemory, ProfileIn, RetryIn, SplitIn, StudentReviewIn,
};
use crate::state::AppState;

const TAG: &str = "code";
const USER: &str = "usuario";

/// Encola el planificador sobre el plan actual del módulo o, si el cuerpo
/// trae `request`, sobre ese cambio pedido en el código que ya tiene. Las
/// tareas quedan propuestas hasta que se aprueban, y solo escriben en su
/// carpeta.
#[utoipa::path(post, path = "/api/modules/{module_id}/plans", tag = TAG,
    request_body(content = Option<CreatePlanIn>),
    responses((status = 202, body = CodePlan), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn create_plan(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
    body: Option<Json<CreatePlanIn>>,
) -> ApiResult<(StatusCode, Json<CodePlan>)> {
    let body = body.map(|b| b.0).unwrap_or_default();
    let module = s
        .modules
        .clone()
        .get_module(mem::GetModuleRequest {
            module_id: module_id.clone(),
        })
        .await?
        .into_inner();
    let p = s
        .code
        .clone()
        .create_plan(code::CreatePlanRequest {
            project_id: module.project_id,
            requested_by: USER.into(),
            module_id,
            request: body.request,
        })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(p.into())))
}

/// Planes del módulo, del más reciente al más antiguo, sin tareas.
#[utoipa::path(get, path = "/api/modules/{module_id}/plans", tag = TAG,
    responses((status = 200, body = CodePlanList), (status = 404, body = ErrorBody)))]
pub async fn list_module_plans(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<CodePlanList>> {
    let module = s
        .modules
        .clone()
        .get_module(mem::GetModuleRequest {
            module_id: module_id.clone(),
        })
        .await?
        .into_inner();
    let r = s
        .code
        .clone()
        .list_plans(code::ListPlansRequest {
            project_id: module.project_id,
            page_size: 20,
            module_id,
        })
        .await?
        .into_inner();
    Ok(Json(CodePlanList {
        plans: r.plans.into_iter().map(Into::into).collect(),
    }))
}

/// Salud de la fábrica: disco y memoria del sandbox, builds en marcha,
/// tareas esperando recursos y bloqueadas por la máquina, y la última
/// limpieza.
#[utoipa::path(get, path = "/api/code/health", tag = TAG,
    responses((status = 200, body = FactoryHealth)))]
pub async fn get_health(State(s): State<AppState>) -> ApiResult<Json<FactoryHealth>> {
    let h = s
        .code
        .clone()
        .get_health(code::GetHealthRequest {})
        .await?
        .into_inner();
    Ok(Json(h.into()))
}

/// Libera memoria: para y borra los contenedores de build del sandbox que
/// siguen vivos sin una tarea en marcha. Los builds en marcha y los
/// contenedores de la validación no se tocan.
#[utoipa::path(post, path = "/api/code/health/free-memory", tag = TAG,
    responses((status = 200, body = FreedMemory), (status = 503, body = ErrorBody)))]
pub async fn free_memory(State(s): State<AppState>) -> ApiResult<Json<FreedMemory>> {
    let r = s
        .code
        .clone()
        .free_memory(code::FreeMemoryRequest {})
        .await?
        .into_inner();
    Ok(Json(FreedMemory { summary: r.summary }))
}

/// Planes de todos los módulos del proyecto, del más reciente al más antiguo,
/// sin tareas.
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
            module_id: String::new(),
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
            max_cycles: body.max_cycles,
            approved_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(p.into()))
}

/// Para el plan y lo vuelve a dejar propuesto, para elegir de nuevo qué
/// tareas aprobar. Las integradas no se tocan; las que están en marcha
/// vuelven a estar pendientes cuando se paran.
#[utoipa::path(post, path = "/api/plans/{plan_id}/stop", tag = TAG,
    responses((status = 200, body = CodePlan), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn stop_plan(
    State(s): State<AppState>,
    Path(plan_id): Path<String>,
) -> ApiResult<Json<CodePlan>> {
    let p = s
        .code
        .clone()
        .stop_plan(code::StopPlanRequest {
            plan_id,
            stopped_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(p.into()))
}

/// Pausa un plan en marcha: no se lanzan más tareas suyas (las que están en
/// marcha terminan) y la cola se queda como está.
#[utoipa::path(post, path = "/api/plans/{plan_id}/pause", tag = TAG,
    responses((status = 200, body = CodePlan), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn pause_plan(
    State(s): State<AppState>,
    Path(plan_id): Path<String>,
) -> ApiResult<Json<CodePlan>> {
    let p = s
        .code
        .clone()
        .pause_plan(code::PausePlanRequest {
            plan_id,
            paused_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(p.into()))
}

/// Reanuda un plan pausado: sigue con la cola donde la dejó.
#[utoipa::path(post, path = "/api/plans/{plan_id}/resume", tag = TAG,
    responses((status = 200, body = CodePlan), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn resume_plan(
    State(s): State<AppState>,
    Path(plan_id): Path<String>,
) -> ApiResult<Json<CodePlan>> {
    let p = s
        .code
        .clone()
        .resume_plan(code::ResumePlanRequest {
            plan_id,
            resumed_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(p.into()))
}

/// Empieza una tarea que no se aprobó, de un plan ya aprobado (la pone en
/// cola). Sus dependencias tienen que estar integradas o en marcha.
#[utoipa::path(post, path = "/api/tasks/{task_id}/start", tag = TAG,
    responses((status = 200, body = CodeTask), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn start_task(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
) -> ApiResult<Json<CodeTask>> {
    let t = s
        .code
        .clone()
        .start_task(code::StartTaskRequest {
            task_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(t.into()))
}

/// Vuelve a encolar una tarea bloqueada, fallida o cancelada, con otro
/// presupuesto de tarea y, si se piden, otros ciclos.
#[utoipa::path(post, path = "/api/tasks/{task_id}/retry", tag = TAG,
    request_body(content = Option<RetryIn>),
    responses((status = 200, body = CodeTask), (status = 400, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn retry_task(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
    body: Option<Json<RetryIn>>,
) -> ApiResult<Json<CodeTask>> {
    let body = body.map(|b| b.0).unwrap_or_default();
    let t = s
        .code
        .clone()
        .retry_task(code::RetryTaskRequest {
            task_id,
            requested_by: USER.into(),
            max_cycles: body.max_cycles.unwrap_or(0),
        })
        .await?
        .into_inner();
    Ok(Json(t.into()))
}

/// Cambia los ciclos de una tarea aprobada que no ha terminado. Si está en
/// marcha, cuentan desde el ciclo siguiente.
#[utoipa::path(post, path = "/api/tasks/{task_id}/cycles", tag = TAG,
    request_body = CyclesIn,
    responses((status = 200, body = CodeTask), (status = 400, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn set_task_cycles(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
    Json(body): Json<CyclesIn>,
) -> ApiResult<Json<CodeTask>> {
    let t = s
        .code
        .clone()
        .set_task_cycles(code::SetTaskCyclesRequest {
            task_id,
            max_cycles: body.max_cycles,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(t.into()))
}

/// Decide sobre el trabajo del Student de una tarea que espera revisión
/// (modo supervisado). Aprobar: se comprueba sobre main y se integra sin IA.
/// Rechazar: la programa Claude, que lee la nota.
#[utoipa::path(post, path = "/api/tasks/{task_id}/student-review", tag = TAG,
    request_body = StudentReviewIn,
    responses((status = 200, body = CodeTask), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn review_student_task(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
    Json(body): Json<StudentReviewIn>,
) -> ApiResult<Json<CodeTask>> {
    let t = s
        .code
        .clone()
        .review_student_task(code::ReviewStudentTaskRequest {
            task_id,
            approve: body.approve,
            note: body.note,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(t.into()))
}

/// Cambia el modelo (perfil) con el que se programa una tarea que no ha
/// terminado. Si está en marcha, cuenta desde el ciclo siguiente.
#[utoipa::path(post, path = "/api/tasks/{task_id}/profile", tag = TAG,
    request_body = ProfileIn,
    responses((status = 200, body = CodeTask), (status = 400, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn set_task_profile(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
    Json(body): Json<ProfileIn>,
) -> ApiResult<Json<CodeTask>> {
    let t = s
        .code
        .clone()
        .set_task_profile(code::SetTaskProfileRequest {
            task_id,
            profile: body.profile,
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

/// Quiebra una tarea demasiado grande: la IA la divide en subtareas que la
/// sustituyen en el plan (si está en marcha, primero se para). `hint` dice,
/// si se quiere, cómo quebrarla.
#[utoipa::path(post, path = "/api/tasks/{task_id}/split", tag = TAG,
    request_body(content = Option<SplitIn>),
    responses((status = 200, body = CodeTask), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn split_task(
    State(s): State<AppState>,
    Path(task_id): Path<String>,
    body: Option<Json<SplitIn>>,
) -> ApiResult<Json<CodeTask>> {
    let body = body.map(|b| b.0).unwrap_or_default();
    let t = s
        .code
        .clone()
        .split_task(code::SplitTaskRequest {
            task_id,
            requested_by: USER.into(),
            hint: body.hint,
        })
        .await?
        .into_inner();
    Ok(Json(t.into()))
}
