//! Limpieza cuando falta disco para el sandbox.
//!
//! 1. Las copias del sandbox de tareas que ya no están en marcha (el volumen
//!    de workspaces, sin pasar por Docker).
//! 2. La caché de build y las imágenes colgantes de Docker, a través de
//!    myfactory-sandbox-proxy, que fija qué se borra: nunca imágenes
//!    etiquetadas ni volúmenes.
//!
//! Lo que falle se avisa en el registro y no para nada: la tarea sigue en la
//! cola hasta que haya sitio.
//!
//! Además de cuando falta sitio, `hygiene_loop` limpia cada
//! `Config::hygiene_interval`: las copias huérfanas siempre, y Docker si el
//! disco libre baja del doble de lo que hace falta, antes de que las tareas
//! tengan que esperar.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use myfactory_sandbox::resources::{disk_free, gb, mem_available};

use crate::{Ctx, sandbox, store};

/// La última limpieza de Docker (la de las copias huérfanas es barata y no
/// cuenta): para no repetirla antes de `MIN_GAP` y para la salud.
#[derive(Clone, Debug)]
pub struct Last {
    pub at: SystemTime,
    pub summary: String,
    started: Instant,
}

static LAST: Mutex<Option<Last>> = Mutex::new(None);

/// Entre dos limpiezas de Docker, como poco.
pub const MIN_GAP: Duration = Duration::from_secs(600);

/// La última limpieza de Docker, si hubo.
pub fn last() -> Option<Last> {
    LAST.lock().ok()?.clone()
}

/// Si la última limpieza de Docker fue hace menos de `MIN_GAP`.
pub fn recently_cleaned() -> bool {
    last().is_some_and(|l| l.started.elapsed() < MIN_GAP)
}

/// Borra las copias del sandbox de tareas que ya no están en marcha.
/// Devuelve cuántas. Sin saber qué está en marcha no borra nada.
pub async fn remove_orphans(ctx: &Ctx) -> usize {
    match store::sandbox_jobs(&ctx.pool).await {
        Ok(active) => {
            let active: HashSet<uuid::Uuid> = active.into_iter().collect();
            let r = ctx.config.sandbox_root.clone();
            tokio::task::spawn_blocking(move || sandbox::remove_orphans(&r, &active))
                .await
                .unwrap_or(0)
        }
        Err(e) => {
            tracing::warn!(error = %e, "no se pudieron leer las tareas en marcha para limpiar");
            0
        }
    }
}

/// Cada `Config::hygiene_interval`: las copias huérfanas y, si el disco
/// libre baja del doble de lo que hace falta, la limpieza de Docker.
pub async fn hygiene_loop(ctx: Arc<Ctx>, mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(ctx.config.hygiene_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.changed() => return,
        }
        let low = ctx.sandbox.resources().is_some_and(|r| {
            r.free
                .disk_bytes
                .is_some_and(|d| d < r.needs.disk_bytes.saturating_mul(2))
        });
        if low && !recently_cleaned() {
            tracing::warn!("queda poco disco para el sandbox: se limpia antes de que falte");
            free_space(&ctx).await;
        } else {
            let removed = remove_orphans(&ctx).await;
            if removed > 0 {
                tracing::info!(removed, "copias del sandbox sin tarea en marcha borradas");
            }
        }
    }
}

/// Limpia y devuelve, para el registro, lo que se recuperó.
pub async fn free_space(ctx: &Ctx) -> String {
    let started = Instant::now();
    let root = ctx.config.sandbox_root.clone();
    let before = disk_free(&root);
    let mut parts = Vec::new();
    let removed = remove_orphans(ctx).await;
    if removed > 0 {
        parts.push(format!("{removed} copias del sandbox sin tarea en marcha"));
    }
    match ctx.sandbox.prune().await {
        Ok(0) => {}
        Ok(bytes) => parts.push(format!(
            "{} de caché de build e imágenes colgantes",
            gb(bytes)
        )),
        Err(e) => tracing::warn!(error = format!("{e:#}"), "no se pudo limpiar Docker"),
    }
    let after = disk_free(&root);
    let summary = match (before, after) {
        (Some(b), Some(a)) => format!(
            "Limpieza: {} libres (antes {}){}",
            gb(a),
            gb(b),
            if parts.is_empty() {
                String::new()
            } else {
                format!("; borrado: {}", parts.join(", "))
            }
        ),
        _ if parts.is_empty() => "Limpieza: nada que borrar".to_owned(),
        _ => format!("Limpieza: {}", parts.join(", ")),
    };
    tracing::info!(%summary, "limpieza del sandbox");
    if let Ok(mut last) = LAST.lock() {
        *last = Some(Last {
            at: SystemTime::now(),
            summary: summary.clone(),
            started,
        });
    }
    summary
}

/// Libera memoria a mano (el botón de la salud de la fábrica): para y borra
/// los contenedores de build del sandbox que siguen vivos sin una tarea en
/// marcha (los que dejó un reinicio o una tarea cancelada a medias). Los
/// builds de tareas en marcha y los contenedores de myfactory-validation no
/// se tocan. Devuelve lo que pasó, para enseñarlo.
pub async fn free_memory(ctx: &Ctx) -> anyhow::Result<String> {
    let active: HashSet<uuid::Uuid> = store::sandbox_jobs(&ctx.pool).await?.into_iter().collect();
    let before = mem_available();
    let removed = ctx.sandbox.free_memory(&active).await?;
    // Docker tarda un momento en devolver la memoria de lo que borró.
    if removed > 0 {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let after = mem_available();
    let mem = match (before, after) {
        (Some(b), Some(a)) => format!("{} de memoria libres (antes {})", gb(a), gb(b)),
        _ => String::new(),
    };
    let summary = if removed == 0 {
        let running = ctx.sandbox.resources().map_or(0, |r| r.builds_running);
        format!(
            "No había contenedores del sandbox sin tarea en marcha{}{}",
            if running == 1 {
                ": la memoria la usa el build en marcha".to_string()
            } else if running > 1 {
                format!(": la memoria la usan los {running} builds en marcha")
            } else {
                String::new()
            },
            if mem.is_empty() {
                String::new()
            } else {
                format!(". {mem}")
            }
        )
    } else {
        format!(
            "{removed} {} del sandbox sin tarea en marcha{}",
            if removed == 1 {
                "contenedor borrado"
            } else {
                "contenedores borrados"
            },
            if mem.is_empty() {
                String::new()
            } else {
                format!(": {mem}")
            }
        )
    };
    tracing::info!(%summary, "memoria liberada a mano");
    Ok(summary)
}
