//! Registro de pasos en myfactory-tracking.

use std::sync::{Arc, Mutex};

use myfactory_proto::tracking::v1::{
    RecordStepRequest, StepStatus, tracking_service_client::TrackingServiceClient,
};
use tonic::transport::Channel;

pub const SERVICE: &str = "myfactory-memory";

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

/// Guarda los pasos en memoria (pruebas). Con `fail` a `true`, simula que
/// myfactory-tracking no responde.
#[derive(Default)]
pub struct MemoryTracker {
    pub steps: Mutex<Vec<RecordStepRequest>>,
    pub fail: std::sync::atomic::AtomicBool,
}

#[tonic::async_trait]
impl Tracker for MemoryTracker {
    async fn record(&self, step: RecordStepRequest) -> anyhow::Result<()> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            anyhow::bail!("myfactory-tracking no disponible (simulado)");
        }
        self.steps.lock().unwrap().push(step);
        Ok(())
    }
}

/// Construye un paso de myfactory-memory.
pub fn step(
    project_id: &str,
    action: &str,
    status: StepStatus,
    message: impl Into<String>,
) -> RecordStepRequest {
    RecordStepRequest {
        project_id: project_id.to_owned(),
        service: SERVICE.to_owned(),
        action: action.to_owned(),
        status: status as i32,
        message: message.into(),
        ..Default::default()
    }
}

/// Registra un paso sin fallar si myfactory-tracking no responde:
/// la operación ya se hizo y no debe deshacerse por eso.
pub async fn record_best_effort(tracker: &Arc<dyn Tracker>, step: RecordStepRequest) {
    let action = step.action.clone();
    if let Err(e) = tracker.record(step).await {
        tracing::warn!(error = %e, action, "no se pudo registrar el paso en myfactory-tracking");
    }
}
