//! Salud de la fábrica: lo que hace que las tareas esperen o se bloqueen por
//! la máquina y no por su código.

use myfactory_proto::code::v1::{BlockedTask, BuildMemory, Health};

use crate::sandbox::{LEGACY_OUT_OF_MEMORY, LEGACY_SANDBOX_DOWN, OUT_OF_MEMORY, SANDBOX_DOWN};
use crate::store::{self, timestamp};
use crate::{Ctx, cleanup, runner};

/// Horas hacia atrás en las que se cuentan las tareas bloqueadas por la
/// máquina.
const BLOCKED_HOURS: i32 = 24;

pub async fn health(ctx: &Ctx) -> sqlx::Result<Health> {
    let mut h = Health::default();
    if let Some(r) = ctx.sandbox.resources() {
        h.measured = true;
        h.disk_free_bytes = r.free.disk_bytes.unwrap_or(0);
        h.disk_need_bytes = r.needs.disk_bytes;
        h.mem_free_bytes = r.free.mem_bytes.unwrap_or(0);
        h.mem_need_bytes = r.needs.mem_bytes;
        h.builds_running = r.builds_running as u32;
        h.builds_total = r.builds_total.min(u32::MAX as usize) as u32;
    }
    let (n, since, reason) = store::waiting_tasks(&ctx.pool, runner::WAITING).await?;
    h.waiting_tasks = n as u32;
    h.waiting_since = since.map(timestamp);
    h.waiting_reason = reason;
    h.blocked_by_machine =
        store::blocked_by_machine(
            &ctx.pool,
            &[OUT_OF_MEMORY, SANDBOX_DOWN, LEGACY_OUT_OF_MEMORY, LEGACY_SANDBOX_DOWN],
            BLOCKED_HOURS,
        )
        .await?
            .into_iter()
            .map(|t| BlockedTask {
                task_id: t.id.to_string(),
                plan_id: t.plan_id.to_string(),
                project_id: t.project_id.to_string(),
                seq: t.seq,
                title: t.title,
                reason: t.reason,
                blocked_at: t.blocked_at.map(timestamp),
            })
            .collect();
    if let Some(last) = cleanup::last() {
        h.last_cleanup_at = Some(prost_types::Timestamp::from(last.at));
        h.last_cleanup = last.summary;
    }
    h.build_memory = crate::build_memory::summary()
        .into_iter()
        .map(|b| BuildMemory {
            ecosystem: b.ecosystem.to_owned(),
            builds: b.builds as u32,
            peak_max_bytes: b.peak_max,
            oom_killed: b.oom_killed as u32,
        })
        .collect();
    Ok(h)
}
