//! Valores del proyecto (página Settings). Los secretos se cifran aquí con la
//! clave pública age antes de enviarlos; su valor nunca vuelve al frontend.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use myfactory_proto::memory::v1 as mem;

use crate::crypto;
use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::models::{ProjectValue, ValueIn};
use crate::state::AppState;

const TAG: &str = "values";
const REQUESTER: &str = "myfactory-api";

#[utoipa::path(get, path = "/api/projects/{project_id}/values", tag = TAG,
    responses((status = 200, body = Vec<ProjectValue>)))]
pub async fn list_values(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<Vec<ProjectValue>>> {
    let r = s
        .values
        .clone()
        .list_values(mem::ListValuesRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(r.values.into_iter().map(Into::into).collect()))
}

#[utoipa::path(put, path = "/api/projects/{project_id}/values/{name}", tag = TAG,
    request_body = ValueIn,
    responses((status = 200, body = ProjectValue), (status = 400, body = ErrorBody),
              (status = 503, body = ErrorBody)))]
pub async fn set_value(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
    Json(body): Json<ValueIn>,
) -> ApiResult<Json<ProjectValue>> {
    if body.value.is_empty() {
        return Err(ApiError::bad_request("value es obligatorio"));
    }
    let value = if body.is_secret {
        let key = s.config.age_public_key.as_deref().ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "no hay clave pública age configurada (AGE_PUBLIC_KEY)",
            )
        })?;
        crypto::encrypt(body.value.as_bytes(), key)?
    } else {
        body.value.into_bytes()
    };
    let r = s
        .values
        .clone()
        .set_value(mem::SetValueRequest {
            project_id,
            name,
            is_secret: body.is_secret,
            value,
            destination: body.destination,
            environment: body.environment,
            requested_by: REQUESTER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

#[utoipa::path(delete, path = "/api/projects/{project_id}/values/{name}", tag = TAG,
    responses((status = 204)))]
pub async fn delete_value(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    s.values
        .clone()
        .delete_value(mem::DeleteValueRequest {
            project_id,
            name,
            requested_by: REQUESTER.into(),
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
