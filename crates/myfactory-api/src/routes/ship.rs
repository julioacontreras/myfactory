//! Ficheros de despliegue (myfactory-ship): Dockerfile por módulo, Docker
//! Compose, NGINX y GitHub Actions. No despliega.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use myfactory_proto::ship::v1 as ship;

use crate::error::{ApiResult, ErrorBody};
use crate::models::{ShipRun, ShipRunList};
use crate::state::AppState;

const TAG: &str = "ship";
const USER: &str = "usuario";

/// Encola la generación de los ficheros de despliegue de todos los módulos.
/// Si ya hay una en cola o en marcha, devuelve esa. El progreso llega por los
/// pasos del proyecto (job_id = id de la ejecución).
#[utoipa::path(post, path = "/api/projects/{project_id}/ship", tag = TAG,
    responses((status = 202, body = ShipRun), (status = 404, body = ErrorBody)))]
pub async fn start_ship(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<(StatusCode, Json<ShipRun>)> {
    let r = s
        .ship
        .clone()
        .start_ship(ship::StartShipRequest {
            project_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(r.into())))
}

/// Ejecuciones del proyecto, de la más reciente a la más antigua, sin el detalle.
#[utoipa::path(get, path = "/api/projects/{project_id}/ship", tag = TAG,
    responses((status = 200, body = ShipRunList)))]
pub async fn list_ships(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<ShipRunList>> {
    let r = s
        .ship
        .clone()
        .list_ships(ship::ListShipsRequest {
            project_id,
            page_size: 20,
        })
        .await?
        .into_inner();
    Ok(Json(ShipRunList {
        runs: r.runs.into_iter().map(Into::into).collect(),
    }))
}

/// Una ejecución con lo generado para cada módulo.
#[utoipa::path(get, path = "/api/ship/{ship_id}", tag = TAG,
    responses((status = 200, body = ShipRun), (status = 404, body = ErrorBody)))]
pub async fn get_ship(
    State(s): State<AppState>,
    Path(ship_id): Path<String>,
) -> ApiResult<Json<ShipRun>> {
    let r = s
        .ship
        .clone()
        .get_ship(ship::GetShipRequest { ship_id })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}
