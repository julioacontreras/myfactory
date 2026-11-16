//! Valores del proyecto (página Settings: compartidos por sus módulos) y de
//! cada módulo (sus variables de entorno, que mandan sobre las compartidas al
//! desplegarlo). Los secretos se cifran aquí con la clave pública age antes
//! de enviarlos; su valor nunca vuelve al frontend.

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
        .list_values(mem::ListValuesRequest {
            project_id,
            module_id: String::new(),
        })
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
    set(&s, project_id, String::new(), name, body).await
}

async fn set(
    s: &AppState,
    project_id: String,
    module_id: String,
    name: String,
    body: ValueIn,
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
            module_id,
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
            module_id: String::new(),
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// El proyecto de un módulo.
async fn project_of(s: &AppState, module_id: &str) -> ApiResult<String> {
    Ok(s.modules
        .clone()
        .get_module(mem::GetModuleRequest {
            module_id: module_id.to_owned(),
        })
        .await?
        .into_inner()
        .project_id)
}

/// Variables de entorno del módulo (sin las compartidas del proyecto).
#[utoipa::path(get, path = "/api/modules/{module_id}/values", tag = TAG,
    responses((status = 200, body = Vec<ProjectValue>), (status = 404, body = ErrorBody)))]
pub async fn list_module_values(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<Vec<ProjectValue>>> {
    let project_id = project_of(&s, &module_id).await?;
    let r = s
        .values
        .clone()
        .list_values(mem::ListValuesRequest {
            project_id,
            module_id,
        })
        .await?
        .into_inner();
    Ok(Json(r.values.into_iter().map(Into::into).collect()))
}

/// Crea o cambia una variable de entorno del módulo. Va siempre al despliegue
/// (destino `deploy`): es una variable del módulo, no de una herramienta.
#[utoipa::path(put, path = "/api/modules/{module_id}/values/{name}", tag = TAG,
    request_body = ValueIn,
    responses((status = 200, body = ProjectValue), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub async fn set_module_value(
    State(s): State<AppState>,
    Path((module_id, name)): Path<(String, String)>,
    Json(mut body): Json<ValueIn>,
) -> ApiResult<Json<ProjectValue>> {
    if !env_name(&name) {
        return Err(ApiError::bad_request(
            "el nombre de una variable de entorno lleva letras, números y _, y no empieza por número",
        ));
    }
    if name.starts_with("DEPLOY_") {
        return Err(ApiError::bad_request(
            "los DEPLOY_* (el servidor) son del proyecto: van en Settings → Valores",
        ));
    }
    let project_id = project_of(&s, &module_id).await?;
    body.destination = "deploy".into();
    body.environment = String::new();
    set(&s, project_id, module_id, name, body).await
}

#[utoipa::path(delete, path = "/api/modules/{module_id}/values/{name}", tag = TAG,
    responses((status = 204), (status = 404, body = ErrorBody)))]
pub async fn delete_module_value(
    State(s): State<AppState>,
    Path((module_id, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let project_id = project_of(&s, &module_id).await?;
    s.values
        .clone()
        .delete_value(mem::DeleteValueRequest {
            project_id,
            name,
            requested_by: REQUESTER.into(),
            module_id,
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Un nombre de variable de entorno (`DATABASE_URL`, `jwt_secret`).
fn env_name(n: &str) -> bool {
    let mut c = n.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
        && n.len() <= 128
}
