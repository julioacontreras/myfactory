//! Llamadas al modelo con control de presupuesto y registro en Tracking.
//!
//! Cada llamada:
//! - comprueba el límite de coste del trabajo y el presupuesto del proyecto
//!   (el gasto de todos los servicios, que suma myfactory-tracking);
//! - registra un paso con el propósito, el perfil, el modelo, los tokens y el
//!   coste (así se pueden ajustar los perfiles con datos reales);
//! - suma el coste a la tarea o al plan.

use std::sync::Arc;

use myfactory_llm::settings::{Choice, LlmSettings};
use myfactory_llm::{LlmError, Request, Response};
use myfactory_proto::tracking::v1::{LlmUsage, StepStatus};
use uuid::Uuid;

use crate::{Ctx, store, tracker};

/// A quién se carga el coste.
#[derive(Clone, Copy, Debug)]
pub enum Job {
    Plan(Uuid),
    Task(Uuid),
}

impl Job {
    pub fn id(&self) -> String {
        match self {
            Job::Plan(id) | Job::Task(id) => id.to_string(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CallError {
    /// Se agotó un límite: el trabajo queda bloqueado para revisión humana.
    #[error("{0}")]
    Limit(String),
    #[error("{0}")]
    Llm(#[from] LlmError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Contexto de las llamadas de un trabajo.
pub struct Caller {
    pub ctx: Arc<Ctx>,
    pub project_id: Uuid,
    pub job: Job,
    pub settings: LlmSettings,
    /// Límite de coste de este trabajo (millonésimas de dólar); 0 = sin límite.
    pub job_budget_micros: i64,
    /// Coste acumulado del trabajo.
    pub spent_micros: i64,
}

/// Gasto de IA del proyecto: el de todos los servicios, según
/// myfactory-tracking. Si no responde, el de myfactory-code (lo que se sabe
/// seguro), para no dejar de controlar el presupuesto.
pub async fn project_spend(ctx: &Ctx, project_id: Uuid) -> Result<i64, CallError> {
    let local = store::project_spend(&ctx.pool, project_id)
        .await
        .map_err(anyhow::Error::from)?;
    match ctx.tracker.llm_spend(&project_id.to_string()).await {
        // Tracking puede ir un paso por detrás de lo que ya se guardó aquí.
        Ok(all) => Ok(all.max(local)),
        Err(e) => {
            tracing::warn!(error = %e, "myfactory-tracking no responde: se usa el gasto de myfactory-code");
            Ok(local)
        }
    }
}

impl Caller {
    pub async fn call(&mut self, choice: &Choice, request: Request) -> Result<Response, CallError> {
        let limits = &self.settings.limits;
        if self.job_budget_micros > 0 && self.spent_micros >= self.job_budget_micros {
            return Err(CallError::Limit(format!(
                "se agotó el presupuesto de la tarea (${:.2})",
                self.job_budget_micros as f64 / 1e6
            )));
        }
        let budget = (limits.project_budget_usd * 1e6) as i64;
        let spent = project_spend(&self.ctx, self.project_id).await?;
        if budget > 0 && spent >= budget {
            return Err(CallError::Limit(format!(
                "se agotó el presupuesto del proyecto (${:.2})",
                limits.project_budget_usd
            )));
        }

        let provider = self.ctx.providers.get(&choice.provider).ok_or_else(|| {
            CallError::Limit(format!(
                "el proveedor {} no está configurado (falta su clave de API)",
                choice.provider
            ))
        })?;
        let mut request = request;
        request.model = choice.model.clone();
        let response = provider.complete(&request).await;

        let (usage, model, status, message) = match &response {
            Ok(r) => (
                r.usage.clone(),
                r.model.clone(),
                StepStatus::Progress,
                format!("{} con {}", choice.purpose, r.model),
            ),
            Err(e) => (
                Default::default(),
                choice.model.clone(),
                StepStatus::Failed,
                format!("{} con {} falló: {e}", choice.purpose, choice.model),
            ),
        };
        let cost = usage.cost_micros_usd as i64;
        self.spent_micros += cost;
        let used = store::Used::of(&usage);
        if !used.is_empty() {
            let r = match self.job {
                Job::Plan(id) => store::add_plan_cost(&self.ctx.pool, id, used).await,
                Job::Task(id) => store::add_task_cost(&self.ctx.pool, id, used)
                    .await
                    .map(|_| ()),
            };
            if let Err(e) = r {
                tracing::error!(error = %e, "no se pudo guardar el coste");
            }
        }
        let mut step = tracker::step(
            &self.project_id.to_string(),
            &self.job.id(),
            "llm.call",
            status,
            message,
        );
        step.llm_usage = Some(LlmUsage {
            purpose: choice.purpose.clone(),
            profile: choice.profile.clone(),
            provider: choice.provider.clone(),
            model,
            input_tokens: usage.input_tokens as i64,
            output_tokens: usage.output_tokens as i64,
            cache_read_tokens: usage.cache_read_tokens as i64,
            cache_write_tokens: usage.cache_write_tokens as i64,
            cost_micros_usd: cost,
        });
        tracker::record_best_effort(&self.ctx.tracker, step).await;

        // Aviso al pasar el umbral del presupuesto del proyecto.
        let warn_at = (budget as f64 * limits.budget_warning_ratio) as i64;
        if budget > 0 && spent < warn_at && spent + cost >= warn_at {
            tracker::record_best_effort(
                &self.ctx.tracker,
                tracker::step(
                    &self.project_id.to_string(),
                    &self.job.id(),
                    "budget.warning",
                    StepStatus::Progress,
                    format!(
                        "Se ha gastado el {:.0} % del presupuesto del proyecto (${:.2})",
                        limits.budget_warning_ratio * 100.0,
                        limits.project_budget_usd
                    ),
                ),
            )
            .await;
        }
        Ok(response?)
    }
}
