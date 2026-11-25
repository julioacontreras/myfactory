//! Adaptador de Claude sobre la API HTTP de Messages (no hay SDK oficial de
//! Anthropic para Rust).
//!
//! Lo específico de Claude se queda aquí:
//! - `anthropic-version: 2026-10-21`; razonamiento adaptativo (siempre activo
//!   en los modelos 5.5), controlado con `output_config.effort`.
//! - Sin `tool_choice` forzado (los modelos 5.5 lo rechazan): `auto` y
//!   herramientas `strict` para que los argumentos cumplan el esquema.
//! - Caché de prompts automática (`cache_control` en la petición): el
//!   prefijo estable (herramientas y sistema) se reutiliza en cada turno.
//! - Fallback en el servidor ante rechazos de los clasificadores en Claude
//!   Opus 5.5 y Claude Sonnet 5.5 (`fallbacks: "default"`), desactivable.
//! - Los bloques del asistente vuelven al historial sin cambios (razonamiento
//!   incluido), salvo lo que la API pide omitir tras un fallback.
//! - Reintentos ante 429, 529, 5xx y errores de red.

use std::time::Duration;

use serde_json::{Value, json};

use crate::pricing::Pricing;
use crate::types::{Block, LlmError, Message, Request, Response, Role, StopReason, Usage};

const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// Modelos en los que se activa el fallback del servidor con `"default"`.
const FALLBACK_MODELS: &[&str] = &["claude-opus-5-5", "claude-sonnet-5-5"];

#[derive(Clone, Debug)]
pub struct ClaudeConfig {
    pub api_key: String,
    pub base_url: String,
    pub timeout: Duration,
    pub max_retries: u32,
    /// Fallback en el servidor ante rechazos (por defecto, activado).
    pub server_fallbacks: bool,
    pub pricing: Pricing,
}

impl ClaudeConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: "https://api.anthropic.com".into(),
            timeout: Duration::from_secs(600),
            max_retries: 3,
            server_fallbacks: true,
            pricing: Pricing::builtin(),
        }
    }
}

pub struct Claude {
    config: ClaudeConfig,
    http: reqwest::Client,
}

impl Claude {
    pub fn new(config: ClaudeConfig) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(config.timeout)
            .user_agent("myfactory-llm")
            .build()?;
        Ok(Self { config, http })
    }

    fn uses_fallbacks(&self, model: &str) -> bool {
        self.config.server_fallbacks && FALLBACK_MODELS.contains(&model)
    }

    async fn send_once(&self, body: &Value, fallbacks: bool) -> Result<Value, LlmError> {
        let mut req = self
            .http
            .post(format!(
                "{}/v1/messages",
                self.config.base_url.trim_end_matches('/')
            ))
            .header("x-api-key", &self.config.api_key)
            .header("anthropic-version", API_VERSION)
            .json(body);
        if fallbacks {
            req = req.header("anthropic-beta", FALLBACK_BETA);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| LlmError::Transport(e.to_string()))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        let text = resp
            .text()
            .await
            .map_err(|e| LlmError::Transport(e.to_string()))?;
        if status == 200 {
            return serde_json::from_str(&text).map_err(|e| LlmError::Decode(e.to_string()));
        }
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["error"]["message"].as_str().map(String::from))
            .unwrap_or_else(|| text.chars().take(500).collect());
        Err(match status {
            400 | 404 | 413 | 422 => LlmError::InvalidRequest(message),
            401 | 403 => LlmError::Auth(message),
            429 => LlmError::RateLimited {
                retry_after_secs: retry_after,
            },
            529 => LlmError::Overloaded,
            s => LlmError::Server { status: s, message },
        })
    }
}

#[tonic::async_trait]
impl crate::LlmProvider for Claude {
    fn name(&self) -> &str {
        "claude"
    }

    async fn complete(&self, request: &Request) -> Result<Response, LlmError> {
        let fallbacks = self.uses_fallbacks(&request.model);
        let body = request_body(request, fallbacks);
        let mut attempt = 0;
        loop {
            match self.send_once(&body, fallbacks).await {
                Ok(v) => return parse_response(&v, &request.model, &self.config.pricing),
                Err(e) if e.is_retryable() && attempt < self.config.max_retries => {
                    let wait = match &e {
                        LlmError::RateLimited {
                            retry_after_secs: Some(s),
                        } => Duration::from_secs((*s).min(60)),
                        _ => Duration::from_secs(2u64.pow(attempt + 1)),
                    };
                    tracing::warn!(error = %e, attempt, ?wait, "reintento de la llamada a Claude");
                    tokio::time::sleep(wait).await;
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

fn block_json(b: &Block) -> Value {
    match b {
        Block::Text(t) => json!({"type": "text", "text": t}),
        Block::ToolUse { id, name, input } => {
            json!({"type": "tool_use", "id": id, "name": name, "input": input})
        }
        Block::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => json!({
            "type": "tool_result",
            "tool_use_id": tool_use_id,
            "content": content,
            "is_error": is_error,
        }),
        Block::Raw(v) => v.clone(),
    }
}

fn message_json(m: &Message) -> Value {
    json!({
        "role": match m.role { Role::User => "user", Role::Assistant => "assistant" },
        "content": m.content.iter().map(block_json).collect::<Vec<_>>(),
    })
}

/// Cuerpo JSON de la petición.
pub fn request_body(r: &Request, fallbacks: bool) -> Value {
    let mut body = json!({
        "model": r.model,
        "max_tokens": r.max_tokens,
        "messages": r.messages.iter().map(message_json).collect::<Vec<_>>(),
        // Caché automática: el prefijo estable se reutiliza en cada turno.
        "cache_control": {"type": "ephemeral"},
    });
    if !r.system.is_empty() {
        body["system"] = json!(r.system);
    }
    if !r.tools.is_empty() {
        body["tools"] = r
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.input_schema,
                    "strict": true,
                })
            })
            .collect();
    }
    let mut output_config = serde_json::Map::new();
    if let Some(e) = r.effort {
        output_config.insert("effort".into(), json!(e.as_str()));
    }
    if let Some(schema) = &r.json_schema {
        output_config.insert(
            "format".into(),
            json!({"type": "json_schema", "schema": schema}),
        );
    }
    if !output_config.is_empty() {
        body["output_config"] = Value::Object(output_config);
    }
    if fallbacks {
        body["fallbacks"] = json!("default");
    }
    body
}

fn tokens(u: &Value, key: &str) -> u64 {
    u[key].as_u64().unwrap_or(0)
}

/// Uso y coste. `usage.iterations` (si está) cuenta cada intento, también
/// los de fallback, cada uno al precio de su modelo.
fn usage(v: &Value, served_model: &str, pricing: &Pricing) -> Usage {
    let u = &v["usage"];
    let entries: Vec<&Value> = match u["iterations"].as_array() {
        Some(it) if !it.is_empty() => it.iter().collect(),
        _ => vec![u],
    };
    let mut total = Usage::default();
    for e in entries {
        let model = e["model"].as_str().unwrap_or(served_model);
        let part = Usage {
            input_tokens: tokens(e, "input_tokens"),
            output_tokens: tokens(e, "output_tokens"),
            cache_read_tokens: tokens(e, "cache_read_input_tokens"),
            cache_write_tokens: tokens(e, "cache_creation_input_tokens"),
            cost_micros_usd: 0,
        };
        let cost = pricing.cost_micros(model, &part);
        total.add(&Usage {
            cost_micros_usd: cost,
            ..part
        });
    }
    total
}

/// Bloques del asistente que vuelven al historial. Tras un fallback, la API
/// pide omitir el razonamiento y las llamadas a herramientas anteriores a la
/// última marca `fallback` (que se queda en su sitio).
fn history_blocks(content: &[Value]) -> Vec<Block> {
    let last_fallback = content
        .iter()
        .rposition(|b| b["type"].as_str() == Some("fallback"));
    content
        .iter()
        .enumerate()
        .filter(|(i, b)| match last_fallback {
            Some(f) if *i < f => !matches!(
                b["type"].as_str(),
                Some("thinking" | "redacted_thinking" | "tool_use" | "server_tool_use")
            ),
            _ => true,
        })
        .map(|(_, b)| Block::Raw(b.clone()))
        .collect()
}

/// Convierte la respuesta JSON de la API.
pub fn parse_response(
    v: &Value,
    requested_model: &str,
    pricing: &Pricing,
) -> Result<Response, LlmError> {
    let model = v["model"].as_str().unwrap_or(requested_model).to_owned();
    let content_json = v["content"]
        .as_array()
        .ok_or_else(|| LlmError::Decode("falta content".into()))?;
    let mut content = Vec::new();
    for b in content_json {
        match b["type"].as_str() {
            Some("text") => content.push(Block::Text(b["text"].as_str().unwrap_or("").into())),
            Some("tool_use") => content.push(Block::ToolUse {
                id: b["id"].as_str().unwrap_or("").into(),
                name: b["name"].as_str().unwrap_or("").into(),
                input: b["input"].clone(),
            }),
            _ => {}
        }
    }
    let stop_reason = match v["stop_reason"].as_str() {
        Some("end_turn") | Some("stop_sequence") => StopReason::EndTurn,
        Some("tool_use") => StopReason::ToolUse,
        Some("max_tokens") => StopReason::MaxTokens,
        Some("pause_turn") => StopReason::PauseTurn,
        Some("refusal") => StopReason::Refusal {
            category: v["stop_details"]["category"].as_str().map(String::from),
        },
        Some(other) => StopReason::Other(other.into()),
        None => StopReason::Other("desconocido".into()),
    };
    Ok(Response {
        usage: usage(v, &model, pricing),
        model,
        stop_reason,
        content,
        message: Message {
            role: Role::Assistant,
            content: history_blocks(content_json),
        },
        stats: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Effort, ToolDef};

    #[test]
    fn builds_request_body() {
        let mut r = Request::new("claude-opus-5-5", "Eres un programador.");
        r.effort = Some(Effort::High);
        r.tools.push(ToolDef {
            name: "read_file".into(),
            description: "Lee un fichero".into(),
            input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}},
                "required": ["path"], "additionalProperties": false}),
        });
        r.messages.push(Message::user_text("Hola"));
        r.messages.push(Message {
            role: Role::Assistant,
            content: vec![
                Block::Raw(json!({"type": "thinking", "thinking": "", "signature": "abc"})),
                Block::Raw(json!({"type": "tool_use", "id": "t1", "name": "read_file", "input": {"path": "a"}})),
            ],
        });
        r.messages
            .push(Message::tool_results(vec![Block::ToolResult {
                tool_use_id: "t1".into(),
                content: "x".into(),
                is_error: false,
            }]));
        let b = request_body(&r, true);
        assert_eq!(b["model"], "claude-opus-5-5");
        assert_eq!(b["output_config"]["effort"], "high");
        assert_eq!(b["tools"][0]["strict"], true);
        assert_eq!(b["fallbacks"], "default");
        assert!(b.get("tool_choice").is_none(), "sin tool_choice forzado");
        assert!(
            b.get("thinking").is_none(),
            "razonamiento adaptativo por defecto"
        );
        assert_eq!(b["cache_control"]["type"], "ephemeral");
        // El bloque de razonamiento vuelve sin cambios.
        assert_eq!(b["messages"][1]["content"][0]["signature"], "abc");
        assert_eq!(b["messages"][2]["content"][0]["type"], "tool_result");
    }

    #[test]
    fn parses_tool_use_and_cost() {
        let v = json!({
            "model": "claude-opus-5-5",
            "stop_reason": "tool_use",
            "content": [
                {"type": "thinking", "thinking": "", "signature": "s"},
                {"type": "text", "text": "Leo el fichero."},
                {"type": "tool_use", "id": "t1", "name": "read_file", "input": {"path": "a.ts"}}
            ],
            "usage": {"input_tokens": 1000, "output_tokens": 200,
                      "cache_read_input_tokens": 10000, "cache_creation_input_tokens": 0}
        });
        let r = parse_response(&v, "claude-opus-5-5", &Pricing::builtin()).unwrap();
        assert_eq!(r.stop_reason, StopReason::ToolUse);
        assert_eq!(
            r.tool_uses(),
            vec![("t1", "read_file", &json!({"path": "a.ts"}))]
        );
        assert_eq!(r.text(), "Leo el fichero.");
        assert_eq!(
            r.message.content.len(),
            3,
            "el razonamiento vuelve al historial"
        );
        // 1000 x 4 + 200 x 20 + 10000 x 0,20 = 4000 + 4000 + 2000 µ$
        assert_eq!(r.usage.cost_micros_usd, 10_000);
    }

    #[test]
    fn refusal_and_fallback_history() {
        let v = json!({
            "model": "claude-opus-4-8",
            "stop_reason": "end_turn",
            "content": [
                {"type": "thinking", "thinking": "", "signature": "s1"},
                {"type": "fallback", "from": {"model": "claude-opus-5-5"}, "to": {"model": "claude-opus-4-8"}},
                {"type": "text", "text": "ok"}
            ],
            "usage": {"input_tokens": 0, "output_tokens": 0, "iterations": [
                {"type": "message", "model": "claude-opus-5-5", "input_tokens": 100, "output_tokens": 0},
                {"type": "fallback_message", "model": "claude-opus-4-8", "input_tokens": 100, "output_tokens": 10}
            ]}
        });
        let r = parse_response(&v, "claude-opus-5-5", &Pricing::builtin()).unwrap();
        assert_eq!(r.model, "claude-opus-4-8");
        let kinds: Vec<_> = r
            .message
            .content
            .iter()
            .map(|b| match b {
                Block::Raw(v) => v["type"].as_str().unwrap().to_owned(),
                _ => "?".into(),
            })
            .collect();
        assert_eq!(
            kinds,
            ["fallback", "text"],
            "sin el razonamiento anterior al fallback"
        );
        // 100 x 4 + (100 x 5 + 10 x 25)
        assert_eq!(r.usage.cost_micros_usd, 400 + 500 + 250);

        let refused = json!({"model": "claude-opus-5-5", "stop_reason": "refusal",
            "stop_details": {"type": "refusal", "category": "cyber"}, "content": [],
            "usage": {"input_tokens": 5, "output_tokens": 0}});
        let r = parse_response(&refused, "claude-opus-5-5", &Pricing::builtin()).unwrap();
        assert_eq!(
            r.stop_reason,
            StopReason::Refusal {
                category: Some("cyber".into())
            }
        );
    }

    #[tokio::test]
    async fn retries_and_maps_errors() {
        use crate::LlmProvider;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        // Servidor falso: 529 la primera vez, después una respuesta válida.
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let app = axum::Router::new().route(
            "/v1/messages",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
                let c = c.clone();
                async move {
                    assert_eq!(headers["anthropic-version"], API_VERSION);
                    assert_eq!(headers["x-api-key"], "k");
                    assert!(body.contains("\"model\":\"claude-haiku-5-5\""));
                    if c.fetch_add(1, Ordering::SeqCst) == 0 {
                        return (
                            axum::http::StatusCode::from_u16(529).unwrap(),
                            r#"{"type":"error","error":{"type":"overloaded_error","message":"x"}}"#
                                .to_owned(),
                        );
                    }
                    (
                        axum::http::StatusCode::OK,
                        json!({
                            "model": "claude-haiku-5-5", "stop_reason": "end_turn",
                            "content": [{"type": "text", "text": "hola"}],
                            "usage": {"input_tokens": 10, "output_tokens": 2}
                        })
                        .to_string(),
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let mut cfg = ClaudeConfig::new("k");
        cfg.base_url = format!("http://{addr}");
        let claude = Claude::new(cfg).unwrap();
        let mut r = Request::new("claude-haiku-5-5", "");
        r.messages.push(Message::user_text("hola"));
        // El primer reintento espera 2 s.
        let resp = claude.complete(&r).await.unwrap();
        assert_eq!(resp.text(), "hola");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
