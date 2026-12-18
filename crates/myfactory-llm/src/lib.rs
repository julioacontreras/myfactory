//! myfactory-llm: acceso a los modelos de IA con tipos propios y neutrales.
//!
//! Los servicios (myfactory-code, myfactory-analyzer) solo dependen del trait
//! [`LlmProvider`] y de [`types`]; lo específico de cada proveedor queda en su
//! adaptador. El primero es [`claude::Claude`], sobre la API HTTP de Messages.
//! El proveedor y el modelo se eligen por configuración ([`settings`]).

pub mod claude;
pub mod claude_code;
pub mod openai_compat;
pub mod pricing;
pub mod scripted;
pub mod settings;
pub mod types;

use std::collections::HashMap;
use std::sync::Arc;

pub use types::*;

/// Un proveedor de modelos.
#[tonic::async_trait]
pub trait LlmProvider: Send + Sync + 'static {
    /// Nombre en la configuración (`claude`).
    fn name(&self) -> &str;
    async fn complete(&self, request: &Request) -> Result<Response, LlmError>;
}

/// Añade la suscripción de Claude Code si está configurada
/// ([`claude_code::from_env`]): como `claude-code` y, con
/// `LLM_PROVIDER=claude-code`, también en lugar de `claude`, así los perfiles
/// de siempre van por la suscripción.
pub fn with_subscription(mut providers: Providers) -> anyhow::Result<Providers> {
    if let Some(cc) = claude_code::from_env()? {
        let cc: Arc<dyn LlmProvider> = Arc::new(cc);
        providers = providers.with("claude-code", cc.clone());
        if claude_code::is_default() {
            tracing::info!("AI goes through the Claude Code subscription");
            providers = providers.with("claude", cc);
        }
    }
    Ok(providers)
}

/// Añade el modelo local (`local`) si está configurado
/// ([`openai_compat::from_env`]).
pub fn with_local(providers: Providers) -> anyhow::Result<Providers> {
    Ok(match openai_compat::from_env()? {
        Some(local) => {
            tracing::info!("modelo local disponible (perfil local)");
            providers.with("local", Arc::new(local))
        }
        None => providers,
    })
}

/// Proveedores disponibles por nombre.
#[derive(Clone, Default)]
pub struct Providers {
    by_name: HashMap<String, Arc<dyn LlmProvider>>,
}

impl Providers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, name: &str, p: Arc<dyn LlmProvider>) -> Self {
        self.by_name.insert(name.to_owned(), p);
        self
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn LlmProvider>> {
        self.by_name.get(name).cloned()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}
