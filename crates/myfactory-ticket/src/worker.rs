//! Trabajador de la cola: hace las acciones con Jira en orden.
//!
//! - `create_plan`: un ticket por cada tarea aprobada del plan que aún no lo
//!   tiene, con su módulo como etiqueta.
//! - `transition`: mueve la tarjeta a la categoría de estado indicada.
//! - `comment`: comenta en el ticket de la tarea.
//!
//! Si Jira falla de forma pasajera, la acción se reintenta más tarde y las
//! siguientes del mismo proyecto esperan. Si el proyecto no usa Jira, la
//! acción se descarta.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;

use anyhow::Context;
use myfactory_proto::code::v1::{GetPlanRequest, TaskStatus};
use myfactory_proto::memory::v1::{GetSecretRequest, ListValuesRequest};
use myfactory_proto::tracking::v1::StepStatus;
use uuid::Uuid;

use crate::jira::{self, Config, JiraError, NewIssue};
use crate::store::{self, Action, Kind, TicketRow};
use crate::{Ctx, tracker};

pub async fn run(ctx: Arc<Ctx>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    loop {
        match store::next(&ctx.pool).await {
            Ok(Some(a)) => {
                process(&ctx, a).await;
                continue;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "could not read the queue"),
        }
        tokio::select! {
            _ = ctx.wake.notified() => {}
            _ = tokio::time::sleep(ctx.config.poll_interval) => {}
            _ = shutdown.changed() => return,
        }
    }
}

/// Resultado de una acción.
enum Outcome {
    Done,
    /// El proyecto no usa Jira, o la tarea no tiene ticket.
    Skipped,
}

async fn process(ctx: &Arc<Ctx>, a: Action) {
    let result = execute(ctx, &a).await;
    let saved = match result {
        Ok(Outcome::Done) => store::finish(&ctx.pool, a.id, "done", "").await,
        Ok(Outcome::Skipped) => store::finish(&ctx.pool, a.id, "skipped", "").await,
        Err(JiraError::Retry(e)) => {
            tracing::warn!(action = a.id, error = %e, "Jira failed; it will be retried");
            match store::retry_later(&ctx.pool, &a, &e).await {
                Ok(true) => Ok(()),
                Ok(false) => {
                    failed_step(ctx, &a, &e).await;
                    Ok(())
                }
                Err(db) => Err(db),
            }
        }
        Err(JiraError::Permanent(e)) => {
            failed_step(ctx, &a, &e).await;
            store::finish(&ctx.pool, a.id, "failed", &e).await
        }
    };
    if let Err(e) = saved {
        tracing::error!(error = %e, "could not save the action result");
    }
}

async fn failed_step(ctx: &Ctx, a: &Action, error: &str) {
    tracker::record_best_effort(
        &ctx.tracker,
        tracker::step(
            &a.project_id.to_string(),
            &a.target_id.to_string(),
            "ticket.failed",
            StepStatus::Failed,
            format!("Jira: {error}"),
        ),
    )
    .await;
}

fn retry<E: std::fmt::Display>(what: &str) -> impl FnOnce(E) -> JiraError + '_ {
    move |e| JiraError::Retry(format!("{what}: {e}"))
}

async fn execute(ctx: &Arc<Ctx>, a: &Action) -> Result<Outcome, JiraError> {
    let Some(cfg) = config(ctx, a.project_id).await? else {
        return Ok(Outcome::Skipped);
    };
    match a.kind {
        Kind::CreatePlan => {
            // Plan creado por el tablero: ya tiene su issue en Jira.
            if crate::board::is_board_plan(&ctx.pool, a.target_id)
                .await
                .map_err(retry("database"))?
            {
                return Ok(Outcome::Skipped);
            }
            create_plan(ctx, a, &cfg).await
        }
        Kind::Transition | Kind::Comment => {
            let Some(t) = store::ticket(&ctx.pool, a.target_id)
                .await
                .map_err(retry("database"))?
                .filter(|t| t.state == "created")
            else {
                return Ok(Outcome::Skipped);
            };
            let r = if a.kind == Kind::Transition {
                ctx.jira
                    .move_to(&cfg, &t.issue_key, &a.payload)
                    .await
                    .map(|_| ())
            } else {
                ctx.jira.comment(&cfg, &t.issue_key, &a.payload).await
            };
            if let Err(JiraError::Permanent(e)) = &r {
                let _ = store::set_ticket_error(&ctx.pool, t.task_id, e).await;
            }
            if r.is_ok() && a.kind == Kind::Transition {
                // La categoría la ha puesto MyFactory: no es un cambio de una
                // persona. Solo una tarea integrada va a «hecho», y una
                // integrada ya no se sigue.
                store::set_category(&ctx.pool, t.task_id, &a.payload)
                    .await
                    .map_err(retry("database"))?;
                if a.payload == crate::listener::DONE {
                    store::stop_watching(&ctx.pool, t.task_id, None)
                        .await
                        .map_err(retry("database"))?;
                }
            }
            r.map(|_| Outcome::Done)
        }
    }
}

/// Un ticket por tarea aprobada que todavía no lo tiene.
async fn create_plan(ctx: &Arc<Ctx>, a: &Action, cfg: &Config) -> Result<Outcome, JiraError> {
    let plan = ctx
        .code
        .clone()
        .get_plan(GetPlanRequest {
            plan_id: a.target_id.to_string(),
        })
        .await
        .map_err(|s| match s.code() {
            tonic::Code::NotFound => JiraError::Permanent("the plan no longer exists".into()),
            _ => JiraError::Retry(format!("myfactory-code: {}", s.message())),
        })?
        .into_inner();
    let module = if plan.module_name.is_empty() {
        None
    } else {
        Some(plan.module_name.clone())
    };
    let module_id = Uuid::parse_str(&plan.module_id).ok();
    for task in plan.tasks.iter().filter(|t| {
        !matches!(
            t.status(),
            TaskStatus::Proposed | TaskStatus::Skipped | TaskStatus::Unspecified
        )
    }) {
        let Ok(task_id) = Uuid::parse_str(&task.id) else {
            continue;
        };
        if store::ticket(&ctx.pool, task_id)
            .await
            .map_err(retry("database"))?
            .is_some_and(|t| t.state == "created")
        {
            continue;
        }
        let mut labels = vec!["myfactory".to_owned()];
        if let Some(m) = &module {
            labels.push(jira::label(m));
        }
        // Cambio pedido con un prompt: el ticket dice de dónde sale.
        let request = plan.request.trim();
        if !request.is_empty() {
            labels.push("myfactory-cambio".to_owned());
        }
        let issue = NewIssue {
            summary: match &module {
                Some(m) => format!("[{m}] {}", task.title),
                None => task.title.clone(),
            },
            description: if request.is_empty() {
                task.description.clone()
            } else {
                format!("Requested change: {request}\n\n{}", task.description)
            },
            acceptance: task.acceptance_criteria.clone(),
            files: task.files.clone(),
            labels,
            footer: format!(
                "Created by MyFactory{} · plan task {} · complexity {}",
                module
                    .as_ref()
                    .map(|m| format!(" · module {m}"))
                    .unwrap_or_default(),
                task.seq,
                task.complexity
            ),
        };
        let mut row = TicketRow {
            task_id,
            project_id: a.project_id,
            plan_id: a.target_id,
            module_id,
            issue_key: String::new(),
            url: String::new(),
            state: "pending".into(),
            error: String::new(),
            category: crate::listener::TODO.into(),
            updated_at: chrono::Utc::now(),
        };
        match ctx.jira.create_issue(cfg, &issue).await {
            Ok(key) => {
                row.url = jira::issue_url(cfg, &key);
                row.issue_key = key;
                row.state = "created".into();
                store::save_ticket(&ctx.pool, &row)
                    .await
                    .map_err(retry("database"))?;
                let mut step = tracker::step(
                    &a.project_id.to_string(),
                    &task.id,
                    "ticket.created",
                    StepStatus::Succeeded,
                    format!("Ticket {} created for task {}", row.issue_key, task.seq),
                );
                step.module_id = plan.module_id.clone();
                step.details = myfactory_rpc::json::json_to_struct(&serde_json::json!({
                    "issue_key": row.issue_key, "url": row.url,
                }));
                tracker::record_best_effort(&ctx.tracker, step).await;
            }
            Err(JiraError::Permanent(e)) => {
                // Esta tarea se queda sin ticket; las demás siguen.
                row.state = "failed".into();
                row.error = e.clone();
                store::save_ticket(&ctx.pool, &row)
                    .await
                    .map_err(retry("database"))?;
                // Si fallan las credenciales o el proyecto, fallarán todas: se para.
                if e.contains("credentials") || e.contains("permission") || e.contains("does not exist") {
                    return Err(JiraError::Permanent(e));
                }
            }
            Err(retryable) => return Err(retryable),
        }
    }
    Ok(Outcome::Done)
}

/// Configuración de Jira del proyecto (`None` si no usa Jira).
pub async fn config(ctx: &Ctx, project_id: Uuid) -> Result<Option<Config>, JiraError> {
    let values = jira_values(ctx, project_id).await?;
    jira::config(&values).map_err(JiraError::Permanent)
}

/// Valores JIRA_* en claro. El token debe ser secreto.
async fn jira_values(ctx: &Ctx, project_id: Uuid) -> Result<BTreeMap<String, String>, JiraError> {
    project_values(ctx, project_id, "JIRA_", jira::TOKEN, "the Jira token").await
}

/// Configuración de Telegram del proyecto (`None` si no la tiene).
pub async fn telegram_config(
    ctx: &Ctx,
    project_id: Uuid,
) -> Result<Option<crate::telegram::Config>, String> {
    use crate::telegram;
    let values = project_values(
        ctx,
        project_id,
        "TELEGRAM_",
        telegram::BOT_TOKEN,
        "the Telegram token",
    )
    .await
    .map_err(|e| e.to_string())?;
    telegram::config(&values)
}

/// Token de GitHub del proyecto (`None` si no lo tiene).
pub async fn github_token(ctx: &Ctx, project_id: Uuid) -> Result<Option<String>, String> {
    use crate::github;
    let values = project_values(
        ctx,
        project_id,
        "GITHUB_",
        github::TOKEN,
        "the GitHub token",
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(values
        .get(github::TOKEN)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty()))
}

/// Valores del proyecto que empiezan por `prefix`, en claro. `secret_name`
/// debe guardarse como secreto.
async fn project_values(
    ctx: &Ctx,
    project_id: Uuid,
    prefix: &str,
    secret_name: &str,
    what: &str,
) -> Result<BTreeMap<String, String>, JiraError> {
    let project = project_id.to_string();
    let list = ctx
        .memory
        .values
        .clone()
        .list_values(ListValuesRequest {
            module_id: String::new(),
            project_id: project.clone(),
        })
        .await
        .map_err(|s| match s.code() {
            tonic::Code::NotFound => JiraError::Permanent("the project no longer exists".into()),
            _ => JiraError::Retry(format!("myfactory-memory: {}", s.message())),
        })?
        .into_inner()
        .values;
    let mut out = BTreeMap::new();
    for v in list.into_iter().filter(|v| v.name.starts_with(prefix)) {
        if v.name == secret_name && !v.is_secret {
            return Err(JiraError::Permanent(format!(
                "{secret_name} debe guardarse como secreto (Settings → Valores)"
            )));
        }
        let value = if v.is_secret {
            let identity = ctx.identity.as_ref().ok_or_else(|| {
                JiraError::Permanent(format!(
                    "myfactory-ticket does not have the age private key (AGE_PRIVATE_KEY_FILE): it cannot decrypt {what}"
                ))
            })?;
            let sealed = ctx
                .memory
                .values
                .clone()
                .get_secret(GetSecretRequest {
                    module_id: String::new(),
                    project_id: project.clone(),
                    name: v.name.clone(),
                    requested_by: tracker::SERVICE.to_owned(),
                })
                .await
                .map_err(|s| JiraError::Retry(format!("myfactory-memory: {}", s.message())))?
                .into_inner()
                .ciphertext;
            decrypt(identity, &sealed)
                .map_err(|e| JiraError::Permanent(format!("{}: {e:#}", v.name)))?
        } else {
            v.plain_value.unwrap_or_default()
        };
        out.insert(v.name, value);
    }
    Ok(out)
}

/// Descifra un valor cifrado con age (binario o en texto ASCII).
pub fn decrypt(identity: &age::x25519::Identity, sealed: &[u8]) -> anyhow::Result<String> {
    let decryptor = age::Decryptor::new(age::armor::ArmoredReader::new(sealed))
        .context("the secret is not in age format")?;
    let mut reader = decryptor
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .context("could not decrypt the secret with the MyFactory private key")?;
    let mut out = Vec::new();
    reader.read_to_end(&mut out)?;
    String::from_utf8(out).context("the secret is not text")
}
