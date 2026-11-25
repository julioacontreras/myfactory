//! Sincronización desde Jira: los cambios de estado que hace una persona en
//! Jira llegan a myfactory-code.
//!
//! Cada minuto lee en Jira la categoría de estado de los tickets que se
//! siguen y la compara con la última que conoce MyFactory (la que puso él o la
//! última que leyó). Si no coincide, la ha cambiado una persona:
//!
//! - A «por hacer» (`new`) una tarea bloqueada, fallida o cancelada: se
//!   reintenta (`RetryTask`).
//! - A «hecho» (`done`) una tarea en cola o en marcha, o el ticket borrado: se
//!   cancela (`CancelTask`).
//! - Cualquier otro cambio solo se apunta.
//!
//! No se miran los tickets con acciones pendientes: MyFactory está a punto de
//! moverlos. Si Jira no devuelve ninguno de los tickets de un proyecto, se
//! entiende que falla el acceso y no se toca nada.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use myfactory_proto::code::v1::{
    CancelTaskRequest, GetPlanRequest, Plan, RetryTaskRequest, TaskStatus,
};
use myfactory_proto::tracking::v1::StepStatus;
use uuid::Uuid;

use crate::jira::{BULK_MAX, JiraError};
use crate::listener::{DONE, IN_PROGRESS, TODO};
use crate::store::{self, TicketRow};
use crate::{Ctx, tracker, worker};

/// Lo que ha pasado con un ticket en Jira.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Pasó a otra categoría de estado.
    Moved(String),
    Deleted,
}

/// Lo que se hace con la tarea.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reaction {
    Retry,
    Cancel,
    Nothing,
}

/// Qué hacer con una tarea en el estado `status` ante un cambio en Jira.
pub fn reaction(change: &Change, status: TaskStatus) -> Reaction {
    use TaskStatus::*;
    match change {
        Change::Moved(c) if c == TODO => match status {
            Blocked | Failed | Cancelled => Reaction::Retry,
            _ => Reaction::Nothing,
        },
        Change::Moved(c) if c != DONE => Reaction::Nothing,
        // A «hecho» o borrado: ya no hace falta.
        _ => match status {
            Queued | Running | Verifying => Reaction::Cancel,
            _ => Reaction::Nothing,
        },
    }
}

fn category_name(c: &str) -> &str {
    match c {
        TODO => "«por hacer»",
        IN_PROGRESS => "«en curso»",
        DONE => "«hecho»",
        other => other,
    }
}

pub async fn run(ctx: Arc<Ctx>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _ = tokio::time::sleep(ctx.config.sync_interval) => {}
            _ = shutdown.changed() => return,
        }
        if let Err(e) = sync_once(&ctx).await {
            tracing::warn!(error = %e, "no se pudo sincronizar desde Jira");
        }
    }
}

/// Una vuelta por todos los proyectos con tickets que se siguen.
pub async fn sync_once(ctx: &Ctx) -> sqlx::Result<()> {
    let rows = store::watched(&ctx.pool).await?;
    let mut by_project: BTreeMap<Uuid, Vec<TicketRow>> = BTreeMap::new();
    for t in rows {
        by_project.entry(t.project_id).or_default().push(t);
    }
    for (project_id, tickets) in by_project {
        if let Err(e) = sync_project(ctx, project_id, &tickets).await {
            tracing::warn!(project = %project_id, error = %e, "no se pudo leer Jira");
        }
    }
    Ok(())
}

async fn sync_project(ctx: &Ctx, project_id: Uuid, tickets: &[TicketRow]) -> Result<(), JiraError> {
    let Some(cfg) = worker::config(ctx, project_id).await? else {
        return Ok(());
    };
    let mut found = BTreeMap::new();
    for chunk in tickets.chunks(BULK_MAX) {
        let keys: Vec<String> = chunk.iter().map(|t| t.issue_key.clone()).collect();
        found.extend(ctx.jira.statuses(&cfg, &keys).await?);
    }
    if found.is_empty() {
        // Ni uno: lo más probable es que falle el acceso, no que se hayan
        // borrado todos.
        return Ok(());
    }
    let mut plans: HashMap<Uuid, Option<Plan>> = HashMap::new();
    for t in tickets {
        let change = match found.get(&t.issue_key) {
            Some(c) if *c == t.category => continue,
            Some(c) => Change::Moved(c.clone()),
            None => {
                if ctx.jira.exists(&cfg, &t.issue_key).await? {
                    continue;
                }
                Change::Deleted
            }
        };
        if let Err(e) = apply(ctx, t, &change, &mut plans).await {
            // Sin apuntar el cambio: se repite en la siguiente vuelta.
            tracing::warn!(ticket = %t.issue_key, error = %e, "no se pudo aplicar el cambio de Jira");
        }
    }
    Ok(())
}

/// Lleva a myfactory-code un cambio hecho en Jira y lo apunta.
async fn apply(
    ctx: &Ctx,
    t: &TicketRow,
    change: &Change,
    plans: &mut HashMap<Uuid, Option<Plan>>,
) -> anyhow::Result<()> {
    if let std::collections::hash_map::Entry::Vacant(e) = plans.entry(t.plan_id) {
        let plan = match ctx
            .code
            .clone()
            .get_plan(GetPlanRequest {
                plan_id: t.plan_id.to_string(),
            })
            .await
        {
            Ok(p) => Some(p.into_inner()),
            Err(s) if s.code() == tonic::Code::NotFound => None,
            Err(s) => anyhow::bail!("myfactory-code: {}", s.message()),
        };
        e.insert(plan);
    }
    let task_id = t.task_id.to_string();
    let Some(plan) = plans.get(&t.plan_id).and_then(Option::as_ref) else {
        store::stop_watching(&ctx.pool, t.task_id, None).await?;
        return Ok(());
    };
    let Some(task) = plan.tasks.iter().find(|x| x.id == task_id) else {
        store::stop_watching(&ctx.pool, t.task_id, None).await?;
        return Ok(());
    };

    let by = format!("Jira ({})", t.issue_key);
    let what = match change {
        Change::Moved(c) => format!("{} pasó a {} en Jira", t.issue_key, category_name(c)),
        Change::Deleted => format!("{} se borró en Jira", t.issue_key),
    };
    let reaction = reaction(change, task.status());
    let done = match reaction {
        Reaction::Retry => ctx
            .code
            .clone()
            .retry_task(RetryTaskRequest {
                task_id: task_id.clone(),
                requested_by: by,
                max_cycles: 0,
            })
            .await
            .map(|_| ()),
        Reaction::Cancel => ctx
            .code
            .clone()
            .cancel_task(CancelTaskRequest {
                task_id: task_id.clone(),
                requested_by: by,
            })
            .await
            .map(|_| ()),
        Reaction::Nothing => Ok(()),
    };
    let outcome = match (&done, reaction) {
        (Ok(()), Reaction::Retry) => format!("{what}: la tarea {} se reintenta", task.seq),
        (Ok(()), Reaction::Cancel) => format!("{what}: la tarea {} se cancela", task.seq),
        (Ok(()), Reaction::Nothing) => format!("{what}: la tarea {} sigue igual", task.seq),
        // Otro la cambió antes (p. ej. ya terminó): no se repite.
        (Err(s), _) if s.code() == tonic::Code::FailedPrecondition => {
            format!(
                "{what}: la tarea {} sigue igual ({})",
                task.seq,
                s.message()
            )
        }
        (Err(s), _) => anyhow::bail!("myfactory-code: {}", s.message()),
    };

    match change {
        Change::Moved(c) => store::set_category(&ctx.pool, t.task_id, c).await?,
        Change::Deleted => store::stop_watching(&ctx.pool, t.task_id, Some("deleted")).await?,
    }
    let mut step = tracker::step(
        &t.project_id.to_string(),
        &task_id,
        "jira.changed",
        StepStatus::Progress,
        outcome,
    );
    step.module_id = plan.module_id.clone();
    step.details = myfactory_rpc::json::json_to_struct(&serde_json::json!({
        "issue_key": t.issue_key,
        "category": match change { Change::Moved(c) => c.as_str(), Change::Deleted => "" },
        "deleted": *change == Change::Deleted,
        "reaction": format!("{reaction:?}").to_lowercase(),
    }));
    tracker::record_best_effort(&ctx.tracker, step).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use TaskStatus::*;

    #[test]
    fn reactions() {
        let todo = Change::Moved(TODO.into());
        let done = Change::Moved(DONE.into());
        let doing = Change::Moved(IN_PROGRESS.into());
        for s in [Blocked, Failed, Cancelled] {
            assert_eq!(reaction(&todo, s), Reaction::Retry, "{s:?}");
        }
        for s in [Queued, Running, Integrated] {
            assert_eq!(reaction(&todo, s), Reaction::Nothing, "{s:?}");
        }
        for change in [&done, &Change::Deleted] {
            for s in [Queued, Running, Verifying] {
                assert_eq!(reaction(change, s), Reaction::Cancel, "{s:?}");
            }
            for s in [Integrated, Blocked, Failed, Cancelled] {
                assert_eq!(reaction(change, s), Reaction::Nothing, "{s:?}");
            }
        }
        assert_eq!(reaction(&doing, Failed), Reaction::Nothing);
        assert_eq!(reaction(&doing, Queued), Reaction::Nothing);
    }
}
