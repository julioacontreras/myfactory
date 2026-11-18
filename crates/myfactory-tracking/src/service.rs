//! Implementación del servicio gRPC `TrackingService`.

use std::pin::Pin;

use myfactory_proto::tracking::v1::{
    GetLlmUsageRequest, ListStepsRequest, ListStepsResponse, LlmUsageSummary, RecordStepRequest,
    ServiceUsage, Step, StepStatus, SubscribeRequest, tracking_service_server::TrackingService,
};
use tokio::sync::{broadcast, watch};
use tokio_stream::Stream;
use tonic::{Request, Response, Status};
use uuid::Uuid;

use crate::store::{NewStep, StepFilter, Store};

/// Pasos que se guardan en memoria para los suscriptores lentos.
/// Si uno se queda atrás, se pone al día leyendo de Postgres.
const BROADCAST_CAPACITY: usize = 1024;
const DEFAULT_PAGE_SIZE: i64 = 100;
const MAX_PAGE_SIZE: i64 = 1000;
/// Pasos que se leen de una vez al reanudar una suscripción.
const REPLAY_BATCH: i64 = 500;

pub struct Tracking {
    store: Store,
    tx: broadcast::Sender<Step>,
    /// Pasa a `true` al parar el servicio: cierra las suscripciones abiertas
    /// para que el servidor pueda terminar.
    stopping: watch::Receiver<bool>,
}

impl Tracking {
    pub fn new(store: Store, stopping: watch::Receiver<bool>) -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            store,
            tx,
            stopping,
        }
    }
}

type StepStream = Pin<Box<dyn Stream<Item = Result<Step, Status>> + Send + 'static>>;

#[tonic::async_trait]
impl TrackingService for Tracking {
    async fn record_step(
        &self,
        request: Request<RecordStepRequest>,
    ) -> Result<Response<Step>, Status> {
        let req = request.into_inner();
        let new = validate(&req)?;
        if let Some(parent) = new.parent_step_id
            && !self.store.exists(parent).await.map_err(db_error)?
        {
            return Err(Status::invalid_argument("parent_step_id no existe"));
        }
        let step = self.store.insert(&new).await.map_err(db_error)?;
        // Sin suscriptores, send devuelve error: no es un fallo.
        let _ = self.tx.send(step.clone());
        Ok(Response::new(step))
    }

    async fn list_steps(
        &self,
        request: Request<ListStepsRequest>,
    ) -> Result<Response<ListStepsResponse>, Status> {
        let req = request.into_inner();
        let filter = StepFilter {
            project_id: parse_optional_uuid(&req.project_id, "project_id")?,
            service: non_empty(req.service),
            job_id: non_empty(req.job_id),
            module_id: parse_optional_uuid(&req.module_id, "module_id")?,
        };
        let limit = match req.page_size {
            n if n <= 0 => DEFAULT_PAGE_SIZE,
            n => i64::from(n).min(MAX_PAGE_SIZE),
        };
        // Se pide uno más para saber si hay otra página.
        let mut steps = self
            .store
            .list(&filter, req.before_id, limit + 1)
            .await
            .map_err(db_error)?;
        let next_before_id = if steps.len() as i64 > limit {
            steps.truncate(limit as usize);
            steps.last().map(|s| s.id).unwrap_or_default()
        } else {
            0
        };
        Ok(Response::new(ListStepsResponse {
            steps,
            next_before_id,
        }))
    }

    async fn get_llm_usage(
        &self,
        request: Request<GetLlmUsageRequest>,
    ) -> Result<Response<LlmUsageSummary>, Status> {
        let req = request.into_inner();
        let project_id = parse_optional_uuid(&req.project_id, "project_id")?
            .ok_or_else(|| Status::invalid_argument("project_id es obligatorio"))?;
        let rows = self.store.llm_usage(project_id).await.map_err(db_error)?;
        Ok(Response::new(LlmUsageSummary {
            project_id: req.project_id,
            cost_micros_usd: rows.iter().map(|r| r.cost_micros_usd).sum(),
            calls: rows.iter().map(|r| r.calls).sum(),
            tokens_read: rows.iter().map(|r| r.tokens_read).sum(),
            tokens_written: rows.iter().map(|r| r.tokens_written).sum(),
            by_service: rows
                .into_iter()
                .map(|r| ServiceUsage {
                    service: r.service,
                    cost_micros_usd: r.cost_micros_usd,
                    calls: r.calls,
                    tokens_read: r.tokens_read,
                    tokens_written: r.tokens_written,
                })
                .collect(),
        }))
    }

    type SubscribeStream = StepStream;

    async fn subscribe(
        &self,
        request: Request<SubscribeRequest>,
    ) -> Result<Response<Self::SubscribeStream>, Status> {
        let req = request.into_inner();
        let project_id = parse_optional_uuid(&req.project_id, "project_id")?;
        let project_str = project_id.map(|p| p.to_string());
        // Se suscribe antes de leer de Postgres para no perder pasos entre medias.
        let mut rx = self.tx.subscribe();
        let mut stopping = self.stopping.clone();
        let store = self.store.clone();
        let mut last_id = req.after_id.max(0);
        let replay_first = last_id > 0;

        let stream = async_stream::try_stream! {
            if replay_first {
                loop {
                    let batch = store.after(project_id, last_id, REPLAY_BATCH).await.map_err(db_error)?;
                    let done = (batch.len() as i64) < REPLAY_BATCH;
                    for step in batch {
                        last_id = step.id;
                        yield step;
                    }
                    if done { break; }
                }
            }
            loop {
                if *stopping.borrow() {
                    break;
                }
                let received = tokio::select! {
                    r = rx.recv() => r,
                    _ = stopping.changed() => break,
                };
                match received {
                    Ok(step) => {
                        let matches = project_str.as_ref().is_none_or(|p| *p == step.project_id);
                        if step.id > last_id && matches {
                            last_id = step.id;
                            yield step;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        // El suscriptor se quedó atrás: se pone al día desde Postgres.
                        tracing::warn!(skipped, "suscriptor retrasado; recuperando de Postgres");
                        loop {
                            let batch = store.after(project_id, last_id, REPLAY_BATCH).await.map_err(db_error)?;
                            let done = (batch.len() as i64) < REPLAY_BATCH;
                            for step in batch {
                                last_id = step.id;
                                yield step;
                            }
                            if done { break; }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        };
        Ok(Response::new(Box::pin(stream)))
    }
}

/// Valida la petición y la convierte en un paso nuevo.
fn validate(req: &RecordStepRequest) -> Result<NewStep, Status> {
    if req.service.trim().is_empty() {
        return Err(Status::invalid_argument("service es obligatorio"));
    }
    if req.action.trim().is_empty() {
        return Err(Status::invalid_argument("action es obligatorio"));
    }
    let status = StepStatus::try_from(req.status)
        .ok()
        .filter(|s| *s != StepStatus::Unspecified)
        .ok_or_else(|| Status::invalid_argument("status no válido"))?;
    if req.parent_step_id < 0 {
        return Err(Status::invalid_argument("parent_step_id no válido"));
    }
    let details = req
        .details
        .as_ref()
        .map(myfactory_rpc::json::struct_to_json)
        .unwrap_or_else(|| serde_json::json!({}));
    Ok(NewStep {
        project_id: parse_optional_uuid(&req.project_id, "project_id")?,
        module_id: parse_optional_uuid(&req.module_id, "module_id")?,
        service: req.service.trim().to_owned(),
        job_id: non_empty(req.job_id.clone()),
        parent_step_id: (req.parent_step_id > 0).then_some(req.parent_step_id),
        action: req.action.trim().to_owned(),
        status,
        commit: non_empty(req.commit.clone()),
        message: req.message.clone(),
        details,
        llm_usage: req.llm_usage.clone(),
    })
}

fn parse_optional_uuid(value: &str, field: &str) -> Result<Option<Uuid>, Status> {
    if value.is_empty() {
        return Ok(None);
    }
    Uuid::parse_str(value)
        .map(Some)
        .map_err(|_| Status::invalid_argument(format!("{field} no es un UUID válido")))
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

fn db_error(e: sqlx::Error) -> Status {
    tracing::error!(error = %e, "error de Postgres");
    Status::internal("error de base de datos")
}
