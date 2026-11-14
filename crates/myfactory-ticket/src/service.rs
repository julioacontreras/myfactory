//! Servicio gRPC `TicketService`.

use std::sync::Arc;

use myfactory_proto::ticket::v1::{
    CheckJiraRequest, CheckJiraResponse, ListTicketsRequest, ListTicketsResponse,
    ticket_service_server::TicketService,
};
use tonic::{Request, Response, Status};
use uuid::Uuid;

use crate::jira::JiraError;
use crate::{Ctx, store, worker};

pub struct Tickets {
    pub ctx: Arc<Ctx>,
}

fn uuid(value: &str, field: &str) -> Result<Uuid, Status> {
    Uuid::parse_str(value)
        .map_err(|_| Status::invalid_argument(format!("{field} no es un UUID válido")))
}

fn db(e: sqlx::Error) -> Status {
    tracing::error!(error = %e, "error de Postgres");
    Status::internal("error de base de datos")
}

#[tonic::async_trait]
impl TicketService for Tickets {
    async fn list_tickets(
        &self,
        request: Request<ListTicketsRequest>,
    ) -> Result<Response<ListTicketsResponse>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let plan_id = if req.plan_id.is_empty() {
            None
        } else {
            Some(uuid(&req.plan_id, "plan_id")?)
        };
        let rows = store::list(&self.ctx.pool, project_id, plan_id)
            .await
            .map_err(db)?;
        let (pending, last_error) = store::health(&self.ctx.pool, project_id)
            .await
            .map_err(db)?;
        // Configurado: hay valores JIRA_* (aunque estén mal: el error se ve aparte).
        let configured = !matches!(worker::config(&self.ctx, project_id).await, Ok(None));
        Ok(Response::new(ListTicketsResponse {
            tickets: rows.iter().map(store::TicketRow::to_proto).collect(),
            configured,
            pending_actions: pending as i32,
            last_error,
        }))
    }

    async fn check_jira(
        &self,
        request: Request<CheckJiraRequest>,
    ) -> Result<Response<CheckJiraResponse>, Status> {
        let project_id = uuid(&request.get_ref().project_id, "project_id")?;
        let answer = match worker::config(&self.ctx, project_id).await {
            Ok(None) => CheckJiraResponse {
                ok: false,
                message: "El proyecto no tiene los valores JIRA_URL, JIRA_EMAIL, JIRA_API_TOKEN y JIRA_PROJECT_KEY".into(),
            },
            Err(JiraError::Permanent(e) | JiraError::Retry(e)) => CheckJiraResponse {
                ok: false,
                message: e,
            },
            Ok(Some(cfg)) => match self.ctx.jira.check(&cfg).await {
                Ok((user, project)) => CheckJiraResponse {
                    ok: true,
                    message: format!(
                        "Conectado como {user} al proyecto {project} ({}) de {}",
                        cfg.project_key, cfg.base_url
                    ),
                },
                Err(JiraError::Permanent(e) | JiraError::Retry(e)) => CheckJiraResponse {
                    ok: false,
                    message: e,
                },
            },
        };
        Ok(Response::new(answer))
    }
}
