//! Llamadas a la IA de los análisis de bases de datos (reparto y enlace):
//! los ajustes de IA del proyecto, el proveedor, el presupuesto, la salida
//! estructurada (con reintento como texto para Claude Code) y el paso
//! `llm.call` en tracking.

use std::sync::Arc;

use myfactory_llm::settings::{Choice, LlmSettings};
use myfactory_llm::{Effort, LlmError, LlmProvider, Message, Request, StopReason};
use myfactory_proto::memory::v1::GetLlmSettingsRequest;
use myfactory_proto::tracking::v1::{LlmUsage, StepStatus};
use serde_json::Value;
use uuid::Uuid;

use crate::extraction::agent::parse_json;
use crate::extraction::llm::{LIGHT_PURPOSE, PURPOSE as EXTRACT_PURPOSE, project_spend};
use crate::{Ctx, tracker};

/// Un modelo listo para preguntarle varias veces en un análisis.
pub struct Caller {
    ctx: Arc<Ctx>,
    project_id: Uuid,
    job_id: Uuid,
    choice: Choice,
    provider: Arc<dyn LlmProvider>,
    budget_micros: i64,
    budget_usd: f64,
    system: &'static str,
    schema: Value,
    structured: bool,
    /// Para los pasos: `Reparto de tablas`, `Enlace de tablas`...
    label: &'static str,
}

/// Por qué no se pudo preguntar o no respondió. El texto va a los avisos del
/// informe.
pub type Warning = String;

impl Caller {
    /// El modelo del propósito `purpose` (si el proyecto no lo tiene, el de
    /// las extracciones ligeras y, si no, el de extraer).
    #[allow(clippy::too_many_arguments)]
    pub async fn new(
        ctx: &Arc<Ctx>,
        project_id: Uuid,
        job_id: Uuid,
        purpose: &str,
        system: &'static str,
        schema: Value,
        label: &'static str,
    ) -> Result<Self, Warning> {
        let settings = ctx
            .memory
            .projects
            .clone()
            .get_llm_settings(GetLlmSettingsRequest {
                project_id: project_id.to_string(),
            })
            .await
            .map_err(|s| format!("no se pudieron leer los ajustes de IA: {}", s.message()))?
            .into_inner();
        let effective = settings
            .effective
            .as_ref()
            .map(myfactory_rpc::json::struct_to_json)
            .unwrap_or_default();
        let settings = LlmSettings::from_json(&effective)
            .map_err(|e| format!("ajustes de IA no válidos: {e}"))?;
        let choice = settings
            .choose(purpose)
            .or_else(|_| settings.choose(LIGHT_PURPOSE))
            .or_else(|_| settings.choose(EXTRACT_PURPOSE))
            .map_err(|e| format!("sin modelo para {purpose}: {e}"))?;
        let provider = ctx.providers.get(&choice.provider).ok_or_else(|| {
            format!(
                "el proveedor {} no está configurado: sin propuestas de la IA",
                choice.provider
            )
        })?;
        Ok(Self {
            ctx: ctx.clone(),
            project_id,
            job_id,
            choice,
            provider,
            budget_micros: (settings.limits.project_budget_usd * 1e6) as i64,
            budget_usd: settings.limits.project_budget_usd,
            system,
            schema,
            structured: true,
            label,
        })
    }

    /// Pregunta y devuelve el JSON de la respuesta (`None` si no se pudo
    /// leer: se sigue con lo demás). `Err` corta: presupuesto agotado, la IA
    /// no responde o rechaza.
    pub async fn ask(&mut self, prompt: String) -> Result<Option<Value>, Warning> {
        let spent = project_spend(&self.ctx, self.project_id)
            .await
            .map_err(|e| format!("no se pudo leer el gasto de IA: {e:#}"))?;
        if self.budget_micros > 0 && spent >= self.budget_micros {
            return Err(format!(
                "se agotó el presupuesto del proyecto (${:.2})",
                self.budget_usd
            ));
        }
        let mut req = Request::new(&self.choice.model, self.system);
        req.messages.push(Message::user_text(prompt));
        req.max_tokens = 16_000;
        req.effort = Some(Effort::Medium);
        req.json_schema = self.structured.then(|| self.schema.clone());
        let mut response = self.provider.complete(&req).await;
        // Claude Code no siempre devuelve la salida estructurada: se repite
        // sin esquema y se lee como texto.
        if req.json_schema.is_some()
            && matches!(
                &response,
                Err(LlmError::InvalidRequest(_)
                    | LlmError::Decode(_)
                    | LlmError::Server { status: 0, .. })
            )
        {
            self.structured = false;
            req.json_schema = None;
            response = self.provider.complete(&req).await;
        }
        let (usage, model, status, message) = match &response {
            Ok(r) => (
                r.usage.clone(),
                r.model.clone(),
                StepStatus::Progress,
                format!("{} con {}", self.label, r.model),
            ),
            Err(e) => (
                Default::default(),
                self.choice.model.clone(),
                StepStatus::Failed,
                format!("{} con {} falló: {e}", self.label, self.choice.model),
            ),
        };
        let mut step = tracker::step(
            &self.project_id.to_string(),
            &self.job_id.to_string(),
            "llm.call",
            status,
            message,
        );
        step.llm_usage = Some(LlmUsage {
            purpose: self.choice.purpose.clone(),
            profile: self.choice.profile.clone(),
            provider: self.choice.provider.clone(),
            model,
            input_tokens: usage.input_tokens as i64,
            output_tokens: usage.output_tokens as i64,
            cache_read_tokens: usage.cache_read_tokens as i64,
            cache_write_tokens: usage.cache_write_tokens as i64,
            cost_micros_usd: usage.cost_micros_usd as i64,
        });
        tracker::record_best_effort(&self.ctx.tracker, step).await;

        let r = response.map_err(|e| format!("la IA no respondió ({e})"))?;
        if let StopReason::Refusal { .. } = r.stop_reason {
            return Err("la IA rechazó responder".into());
        }
        match parse_json(&r.text()) {
            Ok(v) => Ok(Some(v)),
            Err(e) => {
                tracing::warn!(error = %e, label = self.label, "respuesta de la IA no válida");
                Ok(None)
            }
        }
    }
}
