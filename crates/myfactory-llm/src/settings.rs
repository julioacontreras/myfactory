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
    /// Permisos de la destilación (apagados por defecto).
    #[serde(default)]
    pub distill: Distill,
}

/// Permisos de un proyecto para los modelos propios.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Distill {
    /// Sus tareas integradas entran en el dataset.
    #[serde(default)]
    pub collect: bool,
    /// El Student programa sus tareas `code_low`.
    #[serde(default)]
    pub use_student: bool,
    /// Lo que el verificador aprueba al Student espera a que una persona lo
    /// mire antes de integrarse. Encendido si no se dice.
    #[serde(default = "yes")]
    pub supervise: bool,
}

impl Default for Distill {
    fn default() -> Self {
        Self {
            collect: false,
            use_student: false,
            supervise: true,
        }
    }
}

fn yes() -> bool {
    true
}

/// Perfiles de menos a más capaz, para la subida de perfil. `local` es el
/// Student: de él se sube a Claude.
pub const PROFILE_ORDER: &[&str] = &["local", "fast", "standard", "deep"];

/// Perfil del modelo local.
pub const LOCAL_PROFILE: &str = "local";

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
            .ok_or_else(|| anyhow::anyhow!("purpose without a profile: {purpose}"))?;
        self.choose_profile(purpose, profile)
    }

    pub fn choose_profile(&self, purpose: &str, profile: &str) -> anyhow::Result<Choice> {
        let p = self
            .profiles
            .get(profile)
            .ok_or_else(|| anyhow::anyhow!("undefined profile: {profile}"))?;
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
        // Del Student se sube al perfil que el propósito tiene sin él: el
        // mismo modelo que programaría la tarea si no hubiera Student.
        if current.profile == LOCAL_PROFILE
            && let Some(normal) = self.purposes.get(&current.purpose)
            && normal != LOCAL_PROFILE
        {
            return self.choose_profile(&current.purpose, normal).ok();
        }
        let i = PROFILE_ORDER.iter().position(|p| *p == current.profile)?;
        let next = PROFILE_ORDER.get(i + 1)?;
        self.choose_profile(&current.purpose, next).ok()
    }

    /// Toma del proyecto, tal como está ahora, lo del Student: sus permisos
    /// (`distill`) y el perfil `local`. El resto de la copia del plan no se
    /// toca: las tareas no cambian de modelo de Claude a mitad. Sin esto, un
    /// plan anterior al Student no lo usaría nunca.
    pub fn with_student_of(mut self, current: &LlmSettings) -> Self {
        self.distill = current.distill.clone();
        match current.profiles.get(LOCAL_PROFILE) {
            Some(p) => {
                self.profiles.insert(LOCAL_PROFILE.to_owned(), p.clone());
            }
            None => {
                self.profiles.remove(LOCAL_PROFILE);
            }
        }
        self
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

    #[test]
    fn local_escalates_to_the_purpose_profile() {
        let mut s = settings();
        s.profiles.insert(
            "local".into(),
            Profile {
                provider: "local".into(),
                model: "student".into(),
            },
        );
        let student = s.choose_profile("code_medium", "local").unwrap();
        let up = s.escalate(&student).unwrap();
        assert_eq!(up.profile, "standard");
        assert!(!s.distill.use_student, "apagado por defecto");
    }

    #[test]
    fn a_plan_takes_the_student_of_the_current_project() {
        // La copia de un plan anterior al Student: sin perfil local ni distill.
        let plan = settings();
        let mut current = settings();
        current.profiles.insert(
            "local".into(),
            Profile {
                provider: "local".into(),
                model: "student".into(),
            },
        );
        current.distill.use_student = true;
        current.profiles.get_mut("standard").unwrap().model = "otro".into();

        let s = plan.clone().with_student_of(&current);
        assert!(s.distill.use_student);
        assert_eq!(
            s.choose_profile("code_low", "local").unwrap().provider,
            "local"
        );
        assert_eq!(
            s.profiles["standard"].model, "claude-sonnet-5-5",
            "los modelos de Claude siguen los del plan"
        );

        // Si el proyecto lo apaga, el plan también.
        let off = s.with_student_of(&plan);
        assert!(!off.distill.use_student);
        assert!(off.choose_profile("code_low", "local").is_err());
    }
}
