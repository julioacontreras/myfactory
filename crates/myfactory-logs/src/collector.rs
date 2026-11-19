//! Recogida de los logs de los módulos desplegados y retención.
//!
//! Cada `poll` segundos, por cada módulo con la recogida activada, pide a
//! myfactory-ship sus logs desde la última marca guardada (`FetchLogs`, por
//! SSH: la clave no sale de Ship). Las líneas repetidas se ignoran al
//! guardar, así que pedir desde la misma marca no duplica nada.

use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use myfactory_proto::logs::v1::LogSource;
use myfactory_proto::ship::v1::{FetchLogsRequest, ship_service_client::ShipServiceClient};
use tokio::sync::watch;
use tonic::transport::Channel;
use uuid::Uuid;

use crate::service::Logs;
use crate::store::{Origin, ts};

pub struct Settings {
    pub poll: Duration,
    pub retention_days: i64,
    pub max_lines_per_module: i64,
}

/// Una pasada por los módulos con la recogida activada.
pub async fn collect_once(logs: &Logs, ship: &mut ShipServiceClient<Channel>) {
    let collections = match logs.store.collections(None, true).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "no se pudieron leer las recogidas");
            return;
        }
    };
    for c in collections {
        let (Ok(project_id), Ok(module_id)) = (
            Uuid::parse_str(&c.project_id),
            Uuid::parse_str(&c.module_id),
        ) else {
            continue;
        };
        let since = c
            .last_ts
            .as_ref()
            .and_then(|t| chrono::DateTime::from_timestamp(t.seconds, t.nanos.max(0) as u32))
            .unwrap_or_else(|| Utc::now() - TimeDelta::hours(1));
        let fetched = ship
            .fetch_logs(FetchLogsRequest {
                project_id: c.project_id.clone(),
                module_id: c.module_id.clone(),
                since: Some(ts(since)),
                max_lines: 5000,
            })
            .await;
        let result = match fetched {
            Ok(r) => {
                let r = r.into_inner();
                let origin = Origin {
                    project_id,
                    module_id: Some(module_id),
                    module: r.module.clone(),
                    source: LogSource::Deploy,
                    source_id: String::new(),
                    container: String::new(),
                };
                logs.ingest_lines(&origin, &r.lines)
                    .await
                    .map(|(_, _, last)| (r.module, last))
                    .map_err(|e| format!("no se pudieron guardar: {e}"))
            }
            Err(s) => Err(s.message().to_owned()),
        };
        let (module, last, error) = match result {
            Ok((m, last)) => (m, last, String::new()),
            Err(e) => {
                tracing::warn!(module = %c.module, error = %e, "no se pudieron traer los logs");
                (String::new(), None, e)
            }
        };
        if let Err(e) = logs
            .store
            .collected(project_id, module_id, &module, last, &error)
            .await
        {
            tracing::warn!(error = %e, "no se pudo guardar la recogida");
        }
    }
}

/// Retención: lo más antiguo que `retention_days` y lo que pase del máximo
/// por módulo.
pub async fn prune(logs: &Logs, s: &Settings) {
    let before = Utc::now() - TimeDelta::days(s.retention_days);
    match logs.store.prune_older(before).await {
        Ok(n) if n > 0 => tracing::info!(borradas = n, "logs antiguos borrados"),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "no se pudieron borrar los logs antiguos"),
    }
    match logs.store.prune_per_module(s.max_lines_per_module).await {
        Ok(n) if n > 0 => tracing::info!(borradas = n, "logs por encima del máximo borrados"),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "no se pudo aplicar el máximo por módulo"),
    }
}

pub async fn run(
    logs: Arc<Logs>,
    ship: Option<ShipServiceClient<Channel>>,
    settings: Settings,
    mut stop: watch::Receiver<bool>,
) {
    let mut ship = ship;
    let mut last_prune = std::time::Instant::now() - Duration::from_secs(3600);
    loop {
        if let Some(ship) = ship.as_mut() {
            collect_once(&logs, ship).await;
        }
        if last_prune.elapsed() >= Duration::from_secs(3600) {
            prune(&logs, &settings).await;
            last_prune = std::time::Instant::now();
        }
        tokio::select! {
            _ = tokio::time::sleep(settings.poll) => {}
            _ = stop.changed() => break,
        }
    }
}
