//! Cliente de Jira Cloud (API REST v3) y los valores del proyecto que lo
//! configuran.
//!
//! Autenticación básica con el correo y un API token de Atlassian. El token
//! nunca se registra. Los textos van en formato ADF (Atlassian Document
//! Format) como texto plano: nada de lo que viene de las tareas se interpreta
//! como marcado.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine;
use regex::Regex;
use serde_json::{Value, json};

pub const URL: &str = "JIRA_URL";
pub const EMAIL: &str = "JIRA_EMAIL";
pub const TOKEN: &str = "JIRA_API_TOKEN";
pub const PROJECT: &str = "JIRA_PROJECT_KEY";
pub const ISSUE_TYPE: &str = "JIRA_ISSUE_TYPE";

static PROJECT_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9_]{1,19}$").expect("regex válida"));
static ISSUE_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9_]{1,19}-[0-9]{1,9}$").expect("regex válida"));
static HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,}$").expect("regex válida")
});

/// Configuración de Jira de un proyecto, ya validada.
#[derive(Clone)]
pub struct Config {
    /// `https://empresa.atlassian.net`, sin barra final.
    pub base_url: String,
    pub email: String,
    pub token: String,
    pub project_key: String,
    pub issue_type: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("base_url", &self.base_url)
            .field("email", &self.email)
            .field("token", &"[oculto]")
            .field("project_key", &self.project_key)
            .finish()
    }
}

/// Valores que faltan para usar Jira: si faltan todos, el proyecto no usa
/// Jira (`Ok(None)`); si faltan algunos, es un error de configuración.
pub fn config(values: &BTreeMap<String, String>) -> Result<Option<Config>, String> {
    let get = |k: &str| values.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
    let required = [URL, EMAIL, TOKEN, PROJECT];
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|k| get(k).is_none())
        .collect();
    if missing.len() == required.len() {
        return Ok(None);
    }
    if !missing.is_empty() {
        return Err(format!("faltan valores de Jira: {}", missing.join(", ")));
    }
    let url = get(URL).expect("comprobado").trim_end_matches('/');
    let base_url = validate_url(url).ok_or(format!(
        "{URL} debe ser la dirección de tu Jira, como https://empresa.atlassian.net"
    ))?;
    let email = get(EMAIL).expect("comprobado");
    if !email.contains('@') || email.len() > 200 || email.chars().any(char::is_whitespace) {
        return Err(format!("{EMAIL} no es un correo válido"));
    }
    let token = get(TOKEN).expect("comprobado");
    if token.chars().any(char::is_control) || token.len() > 500 {
        return Err(format!("{TOKEN} no es un API token válido"));
    }
    let project_key = get(PROJECT).expect("comprobado");
    if !PROJECT_KEY.is_match(project_key) {
        return Err(format!(
            "{PROJECT} debe ser la clave del proyecto de Jira, en mayúsculas (por ejemplo, TIENDA)"
        ));
    }
    let issue_type = get(ISSUE_TYPE).unwrap_or("Task");
    if issue_type.len() > 60 || issue_type.chars().any(char::is_control) {
        return Err(format!("{ISSUE_TYPE} no es un tipo de incidencia válido"));
    }
    Ok(Some(Config {
        base_url,
        email: email.to_owned(),
        token: token.to_owned(),
        project_key: project_key.to_owned(),
        issue_type: issue_type.to_owned(),
    }))
}

/// `https://<host>` sin ruta. Se admite `http://` solo para 127.0.0.1 y
/// localhost (pruebas).
fn validate_url(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => (h, Some(p)),
        _ => (rest, None),
    };
    let local = host == "127.0.0.1" || host == "localhost";
    let ok = match scheme {
        "https" => HOST.is_match(host) || local,
        "http" => local,
        _ => false,
    };
    ok.then(|| match port {
        Some(p) => format!("{scheme}://{host}:{p}"),
        None => format!("{scheme}://{host}"),
    })
}

pub fn valid_issue_key(k: &str) -> bool {
    ISSUE_KEY.is_match(k)
}

// --- Atlassian Document Format ----------------------------------------------------

fn text(t: &str) -> Value {
    json!({"type": "text", "text": t})
}

fn paragraph(t: &str) -> Value {
    if t.is_empty() {
        json!({"type": "paragraph", "content": []})
    } else {
        json!({"type": "paragraph", "content": [text(t)]})
    }
}

fn heading(t: &str) -> Value {
    json!({"type": "heading", "attrs": {"level": 3}, "content": [text(t)]})
}

fn bullets(items: &[String]) -> Value {
    json!({
        "type": "bulletList",
        "content": items.iter().map(|i| json!({"type": "listItem", "content": [paragraph(i)]})).collect::<Vec<_>>()
    })
}

fn doc(content: Vec<Value>) -> Value {
    json!({"type": "doc", "version": 1, "content": content})
}

/// Documento de una línea o varios párrafos (uno por línea en blanco).
pub fn plain_doc(t: &str) -> Value {
    doc(t
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(paragraph)
        .collect())
}

/// Datos de una tarea para su ticket.
#[derive(Clone, Debug, Default)]
pub struct NewIssue {
    pub summary: String,
    pub description: String,
    pub acceptance: Vec<String>,
    pub files: Vec<String>,
    pub labels: Vec<String>,
    /// Pie con el origen (módulo, plan, tarea).
    pub footer: String,
}

/// Cuerpo de `POST /rest/api/3/issue`.
pub fn issue_body(cfg: &Config, issue: &NewIssue) -> Value {
    let mut content = Vec::new();
    for p in issue
        .description
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        content.push(paragraph(p));
    }
    if !issue.acceptance.is_empty() {
        content.push(heading("Criterios de aceptación"));
        content.push(bullets(&issue.acceptance));
    }
    if !issue.files.is_empty() {
        content.push(heading("Ficheros previstos"));
        content.push(bullets(&issue.files));
    }
    if !issue.footer.is_empty() {
        content.push(paragraph(&issue.footer));
    }
    // Jira no admite resúmenes de más de 255 caracteres ni saltos de línea.
    let summary: String = issue
        .summary
        .replace(['\n', '\r'], " ")
        .chars()
        .take(250)
        .collect();
    json!({
        "fields": {
            "project": {"key": cfg.project_key},
            "issuetype": {"name": cfg.issue_type},
            "summary": summary,
            "description": doc(content),
            "labels": issue.labels,
        }
    })
}

/// Etiqueta de Jira válida (sin espacios).
pub fn label(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .take(100)
        .collect()
}

// --- Cliente ----------------------------------------------------------------------

/// Error de una llamada a Jira.
#[derive(Debug, thiserror::Error)]
pub enum JiraError {
    /// No tiene sentido repetirla (credenciales, permisos, datos rechazados).
    #[error("{0}")]
    Permanent(String),
    /// Puede ir bien más tarde (red, límite de peticiones, error de Jira).
    #[error("{0}")]
    Retry(String),
}

/// Operaciones con Jira. Las pruebas usan uno falso.
#[tonic::async_trait]
pub trait Jira: Send + Sync + 'static {
    /// Devuelve la clave del ticket creado.
    async fn create_issue(&self, cfg: &Config, issue: &NewIssue) -> Result<String, JiraError>;
    /// Mueve el ticket a un estado de la categoría `category` (new,
    /// indeterminate o done) si no está ya en ella. Devuelve si lo movió.
    async fn move_to(&self, cfg: &Config, key: &str, category: &str) -> Result<bool, JiraError>;
    async fn comment(&self, cfg: &Config, key: &str, text: &str) -> Result<(), JiraError>;
    /// Categoría de estado de cada ticket (como mucho 100 claves). Los que no
    /// devuelve Jira (borrados o sin permiso) no aparecen.
    async fn statuses(
        &self,
        cfg: &Config,
        keys: &[String],
    ) -> Result<BTreeMap<String, String>, JiraError>;
    /// Si el ticket existe. `false` solo si Jira responde 404.
    async fn exists(&self, cfg: &Config, key: &str) -> Result<bool, JiraError>;
    /// Comprueba las credenciales y el proyecto. Devuelve el nombre de la
    /// cuenta y el del proyecto.
    async fn check(&self, cfg: &Config) -> Result<(String, String), JiraError>;
    /// Issues del proyecto con la etiqueta `label`, los más antiguos primero
    /// (como mucho [`SEARCH_MAX`]).
    async fn search_labeled(&self, cfg: &Config, label: &str)
    -> Result<Vec<FoundIssue>, JiraError>;
    /// Quita la etiqueta `label` del issue.
    async fn remove_label(&self, cfg: &Config, key: &str, label: &str) -> Result<(), JiraError>;
}

/// Issues por búsqueda.
pub const SEARCH_MAX: usize = 50;

/// Issue encontrado en Jira.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FoundIssue {
    pub key: String,
    pub summary: String,
    /// Descripción en texto plano.
    pub description: String,
    pub labels: Vec<String>,
}

/// JQL de los issues del proyecto con una etiqueta. La etiqueta se escapa.
pub fn labeled_jql(project_key: &str, label: &str) -> String {
    let l = label.replace('\\', "\\\\").replace('"', "\\\"");
    format!("project = {project_key} AND labels = \"{l}\" ORDER BY created ASC")
}

/// Texto plano de un documento ADF: un párrafo por bloque, las listas con
/// guiones.
pub fn adf_to_text(v: &Value) -> String {
    fn walk(v: &Value, out: &mut String) {
        match v["type"].as_str() {
            Some("text") => out.push_str(v["text"].as_str().unwrap_or("")),
            Some("hardBreak") => out.push('\n'),
            Some("listItem") => {
                out.push_str("- ");
                for c in v["content"].as_array().into_iter().flatten() {
                    walk(c, out);
                }
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            Some("paragraph" | "heading" | "codeBlock" | "blockquote") => {
                for c in v["content"].as_array().into_iter().flatten() {
                    walk(c, out);
                }
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            _ => {
                for c in v["content"].as_array().into_iter().flatten() {
                    walk(c, out);
                }
            }
        }
    }
    if let Some(s) = v.as_str() {
        return s.trim().to_owned();
    }
    let mut out = String::new();
    walk(v, &mut out);
    out.trim().to_owned()
}

/// Issues de la respuesta de `search/jql`.
pub fn found_issues(v: &Value) -> Vec<FoundIssue> {
    v["issues"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let key = i["key"].as_str().filter(|k| valid_issue_key(k))?;
            let f = &i["fields"];
            Some(FoundIssue {
                key: key.to_owned(),
                summary: f["summary"].as_str().unwrap_or("").to_owned(),
                description: adf_to_text(&f["description"]),
                labels: f["labels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|l| l.as_str().map(str::to_owned))
                    .collect(),
            })
        })
        .collect()
}

/// Claves por petición de `POST /rest/api/3/issue/bulkfetch`.
pub const BULK_MAX: usize = 100;

/// Clave → categoría de estado, de la respuesta de `bulkfetch`.
pub fn categories(v: &Value) -> BTreeMap<String, String> {
    v["issues"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let key = i["key"].as_str()?;
            let cat = i["fields"]["status"]["statusCategory"]["key"].as_str()?;
            Some((key.to_owned(), cat.to_owned()))
        })
        .collect()
}

pub fn issue_url(cfg: &Config, key: &str) -> String {
    format!("{}/browse/{key}", cfg.base_url)
}

/// Cliente HTTP de verdad.
pub struct HttpJira {
    client: reqwest::Client,
}

impl HttpJira {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .user_agent("myfactory-ticket")
                .build()?,
        })
    }

    fn auth(cfg: &Config) -> String {
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD
                .encode(format!("{}:{}", cfg.email, cfg.token))
        )
    }

    async fn send(
        &self,
        cfg: &Config,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, JiraError> {
        let mut req = self
            .client
            .request(method, format!("{}{path}", cfg.base_url))
            .header("Authorization", Self::auth(cfg))
            .header("Accept", "application/json");
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| JiraError::Retry(format!("no se pudo conectar con Jira: {e}")))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if status.is_success() {
            return Ok(if text.trim().is_empty() {
                Value::Null
            } else {
                serde_json::from_str(&text).unwrap_or(Value::Null)
            });
        }
        Err(Self::error(status, &text))
    }

    /// Error de una respuesta de Jira que no fue bien.
    fn error(status: reqwest::StatusCode, text: &str) -> JiraError {
        // Mensajes de error de Jira: errorMessages y errors.
        let detail = serde_json::from_str::<Value>(text)
            .ok()
            .map(|v| {
                let mut parts: Vec<String> = v["errorMessages"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|m| m.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(o) = v["errors"].as_object() {
                    parts.extend(
                        o.iter()
                            .map(|(k, m)| format!("{k}: {}", m.as_str().unwrap_or(""))),
                    );
                }
                parts.join("; ")
            })
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| text.chars().take(300).collect());
        let msg = match status.as_u16() {
            401 => "Jira rechazó las credenciales (JIRA_EMAIL y JIRA_API_TOKEN)".to_owned(),
            403 => format!("la cuenta de Jira no tiene permiso: {detail}"),
            404 => format!("no existe en Jira: {detail}"),
            _ => format!("Jira respondió {status}: {detail}"),
        };
        if status.as_u16() == 429 || status.is_server_error() {
            JiraError::Retry(msg)
        } else {
            JiraError::Permanent(msg)
        }
    }
}

#[tonic::async_trait]
impl Jira for HttpJira {
    async fn create_issue(&self, cfg: &Config, issue: &NewIssue) -> Result<String, JiraError> {
        let v = self
            .send(
                cfg,
                reqwest::Method::POST,
                "/rest/api/3/issue",
                Some(&issue_body(cfg, issue)),
            )
            .await?;
        let key = v["key"].as_str().unwrap_or_default();
        if !valid_issue_key(key) {
            return Err(JiraError::Permanent(format!(
                "Jira no devolvió una clave de ticket válida: {key}"
            )));
        }
        Ok(key.to_owned())
    }

    async fn move_to(&self, cfg: &Config, key: &str, category: &str) -> Result<bool, JiraError> {
        if !valid_issue_key(key) {
            return Err(JiraError::Permanent(format!(
                "clave de ticket no válida: {key}"
            )));
        }
        let issue = self
            .send(
                cfg,
                reqwest::Method::GET,
                &format!("/rest/api/3/issue/{key}?fields=status"),
                None,
            )
            .await?;
        if issue["fields"]["status"]["statusCategory"]["key"].as_str() == Some(category) {
            return Ok(false);
        }
        let t = self
            .send(
                cfg,
                reqwest::Method::GET,
                &format!("/rest/api/3/issue/{key}/transitions"),
                None,
            )
            .await?;
        let id = t["transitions"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["to"]["statusCategory"]["key"].as_str() == Some(category))
            .and_then(|t| t["id"].as_str())
            .ok_or_else(|| {
                JiraError::Permanent(format!(
                    "el flujo de trabajo de {key} no tiene una transición a la categoría {category}"
                ))
            })?;
        self.send(
            cfg,
            reqwest::Method::POST,
            &format!("/rest/api/3/issue/{key}/transitions"),
            Some(&json!({"transition": {"id": id}})),
        )
        .await?;
        Ok(true)
    }

    async fn comment(&self, cfg: &Config, key: &str, text: &str) -> Result<(), JiraError> {
        if !valid_issue_key(key) {
            return Err(JiraError::Permanent(format!(
                "clave de ticket no válida: {key}"
            )));
        }
        self.send(
            cfg,
            reqwest::Method::POST,
            &format!("/rest/api/3/issue/{key}/comment"),
            Some(&json!({"body": plain_doc(text)})),
        )
        .await?;
        Ok(())
    }

    async fn statuses(
        &self,
        cfg: &Config,
        keys: &[String],
    ) -> Result<BTreeMap<String, String>, JiraError> {
        let keys: Vec<&String> = keys
            .iter()
            .filter(|k| valid_issue_key(k))
            .take(BULK_MAX)
            .collect();
        if keys.is_empty() {
            return Ok(BTreeMap::new());
        }
        let v = self
            .send(
                cfg,
                reqwest::Method::POST,
                "/rest/api/3/issue/bulkfetch",
                Some(&json!({"issueIdsOrKeys": keys, "fields": ["status"]})),
            )
            .await?;
        Ok(categories(&v))
    }

    async fn exists(&self, cfg: &Config, key: &str) -> Result<bool, JiraError> {
        if !valid_issue_key(key) {
            return Err(JiraError::Permanent(format!(
                "clave de ticket no válida: {key}"
            )));
        }
        let resp = self
            .client
            .get(format!(
                "{}/rest/api/3/issue/{key}?fields=status",
                cfg.base_url
            ))
            .header("Authorization", Self::auth(cfg))
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| JiraError::Retry(format!("no se pudo conectar con Jira: {e}")))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(true);
        }
        if status.as_u16() == 404 {
            return Ok(false);
        }
        let text = resp.text().await.unwrap_or_default();
        Err(Self::error(status, &text))
    }

    async fn check(&self, cfg: &Config) -> Result<(String, String), JiraError> {
        let me = self
            .send(cfg, reqwest::Method::GET, "/rest/api/3/myself", None)
            .await?;
        let project = self
            .send(
                cfg,
                reqwest::Method::GET,
                &format!("/rest/api/3/project/{}", cfg.project_key),
                None,
            )
            .await?;
        Ok((
            me["displayName"].as_str().unwrap_or("?").to_owned(),
            project["name"].as_str().unwrap_or("?").to_owned(),
        ))
    }

    async fn search_labeled(
        &self,
        cfg: &Config,
        label: &str,
    ) -> Result<Vec<FoundIssue>, JiraError> {
        let v = self
            .send(
                cfg,
                reqwest::Method::POST,
                "/rest/api/3/search/jql",
                Some(&json!({
                    "jql": labeled_jql(&cfg.project_key, label),
                    "fields": ["summary", "description", "labels"],
                    "maxResults": SEARCH_MAX,
                })),
            )
            .await?;
        Ok(found_issues(&v))
    }

    async fn remove_label(&self, cfg: &Config, key: &str, label: &str) -> Result<(), JiraError> {
        if !valid_issue_key(key) {
            return Err(JiraError::Permanent(format!(
                "clave de ticket no válida: {key}"
            )));
        }
        self.send(
            cfg,
            reqwest::Method::PUT,
            &format!("/rest/api/3/issue/{key}"),
            Some(&json!({"update": {"labels": [{"remove": label}]}})),
        )
        .await?;
        Ok(())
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

    fn full() -> BTreeMap<String, String> {
        values(&[
            (URL, "https://empresa.atlassian.net/"),
            (EMAIL, "dev@empresa.com"),
            (TOKEN, "ATATT3x"),
            (PROJECT, "TIENDA"),
        ])
    }

    #[test]
    fn config_from_values() {
        assert!(config(&BTreeMap::new()).unwrap().is_none(), "sin Jira");
        let c = config(&full()).unwrap().unwrap();
        assert_eq!(c.base_url, "https://empresa.atlassian.net");
        assert_eq!(c.issue_type, "Task");
        assert!(
            !format!("{c:?}").contains("ATATT"),
            "el token no se muestra"
        );

        let mut partial = full();
        partial.remove(TOKEN);
        assert!(config(&partial).unwrap_err().contains(TOKEN));

        for (k, bad) in [
            (URL, "http://empresa.atlassian.net"),
            (URL, "https://empresa.atlassian.net/jira"),
            (URL, "ftp://x.com"),
            (URL, "https://"),
            (EMAIL, "sin-arroba"),
            (PROJECT, "tienda"),
            (PROJECT, "TI ENDA"),
        ] {
            let mut v = full();
            v.insert(k.into(), bad.into());
            assert!(config(&v).is_err(), "{k}={bad}");
        }
        let mut local = full();
        local.insert(URL.into(), "http://127.0.0.1:8123".into());
        assert_eq!(
            config(&local).unwrap().unwrap().base_url,
            "http://127.0.0.1:8123"
        );
    }

    #[test]
    fn issue_body_is_plain_adf() {
        let cfg = config(&full()).unwrap().unwrap();
        let body = issue_body(
            &cfg,
            &NewIssue {
                summary: "[web] Corregir\nsuma".into(),
                description: "Primer párrafo con *marcado*.\n\nSegundo.".into(),
                acceptance: vec!["suma(1,2) == 3".into()],
                files: vec!["web/src/suma.ts".into()],
                labels: vec!["myfactory".into(), "web".into()],
                footer: "Creado por MyFactory".into(),
            },
        );
        assert_eq!(body["fields"]["project"]["key"], "TIENDA");
        assert_eq!(body["fields"]["issuetype"]["name"], "Task");
        assert_eq!(body["fields"]["summary"], "[web] Corregir suma");
        let content = body["fields"]["description"]["content"].as_array().unwrap();
        assert_eq!(
            content[0]["content"][0]["text"],
            "Primer párrafo con *marcado*."
        );
        assert_eq!(content[2]["type"], "heading");
        assert_eq!(
            content[3]["content"][0]["content"][0]["content"][0]["text"],
            "suma(1,2) == 3"
        );
        assert_eq!(body["fields"]["labels"][1], "web");
    }

    #[test]
    fn search_results() {
        assert_eq!(
            labeled_jql("TIENDA", "to-do"),
            r#"project = TIENDA AND labels = "to-do" ORDER BY created ASC"#
        );
        assert_eq!(
            labeled_jql("TIENDA", r#"a"b"#),
            r#"project = TIENDA AND labels = "a\"b" ORDER BY created ASC"#
        );
        let v = json!({"issues": [
            {"key": "TIENDA-3", "fields": {
                "summary": "Arreglar suma",
                "labels": ["to-do", "web"],
                "description": {"type": "doc", "version": 1, "content": [
                    {"type": "paragraph", "content": [{"type": "text", "text": "Falla con "}, {"type": "text", "text": "negativos."}]},
                    {"type": "bulletList", "content": [
                        {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "uno"}]}]},
                        {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "dos"}]}]}
                    ]}
                ]}
            }},
            {"key": "mal/../x", "fields": {}},
            {"key": "TIENDA-4", "fields": {"summary": "Sin descripción", "description": null}}
        ]});
        let found = found_issues(&v);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].key, "TIENDA-3");
        assert_eq!(found[0].description, "Falla con negativos.\n- uno\n- dos");
        assert_eq!(found[0].labels, ["to-do", "web"]);
        assert_eq!(found[1].description, "");
    }

    #[test]
    fn keys_and_labels() {
        assert!(valid_issue_key("TIENDA-12"));
        assert!(!valid_issue_key("TIENDA-12/../x") && !valid_issue_key("t-1"));
        assert_eq!(label("mi módulo"), "mi-módulo");
    }
}
