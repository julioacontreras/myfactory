//! Ficheros de despliegue (myfactory-ship): Dockerfile por módulo, Docker
//! Compose, NGINX y GitHub Actions; y despliegue en el servidor del proyecto.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use myfactory_proto::ship::v1 as ship;

use crate::error::{ApiResult, ErrorBody};
use crate::models::{Deploy, DeployAll, DeployList, ModuleShip, ShipRun, ShipRunList};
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
            module_id: String::new(),
            project_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(r.into())))
}

/// Genera el Docker del módulo (su Dockerfile y su compose, con sus servicios
/// de apoyo) y pone al día los ficheros del proyecto (el compose que lo junta
/// todo y la pasarela). Si ya hay una generación en marcha, devuelve esa.
#[utoipa::path(post, path = "/api/modules/{module_id}/ship", tag = TAG,
    responses((status = 202, body = ShipRun), (status = 404, body = ErrorBody)))]
pub async fn start_module_ship(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<(StatusCode, Json<ShipRun>)> {
    let project_id = project_of(&s, &module_id).await?;
    let r = s
        .ship
        .clone()
        .start_ship(ship::StartShipRequest {
            module_id,
            project_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(r.into())))
}

/// El Docker del módulo: la generación en marcha, o la última que escribió
/// sus ficheros, con lo que se generó para él.
#[utoipa::path(get, path = "/api/modules/{module_id}/ship", tag = TAG,
    responses((status = 200, body = ModuleShip), (status = 404, body = ErrorBody)))]
pub async fn get_module_ship(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<ModuleShip>> {
    let project_id = project_of(&s, &module_id).await?;
    let runs = s
        .ship
        .clone()
        .list_ships(ship::ListShipsRequest {
            project_id,
            page_size: 10,
        })
        .await?
        .into_inner()
        .runs;
    for summary in runs {
        let mine = summary.module_id.is_empty() || summary.module_id == module_id;
        if !mine {
            continue;
        }
        let run = s
            .ship
            .clone()
            .get_ship(ship::GetShipRequest {
                ship_id: summary.id.clone(),
            })
            .await?
            .into_inner();
        let status = run.status();
        let active = matches!(status, ship::ShipStatus::Queued | ship::ShipStatus::Running);
        let touched = run
            .modules
            .iter()
            .find(|m| m.module_id == module_id)
            .as_ref()
            .is_some_and(|m| !m.files.is_empty() || !m.kept.is_empty() || m.skipped);
        if active || touched || status == ship::ShipStatus::Failed {
            let run: ShipRun = run.into();
            let module = run
                .modules
                .iter()
                .find(|m| m.module_id == module_id)
                .cloned();
            return Ok(Json(ModuleShip {
                run: Some(run),
                module,
            }));
        }
    }
    Ok(Json(ModuleShip {
        run: None,
        module: None,
    }))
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

/// El proyecto de un módulo.
async fn project_of(s: &AppState, module_id: &str) -> ApiResult<String> {
    Ok(s.modules
        .clone()
        .get_module(myfactory_proto::memory::v1::GetModuleRequest {
            module_id: module_id.to_owned(),
        })
        .await?
        .into_inner()
        .project_id)
}

/// Despliega el módulo (el commit actual de main) en el servidor del
/// proyecto (valores DEPLOY_* en Settings), por separado de los demás. Si ya
/// hay un despliegue suyo en cola o en marcha, devuelve ese.
#[utoipa::path(post, path = "/api/modules/{module_id}/deploys", tag = TAG,
    responses((status = 202, body = Deploy), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn start_deploy(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<(StatusCode, Json<Deploy>)> {
    let project_id = project_of(&s, &module_id).await?;
    let d = s
        .ship
        .clone()
        .start_deploy(ship::StartDeployRequest {
            project_id,
            requested_by: USER.into(),
            rollback_to: String::new(),
            module_id,
        })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(d.into())))
}

/// Despliegues del módulo, del más reciente al más antiguo, sin el registro.
#[utoipa::path(get, path = "/api/modules/{module_id}/deploys", tag = TAG,
    responses((status = 200, body = DeployList), (status = 404, body = ErrorBody)))]
pub async fn list_module_deploys(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<DeployList>> {
    let project_id = project_of(&s, &module_id).await?;
    let r = s
        .ship
        .clone()
        .list_deploys(ship::ListDeploysRequest {
            project_id,
            page_size: 20,
            module_id,
        })
        .await?
        .into_inner();
    Ok(Json(DeployList {
        deploys: r.deploys.into_iter().map(Into::into).collect(),
    }))
}

/// Despliega todos los módulos con ficheros generados, uno detrás de otro:
/// primero los servicios internos, luego las APIs y al final los frontends.
/// Si uno falla, los demás siguen. Los que ya estaban en cola se devuelven
/// tal cual.
#[utoipa::path(post, path = "/api/projects/{project_id}/deploys", tag = TAG,
    responses((status = 202, body = DeployAll), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn start_deploy_all(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<(StatusCode, Json<DeployAll>)> {
    let r = s
        .ship
        .clone()
        .start_deploy_all(ship::StartDeployAllRequest {
            project_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok((
        StatusCode::ACCEPTED,
        Json(DeployAll {
            deploys: r.deploys.into_iter().map(Into::into).collect(),
            skipped: r.skipped,
        }),
    ))
}

/// Despliegues del proyecto (de todos sus módulos), del más reciente al más
/// antiguo, sin el registro.
#[utoipa::path(get, path = "/api/projects/{project_id}/deploys", tag = TAG,
    responses((status = 200, body = DeployList)))]
pub async fn list_deploys(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<DeployList>> {
    let r = s
        .ship
        .clone()
        .list_deploys(ship::ListDeploysRequest {
            project_id,
            page_size: 20,
            module_id: String::new(),
        })
        .await?
        .into_inner();
    Ok(Json(DeployList {
        deploys: r.deploys.into_iter().map(Into::into).collect(),
    }))
}

/// Un despliegue con su registro.
#[utoipa::path(get, path = "/api/deploys/{deploy_id}", tag = TAG,
    responses((status = 200, body = Deploy), (status = 404, body = ErrorBody)))]
pub async fn get_deploy(
    State(s): State<AppState>,
    Path(deploy_id): Path<String>,
) -> ApiResult<Json<Deploy>> {
    let d = s
        .ship
        .clone()
        .get_deploy(ship::GetDeployRequest { deploy_id })
        .await?
        .into_inner();
    Ok(Json(d.into()))
}

/// Vuelve a la release de un despliegue correcto que sigue en el servidor:
/// la reconstruye y la arranca con las variables de entonces.
#[utoipa::path(post, path = "/api/deploys/{deploy_id}/rollback", tag = TAG,
    responses((status = 202, body = Deploy), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn rollback_deploy(
    State(s): State<AppState>,
    Path(deploy_id): Path<String>,
) -> ApiResult<(StatusCode, Json<Deploy>)> {
    let previous = s
        .ship
        .clone()
        .get_deploy(ship::GetDeployRequest {
            deploy_id: deploy_id.clone(),
        })
        .await?
        .into_inner();
    let d = s
        .ship
        .clone()
        .start_deploy(ship::StartDeployRequest {
            project_id: previous.project_id,
            requested_by: USER.into(),
            rollback_to: deploy_id,
            module_id: previous.module_id,
        })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(d.into())))
}
