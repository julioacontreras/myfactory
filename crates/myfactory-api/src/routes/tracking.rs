//! Tracking: historial de pasos y progreso en vivo por SSE.
//!
//! El navegador reconecta solo si se corta la conexión y envía
//! `Last-Event-ID`; con él, la suscripción a myfactory-tracking continúa sin
//! perder pasos. Al cerrarse la conexión, se cancela la suscripción gRPC.

use std::convert::Infallible;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::Stream;
use myfactory_proto::tracking::v1 as trk;
use serde::Deserialize;
use tokio_stream::StreamExt;
use utoipa::IntoParams;

use crate::error::ApiResult;
use crate::models::{Step, StepPage};
use crate::state::AppState;

const TAG: &str = "tracking";

#[derive(Deserialize, IntoParams)]
pub struct StepsQuery {
    /// Paginación hacia atrás: pasos con id menor que este.
    #[serde(default)]
    before_id: i64,
    /// Entre 1 y 1000 (por defecto 100).
    page_size: Option<i32>,
    /// Solo los pasos de este módulo.
    #[serde(default)]
    module_id: String,
}

async fn list(s: AppState, project_id: String, q: StepsQuery) -> ApiResult<Json<StepPage>> {
    let r = s
        .tracking
        .clone()
        .list_steps(trk::ListStepsRequest {
            project_id,
            before_id: q.before_id.max(0),
            page_size: q.page_size.unwrap_or(100).clamp(1, 1000),
            module_id: q.module_id,
            ..Default::default()
        })
        .await?
        .into_inner();
    Ok(Json(StepPage {
        steps: r.steps.into_iter().map(Into::into).collect(),
        next_before_id: (r.next_before_id > 0).then_some(r.next_before_id),
    }))
}

#[utoipa::path(get, path = "/api/steps", tag = TAG, params(StepsQuery),
    responses((status = 200, body = StepPage)))]
pub async fn list_all_steps(
    State(s): State<AppState>,
    Query(q): Query<StepsQuery>,
) -> ApiResult<Json<StepPage>> {
    list(s, String::new(), q).await
}

#[utoipa::path(get, path = "/api/projects/{project_id}/steps", tag = TAG, params(StepsQuery),
    responses((status = 200, body = StepPage)))]
pub async fn list_project_steps(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<StepsQuery>,
) -> ApiResult<Json<StepPage>> {
    list(s, project_id, q).await
}

fn last_event_id(headers: &HeaderMap) -> i64 {
    headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

async fn events(s: AppState, project_id: String, after_id: i64) -> ApiResult<Response> {
    let mut steps = s
        .tracking
        .clone()
        .subscribe(trk::SubscribeRequest {
            project_id,
            after_id,
        })
        .await?
        .into_inner();
    let stream = async_stream::stream! {
        // Si se corta, el navegador reintenta a los 3 s.
        yield Ok(Event::default().retry(Duration::from_secs(3)).comment("conectado"));
        while let Some(item) = steps.next().await {
            match item {
                Ok(step) => {
                    let id = step.id;
                    let data = serde_json::to_string(&Step::from(step)).unwrap_or_default();
                    yield Ok(Event::default().id(id.to_string()).event("step").data(data));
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

/// Progreso en vivo de todos los proyectos (eventos `step`).
#[utoipa::path(get, path = "/api/events", tag = TAG,
    responses((status = 200, content_type = "text/event-stream", description = "Eventos step")))]
pub async fn all_events(State(s): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    events(s, String::new(), last_event_id(&headers)).await
}

/// Progreso en vivo de un proyecto (eventos `step`).
#[utoipa::path(get, path = "/api/projects/{project_id}/events", tag = TAG,
    responses((status = 200, content_type = "text/event-stream", description = "Eventos step")))]
pub async fn project_events(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    events(s, project_id, last_event_id(&headers)).await
}
