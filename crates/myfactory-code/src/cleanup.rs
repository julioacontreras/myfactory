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

use std::collections::HashSet;

use myfactory_sandbox::resources::{disk_free, gb};

use crate::{Ctx, sandbox, store};

/// Limpia y devuelve, para el registro, lo que se recuperó.
pub async fn free_space(ctx: &Ctx) -> String {
    let root = ctx.config.sandbox_root.clone();
    let before = disk_free(&root);
    let mut parts = Vec::new();
    match store::sandbox_jobs(&ctx.pool).await {
        Ok(active) => {
            let active: HashSet<uuid::Uuid> = active.into_iter().collect();
            let r = root.clone();
            let removed = tokio::task::spawn_blocking(move || sandbox::remove_orphans(&r, &active))
                .await
                .unwrap_or(0);
            if removed > 0 {
                parts.push(format!("{removed} copias del sandbox sin tarea en marcha"));
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "no se pudieron leer las tareas en marcha para limpiar")
        }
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
    summary
}
