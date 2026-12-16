//! Ajustes de IA de cada proyecto.
//!
//! Los valores por defecto viven en la configuración del servicio; la tabla
//! `projects.llm_settings` guarda solo lo que cada proyecto cambia. Al leer,
//! se combinan. Los proveedores y sus modelos solo se definen en los valores
//! por defecto: un proyecto no puede añadir proveedores.

use serde_json::{Map, Value};

use crate::error::{Result, invalid};

/// Secciones que un proyecto puede cambiar.
const EDITABLE: [&str; 4] = ["profiles", "purposes", "limits", "distill"];

/// Comprueba que los valores por defecto son coherentes (al arrancar).
pub fn validate_defaults(defaults: &Value) -> anyhow::Result<()> {
    let providers = defaults
        .get("providers")
        .and_then(Value::as_object)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| anyhow::anyhow!("los valores por defecto deben tener providers"))?;
    for (name, p) in providers {
        let models = p.get("models").and_then(Value::as_array);
        if models.is_none_or(|m| m.is_empty() || m.iter().any(|v| !v.is_string())) {
            anyhow::bail!("el proveedor {name} debe tener una lista de modelos");
        }
    }
    check_effective(defaults).map_err(|e| anyhow::anyhow!("valores por defecto no válidos: {e}"))
}

/// Combina los valores por defecto con los cambios del proyecto.
pub fn effective(defaults: &Value, overrides: &Value) -> Value {
    let mut out = defaults.clone();
    if let (Some(out_map), Some(over)) = (out.as_object_mut(), overrides.as_object()) {
        for section in EDITABLE {
            if let Some(v) = over.get(section) {
                merge_into(out_map.entry(section).or_insert(Value::Null), v);
            }
        }
    }
    out
}

/// Valida los cambios de un proyecto contra los valores por defecto.
pub fn validate_overrides(defaults: &Value, overrides: &Value) -> Result<()> {
    let over = overrides
        .as_object()
        .ok_or_else(|| invalid("overrides debe ser un objeto"))?;
    for key in over.keys() {
        if !EDITABLE.contains(&key.as_str()) {
            return Err(invalid(format!(
                "no se puede cambiar '{key}'; solo {}",
                EDITABLE.join(", ")
            )));
        }
    }
    // Los límites solo pueden cambiar claves que existen, con el mismo tipo.
    if let Some(limits) = over.get("limits") {
        let limits = limits
            .as_object()
            .ok_or_else(|| invalid("limits debe ser un objeto"))?;
        let default_limits = defaults
            .get("limits")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, v) in limits {
            let Some(d) = default_limits.get(k) else {
                return Err(invalid(format!("límite desconocido: {k}")));
            };
            let same_type = (d.is_boolean() && v.is_boolean()) || (d.is_number() && v.is_number());
            if !same_type {
                return Err(invalid(format!("el límite {k} tiene un tipo no válido")));
            }
            if v.as_f64().is_some_and(|n| n < 0.0) {
                return Err(invalid(format!("el límite {k} no puede ser negativo")));
            }
        }
    }
    // Los permisos de la destilación: solo las claves que existen, sí o no.
    if let Some(distill) = over.get("distill") {
        let distill = distill
            .as_object()
            .ok_or_else(|| invalid("distill debe ser un objeto"))?;
        let known = defaults
            .get("distill")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, v) in distill {
            if !known.contains_key(k) {
                return Err(invalid(format!("ajuste de distill desconocido: {k}")));
            }
            if !v.is_boolean() {
                return Err(invalid(format!("distill.{k} debe ser true o false")));
            }
        }
    }
    check_effective(&effective(defaults, overrides))
}

/// Comprueba que unos ajustes combinados son coherentes: cada perfil apunta a
/// un proveedor y modelo existentes, y cada propósito a un perfil existente.
fn check_effective(settings: &Value) -> Result<()> {
    let empty = Map::new();
    let providers = settings
        .get("providers")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let profiles = settings
        .get("profiles")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("profiles debe ser un objeto"))?;
    for (name, profile) in profiles {
        let provider = profile
            .get("provider")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid(format!("el perfil {name} no tiene provider")))?;
        let model = profile
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid(format!("el perfil {name} no tiene model")))?;
        let models = providers
            .get(provider)
            .and_then(|p| p.get("models"))
            .and_then(Value::as_array)
            .ok_or_else(|| {
                invalid(format!(
                    "el perfil {name} usa un proveedor desconocido: {provider}"
                ))
            })?;
        if !models.iter().any(|m| m.as_str() == Some(model)) {
            return Err(invalid(format!(
                "el perfil {name} usa un modelo que {provider} no ofrece: {model}"
            )));
        }
    }
    let purposes = settings
        .get("purposes")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("purposes debe ser un objeto"))?;
    for (purpose, profile) in purposes {
        let profile = profile
            .as_str()
            .ok_or_else(|| invalid(format!("el propósito {purpose} debe apuntar a un perfil")))?;
        if !profiles.contains_key(profile) {
            return Err(invalid(format!(
                "el propósito {purpose} apunta a un perfil desconocido: {profile}"
            )));
        }
    }
    Ok(())
}

/// Mezcla `src` en `dst`: los objetos se combinan; el resto se sustituye.
fn merge_into(dst: &mut Value, src: &Value) {
    match (dst, src) {
        (Value::Object(d), Value::Object(s)) => {
            for (k, v) in s {
                merge_into(d.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (d, s) => *d = s.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn defaults() -> Value {
        serde_json::from_str(crate::config::BUILTIN_LLM_DEFAULTS).unwrap()
    }

    #[test]
    fn builtin_defaults_are_valid() {
        validate_defaults(&defaults()).unwrap();
    }

    #[test]
    fn overrides_only_change_what_they_name() {
        let over = json!({
            "profiles": {"standard": {"model": "claude-opus-5-5"}},
            "purposes": {"review": "deep"},
            "limits": {"parallel_tasks": 3}
        });
        validate_overrides(&defaults(), &over).unwrap();
        let eff = effective(&defaults(), &over);
        assert_eq!(eff["profiles"]["standard"]["model"], "claude-opus-5-5");
        assert_eq!(eff["profiles"]["standard"]["provider"], "claude");
        assert_eq!(eff["profiles"]["fast"]["model"], "claude-haiku-5-5");
        assert_eq!(eff["purposes"]["review"], "deep");
        assert_eq!(eff["purposes"]["plan"], "deep");
        assert_eq!(eff["limits"]["parallel_tasks"], 3);
        assert_eq!(eff["limits"]["cycles_per_task"], 3);
    }

    #[test]
    fn rejects_invalid_overrides() {
        let d = defaults();
        for (over, why) in [
            (json!({"providers": {}}), "no se puede cambiar"),
            (
                json!({"profiles": {"fast": {"model": "gpt-x"}}}),
                "no ofrece",
            ),
            (
                json!({"profiles": {"fast": {"provider": "otro"}}}),
                "proveedor desconocido",
            ),
            (json!({"purposes": {"plan": "turbo"}}), "perfil desconocido"),
            (json!({"limits": {"inventado": 1}}), "límite desconocido"),
            (
                json!({"limits": {"parallel_tasks": "dos"}}),
                "tipo no válido",
            ),
            (json!({"limits": {"task_cost_usd": -1}}), "negativo"),
            (json!([1]), "objeto"),
            (json!({"distill": {"otro": true}}), "distill desconocido"),
            (json!({"distill": {"collect": 1}}), "true o false"),
        ] {
            let err = validate_overrides(&d, &over).unwrap_err().to_string();
            assert!(err.contains(why), "{over}: {err}");
        }
    }

    #[test]
    fn distill_is_off_by_default_and_can_be_turned_on() {
        let d = defaults();
        assert_eq!(d["distill"]["collect"], false);
        assert_eq!(d["distill"]["use_student"], false);
        assert_eq!(
            d["distill"]["supervise"], true,
            "el Student empieza supervisado"
        );
        let over = json!({"distill": {"collect": true}});
        validate_overrides(&d, &over).unwrap();
        assert_eq!(effective(&d, &over)["distill"]["collect"], true);
    }

    #[test]
    fn new_profile_can_be_added_and_used() {
        let over = json!({
            "profiles": {"top": {"provider": "claude", "model": "claude-fable-5-2"}},
            "purposes": {"plan": "top"}
        });
        validate_overrides(&defaults(), &over).unwrap();
    }
}
