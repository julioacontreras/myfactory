//! Data: las tablas de la base de datos de cada servicio, leídas en vivo
//! (solo lectura) con su conector de servicio. La URL no sale nunca.

use axum::Json;
use axum::extract::{Path, Query, State};
use myfactory_proto::memory::v1 as mem;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::state::AppState;

const TAG: &str = "data";

fn json(text: &str) -> Result<Value, ApiError> {
    serde_json::from_str(text).map_err(|e| anyhow::anyhow!("respuesta no es JSON: {e}").into())
}

/// Las tablas del servicio: `connector` ({name, url_hint}), `tables`
/// ([{id, schema, name, columns, rows_estimate}]) y `warnings`.
#[derive(Serialize, ToSchema)]
pub struct ServiceData {
    pub module: String,
    #[schema(value_type = Object)]
    pub data: Value,
}

#[derive(Deserialize, IntoParams)]
pub struct RowsQuery {
    /// `esquema.tabla`.
    table: String,
    /// 1..200 (por defecto 50).
    #[serde(default)]
    limit: i64,
    #[serde(default)]
    offset: i64,
}

/// Las tablas de la base de datos del servicio (con su conector de servicio;
/// 404 si no tiene).
#[utoipa::path(get, path = "/api/projects/{project_id}/data/{module}", tag = TAG,
    responses((status = 200, body = ServiceData), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn get_service_data(
    State(s): State<AppState>,
    Path((project_id, module)): Path<(String, String)>,
) -> ApiResult<Json<ServiceData>> {
    let r = s
        .databases
        .clone()
        .get_service_data(mem::GetServiceDataRequest { project_id, module })
        .await?
        .into_inner();
    Ok(Json(ServiceData {
        module: r.module,
        data: json(&r.data_json)?,
    }))
}

/// Una página de filas de una tabla del servicio, en el orden de su clave
/// primaria: `{table, structure, rows, total, limit, offset}`. Los textos
/// largos van recortados; `total` es -1 si contar tardó demasiado.
#[utoipa::path(get, path = "/api/projects/{project_id}/data/{module}/rows", tag = TAG,
    params(RowsQuery),
    responses((status = 200, body = Object), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn get_service_rows(
    State(s): State<AppState>,
    Path((project_id, module)): Path<(String, String)>,
    Query(q): Query<RowsQuery>,
) -> ApiResult<Json<Value>> {
    let r = s
        .databases
        .clone()
        .get_service_rows(mem::GetServiceRowsRequest {
            project_id,
            module,
            table: q.table,
            limit: q.limit,
            offset: q.offset,
        })
        .await?
        .into_inner();
    Ok(Json(json(&r.rows_json)?))
}
