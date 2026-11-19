//! Logs de los módulos (myfactory-logs): consulta, recorrido de un
//! trackingId, en vivo por SSE y recogida de lo desplegado.

use std::convert::Infallible;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::Stream;
use myfactory_proto::logs::v1 as logs;
use serde::Deserialize;
use tokio_stream::StreamExt;
use utoipa::IntoParams;

use crate::error::{ApiResult, ErrorBody};
use crate::models::{Flow, LogCollection, LogLine, LogPage, SetLogCollection};
use crate::state::AppState;

const TAG: &str = "logs";

#[derive(Deserialize, IntoParams)]
pub struct LogsQuery {
    #[serde(default)]
    module_id: String,
    /// validation o deploy.
    #[serde(default)]
    source: String,
    /// Id de la validación.
    #[serde(default)]
    source_id: String,
    #[serde(default)]
    tracking_id: String,
    /// error, warn, info, debug o trace (y los más graves).
    #[serde(default)]
    min_level: String,
    /// En el mensaje o en los campos.
    #[serde(default)]
    text: String,
    #[serde(default)]
    before_id: i64,
    page_size: Option<i32>,
}

fn source(s: &str) -> i32 {
    match s {
        "validation" => logs::LogSource::Validation as i32,
        "deploy" => logs::LogSource::Deploy as i32,
        _ => logs::LogSource::Unspecified as i32,
    }
}

/// Líneas de log del proyecto, de la más reciente a la más antigua.
#[utoipa::path(get, path = "/api/projects/{project_id}/logs", tag = TAG, params(LogsQuery),
    responses((status = 200, body = LogPage)))]
pub async fn list_logs(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<LogsQuery>,
) -> ApiResult<Json<LogPage>> {
    let r = s
        .logs
        .clone()
        .query_logs(logs::QueryLogsRequest {
            project_id,
            module_id: q.module_id,
            source: source(&q.source),
            source_id: q.source_id,
            tracking_id: q.tracking_id,
            min_level: q.min_level,
            text: q.text,
            before_id: q.before_id.max(0),
            page_size: q.page_size.unwrap_or(200).clamp(1, 1000),
            ..Default::default()
        })
        .await?
        .into_inner();
    Ok(Json(LogPage {
        lines: r.lines.into_iter().map(Into::into).collect(),
        next_before_id: (r.next_before_id > 0).then_some(r.next_before_id),
    }))
}

/// El recorrido de un trackingId por todos los módulos del proyecto.
#[utoipa::path(get, path = "/api/projects/{project_id}/flows/{tracking_id}", tag = TAG,
    responses((status = 200, body = Flow), (status = 400, body = ErrorBody)))]
pub async fn get_flow(
    State(s): State<AppState>,
    Path((project_id, tracking_id)): Path<(String, String)>,
) -> ApiResult<Json<Flow>> {
    let f = s
        .logs
        .clone()
        .get_flow(logs::GetFlowRequest {
            project_id,
            tracking_id,
        })
        .await?
        .into_inner();
    Ok(Json(f.into()))
}

#[derive(Deserialize, IntoParams)]
pub struct TailQuery {
    #[serde(default)]
    module_id: String,
    #[serde(default)]
    tracking_id: String,
}

/// Líneas nuevas en vivo (eventos `log`).
#[utoipa::path(get, path = "/api/projects/{project_id}/logs/events", tag = TAG, params(TailQuery),
    responses((status = 200, content_type = "text/event-stream", description = "Eventos log")))]
pub async fn log_events(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<TailQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let after_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let mut lines = s
        .logs
        .clone()
        .tail_logs(logs::TailLogsRequest {
            project_id,
            module_id: q.module_id,
            tracking_id: q.tracking_id,
            after_id,
        })
        .await?
        .into_inner();
    let stream = async_stream::stream! {
        yield Ok(Event::default().retry(std::time::Duration::from_secs(3)).comment("conectado"));
        while let Some(item) = lines.next().await {
            match item {
                Ok(l) => {
                    let id = l.id;
                    let data = serde_json::to_string(&LogLine::from(l)).unwrap_or_default();
                    yield Ok(Event::default().id(id.to_string()).event("log").data(data));
                }
                Err(status) => {
                    let data = serde_json::json!({"detail": status.message()}).to_string();
                    yield Ok(Event::default().event("error").data(data));
                    break;
                }
            }
        }
    };
    let stream: std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        Box::pin(stream);
    Ok(Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(s.config.sse_keep_alive)
                .text("ping"),
        )
        .into_response())
}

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

/// Si se traen los logs del módulo desplegado (por Ship, cada 30 s).
#[utoipa::path(get, path = "/api/modules/{module_id}/logs/collection", tag = TAG,
    responses((status = 200, body = LogCollection), (status = 404, body = ErrorBody)))]
pub async fn get_log_collection(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<LogCollection>> {
    let project_id = project_of(&s, &module_id).await?;
    let list = s
        .logs
        .clone()
        .list_collections(logs::ListCollectionsRequest { project_id })
        .await?
        .into_inner()
        .collections;
    Ok(Json(
        list.into_iter()
            .find(|c| c.module_id == module_id)
            .map(Into::into)
            .unwrap_or(LogCollection {
                module_id,
                enabled: false,
                last_ts: None,
                last_fetch: None,
                last_error: String::new(),
            }),
    ))
}

/// Activa o para la recogida de los logs del módulo desplegado.
#[utoipa::path(put, path = "/api/modules/{module_id}/logs/collection", tag = TAG,
    request_body = SetLogCollection,
    responses((status = 200, body = LogCollection), (status = 404, body = ErrorBody)))]
pub async fn set_log_collection(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
    Json(body): Json<SetLogCollection>,
) -> ApiResult<Json<LogCollection>> {
    let project_id = project_of(&s, &module_id).await?;
    let c = s
        .logs
        .clone()
        .set_collection(logs::SetCollectionRequest {
            project_id,
            module_id,
            enabled: body.enabled,
        })
        .await?
        .into_inner();
    Ok(Json(c.into()))
}
