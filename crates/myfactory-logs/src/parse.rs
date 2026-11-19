//! De una línea de la salida de un contenedor a una línea de log.
//!
//! La salida llega como la da `docker logs --timestamps`: `<ts> <texto>`, y
//! por Compose con el prefijo `<servicio> | `. El texto de los módulos
//! generados es JSON de `tracing-subscriber` (`timestamp`, `level`,
//! `message`, los campos del evento y `span` con `tracking_id`, `module` y
//! `operation` o `method` y `path`); cualquier otro texto se guarda como
//! mensaje `info`.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

/// Tamaño máximo del mensaje y de los campos que se guardan.
const MAX_MESSAGE: usize = 8 * 1024;
const MAX_FIELDS: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    pub container: Option<String>,
    pub ts: DateTime<Utc>,
    pub level: String,
    pub tracking_id: Option<String>,
    pub operation: Option<String>,
    pub message: String,
    pub fields: Value,
}

/// Niveles en orden, del más grave al menos.
pub const LEVELS: &[&str] = &["error", "warn", "info", "debug", "trace"];

/// Rango de un nivel (0 = error). Uno desconocido cuenta como `info`.
pub fn rank(level: &str) -> usize {
    LEVELS.iter().position(|l| *l == level).unwrap_or(2)
}

fn normalize_level(l: &str) -> String {
    let l = l.trim().to_ascii_lowercase();
    match l.as_str() {
        "warning" => "warn".into(),
        "err" | "fatal" | "critical" | "panic" => "error".into(),
        x if LEVELS.contains(&x) => l,
        _ => "info".into(),
    }
}

fn cut(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push('…');
    }
    s
}

/// Separa `servicio | resto` (Compose). El servicio no lleva espacios.
fn split_prefix(line: &str) -> (Option<&str>, &str) {
    if let Some((head, rest)) = line.split_once(" | ")
        && let h = head.trim()
        && !h.is_empty()
        && !h.contains(char::is_whitespace)
        && h.len() <= 128
    {
        return (Some(h), rest);
    }
    if let Some((head, rest)) = line.split_once("|")
        && let h = head.trim()
        && !h.is_empty()
        && !h.contains(char::is_whitespace)
        && rest.trim_start().starts_with(|c: char| c.is_ascii_digit())
    {
        return (Some(h), rest.trim_start());
    }
    (None, line)
}

fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Una línea. `None` si está vacía. Si no trae marca de tiempo, `now`.
pub fn parse(raw: &str, now: DateTime<Utc>) -> Option<Parsed> {
    let raw = raw.trim_end_matches(['\r', '\n']);
    if raw.trim().is_empty() {
        return None;
    }
    let (container, rest) = split_prefix(raw);
    let (ts, body) = match rest.split_once(' ') {
        Some((t, b)) => match DateTime::parse_from_rfc3339(t) {
            Ok(t) => (t.with_timezone(&Utc), b),
            Err(_) => (now, rest),
        },
        None => match DateTime::parse_from_rfc3339(rest) {
            Ok(t) => (t.with_timezone(&Utc), ""),
            Err(_) => (now, rest),
        },
    };
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    let mut out = Parsed {
        container: container.map(str::to_owned),
        ts,
        level: "info".into(),
        tracking_id: None,
        operation: None,
        message: cut(body.to_owned(), MAX_MESSAGE),
        fields: Value::Object(Map::new()),
    };
    let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(body) else {
        // Texto sin JSON: el nivel, si lo dice al principio.
        let first = body
            .split(|c: char| !c.is_ascii_alphabetic())
            .find(|w| !w.is_empty())
            .unwrap_or("");
        if ["ERROR", "WARN", "WARNING", "DEBUG", "TRACE", "INFO"].contains(&first) {
            out.level = normalize_level(first);
        }
        return Some(out);
    };
    // El evento: los campos sueltos o dentro de `fields` (sin flatten).
    if let Some(Value::Object(f)) = obj.remove("fields") {
        for (k, v) in f {
            obj.entry(k).or_insert(v);
        }
    }
    let span = obj.remove("span");
    let spans = obj.remove("spans");
    if let Some(t) = obj
        .remove("timestamp")
        .and_then(|v| v.as_str().map(str::to_owned))
        && let Ok(t) = DateTime::parse_from_rfc3339(&t)
    {
        out.ts = t.with_timezone(&Utc);
    }
    if let Some(l) = obj
        .remove("level")
        .and_then(|v| v.as_str().map(str::to_owned))
    {
        out.level = normalize_level(&l);
    }
    out.message = cut(
        text(obj.get("message").or(obj.get("msg"))).unwrap_or_default(),
        MAX_MESSAGE,
    );
    obj.remove("message");
    obj.remove("msg");
    obj.remove("target");
    // tracking_id y operación: del evento, de su span o de los de fuera.
    let mut scopes: Vec<Map<String, Value>> = Vec::new();
    if let Some(Value::Object(s)) = span {
        scopes.push(s);
    }
    if let Some(Value::Array(list)) = spans {
        for s in list.into_iter().rev() {
            if let Value::Object(s) = s {
                scopes.push(s);
            }
        }
    }
    let find = |key: &str, obj: &Map<String, Value>| {
        text(obj.get(key)).or_else(|| scopes.iter().find_map(|s| text(s.get(key))))
    };
    out.tracking_id = find("tracking_id", &obj).or_else(|| find("trackingId", &obj));
    out.operation = find("operation", &obj).or_else(|| {
        let m = find("method", &obj)?;
        let p = find("path", &obj)?;
        Some(format!("{m} {p}"))
    });
    // Lo del span que no está en el evento también se guarda.
    for s in &scopes {
        for (k, v) in s {
            if k != "name" {
                obj.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
    }
    obj.remove("tracking_id");
    let fields = Value::Object(obj);
    out.fields = if fields.to_string().len() > MAX_FIELDS {
        serde_json::json!({"truncated": true})
    } else {
        fields
    };
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        "2026-01-01T00:00:00Z".parse().unwrap()
    }

    #[test]
    fn tracing_json_with_span() {
        let line = r#"2026-11-19T10:00:01.5Z {"timestamp":"2026-11-19T10:00:01.400Z","level":"WARN","message":"rpc","ms":3,"code":"NotFound","reason":"ORDER_NOT_FOUND","span":{"tracking_id":"val-1:c-002","module":"pedidos","operation":"GetOrder","name":"rpc"}}"#;
        let p = parse(line, now()).unwrap();
        assert_eq!(p.level, "warn");
        assert_eq!(p.message, "rpc");
        assert_eq!(p.tracking_id.as_deref(), Some("val-1:c-002"));
        assert_eq!(p.operation.as_deref(), Some("GetOrder"));
        assert_eq!(p.ts.to_rfc3339(), "2026-11-19T10:00:01.400+00:00");
        assert_eq!(p.fields["reason"], "ORDER_NOT_FOUND");
        assert_eq!(p.fields["module"], "pedidos");
        assert!(p.fields.get("tracking_id").is_none());
    }

    #[test]
    fn http_span_and_compose_prefix() {
        let line = r#"tienda-api-1  | 2026-11-19T10:00:02Z {"level":"INFO","fields":{"message":"http","status":200},"span":{"tracking_id":"abc","method":"POST","path":"/orders","name":"http"}}"#;
        let p = parse(line, now()).unwrap();
        assert_eq!(p.container.as_deref(), Some("tienda-api-1"));
        assert_eq!(p.operation.as_deref(), Some("POST /orders"));
        assert_eq!(p.fields["status"], 200);
        assert_eq!(p.message, "http");
    }

    #[test]
    fn plain_text_and_without_timestamp() {
        let p = parse("2026-11-19T10:00:03Z ERROR: no se pudo conectar", now()).unwrap();
        assert_eq!(p.level, "error");
        assert_eq!(p.message, "ERROR: no se pudo conectar");
        assert!(p.tracking_id.is_none());
        let p = parse("thread 'main' panicked at src/main.rs", now()).unwrap();
        assert_eq!(p.ts, now());
        assert_eq!(p.level, "info");
        assert!(parse("2026-11-19T10:00:03Z   ", now()).is_none());
        assert!(parse("", now()).is_none());
    }

    #[test]
    fn levels_rank() {
        assert!(rank("error") < rank("warn"));
        assert_eq!(rank("otro"), rank("info"));
        assert_eq!(normalize_level("WARNING"), "warn");
    }
}
