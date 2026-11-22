//! JSON Schema de los ficheros de `rules/`, generado desde los tipos de
//! [`crate::model`].
//!
//! Los ficheros de `schemas/rules/v1/` son una copia para quien no usa este
//! crate (el frontend, editores). El test `schemas_are_up_to_date` falla si
//! se desincronizan; se regeneran con
//! `UPDATE_SCHEMAS=1 cargo test -p myfactory-rules schemas_are_up_to_date`.
//!
//! El esquema solo comprueba la forma. Lo demás (ids, referencias, FEEL, que
//! no haya código) lo comprueba [`crate::validate()`].

use schemars::{JsonSchema, schema_for};
use serde_json::Value;

use crate::model::*;

fn schema<T: JsonSchema>(file: &str) -> Value {
    let mut v = serde_json::to_value(schema_for!(T)).expect("un esquema siempre se serializa");
    if let Value::Object(o) = &mut v {
        o.insert(
            "$id".into(),
            Value::String(format!("https://myfactory.local/schemas/rules/v1/{file}")),
        );
    }
    v
}

/// Nombre de cada fichero de esquema y su contenido.
pub fn schemas() -> Vec<(&'static str, Value)> {
    vec![
        (
            "vocabulary.schema.json",
            schema::<Vocabulary>("vocabulary.schema.json"),
        ),
        ("rules.schema.json", schema::<Rules>("rules.schema.json")),
        (
            "decisions.schema.json",
            schema::<Decisions>("decisions.schema.json"),
        ),
        (
            "operations.schema.json",
            schema::<Operations>("operations.schema.json"),
        ),
        (
            "screens.schema.json",
            schema::<Screens>("screens.schema.json"),
        ),
        (
            "scenarios.schema.json",
            schema::<Scenarios>("scenarios.schema.json"),
        ),
        (
            "endpoints.schema.json",
            schema::<Endpoints>("endpoints.schema.json"),
        ),
        (
            "config.schema.json",
            schema::<crate::config::ConfigFile>("config.schema.json"),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn schemas_are_up_to_date() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/rules/v1");
        let update = std::env::var_os("UPDATE_SCHEMAS").is_some();
        if update {
            std::fs::create_dir_all(&dir).unwrap();
        }
        for (name, value) in schemas() {
            let mut text = serde_json::to_string_pretty(&value).unwrap();
            text.push('\n');
            let path = dir.join(name);
            if update {
                std::fs::write(&path, &text).unwrap();
            } else {
                let current = std::fs::read_to_string(&path).unwrap_or_default();
                assert_eq!(
                    current, text,
                    "{name} no coincide con los tipos: UPDATE_SCHEMAS=1 cargo test -p myfactory-rules schemas_are_up_to_date"
                );
            }
        }
    }
}
