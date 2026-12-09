//! Filtro de secretos: antes de aprobar un ejemplo se buscan claves
//! conocidas y cadenas de alta entropía. Lo que salta queda en cuarentena;
//! no se intenta limpiar.

use std::sync::LazyLock;

use regex::Regex;

/// Patrones de claves conocidas, con su nombre.
static KNOWN: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        ("clave privada", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
        ("clave de AWS", r"\b(AKIA|ASIA)[0-9A-Z]{16}\b"),
        ("clave de Anthropic", r"\bsk-ant-[A-Za-z0-9_\-]{20,}"),
        ("clave de OpenAI", r"\bsk-(proj-)?[A-Za-z0-9]{32,}"),
        ("token de GitHub", r"\b(ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}"),
        ("token de GitHub", r"\bgithub_pat_[A-Za-z0-9_]{40,}"),
        ("token de Slack", r"\bxox[abposr]-[A-Za-z0-9\-]{10,}"),
        ("clave de Google", r"\bAIza[0-9A-Za-z_\-]{35}\b"),
        ("clave de Stripe", r"\b(sk|rk)_live_[0-9A-Za-z]{20,}"),
        ("token de Jira o Atlassian", r"\bATATT[A-Za-z0-9_\-=]{20,}"),
        ("JWT", r"\beyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}"),
        (
            "URL con contraseña",
            r"\b[a-z][a-z0-9+.\-]*://[^\s:/@]+:[^\s:/@]{3,}@[^\s/]+",
        ),
        (
            "contraseña o clave en el código",
            r#"(?i)\b(password|passwd|secret|api[_-]?key|token|private[_-]?key)\b\s*[:=]\s*["'][^"'\s]{8,}["']"#,
        ),
    ]
    .into_iter()
    .map(|(n, r)| (n, Regex::new(r).expect("patrón válido")))
    .collect()
});

/// Cadenas candidatas a secreto por su entropía.
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9+/=_\-]{32,}").expect("patrón válido"));

/// Bits por carácter a partir de los cuales una cadena larga parece aleatoria.
const ENTROPY_BITS: f64 = 4.5;

fn entropy(s: &str) -> f64 {
    let mut counts = [0usize; 256];
    for b in s.bytes() {
        counts[b as usize] += 1;
    }
    let n = s.len() as f64;
    counts
        .iter()
        .filter(|c| **c > 0)
        .map(|c| {
            let p = *c as f64 / n;
            -p * p.log2()
        })
        .sum()
}

/// Por qué el texto parece llevar un secreto, si lo parece.
pub fn find(text: &str) -> Option<String> {
    for (name, re) in KNOWN.iter() {
        if re.is_match(text) {
            return Some(format!("posible secreto: {name}"));
        }
    }
    for m in TOKEN.find_iter(text) {
        let t = m.as_str();
        // Los identificadores largos (snake_case, rutas) tienen pocas mezclas:
        // una clave aleatoria lleva mayúsculas, minúsculas y dígitos.
        let mixed = t.bytes().any(|b| b.is_ascii_uppercase())
            && t.bytes().any(|b| b.is_ascii_lowercase())
            && t.bytes().any(|b| b.is_ascii_digit());
        if mixed && entropy(t) >= ENTROPY_BITS {
            let shown: String = t.chars().take(6).collect();
            return Some(format!(
                "posible secreto: cadena de alta entropía ({shown}…)"
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_known_keys_and_random_strings() {
        for text in [
            "let k = \"AKIAIOSFODNN7EXAMPLE\";",
            "-----BEGIN RSA PRIVATE KEY-----\nabc",
            "const T: &str = \"ghp_abcdefghijklmnopqrstuvwxyz0123456789\";",
            "postgres://user:supersecret@db:5432/app",
            "api_key = \"abcd1234efgh5678\"",
            "x = \"Zq8Lp2Wm9Rt4Yx7Nc1Vb6Hd3Jf5Kg0Ae\"",
        ] {
            assert!(find(text).is_some(), "{text}");
        }
    }

    #[test]
    fn ordinary_code_passes() {
        let code = r#"
pub async fn handle(state: &AppState, request: pb::CreateOrderRequest) -> Result<pb::CreateOrderResponse, Status> {
    let order = state.orders.get(&request.order_id).await?;
    if !crate::generated::rules::r_014(&order, &state.settings) {
        return Err(BusinessError::OrderNotPayable.into());
    }
    // 0123456789abcdef0123456789abcdef0123456789 es un commit, no una clave
    tracing::info!(order_id = %order.id, "pedido creado");
    Ok(pb::CreateOrderResponse { id: order.id })
}
"#;
        assert_eq!(find(code), None);
    }
}
