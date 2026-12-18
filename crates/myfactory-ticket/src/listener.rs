//! Escucha myfactory-tracking y convierte los pasos de myfactory-code en
//! acciones con Jira.
//!
//! Guarda el último paso leído: tras un reinicio sigue desde ahí, sin perder
//! ni repetir pasos (cada paso da como mucho una acción de cada tipo).

use std::sync::Arc;
use std::time::Duration;

use myfactory_proto::tracking::v1::{Step, SubscribeRequest};
use tokio_stream::StreamExt;
use uuid::Uuid;

use crate::Ctx;
use crate::store::{self, Kind, NewAction};

/// Servicio cuyos pasos se convierten en acciones.
pub const SOURCE: &str = "myfactory-code";

/// Categorías de estado de Jira.
pub const TODO: &str = "new";
pub const IN_PROGRESS: &str = "indeterminate";
pub const DONE: &str = "done";

/// Acciones que salen de un paso (ninguna si no interesa).
pub fn actions(step: &Step) -> Vec<NewAction> {
    if step.service != SOURCE {
        return Vec::new();
    }
    let (Ok(project_id), Ok(target_id)) = (
        Uuid::parse_str(&step.project_id),
        Uuid::parse_str(&step.job_id),
    ) else {
        return Vec::new();
    };
    let action = |kind: Kind, payload: String| NewAction {
        project_id,
        kind,
        target_id,
        payload,
        step_id: step.id,
    };
    let short = &step.commit[..step.commit.len().min(8)];
    match step.action.as_str() {
        "plan.approved" => vec![action(Kind::CreatePlan, String::new())],
        "task.start" => vec![action(Kind::Transition, IN_PROGRESS.into())],
        "task.integrated" => vec![
            action(
                Kind::Comment,
                if short.is_empty() {
                    format!("MyFactory: task integrated into main.\n\n{}", step.message)
                } else {
                    format!(
                        "MyFactory: task integrated into main (commit {short}).\n\n{}",
                        step.message
                    )
                },
            ),
            action(Kind::Transition, DONE.into()),
        ],
        "task.blocked" => vec![action(
            Kind::Comment,
            format!(
                "MyFactory: the task is blocked and awaits review.\n\n{}",
                step.message
            ),
        )],
        "task.failed" => vec![action(
            Kind::Comment,
            format!("MyFactory: the task failed.\n\n{}", step.message),
        )],
        "task.cancelled" => vec![action(
            Kind::Comment,
            "MyFactory: the task was cancelled.".to_owned(),
        )],
        "task.retry" => vec![
            action(Kind::Transition, TODO.into()),
            action(
                Kind::Comment,
                format!("MyFactory: the task goes back to the queue.\n\n{}", step.message),
            ),
        ],
        _ => Vec::new(),
    }
}

/// Bucle: se suscribe a myfactory-tracking desde el cursor y vuelve a
/// conectar si se corta.
pub async fn run(ctx: Arc<Ctx>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    loop {
        let after = match store::cursor(&ctx.pool).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(error = %e, "could not read the cursor");
                0
            }
        };
        let subscribed = ctx
            .tracking
            .clone()
            .subscribe(SubscribeRequest {
                project_id: String::new(),
                after_id: after,
            })
            .await;
        match subscribed {
            Ok(resp) => {
                let mut stream = resp.into_inner();
                loop {
                    let next = tokio::select! {
                        n = stream.next() => n,
                        _ = shutdown.changed() => return,
                    };
                    match next {
                        Some(Ok(step)) => {
                            if let Err(e) = handle(&ctx, &step).await {
                                // Sin avanzar el cursor: se repetirá al reconectar.
                                tracing::warn!(error = %e, step = step.id, "could not save the action");
                                break;
                            }
                        }
                        Some(Err(s)) => {
                            tracing::warn!(error = %s.message(), "the subscription to myfactory-tracking was cut");
                            break;
                        }
                        None => break,
                    }
                }
            }
            Err(s) => tracing::warn!(error = %s.message(), "myfactory-tracking is not responding"),
        }
        tokio::select! {
            _ = tokio::time::sleep(ctx.config.reconnect_delay) => {}
            _ = shutdown.changed() => return,
        }
    }
}

async fn handle(ctx: &Ctx, step: &Step) -> sqlx::Result<()> {
    let actions = actions(step);
    for a in &actions {
        store::enqueue(&ctx.pool, a).await?;
    }
    store::set_cursor(&ctx.pool, step.id).await?;
    if !actions.is_empty() {
        ctx.wake.notify_one();
    }
    Ok(())
}

pub fn reconnect_default() -> Duration {
    Duration::from_secs(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(action: &str) -> Step {
        Step {
            id: 7,
            project_id: Uuid::new_v4().to_string(),
            service: SOURCE.into(),
            job_id: Uuid::new_v4().to_string(),
            action: action.into(),
            commit: "0123456789abcdef".into(),
            message: "detalle".into(),
            ..Default::default()
        }
    }

    #[test]
    fn steps_to_actions() {
        let kinds = |a: &str| -> Vec<(String, String)> {
            actions(&step(a))
                .into_iter()
                .map(|x| (x.kind.as_str().to_owned(), x.payload))
                .collect()
        };
        assert_eq!(
            kinds("plan.approved"),
            [("create_plan".to_owned(), String::new())]
        );
        assert_eq!(
            kinds("task.start"),
            [("transition".to_owned(), "indeterminate".to_owned())]
        );
        let integrated = kinds("task.integrated");
        assert_eq!(integrated.len(), 2);
        assert!(integrated[0].1.contains("commit 01234567"));
        assert_eq!(integrated[1], ("transition".to_owned(), "done".to_owned()));
        assert!(kinds("task.blocked")[0].1.contains("blocked"));
        let retry = kinds("task.retry");
        assert_eq!(retry[0], ("transition".to_owned(), "new".to_owned()));
        assert!(retry[1].1.contains("back to the queue") && retry[1].1.contains("detalle"));
        assert!(kinds("llm.call").is_empty());
        assert!(kinds("task.review").is_empty());

        // Solo los pasos de myfactory-code, y con ids válidos.
        let mut other = step("task.start");
        other.service = "myfactory-ticket".into();
        assert!(actions(&other).is_empty());
        let mut bad = step("task.start");
        bad.job_id = "no-uuid".into();
        assert!(actions(&bad).is_empty());
    }
}
