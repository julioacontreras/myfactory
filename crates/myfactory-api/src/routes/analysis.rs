//! Análisis del código (myfactory-analyzer) y grafo del proyecto.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use myfactory_proto::analyzer::v1 as an;
use myfactory_proto::memory::v1 as mem;
use serde::Deserialize;
use utoipa::IntoParams;

use crate::error::{ApiResult, ErrorBody};
use crate::models::{Analysis, AnalysisIn, AnalysisList, Graph};
use crate::state::AppState;

const TAG: &str = "analysis";

/// Encola un análisis de una carpeta (una importación de `legacy/` o la de
/// un módulo) en el commit actual. Si esa carpeta ya tiene uno pendiente o
/// en marcha, devuelve ese. El progreso llega por los pasos
/// del proyecto (job_id = id del análisis).
#[utoipa::path(post, path = "/api/projects/{project_id}/analyses", tag = TAG,
    request_body(content = Option<AnalysisIn>),
    responses((status = 202, body = Analysis), (status = 404, body = ErrorBody)))]
pub async fn start_analysis(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    body: Option<Json<AnalysisIn>>,
) -> ApiResult<(StatusCode, Json<Analysis>)> {
    let body = body.map(|b| b.0).unwrap_or_default();
    let a = s
        .analyzer
        .clone()
        .start_analysis(an::StartAnalysisRequest {
            project_id,
            requested_by: body.requested_by,
            path: body.path,
        })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(a.into())))
}

#[derive(Deserialize, IntoParams)]
pub struct ListQuery {
    /// Máximo de análisis (por defecto 20).
    #[serde(default)]
    limit: i32,
}

/// Análisis del proyecto, del más reciente al más antiguo, sin el informe.
#[utoipa::path(get, path = "/api/projects/{project_id}/analyses", tag = TAG, params(ListQuery),
    responses((status = 200, body = AnalysisList)))]
pub async fn list_analyses(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<AnalysisList>> {
    let r = s
        .analyzer
        .clone()
        .list_analyses(an::ListAnalysesRequest {
            project_id,
            page_size: q.limit,
        })
        .await?
        .into_inner();
    Ok(Json(AnalysisList {
        analyses: r.analyses.into_iter().map(Into::into).collect(),
    }))
}

/// Un análisis con su informe.
#[utoipa::path(get, path = "/api/analyses/{analysis_id}", tag = TAG,
    responses((status = 200, body = Analysis), (status = 404, body = ErrorBody)))]
pub async fn get_analysis(
    State(s): State<AppState>,
    Path(analysis_id): Path<String>,
) -> ApiResult<Json<Analysis>> {
    let a = s
        .analyzer
        .clone()
        .get_analysis(an::GetAnalysisRequest { analysis_id })
        .await?
        .into_inner();
    Ok(Json(a.into()))
}

/// Informe de auditoría en PDF de un análisis.
#[utoipa::path(get, path = "/api/analyses/{analysis_id}/report.pdf", tag = TAG,
    responses((status = 200, content_type = "application/pdf", body = Vec<u8>),
              (status = 404, body = ErrorBody)))]
pub async fn get_analysis_pdf(
    State(s): State<AppState>,
    Path(analysis_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let r = s
        .analyzer
        .clone()
        .get_analysis_report(an::GetAnalysisReportRequest { analysis_id })
        .await?
        .into_inner();
    // El nombre solo lleva [a-z0-9-.]: lo construye myfactory-analyzer.
    let name: String = r
        .file_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        .collect();
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        r.pdf,
    ))
}

#[derive(Deserialize, IntoParams)]
pub struct GraphQuery {
    /// Carpeta: legacy/<importación> o la de un módulo (por defecto, legacy).
    prefix: Option<String>,
    /// Incluir los símbolos de cada fichero.
    #[serde(default)]
    symbols: bool,
    /// Máximo de nodos (por defecto 500, máximo 5000).
    #[serde(default)]
    max_nodes: i32,
}

/// Grafo bajo una carpeta: carpetas, ficheros, endpoints, paquetes y
/// (opcionalmente) símbolos, con sus relaciones.
#[utoipa::path(get, path = "/api/projects/{project_id}/graph", tag = TAG, params(GraphQuery),
    responses((status = 200, body = Graph), (status = 404, body = ErrorBody)))]
pub async fn get_graph(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<GraphQuery>,
) -> ApiResult<Json<Graph>> {
    let g = s
        .graph
        .clone()
        .get_graph(mem::GetGraphRequest {
            project_id,
            prefix: q.prefix.unwrap_or_else(|| "legacy".into()),
            include_symbols: q.symbols,
            max_nodes: q.max_nodes,
        })
        .await?
        .into_inner();
    Ok(Json(g.into()))
}
