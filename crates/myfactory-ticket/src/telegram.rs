//! Messenger: avisos por Telegram al grupo del proyecto cuando una task del
//! tablero empieza (doing), termina (done) o se bloquea.
//!
//! Se configura con dos valores del proyecto: `TELEGRAM_BOT_TOKEN` (secreto,
//! lo da @BotFather) y `TELEGRAM_CHAT_ID` (el id del grupo, negativo). Sin
//! ellos no se envía nada. Un aviso que falla solo se apunta en el log: nunca
//! para el tablero.

use std::collections::BTreeMap;
use std::time::Duration;

pub const BOT_TOKEN: &str = "TELEGRAM_BOT_TOKEN";
pub const CHAT_ID: &str = "TELEGRAM_CHAT_ID";

/// Telegram corta los mensajes de más de 4096 caracteres.
const MAX_CHARS: usize = 3500;

#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub token: String,
    pub chat_id: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("token", &"***")
            .field("chat_id", &self.chat_id)
            .finish()
    }
}

/// Configuración a partir de los valores TELEGRAM_* (`None` si no hay
/// ninguno; error si falta uno o está mal).
pub fn config(values: &BTreeMap<String, String>) -> Result<Option<Config>, String> {
    let get = |k: &str| values.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
    match (get(BOT_TOKEN), get(CHAT_ID)) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(format!("{BOT_TOKEN} is missing")),
        (Some(_), None) => Err(format!("{CHAT_ID} is missing")),
        (Some(token), Some(chat_id)) => {
            // Formato de @BotFather: <número>:<letras, números, - y _>.
            let valid_token = token.split_once(':').is_some_and(|(id, secret)| {
                !id.is_empty()
                    && id.chars().all(|c| c.is_ascii_digit())
                    && !secret.is_empty()
                    && secret
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            });
            if !valid_token {
                return Err(format!(
                    "{BOT_TOKEN} does not have the @BotFather format (123456:ABC…)"
                ));
            }
            let valid_chat = chat_id
                .strip_prefix('-')
                .unwrap_or(chat_id)
                .chars()
                .all(|c| c.is_ascii_digit())
                || (chat_id.starts_with('@') && chat_id.len() > 1);
            if !valid_chat {
                return Err(format!(
                    "{CHAT_ID} must be the group id (a number, like -1001234567890)"
                ));
            }
            Ok(Some(Config {
                token: token.to_owned(),
                chat_id: chat_id.to_owned(),
            }))
        }
    }
}

/// Texto del aviso de una task que terminó (`column` = doing, done o blocked).
pub fn message(issue_key: &str, summary: &str, url: &str, column: &str, detail: &str) -> String {
    let head = if column == "doing" {
        format!("🚧 {issue_key} started")
    } else if column == "done" {
        format!("✅ {issue_key} resolved")
    } else {
        format!("⛔ {issue_key} blocked")
    };
    let mut text = head;
    if !summary.trim().is_empty() {
        text.push_str(&format!("\n{}", summary.trim()));
    }
    if !detail.trim().is_empty() {
        let label = if column == "done" {
            "Result"
        } else {
            "Reason"
        };
        text.push_str(&format!("\n\n{label}: {}", detail.trim()));
    }
    if !url.trim().is_empty() {
        text.push_str(&format!("\n\n{}", url.trim()));
    }
    if text.chars().count() > MAX_CHARS {
        text = text.chars().take(MAX_CHARS).collect::<String>() + "…";
    }
    text
}

/// Envío de mensajes. Las pruebas usan uno falso.
#[tonic::async_trait]
pub trait Telegram: Send + Sync + 'static {
    async fn send(&self, cfg: &Config, text: &str) -> Result<(), String>;
}

pub struct HttpTelegram {
    client: reqwest::Client,
    base_url: String,
}

impl HttpTelegram {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .user_agent("myfactory-ticket")
                .build()?,
            base_url: "https://api.telegram.org".into(),
        })
    }
}

#[derive(serde::Deserialize)]
struct Answer {
    ok: bool,
    #[serde(default)]
    description: String,
}

#[tonic::async_trait]
impl Telegram for HttpTelegram {
    async fn send(&self, cfg: &Config, text: &str) -> Result<(), String> {
        let url = format!("{}/bot{}/sendMessage", self.base_url, cfg.token);
        let response = self
            .client
            .post(&url)
            .json(&serde_json::json!({
                "chat_id": cfg.chat_id,
                "text": text,
                "disable_web_page_preview": true,
            }))
            .send()
            .await
            // Sin la URL: lleva el token.
            .map_err(|e| format!("Telegram is not responding: {}", e.without_url()))?;
        let status = response.status();
        let answer: Answer = response
            .json()
            .await
            .map_err(|_| format!("Telegram answered {status}"))?;
        if answer.ok {
            return Ok(());
        }
        Err(match status.as_u16() {
            401 | 404 => format!("Telegram rejected {BOT_TOKEN}: {}", answer.description),
            400 | 403 => format!(
                "Telegram does not allow writing to {CHAT_ID} (is the bot in the group?): {}",
                answer.description
            ),
            _ => format!("Telegram answered {status}: {}", answer.description),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn config_from_values() {
        assert_eq!(config(&values(&[])), Ok(None));
        assert!(
            config(&values(&[(BOT_TOKEN, "1:a")]))
                .unwrap_err()
                .contains(CHAT_ID)
        );
        assert!(
            config(&values(&[(CHAT_ID, "-1")]))
                .unwrap_err()
                .contains(BOT_TOKEN)
        );
        let ok = config(&values(&[
            (BOT_TOKEN, " 123456:AA-bb_CC "),
            (CHAT_ID, "-1001234567890"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(ok.token, "123456:AA-bb_CC");
        assert_eq!(ok.chat_id, "-1001234567890");
        assert!(config(&values(&[(BOT_TOKEN, "sin-dos-puntos"), (CHAT_ID, "-1")])).is_err());
        assert!(config(&values(&[(BOT_TOKEN, "1:a"), (CHAT_ID, "grupo QA")])).is_err());
        assert!(config(&values(&[(BOT_TOKEN, "1:a"), (CHAT_ID, "@canal_qa")])).is_ok());
        assert!(!format!("{ok:?}").contains("AA-bb"));
    }

    #[test]
    fn messages() {
        let done = message(
            "MF-1",
            "Corregir suma",
            "https://j/browse/MF-1",
            "done",
            "2 tareas",
        );
        assert_eq!(
            done,
            "✅ MF-1 resolved\nCorregir suma\n\nResult: 2 tareas\n\nhttps://j/browse/MF-1"
        );
        let blocked = message("MF-2", "", "", "blocked", "sin módulo");
        assert_eq!(blocked, "⛔ MF-2 blocked\n\nReason: sin módulo");
        let long = message("MF-3", "", "", "blocked", &"x".repeat(5000));
        assert!(long.chars().count() <= MAX_CHARS + 1);
        let doing = message("MF-4", "Algo", "https://j/browse/MF-4", "doing", "");
        assert_eq!(doing, "🚧 MF-4 started\nAlgo\n\nhttps://j/browse/MF-4");
    }
}
