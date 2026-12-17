//! Tickets de Jira de las tareas (myfactory-ticket).

use axum::Json;
use axum::extract::{Path, Query, State};
use myfactory_proto::ticket::v1 as tk;
use serde::Deserialize;
use utoipa::IntoParams;

use crate::error::{ApiResult, ErrorBody};
use crate::models::{JiraCheck, TicketList};
use crate::state::AppState;

const TAG: &str = "tickets";

#[derive(Deserialize, IntoParams)]
pub struct TicketsQuery {
    /// Solo los tickets de este plan.
    #[serde(default)]
    plan_id: String,
}

/// Tickets de Jira del proyecto: uno por tarea aprobada, si el proyecto
/// tiene los valores JIRA_*.
#[utoipa::path(get, path = "/api/projects/{project_id}/tickets", tag = TAG, params(TicketsQuery),
    responses((status = 200, body = TicketList), (status = 400, body = ErrorBody)))]
pub async fn list_tickets(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<TicketsQuery>,
) -> ApiResult<Json<TicketList>> {
    let r = s
        .tickets
        .clone()
        .list_tickets(tk::ListTicketsRequest {
            project_id,
            plan_id: q.plan_id,
        })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

/// Comprueba los valores JIRA_* contra Jira, sin cambiar nada.
#[utoipa::path(post, path = "/api/projects/{project_id}/tickets/check", tag = TAG,
    responses((status = 200, body = JiraCheck)))]
pub async fn check_jira(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<JiraCheck>> {
    let r = s
        .tickets
        .clone()
        .check_jira(tk::CheckJiraRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(JiraCheck {
        ok: r.ok,
        message: r.message,
    }))
}

/// Comprueba el token de GitHub del proyecto (valor GITHUB_TOKEN): de quién
/// es y si puede subir cambios y lanzar las actions.
#[utoipa::path(post, path = "/api/projects/{project_id}/tickets/github/test", tag = TAG,
    responses((status = 200, body = JiraCheck)))]
pub async fn test_github(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<JiraCheck>> {
    let r = s
        .tickets
        .clone()
        .test_github(tk::TestTelegramRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(JiraCheck {
        ok: r.ok,
        message: r.message,
    }))
}

/// Envía un mensaje de prueba al grupo de Telegram del proyecto (valores
/// TELEGRAM_BOT_TOKEN y TELEGRAM_CHAT_ID).
#[utoipa::path(post, path = "/api/projects/{project_id}/tickets/telegram/test", tag = TAG,
    responses((status = 200, body = JiraCheck)))]
pub async fn test_telegram(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<JiraCheck>> {
    let r = s
        .tickets
        .clone()
        .test_telegram(tk::TestTelegramRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(JiraCheck {
        ok: r.ok,
        message: r.message,
    }))
}
