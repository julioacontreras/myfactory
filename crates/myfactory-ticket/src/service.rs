//! Servicio gRPC `TicketService`.

use std::sync::Arc;

use myfactory_proto::ticket::v1::{
    AppendBoardTaskLogRequest, AppendBoardTaskLogResponse, Board, BoardLogLine, BoardSettings,
    BoardTask, BoardTaskLog, BoardTaskRequest, CheckJiraRequest, CheckJiraResponse,
    ClaimExternalTaskRequest, ClaimExternalTaskResponse, FinishBoardTaskRequest, GetBoardRequest,
    ListBoardTaskLogRequest, ListTicketsRequest, ListTicketsResponse, SetBoardSettingsRequest,
    SyncBoardNowRequest, TestTelegramRequest, TestTelegramResponse,
    ticket_service_server::TicketService,
};
use tonic::{Request, Response, Status};
use uuid::Uuid;

use crate::jira::JiraError;
use crate::{Ctx, board, store, worker};

pub struct Tickets {
    pub ctx: Arc<Ctx>,
}

fn uuid(value: &str, field: &str) -> Result<Uuid, Status> {
    Uuid::parse_str(value)
        .map_err(|_| Status::invalid_argument(format!("{field} no es un UUID válido")))
}

/// Ruta del host para «external»: absoluta, sin `..` ni caracteres de control.
pub fn valid_external_path(p: &str) -> Result<String, String> {
    let p = p.trim().trim_end_matches('/');
    if p.is_empty() {
        return Err("falta la ruta absoluta de la carpeta".into());
    }
    if !p.starts_with('/') {
        return Err("la ruta debe ser absoluta (empezar por /)".into());
    }
    if p.len() > 500 || p.chars().any(char::is_control) {
        return Err("la ruta no es válida".into());
    }
    if p.split('/').any(|c| c == ".." || c == ".") {
        return Err("la ruta no puede tener . ni ..".into());
    }
    Ok(p.to_owned())
}

impl Tickets {
    async fn board(&self, project_id: Uuid) -> Result<Board, Status> {
        let pool = &self.ctx.pool;
        let settings = board::settings(pool, project_id).await.map_err(db)?;
        let tasks = board::list(pool, project_id).await.map_err(db)?;
        let jira_configured = matches!(worker::config(&self.ctx, project_id).await, Ok(Some(_)));
        let s = settings.unwrap_or_default();
        Ok(Board {
            settings: Some(BoardSettings {
                resolve_in: if s.resolve_in.is_empty() {
                    board::INTERNAL.into()
                } else {
                    s.resolve_in.clone()
                },
                external_path: s.external_path.clone(),
                enabled: s.enabled,
            }),
            tasks: tasks.iter().map(board::TaskRow::to_proto).collect(),
            jira_configured,
            last_sync_at: s.last_sync_at.map(|t| prost_types::Timestamp {
                seconds: t.timestamp(),
                nanos: t.timestamp_subsec_nanos() as i32,
            }),
            last_sync_error: s.last_sync_error,
        })
    }

    async fn task(&self, id: &str) -> Result<board::TaskRow, Status> {
        let id = uuid(id, "task_id")?;
        board::get(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("la task no existe"))
    }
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

    async fn test_github(
        &self,
        request: Request<TestTelegramRequest>,
    ) -> Result<Response<TestTelegramResponse>, Status> {
        let project_id = uuid(&request.get_ref().project_id, "project_id")?;
        let fail = |message: String| TestTelegramResponse { ok: false, message };
        let answer = match worker::github_token(&self.ctx, project_id).await {
            Ok(None) => fail(format!(
                "El proyecto no tiene el valor {}",
                crate::github::TOKEN
            )),
            Err(e) => fail(e),
            Ok(Some(token)) => match crate::github::check(&token).await {
                Ok(message) => TestTelegramResponse { ok: true, message },
                Err(e) => fail(e),
            },
        };
        Ok(Response::new(answer))
    }

    async fn test_telegram(
        &self,
        request: Request<TestTelegramRequest>,
    ) -> Result<Response<TestTelegramResponse>, Status> {
        let project_id = uuid(&request.get_ref().project_id, "project_id")?;
        let fail = |message: String| TestTelegramResponse { ok: false, message };
        let answer = match worker::telegram_config(&self.ctx, project_id).await {
            Ok(None) => fail(format!(
                "El proyecto no tiene los valores {} y {}",
                crate::telegram::BOT_TOKEN,
                crate::telegram::CHAT_ID
            )),
            Err(e) => fail(e),
            Ok(Some(cfg)) => match self
                .ctx
                .telegram
                .send(
                    &cfg,
                    "🔔 MyFactory: prueba de conexión. Aquí llegarán las tasks resueltas y bloqueadas.",
                )
                .await
            {
                Ok(()) => TestTelegramResponse {
                    ok: true,
                    message: format!("Mensaje de prueba enviado al grupo {}", cfg.chat_id),
                },
                Err(e) => fail(e),
            },
        };
        Ok(Response::new(answer))
    }

    async fn get_board(
        &self,
        request: Request<GetBoardRequest>,
    ) -> Result<Response<Board>, Status> {
        let project_id = uuid(&request.get_ref().project_id, "project_id")?;
        Ok(Response::new(self.board(project_id).await?))
    }

    async fn set_board_settings(
        &self,
        request: Request<SetBoardSettingsRequest>,
    ) -> Result<Response<Board>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let s = req.settings.unwrap_or_default();
        let path = match s.resolve_in.as_str() {
            board::INTERNAL => s.external_path.trim().to_owned(),
            board::EXTERNAL => {
                valid_external_path(&s.external_path).map_err(Status::invalid_argument)?
            }
            _ => {
                return Err(Status::invalid_argument(
                    "resolve_in debe ser internal o external",
                ));
            }
        };
        let first = board::settings(&self.ctx.pool, project_id)
            .await
            .map_err(db)?
            .is_none();
        board::save_settings(&self.ctx.pool, project_id, &s.resolve_in, &path, true)
            .await
            .map_err(db)?;
        if first {
            // Recién activado: se lee Jira ya.
            board::import_project(&self.ctx, project_id)
                .await
                .map_err(db)?;
        }
        self.ctx.board_wake.notify_one();
        Ok(Response::new(self.board(project_id).await?))
    }

    async fn sync_board_now(
        &self,
        request: Request<SyncBoardNowRequest>,
    ) -> Result<Response<Board>, Status> {
        let project_id = uuid(&request.get_ref().project_id, "project_id")?;
        if board::settings(&self.ctx.pool, project_id)
            .await
            .map_err(db)?
            .is_none()
        {
            return Err(Status::failed_precondition(
                "guarda primero «Resolve in» para activar el tablero",
            ));
        }
        board::import_project(&self.ctx, project_id)
            .await
            .map_err(db)?;
        Ok(Response::new(self.board(project_id).await?))
    }

    async fn requeue_board_task(
        &self,
        request: Request<BoardTaskRequest>,
    ) -> Result<Response<BoardTask>, Status> {
        let t = self.task(&request.get_ref().task_id).await?;
        if !board::requeue(&self.ctx.pool, t.id).await.map_err(db)? {
            return Err(Status::failed_precondition(
                "solo vuelve a To do una task bloqueada",
            ));
        }
        self.ctx.board_wake.notify_one();
        Ok(Response::new(
            self.task(&t.id.to_string()).await?.to_proto(),
        ))
    }

    async fn discard_board_task(
        &self,
        request: Request<BoardTaskRequest>,
    ) -> Result<Response<BoardTask>, Status> {
        let t = self.task(&request.get_ref().task_id).await?;
        if !board::discard(&self.ctx.pool, t.id).await.map_err(db)? {
            return Err(Status::failed_precondition(
                "una task en curso no se puede descartar",
            ));
        }
        Ok(Response::new(
            self.task(&t.id.to_string()).await?.to_proto(),
        ))
    }

    async fn claim_external_task(
        &self,
        request: Request<ClaimExternalTaskRequest>,
    ) -> Result<Response<ClaimExternalTaskResponse>, Status> {
        let runner = request.into_inner().runner;
        let Some(t) = board::claim_external(&self.ctx.pool).await.map_err(db)? else {
            return Ok(Response::new(ClaimExternalTaskResponse::default()));
        };
        tracing::info!(issue = %t.issue_key, runner = %runner, "task external tomada");
        board::started(&self.ctx, &t).await;
        // Con token, el runner sube y despliega con él; sin token, con lo que
        // tenga su equipo.
        let github_token = match worker::github_token(&self.ctx, t.project_id).await {
            Ok(token) => token.unwrap_or_default(),
            Err(e) => {
                let line = format!("No se puede usar el token de GitHub del proyecto: {e}");
                let _ = board::append_log(&self.ctx.pool, t.id, &[line]).await;
                String::new()
            }
        };
        Ok(Response::new(ClaimExternalTaskResponse {
            found: true,
            task: Some(t.to_proto()),
            github_token,
        }))
    }

    async fn heartbeat_board_task(
        &self,
        request: Request<BoardTaskRequest>,
    ) -> Result<Response<BoardTask>, Status> {
        let t = self.task(&request.get_ref().task_id).await?;
        if !board::heartbeat(&self.ctx.pool, t.id).await.map_err(db)? {
            return Err(Status::failed_precondition("la task ya no está en curso"));
        }
        Ok(Response::new(t.to_proto()))
    }

    async fn append_board_task_log(
        &self,
        request: Request<AppendBoardTaskLogRequest>,
    ) -> Result<Response<AppendBoardTaskLogResponse>, Status> {
        let req = request.into_inner();
        let t = self.task(&req.task_id).await?;
        if req.lines.len() > 500 {
            return Err(Status::invalid_argument("demasiadas líneas de una vez"));
        }
        board::append_log(&self.ctx.pool, t.id, &req.lines)
            .await
            .map_err(db)?;
        Ok(Response::new(AppendBoardTaskLogResponse {}))
    }

    async fn list_board_task_log(
        &self,
        request: Request<ListBoardTaskLogRequest>,
    ) -> Result<Response<BoardTaskLog>, Status> {
        let req = request.into_inner();
        let t = self.task(&req.task_id).await?;
        let lines = board::list_log(&self.ctx.pool, t.id, req.after.max(0))
            .await
            .map_err(db)?;
        Ok(Response::new(BoardTaskLog {
            lines: lines
                .into_iter()
                .map(|(seq, at, text)| BoardLogLine {
                    seq,
                    at: Some(prost_types::Timestamp {
                        seconds: at.timestamp(),
                        nanos: at.timestamp_subsec_nanos() as i32,
                    }),
                    text,
                })
                .collect(),
            column: t.column,
        }))
    }

    async fn finish_board_task(
        &self,
        request: Request<FinishBoardTaskRequest>,
    ) -> Result<Response<BoardTask>, Status> {
        let req = request.into_inner();
        let t = self.task(&req.task_id).await?;
        if t.column != "doing" || t.resolve_in != board::EXTERNAL {
            return Err(Status::failed_precondition(
                "la task no está en curso con el runner",
            ));
        }
        let clip = |s: &str, n: usize| s.chars().take(n).collect::<String>();
        let result = clip(req.result.trim(), 4000);
        let branch = clip(req.branch.trim(), 200);
        let commit = clip(req.commit.trim(), 64);
        // Antes de cerrarla: al cerrarse ya puede reintentarse.
        let ship_pending = req.status == "blocked" && req.ship_pending && !branch.is_empty();
        board::set_ship_pending(&self.ctx.pool, t.id, ship_pending)
            .await
            .map_err(db)?;
        match req.status.as_str() {
            "done" => board::finish(&self.ctx, &t, "done", &result, "", &branch, &commit).await,
            "blocked" => {
                let reason = if result.is_empty() {
                    "Claude Code no pudo terminarla".to_owned()
                } else {
                    result.clone()
                };
                board::finish(&self.ctx, &t, "blocked", "", &reason, &branch, &commit).await
            }
            _ => return Err(Status::invalid_argument("status debe ser done o blocked")),
        }
        .map_err(db)?;
        Ok(Response::new(self.task(&req.task_id).await?.to_proto()))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn external_paths() {
        use super::valid_external_path as v;
        assert_eq!(v("/Users/yo/repo/").unwrap(), "/Users/yo/repo");
        assert!(v("").is_err());
        assert!(v("repo").is_err());
        assert!(v("/Users/yo/../otro").is_err());
        assert!(v("/a/\nb").is_err());
    }
}
