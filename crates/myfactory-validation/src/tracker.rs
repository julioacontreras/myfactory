//! Pasos en myfactory-tracking (el id de la validación es el job_id).

use myfactory_proto::tracking::v1::{
    RecordStepRequest, StepStatus, tracking_service_client::TrackingServiceClient,
};
use tonic::transport::Channel;

pub const SERVICE: &str = "myfactory-validation";

#[derive(Clone)]
pub struct Tracker {
    client: Option<TrackingServiceClient<Channel>>,
}

impl Tracker {
    pub fn new(channel: Option<Channel>) -> Self {
        Self {
            client: channel.map(TrackingServiceClient::new),
        }
    }

    /// Registra un paso; si myfactory-tracking no responde, solo avisa.
    pub async fn step(
        &self,
        project_id: &str,
        job_id: &str,
        module_id: &str,
        action: &str,
        status: StepStatus,
        message: impl Into<String>,
    ) {
        let Some(c) = &self.client else { return };
        let req = RecordStepRequest {
            project_id: project_id.to_owned(),
            module_id: module_id.to_owned(),
            service: SERVICE.to_owned(),
            job_id: job_id.to_owned(),
            action: action.to_owned(),
            status: status as i32,
            message: message.into(),
            ..Default::default()
        };
        if let Err(e) = c.clone().record_step(req).await {
            tracing::warn!(error = %e.message(), action, "no se pudo registrar el paso");
        }
    }
}
