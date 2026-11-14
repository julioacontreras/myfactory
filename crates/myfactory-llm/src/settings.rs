//! Elección del modelo según el propósito.
//!
//! Los ajustes efectivos de un proyecto (valores por defecto + lo que el
//! proyecto cambia, ver myfactory-memory) dicen qué perfil toca a cada
//! propósito y qué proveedor y modelo tiene cada perfil.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Profile {
    pub provider: String,
    pub model: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Limits {
    pub tool_turns_per_attempt: u32,
    pub cycles_per_task: u32,
    pub task_cost_usd: f64,
    pub project_budget_usd: f64,
    pub budget_warning_ratio: f64,
    pub task_timeout_minutes: u32,
    pub parallel_tasks: u32,
    pub allow_escalation: bool,
}

/// Ajustes efectivos de IA de un proyecto.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct LlmSettings {
    pub profiles: BTreeMap<String, Profile>,
    pub purposes: BTreeMap<String, String>,
    pub limits: Limits,
}

/// Perfiles de menos a más capaz, para la subida de perfil.
pub const PROFILE_ORDER: &[&str] = &["fast", "standard", "deep"];

/// Modelo elegido para una llamada.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub purpose: String,
    pub profile: String,
    pub provider: String,
    pub model: String,
}

impl LlmSettings {
    pub fn from_json(v: &serde_json::Value) -> anyhow::Result<Self> {
        Ok(serde_json::from_value(v.clone())?)
    }

    /// Perfil y modelo de un propósito.
    pub fn choose(&self, purpose: &str) -> anyhow::Result<Choice> {
        let profile = self
            .purposes
            .get(purpose)
            .ok_or_else(|| anyhow::anyhow!("propósito sin perfil: {purpose}"))?;
        self.choose_profile(purpose, profile)
    }

    pub fn choose_profile(&self, purpose: &str, profile: &str) -> anyhow::Result<Choice> {
        let p = self
            .profiles
            .get(profile)
            .ok_or_else(|| anyhow::anyhow!("perfil no definido: {profile}"))?;
        Ok(Choice {
            purpose: purpose.to_owned(),
            profile: profile.to_owned(),
            provider: p.provider.clone(),
            model: p.model.clone(),
        })
    }

    /// Perfil siguiente (más capaz), si existe y está permitido subir.
    pub fn escalate(&self, current: &Choice) -> Option<Choice> {
        if !self.limits.allow_escalation {
            return None;
        }
        let i = PROFILE_ORDER.iter().position(|p| *p == current.profile)?;
        let next = PROFILE_ORDER.get(i + 1)?;
        self.choose_profile(&current.purpose, next).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> LlmSettings {
        LlmSettings::from_json(&serde_json::json!({
            "profiles": {
                "fast": {"provider": "claude", "model": "claude-haiku-5-5"},
                "standard": {"provider": "claude", "model": "claude-sonnet-5-5"},
                "deep": {"provider": "claude", "model": "claude-opus-5-5"}
            },
            "purposes": {"code_medium": "standard", "plan": "deep"},
            "limits": {"tool_turns_per_attempt": 30, "cycles_per_task": 3, "task_cost_usd": 5.0,
                "project_budget_usd": 200.0, "budget_warning_ratio": 0.8, "task_timeout_minutes": 20,
                "parallel_tasks": 2, "allow_escalation": true}
        }))
        .unwrap()
    }

    #[test]
    fn chooses_and_escalates() {
        let s = settings();
        let c = s.choose("code_medium").unwrap();
        assert_eq!(c.model, "claude-sonnet-5-5");
        let up = s.escalate(&c).unwrap();
        assert_eq!(
            (up.profile.as_str(), up.model.as_str()),
            ("deep", "claude-opus-5-5")
        );
        assert!(s.escalate(&up).is_none());
        assert!(s.choose("otro").is_err());
    }
}
