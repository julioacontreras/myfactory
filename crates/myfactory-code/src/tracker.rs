//! Registro de pasos en myfactory-tracking.

use std::sync::{Arc, Mutex};

use myfactory_proto::tracking::v1::{
    RecordStepRequest, StepStatus, tracking_service_client::TrackingServiceClient,
};
use tonic::transport::Channel;

pub const SERVICE: &str = "myfactory-code";

/// Destino de los pasos. Permite usar un registro en memoria en las pruebas.
#[tonic::async_trait]
pub trait Tracker: Send + Sync + 'static {
    async fn record(&self, step: RecordStepRequest) -> anyhow::Result<()>;
}

/// Envía los pasos a myfactory-tracking por gRPC.
pub struct GrpcTracker {
    client: TrackingServiceClient<Channel>,
}

impl GrpcTracker {
    pub fn new(channel: Channel) -> Self {
        Self {
            client: TrackingServiceClient::new(channel),
        }
    }
}

#[tonic::async_trait]
impl Tracker for GrpcTracker {
    async fn record(&self, step: RecordStepRequest) -> anyhow::Result<()> {
        self.client.clone().record_step(step).await?;
        Ok(())
    }
}

/// Guarda los pasos en memoria (pruebas).
#[derive(Default)]
pub struct MemoryTracker {
    pub steps: Mutex<Vec<RecordStepRequest>>,
}

#[tonic::async_trait]
impl Tracker for MemoryTracker {
    async fn record(&self, step: RecordStepRequest) -> anyhow::Result<()> {
        self.steps.lock().unwrap().push(step);
        Ok(())
    }
}

/// Paso de un trabajo (el id de la tarea o del plan es el job_id).
pub fn step(
    project_id: &str,
    job_id: &str,
    action: &str,
    status: StepStatus,
    message: impl Into<String>,
) -> RecordStepRequest {
    RecordStepRequest {
        project_id: project_id.to_owned(),
        service: SERVICE.to_owned(),
        job_id: job_id.to_owned(),
        action: action.to_owned(),
        status: status as i32,
        message: message.into(),
        ..Default::default()
    }
}

/// Registra un paso sin fallar si myfactory-tracking no responde.
pub async fn record_best_effort(tracker: &Arc<dyn Tracker>, step: RecordStepRequest) {
    let action = step.action.clone();
    if let Err(e) = tracker.record(step).await {
        tracing::warn!(error = %e, action, "no se pudo registrar el paso en myfactory-tracking");
    }
}
