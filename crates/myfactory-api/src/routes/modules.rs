//! Módulos del proyecto: cada uno tiene su nombre, su tipo, su carpeta y su
//! plan. Se crean a mano o a partir de los que propone un análisis; en los
//! dos casos el nombre lo pone una persona.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use myfactory_proto::analyzer::v1 as an;
use myfactory_proto::memory::v1 as mem;
use myfactory_rpc::json::{json_to_struct, struct_to_json};

use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::models::{Module, ModuleList, ModulePatch, ModulesIn, kind_to_proto};
use crate::state::AppState;

const TAG: &str = "modules";
const USER: &str = "usuario";

/// Módulos del proyecto, por orden de creación.
#[utoipa::path(get, path = "/api/projects/{project_id}/modules", tag = TAG,
    responses((status = 200, body = ModuleList), (status = 404, body = ErrorBody)))]
pub async fn list_modules(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<ModuleList>> {
    let r = s
        .modules
        .clone()
        .list_modules(mem::ListModulesRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(ModuleList {
        modules: r.modules.into_iter().map(Into::into).collect(),
        commit: None,
    }))
}

/// Crea uno o varios módulos en un solo commit.
///
/// - A mano: nombre y tipo; la carpeta empieza vacía.
/// - Desde un análisis (`analysis_id`): cada módulo indica el `source_path`
///   de la propuesta que confirma. Su carpeta empieza con una copia de esa
///   carpeta de `legacy/` y su plan es el que propuso el análisis. Después
///   se encola un análisis de cada módulo para tener su grafo.
#[utoipa::path(post, path = "/api/projects/{project_id}/modules", tag = TAG,
    request_body = ModulesIn,
    responses((status = 201, body = ModuleList), (status = 400, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn create_modules(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<ModulesIn>,
) -> ApiResult<(StatusCode, Json<ModuleList>)> {
    // Propuestas del análisis, por carpeta de origen.
    let analysis_id = body.analysis_id.clone().unwrap_or_default();
    let mut proposals = Vec::new();
    if !analysis_id.is_empty() {
        let a = s
            .analyzer
            .clone()
            .get_analysis(an::GetAnalysisRequest {
                analysis_id: analysis_id.clone(),
            })
            .await?
            .into_inner();
        if a.project_id != project_id {
            return Err(ApiError::bad_request("el análisis no es de este proyecto"));
        }
        let result = a.result.as_ref().map(struct_to_json).unwrap_or_default();
        proposals = result["proposed_modules"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if proposals.is_empty() {
            return Err(ApiError::bad_request(
                "el análisis no ha terminado o no propone módulos",
            ));
        }
    }

    let mut modules = Vec::with_capacity(body.modules.len());
    for m in body.modules {
        let kind = kind_to_proto(&m.kind)
            .ok_or_else(|| ApiError::bad_request("kind debe ser frontend, api o service"))?;
        let mut new = mem::NewModule {
            name: m.name,
            kind: kind as i32,
            plan_markdown: m.plan_markdown.unwrap_or_default(),
            from_project_plan: m.from_project_plan,
            ..Default::default()
        };
        let source = m.source_path.unwrap_or_default();
        if !source.is_empty() {
            if analysis_id.is_empty() {
                // Solo el plan anterior a los módulos puede partir de legacy/ sin análisis.
                if !new.from_project_plan {
                    return Err(ApiError::bad_request(
                        "source_path necesita el analysis_id que propuso el módulo",
                    ));
                }
            } else {
                let p = proposals
                    .iter()
                    .find(|p| p["source_path"] == source.as_str())
                    .ok_or_else(|| {
                        ApiError::bad_request(format!("el análisis no propone {source}"))
                    })?;
                if new.plan_markdown.is_empty() {
                    new.plan_markdown = p["plan_markdown"].as_str().unwrap_or_default().to_owned();
                }
                new.analysis = json_to_struct(&p["analysis"]);
                new.analysis_id = analysis_id.clone();
            }
            new.source_path = source;
        }
        modules.push(new);
    }

    let r = s
        .modules
        .clone()
        .create_modules(mem::CreateModulesRequest {
            project_id: project_id.clone(),
            modules,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();

    // El grafo de símbolos de cada módulo copiado sale de analizar su carpeta.
    // Si no se puede encolar, el módulo ya está creado: se puede analizar después.
    for m in r.modules.iter().filter(|m| !m.source_path.is_empty()) {
        if let Err(e) = s
            .analyzer
            .clone()
            .start_analysis(an::StartAnalysisRequest {
                project_id: project_id.clone(),
                requested_by: USER.into(),
                path: m.path.clone(),
            })
            .await
        {
            tracing::warn!(module = %m.name, error = %e.message(), "no se pudo encolar el análisis del módulo");
        }
    }
    Ok((
        StatusCode::CREATED,
        Json(ModuleList {
            modules: r.modules.into_iter().map(Into::into).collect(),
            commit: Some(r.commit),
        }),
    ))
}

#[utoipa::path(get, path = "/api/modules/{module_id}", tag = TAG,
    responses((status = 200, body = Module), (status = 404, body = ErrorBody)))]
pub async fn get_module(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<Module>> {
    let m = s
        .modules
        .clone()
        .get_module(mem::GetModuleRequest { module_id })
        .await?
        .into_inner();
    Ok(Json(m.into()))
}

/// Cambia el tipo o el plan del módulo. El nombre no cambia: es su carpeta.
#[utoipa::path(patch, path = "/api/modules/{module_id}", tag = TAG, request_body = ModulePatch,
    responses((status = 200, body = Module), (status = 400, body = ErrorBody)))]
pub async fn update_module(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
    Json(body): Json<ModulePatch>,
) -> ApiResult<Json<Module>> {
    let kind = match &body.kind {
        Some(k) => Some(
            kind_to_proto(k)
                .ok_or_else(|| ApiError::bad_request("kind debe ser frontend, api o service"))?
                as i32,
        ),
        None => None,
    };
    let m = s
        .modules
        .clone()
        .update_module(mem::UpdateModuleRequest {
            module_id,
            kind,
            plan_markdown: body.plan_markdown,
            analysis: None,
        })
        .await?
        .into_inner();
    Ok(Json(m.into()))
}

/// Borra el módulo y su carpeta, en un commit (se puede deshacer con un rollback).
#[utoipa::path(delete, path = "/api/modules/{module_id}", tag = TAG,
    responses((status = 204), (status = 404, body = ErrorBody)))]
pub async fn delete_module(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<StatusCode> {
    s.modules
        .clone()
        .delete_module(mem::DeleteModuleRequest {
            module_id,
            requested_by: USER.into(),
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
