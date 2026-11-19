//! Servicio gRPC `LogsService`.

use std::pin::Pin;

use chrono::{DateTime, Utc};
use myfactory_proto::logs::v1::{
    Collection, Flow, FlowHop, GetFlowRequest, IngestRequest, IngestResponse,
    ListCollectionsRequest, ListCollectionsResponse, LogLine, LogSource, QueryLogsRequest,
    QueryLogsResponse, SetCollectionRequest, TailLogsRequest, logs_service_server::LogsService,
};
use tokio::sync::{broadcast, watch};
use tokio_stream::Stream;
use tonic::{Request, Response, Status};
use uuid::Uuid;

use crate::parse;
use crate::store::{Filter, Origin, Store, ts};

const BROADCAST_CAPACITY: usize = 4096;
const DEFAULT_PAGE: i64 = 200;
const MAX_PAGE: i64 = 1000;
const REPLAY_BATCH: i64 = 500;
/// Líneas de un lote de Ingest como mucho.
const MAX_INGEST_LINES: usize = 50_000;
/// Líneas de un flujo como mucho.
const MAX_FLOW_LINES: i64 = 2000;

pub struct Logs {
    pub store: Store,
    tx: broadcast::Sender<LogLine>,
    stopping: watch::Receiver<bool>,
}

impl Logs {
    pub fn new(store: Store, stopping: watch::Receiver<bool>) -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            store,
            tx,
            stopping,
        }
    }

    /// Guarda un lote (de Ingest o de la recogida) y lo reparte a TailLogs.
    /// Devuelve guardadas, repetidas y la marca más reciente.
    pub async fn ingest_lines(
        &self,
        origin: &Origin,
        lines: &[String],
    ) -> Result<(i64, i64, Option<DateTime<Utc>>), sqlx::Error> {
        let now = Utc::now();
        let parsed: Vec<(String, parse::Parsed)> = lines
            .iter()
            .filter_map(|l| parse::parse(l, now).map(|p| (l.clone(), p)))
            .collect();
        let last = parsed.iter().map(|(_, p)| p.ts).max();
        let stored = self.store.insert(origin, &parsed).await?;
        let n = stored.len() as i64;
        for line in stored {
            let _ = self.tx.send(line);
        }
        Ok((n, parsed.len() as i64 - n, last))
    }
}

fn uuid(v: &str, field: &str) -> Result<Uuid, Status> {
    Uuid::parse_str(v)
        .map_err(|_| Status::invalid_argument(format!("{field} no es un UUID válido")))
}

fn opt_uuid(v: &str, field: &str) -> Result<Option<Uuid>, Status> {
    if v.is_empty() {
        Ok(None)
    } else {
        uuid(v, field).map(Some)
    }
}

fn non_empty(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

fn from_ts(t: &Option<prost_types::Timestamp>) -> Option<DateTime<Utc>> {
    let t = t.as_ref()?;
    DateTime::from_timestamp(t.seconds, t.nanos.max(0) as u32)
}

fn db(e: sqlx::Error) -> Status {
    tracing::error!(error = %e, "error de Postgres");
    Status::internal("error de base de datos")
}

fn source(v: i32) -> Option<LogSource> {
    LogSource::try_from(v)
        .ok()
        .filter(|s| *s != LogSource::Unspecified)
}

/// Los pasos de un flujo: las líneas de cierre de cada llamada (`rpc` en un
/// service, `http` en una api), que llevan la duración y cómo acabó.
pub fn hops(lines: &[LogLine]) -> Vec<FlowHop> {
    let mut hops = lines
        .iter()
        .filter(|l| l.message == "rpc" || l.message == "http")
        .filter_map(|l| {
            let f: serde_json::Value = serde_json::from_str(&l.fields_json).ok()?;
            let ms = f["ms"].as_i64()?;
            let (outcome, failed) = if l.message == "rpc" {
                let code = f["code"].as_str().unwrap_or("").to_owned();
                let reason = f["reason"].as_str().unwrap_or("");
                let failed = code != "OK";
                (
                    if reason.is_empty() {
                        code
                    } else {
                        format!("{code} {reason}")
                    },
                    failed,
                )
            } else {
                let status = f["status"].as_i64().unwrap_or(0);
                (status.to_string(), status >= 400)
            };
            // La línea se escribe al acabar: empezó `ms` antes.
            let end =
                l.ts.as_ref()
                    .and_then(|t| DateTime::from_timestamp(t.seconds, t.nanos.max(0) as u32))?;
            Some(FlowHop {
                module: l.module.clone(),
                operation: l.operation.clone(),
                started: Some(ts(end - chrono::TimeDelta::milliseconds(ms))),
                ms,
                outcome,
                failed,
            })
        })
        .collect::<Vec<_>>();
    hops.sort_by_key(|h| h.started.as_ref().map(|t| (t.seconds, t.nanos)));
    hops
}

type LineStream = Pin<Box<dyn Stream<Item = Result<LogLine, Status>> + Send + 'static>>;

#[tonic::async_trait]
impl LogsService for Logs {
    async fn ingest(
        &self,
        request: Request<IngestRequest>,
    ) -> Result<Response<IngestResponse>, Status> {
        let req = request.into_inner();
        let total: usize = req.batches.iter().map(|b| b.lines.len()).sum();
        if total > MAX_INGEST_LINES {
            return Err(Status::invalid_argument(format!(
                "demasiadas líneas en un lote ({total}; como mucho {MAX_INGEST_LINES})"
            )));
        }
        let mut out = IngestResponse::default();
        let mut last: Option<DateTime<Utc>> = None;
        for b in req.batches {
            let origin = Origin {
                project_id: uuid(&b.project_id, "project_id")?,
                module_id: opt_uuid(&b.module_id, "module_id")?,
                module: b.module.trim().chars().take(100).collect(),
                source: source(b.source)
                    .ok_or_else(|| Status::invalid_argument("source no válido"))?,
                source_id: b.source_id.chars().take(100).collect(),
                container: b.container.chars().take(128).collect(),
            };
            let (stored, dup, l) = self.ingest_lines(&origin, &b.lines).await.map_err(db)?;
            out.stored += stored;
            out.duplicated += dup;
            last = last.max(l);
        }
        out.last_ts = last.map(ts);
        Ok(Response::new(out))
    }

    async fn query_logs(
        &self,
        request: Request<QueryLogsRequest>,
    ) -> Result<Response<QueryLogsResponse>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let min_level = non_empty(&req.min_level).map(|l| l.to_ascii_lowercase());
        if let Some(l) = &min_level
            && !parse::LEVELS.contains(&l.as_str())
        {
            return Err(Status::invalid_argument("min_level no válido"));
        }
        let filter = Filter {
            project_id: Some(project_id),
            module_id: opt_uuid(&req.module_id, "module_id")?,
            source: source(req.source),
            source_id: non_empty(&req.source_id),
            tracking_id: non_empty(&req.tracking_id),
            min_level,
            text: non_empty(&req.text),
            since: from_ts(&req.since),
            until: from_ts(&req.until),
        };
        let limit = match req.page_size {
            n if n <= 0 => DEFAULT_PAGE,
            n => i64::from(n).min(MAX_PAGE),
        };
        let mut lines = self
            .store
            .list(&filter, req.before_id, limit + 1)
            .await
            .map_err(db)?;
        let next_before_id = if lines.len() as i64 > limit {
            lines.truncate(limit as usize);
            lines.last().map(|l| l.id).unwrap_or_default()
        } else {
            0
        };
        Ok(Response::new(QueryLogsResponse {
            lines,
            next_before_id,
        }))
    }

    async fn get_flow(&self, request: Request<GetFlowRequest>) -> Result<Response<Flow>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let tracking_id = non_empty(&req.tracking_id)
            .ok_or_else(|| Status::invalid_argument("tracking_id es obligatorio"))?;
        let lines = self
            .store
            .flow(project_id, &tracking_id, MAX_FLOW_LINES)
            .await
            .map_err(db)?;
        Ok(Response::new(Flow {
            tracking_id,
            hops: hops(&lines),
            lines,
        }))
    }

    type TailLogsStream = LineStream;

    async fn tail_logs(
        &self,
        request: Request<TailLogsRequest>,
    ) -> Result<Response<Self::TailLogsStream>, Status> {
        let req = request.into_inner();
        let filter = Filter {
            project_id: Some(uuid(&req.project_id, "project_id")?),
            module_id: opt_uuid(&req.module_id, "module_id")?,
            tracking_id: non_empty(&req.tracking_id),
            ..Default::default()
        };
        let mut rx = self.tx.subscribe();
        let mut stopping = self.stopping.clone();
        let store = self.store.clone();
        let mut last_id = req.after_id.max(0);
        let replay_first = last_id > 0;
        let matches = {
            let f = filter.clone();
            move |l: &LogLine| {
                f.project_id.is_none_or(|p| p.to_string() == l.project_id)
                    && f.module_id.is_none_or(|m| m.to_string() == l.module_id)
                    && f.tracking_id.as_ref().is_none_or(|t| *t == l.tracking_id)
            }
        };
        let stream = async_stream::try_stream! {
            if replay_first {
                loop {
                    let batch = store.after(&filter, last_id, REPLAY_BATCH).await.map_err(db)?;
                    let done = (batch.len() as i64) < REPLAY_BATCH;
                    for l in batch { last_id = l.id; yield l; }
                    if done { break; }
                }
            }
            loop {
                if *stopping.borrow() { break; }
                let received = tokio::select! {
                    r = rx.recv() => r,
                    _ = stopping.changed() => break,
                };
                match received {
                    Ok(l) => {
                        if l.id > last_id && matches(&l) {
                            last_id = l.id;
                            yield l;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        loop {
                            let batch = store.after(&filter, last_id, REPLAY_BATCH).await.map_err(db)?;
                            let done = (batch.len() as i64) < REPLAY_BATCH;
                            for l in batch { last_id = l.id; yield l; }
                            if done { break; }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        };
        Ok(Response::new(Box::pin(stream)))
    }

    async fn set_collection(
        &self,
        request: Request<SetCollectionRequest>,
    ) -> Result<Response<Collection>, Status> {
        let req = request.into_inner();
        let c = self
            .store
            .set_collection(
                uuid(&req.project_id, "project_id")?,
                uuid(&req.module_id, "module_id")?,
                req.enabled,
            )
            .await
            .map_err(db)?;
        Ok(Response::new(c))
    }

    async fn list_collections(
        &self,
        request: Request<ListCollectionsRequest>,
    ) -> Result<Response<ListCollectionsResponse>, Status> {
        let req = request.into_inner();
        let collections = self
            .store
            .collections(Some(uuid(&req.project_id, "project_id")?), false)
            .await
            .map_err(db)?;
        Ok(Response::new(ListCollectionsResponse { collections }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(module: &str, msg: &str, secs: i64, fields: &str, op: &str) -> LogLine {
        LogLine {
            module: module.into(),
            message: msg.into(),
            ts: Some(prost_types::Timestamp {
                seconds: secs,
                nanos: 0,
            }),
            fields_json: fields.into(),
            operation: op.into(),
            ..Default::default()
        }
    }

    #[test]
    fn hops_in_start_order() {
        // La api acaba después del service, pero empezó antes.
        let lines = vec![
            line(
                "pedidos",
                "rpc",
                100,
                r#"{"ms":200,"code":"NotFound","reason":"ORDER_NOT_FOUND"}"#,
                "GetOrder",
            ),
            line("pedidos", "otra cosa", 100, "{}", "GetOrder"),
            line(
                "tienda-api",
                "http",
                101,
                r#"{"ms":1500,"status":404}"#,
                "GET /orders/x",
            ),
        ];
        let h = hops(&lines);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].module, "tienda-api");
        assert_eq!(h[0].outcome, "404");
        assert!(h[0].failed);
        assert_eq!(h[1].outcome, "NotFound ORDER_NOT_FOUND");
        assert_eq!(h[1].ms, 200);
    }
}
