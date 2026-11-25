//! Claude con la suscripción de Claude Code (Pro/Max), en lugar de la API
//! por tokens: cada petición es una ejecución de `claude -p` (el binario
//! oficial, sin modificar) con el token de `claude setup-token`
//! (`CLAUDE_CODE_OAUTH_TOKEN`).
//!
//! - Aislado: carpeta temporal vacía, system prompt propio, sin las
//!   herramientas de Claude Code, sin MCP ni configuración local. Sin esto,
//!   Claude Code carga ~100k tokens de contexto propio en cada llamada.
//! - Sin `ANTHROPIC_API_KEY` en el entorno: con ella, `claude -p` cobraría
//!   por tokens.
//! - Salida estructurada con `--json-schema` (`structured_output`).
//! - Herramientas: `claude -p` no admite herramientas de fuera, así que se le
//!   describen y responde un JSON con `tool_calls`, que se devuelven como
//!   peticiones de herramienta normales: el bucle del agente no cambia.
//!
//! El coste es 0: la suscripción no cobra por tokens (gasta su cuota de 5
//! horas y semanal). Los tokens sí se cuentan.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::types::*;

#[derive(Clone, Debug)]
pub struct ClaudeCodeConfig {
    /// El binario (`claude`).
    pub binary: PathBuf,
    /// Token de `claude setup-token`. Sin él, usa la sesión con la que esté
    /// iniciado `claude` (desarrollo local).
    pub oauth_token: Option<String>,
    /// Tiempo máximo de una llamada.
    pub timeout: Duration,
    /// Turnos de Claude Code por llamada (la salida estructurada usa uno).
    pub max_turns: u32,
}

impl Default for ClaudeCodeConfig {
    fn default() -> Self {
        Self {
            binary: "claude".into(),
            oauth_token: None,
            timeout: Duration::from_secs(15 * 60),
            max_turns: 4,
        }
    }
}

pub struct ClaudeCode {
    cfg: ClaudeCodeConfig,
}

impl ClaudeCode {
    pub fn new(cfg: ClaudeCodeConfig) -> Self {
        Self { cfg }
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// La IA va por la suscripción: `LLM_PROVIDER=claude-code`. Entonces los
/// perfiles que dicen `claude` también usan este proveedor.
pub fn is_default() -> bool {
    var("LLM_PROVIDER").as_deref() == Some("claude-code")
}

/// El proveedor, si está configurado: un token de `claude setup-token`
/// (`CLAUDE_CODE_OAUTH_TOKEN_FILE` o `CLAUDE_CODE_OAUTH_TOKEN`) o
/// `LLM_PROVIDER=claude-code` (con la sesión del `claude` instalado).
/// `CLAUDE_CODE_BIN` cambia el binario.
pub fn from_env() -> anyhow::Result<Option<ClaudeCode>> {
    let token = match var("CLAUDE_CODE_OAUTH_TOKEN_FILE") {
        Some(path) => std::fs::read_to_string(&path)
            .map(|t| t.trim().to_owned())
            .ok()
            .filter(|t| !t.is_empty()),
        None => var("CLAUDE_CODE_OAUTH_TOKEN"),
    };
    if token.is_none() && !is_default() {
        return Ok(None);
    }
    let mut cfg = ClaudeCodeConfig {
        oauth_token: token,
        ..Default::default()
    };
    if let Some(bin) = var("CLAUDE_CODE_BIN") {
        cfg.binary = bin.into();
    }
    Ok(Some(ClaudeCode::new(cfg)))
}

/// Ids únicos de las peticiones de herramienta.
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// Respuesta con herramientas: lo que dice y las que quiere usar.
fn tools_schema(tools: &[ToolDef]) -> Value {
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    json!({
        "type": "object",
        "properties": {
            "text": {"type": "string"},
            "tool_calls": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string", "enum": names},
                        "input": {"type": "object"}
                    },
                    "required": ["name", "input"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["text", "tool_calls"],
        "additionalProperties": false
    })
}

/// Instrucciones del protocolo de herramientas, detrás del system prompt.
fn tools_protocol(tools: &[ToolDef]) -> String {
    let mut s = String::from(
        "\n\n## Herramientas\n\nTienes estas herramientas. No las ejecutas tú: pides usarlas y recibes su resultado en el siguiente mensaje.\n",
    );
    for t in tools {
        s.push_str(&format!(
            "\n### {}\n{}\nEntrada (JSON Schema): {}\n",
            t.name, t.description, t.input_schema
        ));
    }
    s.push_str(
        "\nResponde siempre con el objeto JSON pedido: `text`, lo que dices, y `tool_calls`, las herramientas que quieres usar ahora (cada una con su `name` y su `input`). Cuando hayas terminado, `tool_calls` vacío y en `text` tu respuesta final.",
    );
    s
}

/// La conversación como texto: Claude Code recibe un solo mensaje.
fn transcript(messages: &[Message]) -> String {
    let mut s = String::new();
    for m in messages {
        for b in &m.content {
            match (m.role, b) {
                (Role::User, Block::Text(t)) => {
                    s.push_str(&format!("## Mensaje\n\n{t}\n\n"));
                }
                (
                    Role::User,
                    Block::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    },
                ) => {
                    let what = if *is_error { " (error)" } else { "" };
                    s.push_str(&format!(
                        "## Resultado de la herramienta (id {tool_use_id}){what}\n\n{content}\n\n"
                    ));
                }
                (Role::Assistant, Block::Text(t)) if !t.trim().is_empty() => {
                    s.push_str(&format!("## Tu respuesta anterior\n\n{t}\n\n"));
                }
                (Role::Assistant, Block::ToolUse { id, name, input }) => {
                    s.push_str(&format!(
                        "## Pediste la herramienta {name} (id {id})\n\n{input}\n\n"
                    ));
                }
                _ => {}
            }
        }
    }
    if messages.len() > 1 {
        s.push_str("Sigue desde aquí: responde al último mensaje.\n");
    }
    s
}

/// Un error de `claude -p`, por su texto.
fn error_of(text: &str) -> LlmError {
    let lower = text.to_ascii_lowercase();
    if lower.contains("usage limit")
        || lower.contains("rate limit")
        || lower.contains("limit reached")
    {
        LlmError::RateLimited {
            retry_after_secs: None,
        }
    } else if lower.contains("overloaded") {
        LlmError::Overloaded
    } else if lower.contains("can't reach")
        || lower.contains("enotfound")
        || lower.contains("econnreset")
        || lower.contains("econnrefused")
        || lower.contains("etimedout")
        || lower.contains("network error")
    {
        // Sin red (p. ej. al despertar el equipo): se puede repetir.
        LlmError::Transport(text.chars().take(500).collect())
    } else if lower.contains("invalid api key")
        || lower.contains("not logged in")
        || lower.contains("authentication")
        || lower.contains("oauth")
        || lower.contains("/login")
    {
        LlmError::Auth(text.chars().take(500).collect())
    } else {
        LlmError::Server {
            status: 0,
            message: text.chars().take(1000).collect(),
        }
    }
}

#[tonic::async_trait]
impl crate::LlmProvider for ClaudeCode {
    fn name(&self) -> &str {
        "claude-code"
    }

    async fn complete(&self, request: &Request) -> Result<Response, LlmError> {
        let with_tools = !request.tools.is_empty();
        let mut system = request.system.clone();
        let schema = if with_tools {
            system.push_str(&tools_protocol(&request.tools));
            Some(tools_schema(&request.tools))
        } else {
            request.json_schema.clone()
        };

        // Carpeta propia y vacía: ni CLAUDE.md, ni configuración, ni sesiones.
        let dir = std::env::temp_dir().join(format!(
            "myfactory-claude-code-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).map_err(|e| LlmError::Transport(e.to_string()))?;
        let cleanup = scopeguard(dir.clone());
        let system_file = dir.join("system.md");
        std::fs::write(&system_file, &system).map_err(|e| LlmError::Transport(e.to_string()))?;

        let mut cmd = tokio::process::Command::new(&self.cfg.binary);
        cmd.current_dir(&dir)
            .args(["-p", "--output-format", "json", "--tools", ""])
            .args(["--max-turns", &self.cfg.max_turns.to_string()])
            .args(["--no-session-persistence", "--strict-mcp-config"])
            .args(["--setting-sources", "", "--disable-slash-commands"])
            .arg("--system-prompt-file")
            .arg(&system_file)
            .args(["--model", &request.model])
            // Con una clave de API en el entorno, `claude -p` cobraría por tokens.
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_AUTH_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(s) = &schema {
            cmd.arg("--json-schema").arg(s.to_string());
        }
        if let Some(token) = &self.cfg.oauth_token {
            // Una configuración propia: solo el token, nada de la máquina.
            cmd.env("CLAUDE_CODE_OAUTH_TOKEN", token)
                .env("CLAUDE_CONFIG_DIR", dir.join("config"));
        }
        let mut child = cmd.spawn().map_err(|e| {
            LlmError::Transport(format!(
                "no se pudo ejecutar {}: {e} (¿está instalado Claude Code?)",
                self.cfg.binary.display()
            ))
        })?;
        let prompt = transcript(&request.messages);
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(prompt.as_bytes())
                .await
                .map_err(|e| LlmError::Transport(e.to_string()))?;
        }
        let out = tokio::time::timeout(self.cfg.timeout, child.wait_with_output())
            .await
            .map_err(|_| LlmError::Transport("Claude Code no respondió a tiempo".into()))?
            .map_err(|e| LlmError::Transport(e.to_string()))?;
        drop(cleanup);

        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        // La salida es un objeto JSON (puede haber avisos antes).
        let parsed: Option<Value> = stdout
            .find('{')
            .and_then(|i| serde_json::from_str(&stdout[i..]).ok());
        let Some(v) = parsed else {
            return Err(error_of(&format!("{stderr}{stdout}")));
        };
        if v["is_error"] == true || !out.status.success() {
            let msg = v["result"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{} {stderr}", v["terminal_reason"]));
            return Err(error_of(&msg));
        }

        let u = &v["usage"];
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        let usage = Usage {
            input_tokens: n("input_tokens"),
            output_tokens: n("output_tokens"),
            cache_read_tokens: n("cache_read_input_tokens"),
            cache_write_tokens: n("cache_creation_input_tokens"),
            // La suscripción no cobra por tokens.
            cost_micros_usd: 0,
        };

        let mut content = Vec::new();
        let mut stop = StopReason::EndTurn;
        if with_tools {
            let s = v.get("structured_output").ok_or_else(|| {
                LlmError::Decode("Claude Code no devolvió la respuesta pedida".into())
            })?;
            if let Some(t) = s["text"].as_str().filter(|t| !t.trim().is_empty()) {
                content.push(Block::Text(t.to_owned()));
            }
            for call in s["tool_calls"].as_array().into_iter().flatten() {
                let id = format!(
                    "cc{}_{}",
                    std::process::id(),
                    NEXT_ID.fetch_add(1, Ordering::Relaxed)
                );
                content.push(Block::ToolUse {
                    id,
                    name: call["name"].as_str().unwrap_or_default().to_owned(),
                    input: call["input"].clone(),
                });
                stop = StopReason::ToolUse;
            }
        } else if schema.is_some() {
            let s = v
                .get("structured_output")
                .ok_or_else(|| LlmError::Decode("Claude Code no devolvió el JSON pedido".into()))?;
            content.push(Block::Text(s.to_string()));
        } else {
            content.push(Block::Text(
                v["result"].as_str().unwrap_or_default().to_owned(),
            ));
        }
        tracing::debug!(
            estimated_api_usd = v["total_cost_usd"].as_f64().unwrap_or(0.0),
            "llamada con la suscripción de Claude Code"
        );
        let stats = CallStats {
            thinking_tokens: u["output_tokens_details"]["thinking_tokens"].as_u64(),
            api_ms: v["duration_api_ms"].as_u64(),
            ttft_ms: v["ttft_ms"].as_u64(),
            internal_turns: v["num_turns"].as_u64(),
        };
        Ok(Response {
            model: request.model.clone(),
            stop_reason: stop,
            usage,
            message: Message {
                role: Role::Assistant,
                content: content.clone(),
            },
            content,
            stats,
        })
    }
}

/// Borra la carpeta temporal al salir (también si la llamada falla).
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scopeguard(dir: PathBuf) -> Cleanup {
    Cleanup(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_and_protocol() {
        let tools = vec![ToolDef {
            name: "read_file".into(),
            description: "Lee un fichero.".into(),
            input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        }];
        let p = tools_protocol(&tools);
        assert!(p.contains("### read_file") && p.contains("tool_calls"));
        assert_eq!(
            tools_schema(&tools)["properties"]["tool_calls"]["items"]["properties"]["name"]["enum"]
                [0],
            "read_file"
        );
        let msgs = vec![
            Message::user_text("Arregla la suma."),
            Message {
                role: Role::Assistant,
                content: vec![Block::ToolUse {
                    id: "t1".into(),
                    name: "read_file".into(),
                    input: json!({"path": "a.ts"}),
                }],
            },
            Message::tool_results(vec![Block::ToolResult {
                tool_use_id: "t1".into(),
                content: "export const a = 1;".into(),
                is_error: false,
            }]),
        ];
        let t = transcript(&msgs);
        assert!(t.contains("## Mensaje\n\nArregla la suma."));
        assert!(t.contains("Pediste la herramienta read_file (id t1)"));
        assert!(t.contains("Resultado de la herramienta (id t1)\n\nexport const a = 1;"));
        assert!(t.ends_with("responde al último mensaje.\n"));
    }

    /// Contra el `claude` instalado y su sesión (o `CLAUDE_CODE_OAUTH_TOKEN`).
    #[tokio::test]
    async fn real_cli() {
        use crate::LlmProvider;
        if std::env::var("TEST_CLAUDE_CODE").is_err() {
            eprintln!("sin TEST_CLAUDE_CODE: prueba con Claude Code saltada");
            return;
        }
        let cc = ClaudeCode::new(ClaudeCodeConfig {
            oauth_token: std::env::var("CLAUDE_CODE_OAUTH_TOKEN").ok(),
            ..Default::default()
        });
        // JSON con esquema.
        let mut req = Request::new("claude-haiku-4-5", "Eres un asistente. Responde en JSON.");
        req.messages
            .push(Message::user_text("Devuelve el número 7 en `n`."));
        req.json_schema = Some(
            json!({"type": "object", "properties": {"n": {"type": "integer"}},
            "required": ["n"], "additionalProperties": false}),
        );
        let r = cc.complete(&req).await.unwrap();
        let v: Value = serde_json::from_str(&r.text()).unwrap();
        assert_eq!(v["n"], 7);
        assert_eq!(r.usage.cost_micros_usd, 0);
        // Con herramientas: pide leer el fichero.
        let mut req = Request::new("claude-haiku-4-5", "Eres un programador.");
        req.tools.push(ToolDef {
            name: "read_file".into(),
            description: "Lee un fichero del repositorio.".into(),
            input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
        });
        req.messages
            .push(Message::user_text("Lee el fichero src/a.ts antes de nada."));
        let r = cc.complete(&req).await.unwrap();
        assert_eq!(r.stop_reason, StopReason::ToolUse);
        let call = r.content.iter().find_map(|b| match b {
            Block::ToolUse { name, input, .. } => Some((name.clone(), input.clone())),
            _ => None,
        });
        let (name, input) = call.expect("pide una herramienta");
        assert_eq!(name, "read_file");
        assert_eq!(input["path"], "src/a.ts");
    }

    #[test]
    fn errors_by_text() {
        assert!(matches!(
            error_of("Claude usage limit reached"),
            LlmError::RateLimited { .. }
        ));
        assert!(matches!(
            error_of("Invalid API key · Please run /login"),
            LlmError::Auth(_)
        ));
        assert!(matches!(error_of("algo raro"), LlmError::Server { .. }));
        assert!(matches!(
            error_of(
                "API Error: Can't reach the API server — check your internet or DNS (ENOTFOUND)"
            ),
            LlmError::Transport(_)
        ));
    }
}
