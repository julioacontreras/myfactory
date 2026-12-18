//! Precios por modelo, para calcular el coste de cada llamada.

use std::collections::HashMap;

use serde::Deserialize;

use crate::types::Usage;

const BUILTIN: &str = include_str!("../config/pricing.json");

/// Dólares por millón de tokens.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct ModelPrice {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Pricing {
    models: HashMap<String, ModelPrice>,
}

impl Pricing {
    /// Precios incluidos en el binario (`config/pricing.json`).
    pub fn builtin() -> Self {
        Self::from_json(BUILTIN).expect("pricing.json válido")
    }

    /// JSON `{ "<modelo>": {input, output, cache_read, cache_write} }`.
    /// Las claves que empiezan por `_` son comentarios.
    pub fn from_json(text: &str) -> anyhow::Result<Self> {
        let raw: HashMap<String, serde_json::Value> = serde_json::from_str(text)?;
        let mut models = HashMap::new();
        for (k, v) in raw {
            if !k.starts_with('_') {
                models.insert(k, serde_json::from_value(v)?);
            }
        }
        Ok(Self { models })
    }

    pub fn get(&self, model: &str) -> Option<ModelPrice> {
        self.models.get(model).copied()
    }

    /// Coste en millonésimas de dólar: tokens x dólares por millón. Un modelo
    /// sin precio cuesta 0 y se avisa en los logs.
    pub fn cost_micros(&self, model: &str, u: &Usage) -> u64 {
        let Some(p) = self.get(model) else {
            tracing::warn!(model, "model without a price: the cost is recorded as 0");
            return 0;
        };
        let cost = u.input_tokens as f64 * p.input
            + u.output_tokens as f64 * p.output
            + u.cache_read_tokens as f64 * p.cache_read
            + u.cache_write_tokens as f64 * p.cache_write;
        cost.round() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn costs() {
        let p = Pricing::builtin();
        let u = Usage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            ..Default::default()
        };
        assert_eq!(p.cost_micros("claude-opus-5-5", &u), 24_000_000);
        assert_eq!(p.cost_micros("claude-haiku-5-5", &u), 600_000);
        assert_eq!(p.cost_micros("desconocido", &u), 0);
    }
}
