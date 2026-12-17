//! Modelos locales con una API compatible con OpenAI (`/v1/chat/completions`):
//! `mlx_lm.server`, Ollama o llama.cpp.
//!
//! - El coste es 0: el modelo corre en la máquina. Los tokens sí se cuentan
//!   (si el servidor los da).
//! - Herramientas con `tools`/`tool_calls` de OpenAI; el Student no las usa,
//!   pero así el proveedor sirve también para el bucle normal.
//! - Salida estructurada con `response_format: json_schema`.
//! - `effort` no tiene equivalente y se ignora.
//! - Reintentos ante 429, 5xx y errores de red, como el de Claude.

use std::time::Duration;

use serde_json::{Value, json};

use crate::types::*;

#[derive(Clone, Debug)]
pub struct LocalConfig {
    /// Raíz del servidor (`http://host.docker.internal:8080`).
    pub base_url: String,
    /// Nombre del modelo que se manda al servidor en lugar del de los
    /// ajustes (`default_model` en `mlx_lm.server`, `qwen2.5-coder:1.5b` en
    /// Ollama). Sin él, va el de los ajustes.
    pub served_model: Option<String>,
    pub timeout: Duration,
    pub max_retries: u32,
}

impl LocalConfig {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            served_model: None,
            timeout: Duration::from_secs(600),
            max_retries: 2,
        }
    }
}

pub struct Local {
    config: LocalConfig,
    http: reqwest::Client,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// El proveedor, si está configurado: `LOCAL_LLM_URL` y, opcional,
/// `LOCAL_LLM_MODEL` (el nombre que se manda al servidor).
pub fn from_env() -> anyhow::Result<Option<Local>> {
    let Some(url) = var("LOCAL_LLM_URL") else {
        return Ok(None);
    };
    let mut cfg = LocalConfig::new(url);
    cfg.served_model = var("LOCAL_LLM_MODEL");
    if let Some(s) = var("LOCAL_LLM_TIMEOUT_SECONDS") {
        cfg.timeout = Duration::from_secs(s.parse()?);
    }
    Ok(Some(Local::new(cfg)?))
}

impl Local {
    pub fn new(config: LocalConfig) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(config.timeout)
            .user_agent("myfactory-llm")
            .build()?;
        Ok(Self { config, http })
    }

    async fn send_once(&self, body: &Value) -> Result<Value, LlmError> {
        let resp = self
            .http
            .post(format!(
                "{}/v1/chat/completions",
                self.config.base_url.trim_end_matches('/')
            ))
            .json(body)
            .send()
            .await
            .map_err(|e| LlmError::Transport(e.to_string()))?;
        let status = resp.status().as_u16();
        let text = resp
            .text()
            .await
            .map_err(|e| LlmError::Transport(e.to_string()))?;
        if status == 200 {
            return serde_json::from_str(&text).map_err(|e| LlmError::Decode(e.to_string()));
        }
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| {
                v["error"]["message"]
                    .as_str()
                    .or(v["error"].as_str())
                    .map(String::from)
            })
            .unwrap_or_else(|| text.chars().take(500).collect());
        Err(match status {
            400 | 404 | 413 | 422 => LlmError::InvalidRequest(message),
            401 | 403 => LlmError::Auth(message),
            429 => LlmError::RateLimited {
                retry_after_secs: None,
            },
            503 => LlmError::Overloaded,
            s => LlmError::Server { status: s, message },
        })
    }
}

#[tonic::async_trait]
impl crate::LlmProvider for Local {
    fn name(&self) -> &str {
        "local"
    }

    async fn complete(&self, request: &Request) -> Result<Response, LlmError> {
        let model = self
            .config
            .served_model
            .clone()
            .unwrap_or_else(|| request.model.clone());
        let body = request_body(request, &model);
        let mut attempt = 0;
        let started = std::time::Instant::now();
        loop {
            match self.send_once(&body).await {
                Ok(v) => {
                    let mut r = parse_response(&v, &request.model)?;
                    r.stats.api_ms = Some(started.elapsed().as_millis() as u64);
                    return Ok(r);
                }
                Err(e) if e.is_retryable() && attempt < self.config.max_retries => {
                    let wait = Duration::from_secs(2u64.pow(attempt + 1));
                    tracing::warn!(error = %e, attempt, ?wait, "reintento de la llamada al modelo local");
                    tokio::time::sleep(wait).await;
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

/// Mensajes de OpenAI de un mensaje neutral: el texto y las peticiones de
/// herramienta van en uno; cada resultado de herramienta, en uno propio.
fn messages_json(m: &Message) -> Vec<Value> {
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut out = Vec::new();
    for b in &m.content {
        match b {
            Block::Text(t) => text.push_str(t),
            Block::ToolUse { id, name, input } => calls.push(json!({
                "id": id, "type": "function",
                "function": {"name": name, "arguments": input.to_string()},
            })),
            Block::ToolResult {
                tool_use_id,
                content,
                ..
            } => out.push(json!({"role": "tool", "tool_call_id": tool_use_id, "content": content})),
            Block::Raw(v) => {
                // Lo que devolvió este proveedor: el mensaje del asistente tal cual.
                if v.get("role").is_some() {
                    out.push(v.clone());
                }
            }
        }
    }
    if !text.is_empty() || !calls.is_empty() {
        let role = match m.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        let mut msg = json!({"role": role, "content": text});
        if !calls.is_empty() {
            msg["tool_calls"] = Value::Array(calls);
        }
        out.insert(0, msg);
    }
    out
}

/// Tokens hacia atrás en los que mira la penalización por repetición.
const REPETITION_CONTEXT: u32 = 64;

/// Cuerpo JSON de la petición.
pub fn request_body(r: &Request, model: &str) -> Value {
    let mut messages = Vec::new();
    if !r.system.is_empty() {
        messages.push(json!({"role": "system", "content": r.system}));
    }
    for m in &r.messages {
        messages.extend(messages_json(m));
    }
    let mut body = json!({
        "model": model,
        "messages": messages,
        "max_tokens": r.max_tokens,
        "temperature": r.temperature.unwrap_or(0.0),
        "stream": false,
    });
    if let Some(p) = r.repetition_penalty {
        body["repetition_penalty"] = json!(p);
        body["repetition_context_size"] = json!(REPETITION_CONTEXT);
    }
    if !r.tools.is_empty() {
        body["tools"] = r
            .tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t.name, "description": t.description, "parameters": t.input_schema,
                }})
            })
            .collect();
    }
    if let Some(schema) = &r.json_schema {
        body["response_format"] = json!({
            "type": "json_schema",
            "json_schema": {"name": "respuesta", "schema": schema, "strict": true},
        });
    }
    body
}

/// Convierte la respuesta JSON del servidor.
pub fn parse_response(v: &Value, requested_model: &str) -> Result<Response, LlmError> {
    let choice = v["choices"]
        .get(0)
        .ok_or_else(|| LlmError::Decode("falta choices".into()))?;
    let msg = &choice["message"];
    let mut content = Vec::new();
    if let Some(t) = msg["content"].as_str().filter(|t| !t.is_empty()) {
        content.push(Block::Text(t.to_owned()));
    }
    for c in msg["tool_calls"].as_array().into_iter().flatten() {
        let args = c["function"]["arguments"].as_str().unwrap_or("{}");
        content.push(Block::ToolUse {
            id: c["id"].as_str().unwrap_or("").to_owned(),
            name: c["function"]["name"].as_str().unwrap_or("").to_owned(),
            input: serde_json::from_str(args).unwrap_or(Value::Object(Default::default())),
        });
    }
    let stop_reason = match choice["finish_reason"].as_str() {
        Some("stop") | None => {
            if content.iter().any(|b| matches!(b, Block::ToolUse { .. })) {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            }
        }
        Some("tool_calls") => StopReason::ToolUse,
        Some("length") => StopReason::MaxTokens,
        Some(other) => StopReason::Other(other.into()),
    };
    let u = &v["usage"];
    let mut history =
        json!({"role": "assistant", "content": msg["content"].as_str().unwrap_or("")});
    if let Some(calls) = msg.get("tool_calls").filter(|c| c.is_array()) {
        history["tool_calls"] = calls.clone();
    }
    Ok(Response {
        // El de los ajustes: el servidor puede contestar con una ruta o un alias.
        model: requested_model.to_owned(),
        stop_reason,
        usage: Usage {
            input_tokens: u["prompt_tokens"].as_u64().unwrap_or(0),
            output_tokens: u["completion_tokens"].as_u64().unwrap_or(0),
            ..Default::default()
        },
        content,
        message: Message {
            role: Role::Assistant,
            content: vec![Block::Raw(history)],
        },
        stats: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LlmProvider;

    #[test]
    fn builds_body_with_tools_and_history() {
        let mut r = Request::new("student", "Eres un programador.");
        r.tools.push(ToolDef {
            name: "read_file".into(),
            description: "Lee".into(),
            input_schema: json!({"type": "object"}),
        });
        r.messages.push(Message::user_text("hola"));
        r.messages.push(Message {
            role: Role::Assistant,
            content: vec![Block::Raw(json!({"role": "assistant", "content": "",
                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]}))],
        });
        r.messages
            .push(Message::tool_results(vec![Block::ToolResult {
                tool_use_id: "c1".into(),
                content: "x".into(),
                is_error: false,
            }]));
        let b = request_body(&r, "default_model");
        assert_eq!(b["model"], "default_model");
        let roles: Vec<_> = b["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool"]);
        assert_eq!(b["tools"][0]["function"]["name"], "read_file");
    }

    #[test]
    fn parses_text_and_tool_calls() {
        let v = json!({"choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant",
            "content": null, "tool_calls": [{"id": "c1", "type": "function",
            "function": {"name": "read_file", "arguments": "{\"path\":\"a\"}"}}]}}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 3}});
        let r = parse_response(&v, "student").unwrap();
        assert_eq!(r.stop_reason, StopReason::ToolUse);
        assert_eq!(
            r.tool_uses(),
            vec![("c1", "read_file", &json!({"path": "a"}))]
        );
        assert_eq!(r.usage.input_tokens, 10);
        assert_eq!(r.usage.cost_micros_usd, 0);
    }

    #[test]
    fn repetition_penalty_only_when_asked() {
        let mut r = Request::new("student", "sys");
        assert!(request_body(&r, "m").get("repetition_penalty").is_none());
        r.repetition_penalty = Some(1.05);
        let b = request_body(&r, "m");
        assert!((b["repetition_penalty"].as_f64().unwrap() - 1.05).abs() < 1e-6);
        assert_eq!(b["repetition_context_size"], 64);
    }

    #[test]
    fn temperature_is_zero_unless_asked() {
        let mut r = Request::new("student", "sys");
        assert_eq!(request_body(&r, "m")["temperature"], 0.0);
        r.temperature = Some(0.5);
        assert!((request_body(&r, "m")["temperature"].as_f64().unwrap() - 0.5).abs() < 1e-6);
    }

    #[tokio::test]
    async fn calls_a_compatible_server() {
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(|body: String| async move {
                let b: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(b["model"], "default_model");
                json!({"choices": [{"finish_reason": "stop",
                    "message": {"role": "assistant", "content": "fn x() {}"}}],
                    "usage": {"prompt_tokens": 5, "completion_tokens": 4}})
                .to_string()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut cfg = LocalConfig::new(format!("http://{addr}"));
        cfg.served_model = Some("default_model".into());
        let local = Local::new(cfg).unwrap();
        let mut r = Request::new("student", "");
        r.messages.push(Message::user_text("hola"));
        let resp = local.complete(&r).await.unwrap();
        assert_eq!(resp.text(), "fn x() {}");
        assert_eq!(resp.model, "student");
        assert_eq!(resp.usage.output_tokens, 4);
    }
}
