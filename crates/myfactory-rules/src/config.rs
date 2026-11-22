//! `config.json`: la configuración que lee el legacy del módulo.
//!
//! La escribe la extracción sin LLM, a partir de los hechos `config` del
//! análisis: variables de entorno (directas, por desestructuración o a
//! través de una función auxiliar) y claves de los ficheros de configuración
//! que se leen al arrancar (`env.json`...). Lo que no se pudo resolver sin
//! ejecutar va en `unresolved`, con su fichero y su línea, para revisarlo a
//! mano: nada se calla.
//!
//! Nunca lleva valores reales: solo el valor por defecto que trae el código
//! (o un `.env.example`), y nunca el de un secreto.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::Trace;

/// Final del nombre de una variable que guarda un secreto.
const SECRET_SUFFIXES: &[&str] = &["SECRET", "KEY", "TOKEN", "PASSWORD", "PEPPER", "SALT"];

/// El nombre es el de un secreto (`AUTH_JWT_SECRET`, `MFA_ENCRYPTION_KEY`),
/// no el de una duración o una opción sobre él (`PASSWORD_RESET_TTL_MINUTES`).
pub fn is_secret_name(name: &str) -> bool {
    let last = name.rsplit('_').next().unwrap_or(name);
    SECRET_SUFFIXES.contains(&last)
}

/// `config.json`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    pub version: String,
    /// Lo que lee el legacy, por nombre.
    pub config: Vec<ConfigVar>,
    /// Lecturas cuyo nombre no se pudo saber sin ejecutar el código.
    #[serde(default)]
    pub unresolved: Vec<Unresolved>,
}

/// De dónde sale un valor de configuración.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSource {
    /// Variable de entorno.
    Env,
    /// Clave de un fichero de configuración (`file`).
    File,
}

/// Un valor de configuración que lee el legacy.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ConfigVar {
    /// Nombre de la variable o de la clave (`JWT_SECRET`).
    pub id: String,
    pub source: ConfigSource,
    /// Fichero de configuración del que sale (`env.json`), si `source` es
    /// `file`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Guarda un secreto (por su nombre).
    pub secret: bool,
    /// El código no tiene valor por defecto ni la trata como opcional.
    pub required: bool,
    /// Valor por defecto del código o del `.env.example`. Nunca en un
    /// secreto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// Cómo se lee: `process.env`, `import.meta.env`, `destructuring`,
    /// `helper:<función>`, `.env.example` o el nombre del fichero.
    pub via: String,
    /// Dónde se lee en el legacy (todas las veces).
    pub trace: Vec<Trace>,
}

/// Una lectura de configuración cuyo nombre no se pudo resolver.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Unresolved {
    /// Fichero del repositorio, dentro de `legacy/`.
    pub file: String,
    pub line: u32,
    /// La expresión tal cual (`process.env[name]`).
    pub expression: String,
    /// Por qué no se resolvió.
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fact: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_named_like_secrets() {
        for n in [
            "AUTH_JWT_SECRET",
            "MFA_ENCRYPTION_KEY",
            "API_TOKEN",
            "SECRET",
        ] {
            assert!(is_secret_name(n), "{n}");
        }
        for n in [
            "PASSWORD_RESET_TTL_MINUTES",
            "JWT_EXPIRATION",
            "DATABASE_URL",
            "KEYCLOAK_URL",
        ] {
            assert!(!is_secret_name(n), "{n}");
        }
    }
}
