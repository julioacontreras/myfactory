//! Llamadas al modelo de una extracción, con control de presupuesto y
//! registro en Tracking (igual que en myfactory-code).
//!
//! Cada llamada comprueba el coste máximo de la extracción (el límite
//! `task_cost_usd` del proyecto) y el presupuesto del proyecto (el gasto de
//! todos los servicios, que suma myfactory-tracking), suma su coste a la
//! extracción y registra un paso `llm.call` con el modelo y los tokens.

use std::sync::{Arc, Mutex};

use myfactory_llm::settings::{Choice, LlmSettings};
use myfactory_llm::{LlmError, Request, Response};
use myfactory_proto::tracking::v1::{LlmUsage, StepStatus};
use uuid::Uuid;

use super::store;
use crate::{Ctx, tracker};

/// Propósito de las llamadas que razonan (ver la configuración de perfiles).
pub const PURPOSE: &str = "extract_rules";
/// Propósito de las que transcriben o corrigen: vocabulario, operaciones y
/// reparación. Si el proyecto no lo tiene, se usa el de [`PURPOSE`].
pub const LIGHT_PURPOSE: &str = "extract_rules_light";

/// Gasto de IA del proyecto, en micro-USD: el de todos los servicios según
/// Tracking o, si no responde, el de este servicio. Lo usan las extracciones
/// y el análisis de las bases de datos.
pub async fn project_spend(ctx: &Ctx, project_id: Uuid) -> anyhow::Result<i64> {
    let local = store::project_spend(&ctx.pool, project_id).await?;
    match ctx.tracker.llm_spend(&project_id.to_string()).await {
        Ok(all) => Ok(all.max(local)),
        Err(e) => {
            tracing::warn!(error = %e, "myfactory-tracking no responde: se usa el gasto de myfactory-analyzer");
            Ok(local)
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CallError {
    /// Se agotó un límite: la extracción queda bloqueada para revisión humana.
    #[error("{0}")]
    Limit(String),
    /// La respuesta no cabe en el máximo de tokens: hay que pedir menos.
    #[error("la respuesta del modelo es demasiado larga")]
    TooLong,
    #[error("{0}")]
    Llm(#[from] LlmError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Quien llama al modelo en una extracción: elige el modelo, respeta el
/// presupuesto y registra cada llamada.
///
/// Se clona para preguntar a la vez (trozos en paralelo): los clones
/// comparten [`Shared`], así el gasto, el presupuesto y la salida
/// estructurada son los de toda la extracción.
#[derive(Clone)]
pub struct Caller {
    pub ctx: Arc<Ctx>,
    pub project_id: Uuid,
    pub extraction_id: Uuid,
    pub settings: LlmSettings,
    /// Modelo de las preguntas en curso: [`Caller::deep`] o [`Caller::light`].
    pub choice: Choice,
    pub deep: Choice,
    pub light: Choice,
    /// Paso en curso (vocabulario, reglas y decisiones...), para el texto
    /// de cada llamada en Tracking. Vacío fuera de un paso.
    pub pass: String,
    /// Carpeta de `legacy/` que el agente puede leer (la de su parte).
    pub read_prefix: String,
    /// Llamadas que se pueden hacer a la vez (1 = de una en una).
    pub parallel: usize,
    pub shared: Arc<Mutex<Shared>>,
}

/// Lo que comparte una extracción entre sus llamadas a la vez.
#[derive(Debug)]
pub struct Shared {
    /// Coste acumulado de la extracción (millonésimas de dólar).
    pub spent_micros: i64,
    pub calls: u32,
    /// Tokens de entrada y de salida de la extracción.
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Si se pide salida estructurada cuando el paso tiene esquema. Se
    /// apaga para el resto de la extracción si el proveedor rechaza uno.
    pub structured: bool,
    /// Preguntas con esquema que fallaron por él.
    pub schema_failures: u32,
    /// Milisegundos de todas las llamadas al modelo (sumados: con trozos en
    /// paralelo, más que el tiempo de reloj).
    pub call_millis: u64,
    /// Reintentos por fallos pasajeros y lo que se perdió en ellos (la
    /// llamada que falló y la espera antes de repetirla).
    pub retries: u32,
    pub lost_millis: u64,
}

impl Caller {
    pub fn new(
        ctx: Arc<Ctx>,
        project_id: Uuid,
        extraction_id: Uuid,
        settings: LlmSettings,
    ) -> anyhow::Result<Self> {
        let deep = settings.choose(PURPOSE)?;
        let light = settings
            .choose(LIGHT_PURPOSE)
            .unwrap_or_else(|_| deep.clone());
        Ok(Self {
            ctx,
            project_id,
            extraction_id,
            settings,
            choice: deep.clone(),
            deep,
            light,
            pass: String::new(),
            read_prefix: String::new(),
            parallel: 1,
            shared: Arc::new(Mutex::new(Shared {
                spent_micros: 0,
                calls: 0,
                input_tokens: 0,
                output_tokens: 0,
                structured: true,
                schema_failures: 0,
                call_millis: 0,
                retries: 0,
                lost_millis: 0,
            })),
        })
    }

    /// Qué hace la llamada, para Tracking: «Reglas (vocabulario)».
    fn what(&self) -> String {
        if self.pass.is_empty() {
            "Reglas".into()
        } else {
            format!("Reglas ({})", self.pass)
        }
    }

    /// El estado compartido (nunca se guarda entre esperas).
    pub fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        // Un pánico con el candado cogido no deja datos a medias: se sigue.
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Gasto de IA del proyecto: el de todos los servicios según Tracking o,
    /// si no responde, el de este servicio.
    async fn project_spend(&self) -> Result<i64, CallError> {
        Ok(project_spend(&self.ctx, self.project_id).await?)
    }

    pub async fn call(&mut self, request: Request) -> Result<Response, CallError> {
        let limits = &self.settings.limits;
        let job_budget = (limits.task_cost_usd * 1e6) as i64;
        if job_budget > 0 && self.shared().spent_micros >= job_budget {
            return Err(CallError::Limit(format!(
                "se agotó el coste máximo de la extracción (${:.2})",
                limits.task_cost_usd
            )));
        }
        let budget = (limits.project_budget_usd * 1e6) as i64;
        let spent = self.project_spend().await?;
        if budget > 0 && spent >= budget {
            return Err(CallError::Limit(format!(
                "se agotó el presupuesto del proyecto (${:.2})",
                limits.project_budget_usd
            )));
        }
        let provider = self
            .ctx
            .providers
            .get(&self.choice.provider)
            .ok_or_else(|| {
                CallError::Limit(format!(
                    "el proveedor {} no está configurado (falta su clave de API)",
                    self.choice.provider
                ))
            })?;
        let mut request = request;
        request.model = self.choice.model.clone();
        let began = std::time::Instant::now();
        let response = provider.complete(&request).await;
        let millis = began.elapsed().as_millis() as u64;

        let (usage, model, status, message) = match &response {
            Ok(r) => (
                r.usage.clone(),
                r.model.clone(),
                StepStatus::Progress,
                format!("{} con {}", self.what(), r.model),
            ),
            Err(e) => (
                Default::default(),
                self.choice.model.clone(),
                StepStatus::Failed,
                format!("{} con {} falló: {e}", self.what(), self.choice.model),
            ),
        };
        let cost = usage.cost_micros_usd as i64;
        {
            let mut sh = self.shared();
            sh.calls += 1;
            sh.call_millis += millis;
            sh.spent_micros += cost;
            sh.input_tokens += usage.tokens_read();
            sh.output_tokens += usage.output_tokens;
        }
        let (read, written) = (usage.tokens_read() as i64, usage.output_tokens as i64);
        if (cost > 0 || read > 0 || written > 0)
            && let Err(e) =
                store::add_cost(&self.ctx.pool, self.extraction_id, cost, read, written).await
        {
            tracing::error!(error = %e, "no se pudo guardar el coste");
        }
        let mut step = tracker::step(
            &self.project_id.to_string(),
            &self.extraction_id.to_string(),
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
            cost_micros_usd: cost,
        });
        tracker::record_best_effort(&self.ctx.tracker, step).await;

        let warn_at = (budget as f64 * limits.budget_warning_ratio) as i64;
        if budget > 0 && spent < warn_at && spent + cost >= warn_at {
            tracker::record_best_effort(
                &self.ctx.tracker,
                tracker::step(
                    &self.project_id.to_string(),
                    &self.extraction_id.to_string(),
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
