// Generado por myfactory-codegen. No lo edites: se regenera desde las reglas.
//! trackingId: un id por flujo para seguir una petición por todos los módulos.
//!
//! - Lo crea el primero que recibe la petición si no llega en la cabecera
//!   `x-tracking-id` (HTTP) o en los metadatos gRPC del mismo nombre.
//! - Viaja en cada llamada a otro módulo: [`header`] da el par que hay que
//!   poner en la petición saliente.
//! - Cada línea de log de la petición lo lleva (`tracking_id`, en el span de
//!   la petición), también las que escribe el programador con `tracing`.
//! - La respuesta lo devuelve en `x-tracking-id`.
#![allow(dead_code)]

use std::future::Future;

/// Cabecera HTTP y clave de los metadatos gRPC.
pub const HEADER: &str = "x-tracking-id";

tokio::task_local! {
    static CURRENT: String;
}

/// Un trackingId nuevo (UUID v7: ordenable por tiempo).
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// El que llega, si es válido (hasta 128 caracteres de `[A-Za-z0-9_.:-]`), o
/// uno nuevo.
pub fn accept(incoming: Option<&str>) -> String {
    match incoming.map(str::trim) {
        Some(id)
            if !id.is_empty()
                && id.len() <= 128
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')) =>
        {
            id.to_owned()
        }
        _ => new_id(),
    }
}

/// El trackingId de la petición en curso (fuera de una petición, `None`).
pub fn current() -> Option<String> {
    CURRENT.try_with(Clone::clone).ok()
}

/// El par cabecera–valor para una llamada saliente a otro módulo, con el
/// trackingId de la petición en curso (o uno nuevo si no hay):
///
/// ```ignore
/// let (k, v) = crate::generated::tracking::header();
/// request.metadata_mut().insert(k, v.parse().unwrap());
/// ```
pub fn header() -> (&'static str, String) {
    (HEADER, current().unwrap_or_else(new_id))
}

/// Ejecuta `fut` con `id` como trackingId de la petición.
pub async fn scope<F: Future>(id: String, fut: F) -> F::Output {
    CURRENT.scope(id, fut).await
}

/// Logs en JSON por stdout, una línea por evento, con el módulo en cada una.
/// Nivel con `RUST_LOG` (por defecto `info`).
pub fn init_logs(module: &'static str) {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let fmt = tracing_subscriber::fmt::layer()
        .json()
        .flatten_event(true)
        .with_current_span(true)
        .with_span_list(false)
        .with_target(false);
    let _ = tracing_subscriber::registry().with(filter).with(fmt).try_init();
    tracing::info!(module, "logs en JSON");
}
