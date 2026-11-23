//! JSON Schema de `dbschema/v1` (`schema.json` del análisis) y de
//! `split.json` y `link.json`, generados desde los tipos. Los ficheros de
//! `schemas/dbschema/v1/` son una copia; el test `schemas_are_up_to_date`
//! falla si se desincronizan
//! (`UPDATE_SCHEMAS=1 cargo test -p myfactory-dbschema schemas_are_up_to_date`).

use schemars::{JsonSchema, schema_for};
use serde_json::Value;

use crate::link::Link;
use crate::model::Schema;
use crate::split::Split;

fn schema<T: JsonSchema>(file: &str) -> Value {
    let mut v = serde_json::to_value(schema_for!(T)).expect("un esquema siempre se serializa");
    if let Value::Object(o) = &mut v {
        o.insert(
            "$id".into(),
            Value::String(format!(
                "https://myfactory.local/schemas/dbschema/v1/{file}"
            )),
        );
    }
    v
}

pub fn schemas() -> Vec<(&'static str, Value)> {
    vec![
        ("schema.schema.json", schema::<Schema>("schema.schema.json")),
        ("split.schema.json", schema::<Split>("split.schema.json")),
        ("link.schema.json", schema::<Link>("link.schema.json")),
    ]
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn schemas_are_up_to_date() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/dbschema/v1");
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
                assert_eq!(
                    std::fs::read_to_string(&path).unwrap_or_default(),
                    text,
                    "{name} no coincide: UPDATE_SCHEMAS=1 cargo test -p myfactory-dbschema schemas_are_up_to_date"
                );
            }
        }
    }
}
