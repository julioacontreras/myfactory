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
    /// Gasto de IA del proyecto en millonésimas de dólar, de todos los
    /// servicios (lo suma myfactory-tracking).
    async fn llm_spend(&self, project_id: &str) -> anyhow::Result<i64>;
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

    async fn llm_spend(&self, project_id: &str) -> anyhow::Result<i64> {
        Ok(self
            .client
            .clone()
            .get_llm_usage(myfactory_proto::tracking::v1::GetLlmUsageRequest {
                project_id: project_id.to_owned(),
            })
            .await?
            .into_inner()
            .cost_micros_usd)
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

    async fn llm_spend(&self, project_id: &str) -> anyhow::Result<i64> {
        Ok(self
            .steps
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.project_id == project_id)
            .filter_map(|s| s.llm_usage.as_ref())
            .map(|u| u.cost_micros_usd)
            .sum())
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
