//! Validación (myfactory-validation): prueba los módulos api (REST) y service
//! (gRPC) en el sandbox, por separado y conectados.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use myfactory_proto::validation::v1 as val;
use serde::Deserialize;
use utoipa::IntoParams;

use crate::error::{ApiResult, ErrorBody};
use crate::models::{Preview, StartValidation, Validation, ValidationList};
use crate::state::AppState;

const TAG: &str = "validation";

/// Encola una validación de los módulos pedidos (vacío = todos los api y
/// service). Si el proyecto ya tiene una en cola o en marcha, devuelve esa.
/// El progreso llega por los pasos del proyecto (job_id = id de la validación).
#[utoipa::path(post, path = "/api/projects/{project_id}/validations", tag = TAG,
    request_body = StartValidation,
    responses((status = 202, body = Validation), (status = 404, body = ErrorBody)))]
pub async fn start_validation(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<StartValidation>,
) -> ApiResult<(StatusCode, Json<Validation>)> {
    let v = s
        .validation
        .clone()
        .start_validation(val::StartValidationRequest {
            project_id,
            module_ids: body.module_ids,
            requested_by: "usuario".into(),
        })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(v.into())))
}

#[derive(Deserialize, IntoParams)]
pub struct ListQuery {
    /// Solo las que incluyen este módulo.
    #[serde(default)]
    module_id: String,
    /// Por defecto 20.
    limit: Option<i32>,
}

/// Validaciones del proyecto, de la más reciente a la más antigua (sin los casos).
#[utoipa::path(get, path = "/api/projects/{project_id}/validations", tag = TAG, params(ListQuery),
    responses((status = 200, body = ValidationList)))]
pub async fn list_validations(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<ValidationList>> {
    let r = s
        .validation
        .clone()
        .list_validations(val::ListValidationsRequest {
            project_id,
            module_id: q.module_id,
            limit: q.limit.unwrap_or(20),
        })
        .await?
        .into_inner();
    Ok(Json(ValidationList {
        validations: r.validations.into_iter().map(Into::into).collect(),
    }))
}

/// Una validación con sus módulos y casos.
#[utoipa::path(get, path = "/api/validations/{validation_id}", tag = TAG,
    responses((status = 200, body = Validation), (status = 404, body = ErrorBody)))]
pub async fn get_validation(
    State(s): State<AppState>,
    Path(validation_id): Path<String>,
) -> ApiResult<Json<Validation>> {
    let v = s
        .validation
        .clone()
        .get_validation(val::GetValidationRequest { validation_id })
        .await?
        .into_inner();
    Ok(Json(v.into()))
}

/// Para una validación en cola o en marcha.
#[utoipa::path(post, path = "/api/validations/{validation_id}/cancel", tag = TAG,
    responses((status = 200, body = Validation), (status = 404, body = ErrorBody)))]
pub async fn cancel_validation(
    State(s): State<AppState>,
    Path(validation_id): Path<String>,
) -> ApiResult<Json<Validation>> {
    let v = s
        .validation
        .clone()
        .cancel_validation(val::CancelValidationRequest { validation_id })
        .await?
        .into_inner();
    Ok(Json(v.into()))
}

/// Vista previa de un módulo frontend (`none` si nunca se ha compilado).
#[utoipa::path(get, path = "/api/modules/{module_id}/preview", tag = TAG,
    responses((status = 200, body = Preview), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn get_preview(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<Preview>> {
    let p = s
        .validation
        .clone()
        .get_preview(val::GetPreviewRequest { module_id })
        .await?
        .into_inner();
    Ok(Json(p.into()))
}

/// Compila la vista previa de un módulo frontend con el commit actual de main
/// (en el sandbox) y la publica en `http://<host>.localhost`. Si ya se está
/// compilando, devuelve esa.
#[utoipa::path(post, path = "/api/modules/{module_id}/preview", tag = TAG,
    responses((status = 202, body = Preview), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn start_preview(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<(StatusCode, Json<Preview>)> {
    let p = s
        .validation
        .clone()
        .start_preview(val::StartPreviewRequest { module_id })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(p.into())))
}
