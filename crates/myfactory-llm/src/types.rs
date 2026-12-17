//! Tipos neutrales: los servicios solo usan estos, nunca los de un proveedor.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

/// Bloque de un mensaje.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Text(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
    /// Bloque del proveedor que se devuelve tal cual en el siguiente turno
    /// (razonamiento, marcas de fallback...). El historial es de solo añadir:
    /// lo que produjo el modelo vuelve sin cambios.
    Raw(Value),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Block>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![Block::Text(text.into())],
        }
    }

    pub fn tool_results(results: Vec<Block>) -> Self {
        Self {
            role: Role::User,
            content: results,
        }
    }
}

/// Herramienta que el modelo puede pedir.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolDef {
    pub name: String,
    /// Qué hace y cuándo usarla.
    pub description: String,
    /// JSON Schema de la entrada (objeto con `additionalProperties: false`).
    pub input_schema: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl Effort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// Petición a un modelo.
#[derive(Clone, Debug)]
pub struct Request {
    pub model: String,
    /// Instrucciones fijas (primero en el prefijo, para la caché).
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub max_tokens: u32,
    pub effort: Option<Effort>,
    /// Si se da, la respuesta es un JSON que cumple este esquema.
    pub json_schema: Option<Value>,
    /// Penalización por repetición (solo servidores locales tipo mlx; los
    /// demás proveedores la ignoran).
    pub repetition_penalty: Option<f32>,
    /// Temperatura (solo servidores locales tipo mlx; sin ella, 0).
    pub temperature: Option<f32>,
}

impl Request {
    pub fn new(model: impl Into<String>, system: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            system: system.into(),
            messages: Vec::new(),
            tools: Vec::new(),
            max_tokens: 16_000,
            effort: None,
            json_schema: None,
            repetition_penalty: None,
            temperature: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    /// El modelo (o sus clasificadores) rechazó la petición.
    Refusal {
        category: Option<String>,
    },
    /// El servidor pausó un turno largo: se repite la petición para seguir.
    PauseTurn,
    Other(String),
}

/// Uso y coste de una llamada (todas las iteraciones, incluidas las de fallback).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Coste en millonésimas de dólar.
    pub cost_micros_usd: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.cost_micros_usd += other.cost_micros_usd;
    }

    /// Tokens que leyó el modelo: la entrada más la caché (leída y escrita).
    pub fn tokens_read(&self) -> u64 {
        self.input_tokens + self.cache_read_tokens + self.cache_write_tokens
    }

    pub fn cost_usd(&self) -> f64 {
        self.cost_micros_usd as f64 / 1_000_000.0
    }
}

#[derive(Clone, Debug)]
pub struct Response {
    /// Modelo que respondió (puede ser el de fallback).
    pub model: String,
    pub stop_reason: StopReason,
    pub usage: Usage,
    /// Bloques para leer: texto y peticiones de herramienta.
    pub content: Vec<Block>,
    /// Mensaje del asistente tal como hay que devolverlo en el historial.
    pub message: Message,
    /// Lo que el proveedor cuenta de la llamada, si lo cuenta.
    pub stats: CallStats,
}

/// Datos de una llamada que da el proveedor (para ver dónde se va el
/// tiempo). `None` si no los da.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CallStats {
    /// Tokens de razonamiento (incluidos en `usage.output_tokens`).
    pub thinking_tokens: Option<u64>,
    /// Tiempo dentro de la API (sin el arranque del cliente).
    pub api_ms: Option<u64>,
    /// Hasta el primer token.
    pub ttft_ms: Option<u64>,
    /// Vueltas internas del cliente (Claude Code da una más para la salida estructurada).
    pub internal_turns: Option<u64>,
}

impl Response {
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                Block::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    pub fn tool_uses(&self) -> Vec<(&str, &str, &Value)> {
        self.content
            .iter()
            .filter_map(|b| match b {
                Block::ToolUse { id, name, input } => Some((id.as_str(), name.as_str(), input)),
                _ => None,
            })
            .collect()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("límite de peticiones del proveedor (reintentar en {retry_after_secs:?} s)")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("el proveedor está sobrecargado")]
    Overloaded,
    #[error("credenciales del proveedor no válidas o sin permiso: {0}")]
    Auth(String),
    #[error("petición no válida: {0}")]
    InvalidRequest(String),
    #[error("error del proveedor ({status}): {message}")]
    Server { status: u16, message: String },
    #[error("error de red: {0}")]
    Transport(String),
    #[error("respuesta del proveedor no válida: {0}")]
    Decode(String),
}

impl LlmError {
    /// Errores que pueden ir bien si se repite la petición.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Overloaded | Self::Server { .. } | Self::Transport(_)
        )
    }
}
