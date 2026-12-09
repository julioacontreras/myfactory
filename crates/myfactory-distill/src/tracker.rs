//! Registro en myfactory-tracking: cada captura, entrenamiento, activación y
//! vuelta atrás. Si Tracking no responde, se sigue (solo se avisa en los logs).

use myfactory_proto::tracking::v1::{RecordStepRequest, StepStatus};

use crate::Ctx;

pub const SERVICE: &str = "myfactory-distill";

pub async fn record_project(
    ctx: &Ctx,
    project_id: &str,
    job_id: &str,
    action: &str,
    ok: bool,
    message: String,
) {
    let Some(client) = &ctx.tracking else { return };
    let step = RecordStepRequest {
        project_id: project_id.to_owned(),
        service: SERVICE.to_owned(),
        job_id: job_id.to_owned(),
        action: action.to_owned(),
        status: if ok {
            StepStatus::Succeeded
        } else {
            StepStatus::Failed
        } as i32,
        message,
        ..Default::default()
    };
    if let Err(e) = client.clone().record_step(step).await {
        tracing::warn!(error = %e, action, "no se pudo registrar el paso en Tracking");
    }
}

pub async fn record(ctx: &Ctx, action: &str, ok: bool, message: String) {
    record_project(ctx, "", "", action, ok, message).await;
}
