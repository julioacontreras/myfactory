//! Llamadas al modelo con control de presupuesto y registro en Tracking.
//!
//! Cada llamada:
//! - comprueba el límite de coste del trabajo y el presupuesto del proyecto
//!   (el gasto de todos los servicios, que suma myfactory-tracking);
//! - registra un paso con el propósito, el perfil, el modelo, los tokens y el
//!   coste (así se pueden ajustar los perfiles con datos reales);
//! - suma el coste a la tarea o al plan;
//! - guarda en `details` dónde se fue el tiempo: cuánto tardó, cuánto fue
//!   razonar y qué herramientas pidió (ver [`call_details`]).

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
    /// Un trabajo de myfactory-distill (ejemplos del Teacher): su coste solo
    /// queda en Tracking.
    Distill(Uuid),
}

impl Job {
    pub fn id(&self) -> String {
        match self {
            Job::Plan(id) | Job::Task(id) | Job::Distill(id) => id.to_string(),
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

/// Las herramientas que pide una respuesta, agrupadas: «read_file ×2, edit_file».
fn tools_asked(r: &Response) -> String {
    let mut seen: Vec<(&str, usize)> = Vec::new();
    for (_, name, _) in r.tool_uses() {
        match seen.iter_mut().find(|(n, _)| *n == name) {
            Some((_, c)) => *c += 1,
            None => seen.push((name, 1)),
        }
    }
    seen.iter()
        .map(|(n, c)| {
            if *c > 1 {
                format!("{n} ×{c}")
            } else {
                (*n).to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Resumen para el mensaje del paso: «21,3 s · 2.455 tokens escritos (1.900
/// razonando) · pide read_file ×2».
fn call_summary(r: &Response, ms: u64) -> String {
    let mut s = format!("{:.1} s", ms as f64 / 1000.0).replace('.', ",");
    s.push_str(&format!(" · {} tokens escritos", r.usage.output_tokens));
    if let Some(t) = r.stats.thinking_tokens.filter(|t| *t > 0) {
        s.push_str(&format!(" ({t} razonando)"));
    }
    let tools = tools_asked(r);
    if !tools.is_empty() {
        s.push_str(&format!(" · pide {tools}"));
    }
    s
}

/// Lo que se guarda en `details` de cada llamada: el tiempo total (con el
/// arranque del cliente), el de la API y hasta el primer token, los tokens de
/// razonamiento, lo que ocupa lo que escribe a la vista (texto y entradas de
/// las herramientas, en caracteres) y las herramientas que pide.
pub fn call_details(r: &Response, ms: u64) -> serde_json::Value {
    let tools: Vec<serde_json::Value> = r
        .tool_uses()
        .iter()
        .map(|(_, name, input)| {
            serde_json::json!({"name": name, "input_chars": input.to_string().chars().count()})
        })
        .collect();
    let text_chars = r.text().chars().count();
    let tool_chars: usize = r
        .tool_uses()
        .iter()
        .map(|(_, _, i)| i.to_string().chars().count())
        .sum();
    serde_json::json!({
        "ms": ms,
        "api_ms": r.stats.api_ms,
        "ttft_ms": r.stats.ttft_ms,
        "internal_turns": r.stats.internal_turns,
        "output_tokens": r.usage.output_tokens,
        "thinking_tokens": r.stats.thinking_tokens,
        "text_chars": text_chars,
        "tool_input_chars": tool_chars,
        "tools": tools,
    })
}

impl Caller {
    /// Registra un paso del trabajo con datos en `details` (para medir).
    pub async fn note(&self, action: &str, message: String, details: serde_json::Value) {
        let mut step = tracker::step(
            &self.project_id.to_string(),
            &self.job.id(),
            action,
            StepStatus::Progress,
            message,
        );
        step.details = myfactory_rpc::json::json_to_struct(&details);
        tracker::record_best_effort(&self.ctx.tracker, step).await;
    }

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
        let began = std::time::Instant::now();
        let response = provider.complete(&request).await;
        let ms = began.elapsed().as_millis() as u64;

        let (usage, model, status, message) = match &response {
            Ok(r) => (
                r.usage.clone(),
                r.model.clone(),
                StepStatus::Progress,
                format!(
                    "{} con {} · {}",
                    choice.purpose,
                    r.model,
                    call_summary(r, ms)
                ),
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
                Job::Distill(_) => Ok(()),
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
        if let Ok(r) = &response {
            step.details = myfactory_rpc::json::json_to_struct(&call_details(r, ms));
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use myfactory_llm::scripted;
    use serde_json::json;

    #[test]
    fn el_paso_dice_cuanto_tardo_cuanto_razono_y_que_pide() {
        let mut r = scripted::tool_calls(
            "m",
            &[
                ("1", "read_file", json!({"path": "a.rs"})),
                ("2", "read_file", json!({"path": "b.rs"})),
                (
                    "3",
                    "edit_file",
                    json!({"path": "a.rs", "old": "x", "new": "y"}),
                ),
            ],
            0,
        );
        r.usage.output_tokens = 2455;
        r.stats.thinking_tokens = Some(1900);
        r.stats.api_ms = Some(20_000);
        assert_eq!(
            call_summary(&r, 21_340),
            "21,3 s · 2455 tokens escritos (1900 razonando) · pide read_file ×2, edit_file"
        );
        let d = call_details(&r, 21_340);
        assert_eq!(d["ms"], 21_340);
        assert_eq!(d["api_ms"], 20_000);
        assert_eq!(d["thinking_tokens"], 1900);
        assert_eq!(d["tools"].as_array().unwrap().len(), 3);
        assert_eq!(d["tools"][2]["name"], "edit_file");
        assert!(d["tool_input_chars"].as_u64().unwrap() > 0);
    }

    #[test]
    fn sin_datos_del_proveedor_no_inventa_nada() {
        let r = scripted::text("m", "hecho", 0);
        assert_eq!(call_summary(&r, 1_000), "1,0 s · 10 tokens escritos");
        assert!(call_details(&r, 1_000)["thinking_tokens"].is_null());
    }
}
