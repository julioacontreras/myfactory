//! Esquemas de respuesta de cada paso de la extracción, para la salida
//! estructurada del modelo (`Request::json_schema`).
//!
//! Salen de los esquemas de `rules/v1` ([`myfactory_rules::schema`]),
//! adaptados a lo que admite la salida estructurada de Claude:
//! - `oneOf` pasa a `anyOf`.
//! - Fuera las restricciones que no admite (`minimum`, `maxLength`,
//!   formatos como `uint32`...): las sigue comprobando el validador.
//! - Un campo opcional no admite `null`: se omite. Así no cuenta como unión
//!   (hay un máximo de 16 por petición).
//! - Todos los objetos con `additionalProperties: false`.
//!
//! Solo hay esquema para los pasos cuya respuesta cabe en esos límites
//! (24 campos opcionales y 16 uniones por petición, sin mapas). Los flujos
//! (`FlowStep` usa mapas) y la reparación (devuelve elementos de cualquier
//! fichero) siguen pidiendo JSON por texto.
//!
//! El esquema da la forma, no la validez: ids, referencias, FEEL y palabras
//! prohibidas los sigue comprobando `myfactory-rules`.
//!
//! Todos los campos de la raíz son opcionales: el modelo puede responder
//! solo con `{"read": [...]}` o `{"search": [...]}` para pedir código.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

/// Pasos de la extracción con respuesta estructurada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    Vocabulary,
    Operations,
    Rules,
    Screens,
}

/// Formatos de cadena que admite la salida estructurada.
const FORMATS: &[&str] = &[
    "date-time",
    "time",
    "date",
    "duration",
    "email",
    "hostname",
    "uri",
    "ipv4",
    "ipv6",
    "uuid",
];

/// Palabras clave que la salida estructurada no admite (o que no hacen falta).
const DROP: &[&str] = &[
    "$schema",
    "$id",
    "title",
    "examples",
    "deprecated",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "pattern",
    "maxItems",
    "uniqueItems",
    "minProperties",
    "maxProperties",
];

/// Esquema de un fichero de `rules/v1` (`vocabulary.schema.json`...).
fn file_schema(name: &str) -> Value {
    myfactory_rules::schema::schemas()
        .into_iter()
        .find(|(n, _)| *n == name)
        .map(|(_, v)| v)
        .unwrap_or_else(|| panic!("myfactory-rules no tiene el esquema {name}"))
}

/// La lista `key` de un fichero (`{"type": "array", "items": ...}`) y sus
/// definiciones, que se juntan en `defs`.
fn list_of(file: &str, key: &str, defs: &mut Map<String, Value>) -> Value {
    let schema = file_schema(file);
    if let Some(d) = schema.get("$defs").and_then(Value::as_object) {
        for (k, v) in d {
            defs.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    let items = schema["properties"][key]["items"].clone();
    assert!(!items.is_null(), "{file} no tiene la lista {key}");
    json!({"type": "array", "items": items})
}

/// Peticiones de código y de búsqueda (ver `SYSTEM`).
fn requests(props: &mut Map<String, Value>) {
    props.insert(
        "read".into(),
        json!({
            "type": "array",
            "description": "Trozos de código que pides antes de responder.",
            "items": {
                "type": "object",
                "properties": {
                    "file": {"type": "string"},
                    "from": {"type": "integer"},
                    "to": {"type": "integer"}
                },
                "required": ["file", "from", "to"],
                "additionalProperties": false
            }
        }),
    );
    props.insert(
        "search".into(),
        json!({
            "type": "array",
            "description": "Búsquedas en el grafo del código antes de responder.",
            "items": {"type": "string"}
        }),
    );
}

/// Esquema de la respuesta de un paso.
pub fn response(pass: Pass) -> Value {
    let mut defs = Map::new();
    let mut props = Map::new();
    match pass {
        Pass::Vocabulary => {
            props.insert(
                "terms".into(),
                list_of("vocabulary.schema.json", "terms", &mut defs),
            );
        }
        Pass::Operations => {
            props.insert(
                "operations".into(),
                list_of("operations.schema.json", "operations", &mut defs),
            );
            // El flujo se escribe en otro paso (y sus pasos usan mapas).
            if let Some(op) = defs.get_mut("Operation").and_then(Value::as_object_mut) {
                if let Some(p) = op.get_mut("properties").and_then(Value::as_object_mut) {
                    p.remove("flow");
                }
                if let Some(r) = op.get_mut("required").and_then(Value::as_array_mut) {
                    r.retain(|k| k != "flow");
                }
            }
        }
        Pass::Rules => {
            props.insert(
                "rules".into(),
                list_of("rules.schema.json", "rules", &mut defs),
            );
            props.insert(
                "decisions".into(),
                list_of("decisions.schema.json", "decisions", &mut defs),
            );
            props.insert(
                "error_links".into(),
                json!({
                    "type": "array",
                    "description": "Qué regla produce cada error de una operación.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "operation": {"type": "string"},
                            "error": {"type": "string"},
                            "rule": {"type": "string"}
                        },
                        "required": ["operation", "error", "rule"],
                        "additionalProperties": false
                    }
                }),
            );
        }
        Pass::Screens => {
            props.insert(
                "screens".into(),
                list_of("screens.schema.json", "screens", &mut defs),
            );
        }
    }
    requests(&mut props);
    let mut root = json!({
        "type": "object",
        "properties": props,
        "additionalProperties": false,
    });
    sanitize(&mut root);
    let mut defs = Value::Object(defs);
    sanitize_defs(&mut defs);
    // Solo las definiciones que se usan (al quitar `flow` sobran las suyas).
    let used = reachable(&root, &defs);
    if let Value::Object(d) = &mut defs {
        d.retain(|k, _| used.contains(k));
        if !d.is_empty() {
            root["$defs"] = defs;
        }
    }
    root
}

fn sanitize_defs(defs: &mut Value) {
    if let Value::Object(d) = defs {
        for v in d.values_mut() {
            sanitize(v);
        }
    }
}

fn is_null_schema(v: &Value) -> bool {
    v.get("type").and_then(Value::as_str) == Some("null")
}

/// Adapta un esquema (y todo lo que contiene) a la salida estructurada.
fn sanitize(v: &mut Value) {
    match v {
        Value::Array(list) => list.iter_mut().for_each(sanitize),
        Value::Object(o) => {
            for k in DROP {
                o.remove(*k);
            }
            if o.get("format")
                .and_then(Value::as_str)
                .is_some_and(|f| !FORMATS.contains(&f))
            {
                o.remove("format");
            }
            if o.get("minItems")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 1)
            {
                o.remove("minItems");
            }
            if let Some(one_of) = o.remove("oneOf") {
                o.insert("anyOf".into(), one_of);
            }
            // `["string", "null"]` → `"string"`.
            if let Some(Value::Array(types)) = o.get_mut("type") {
                types.retain(|t| t != "null");
                if types.len() == 1 {
                    let t = types[0].clone();
                    o.insert("type".into(), t);
                }
            }
            if let Some(Value::Array(values)) = o.get_mut("enum") {
                values.retain(|x| !x.is_null());
            }
            // `anyOf: [X, null]` → X.
            if let Some(Value::Array(alts)) = o.get_mut("anyOf") {
                alts.retain(|a| !is_null_schema(a));
                if alts.len() == 1 {
                    let only = alts.remove(0);
                    o.remove("anyOf");
                    if let Value::Object(inner) = only {
                        for (k, val) in inner {
                            o.entry(k).or_insert(val);
                        }
                    }
                }
            }
            // Un enum de schemars (`anyOf` de `const`) → `enum`: no es una
            // unión, que es lo caro de compilar.
            if let Some(merged) = o
                .get("anyOf")
                .and_then(Value::as_array)
                .and_then(|a| string_enum(a))
            {
                o.remove("anyOf");
                for (k, val) in merged {
                    o.entry(k).or_insert(val);
                }
            }
            let is_object = o.get("type").and_then(Value::as_str) == Some("object")
                || o.contains_key("properties");
            if is_object && !o.get("additionalProperties").is_some_and(Value::is_object) {
                o.insert("additionalProperties".into(), Value::Bool(false));
            }
            for (k, child) in o.iter_mut() {
                // `$defs` se adapta aparte; `enum`/`const` son valores.
                if k != "$defs" && k != "enum" && k != "const" && k != "required" {
                    sanitize(child);
                }
            }
        }
        _ => {}
    }
}

/// Si todas las alternativas son cadenas fijas (`const` o `enum`), un solo
/// `{"type": "string", "enum": [...]}` con lo que dice cada una en la
/// descripción.
fn string_enum(alts: &[Value]) -> Option<Map<String, Value>> {
    let mut values = Vec::new();
    let mut notes = Vec::new();
    for a in alts {
        let o = a.as_object()?;
        if o.get("type").and_then(Value::as_str) != Some("string")
            || o.keys()
                .any(|k| !matches!(k.as_str(), "type" | "const" | "enum" | "description"))
        {
            return None;
        }
        let own: Vec<&str> = match (o.get("const"), o.get("enum")) {
            (Some(c), None) => vec![c.as_str()?],
            (None, Some(Value::Array(e))) => e.iter().map(Value::as_str).collect::<Option<_>>()?,
            _ => return None,
        };
        if let Some(d) = o.get("description").and_then(Value::as_str) {
            notes.push(format!("{}: {d}", own.join(", ")));
        }
        values.extend(own.into_iter().map(|s| Value::String(s.to_owned())));
    }
    let mut out = Map::new();
    out.insert("type".into(), json!("string"));
    out.insert("enum".into(), Value::Array(values));
    if !notes.is_empty() {
        out.insert("description".into(), Value::String(notes.join(". ")));
    }
    Some(out)
}

fn refs(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(o) => {
            if let Some(r) = o.get("$ref").and_then(Value::as_str) {
                out.insert(r.rsplit('/').next().unwrap_or(r).to_owned());
            }
            for (k, child) in o {
                if k != "$defs" {
                    refs(child, out);
                }
            }
        }
        Value::Array(list) => list.iter().for_each(|c| refs(c, out)),
        _ => {}
    }
}

/// Definiciones a las que se llega desde `root`.
fn reachable(root: &Value, defs: &Value) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut pending = BTreeSet::new();
    refs(root, &mut pending);
    while let Some(name) = pending.pop_first() {
        if !seen.insert(name.clone()) {
            continue;
        }
        if let Some(d) = defs.get(&name) {
            let mut more = BTreeSet::new();
            refs(d, &mut more);
            pending.extend(more.into_iter().filter(|n| !seen.contains(n)));
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSES: [Pass; 4] = [
        Pass::Vocabulary,
        Pass::Operations,
        Pass::Rules,
        Pass::Screens,
    ];

    /// Campos opcionales y campos con unión (`anyOf` o lista de tipos), como
    /// los cuenta la API.
    fn complexity(v: &Value, optional: &mut Vec<String>, unions: &mut Vec<String>, path: &str) {
        match v {
            Value::Object(o) => {
                if let Some(Value::Object(props)) = o.get("properties") {
                    let required: BTreeSet<&str> = o
                        .get("required")
                        .and_then(Value::as_array)
                        .map(|r| r.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    for (k, p) in props {
                        if !required.contains(k.as_str()) {
                            optional.push(format!("{path}.{k}"));
                        }
                        if p.get("anyOf").is_some() || p.get("type").is_some_and(Value::is_array) {
                            unions.push(format!("{path}.{k}"));
                        }
                    }
                }
                for (k, child) in o {
                    complexity(child, optional, unions, &format!("{path}/{k}"));
                }
            }
            Value::Array(list) => list
                .iter()
                .for_each(|c| complexity(c, optional, unions, path)),
            _ => {}
        }
    }

    fn walk(v: &Value, f: &mut dyn FnMut(&Map<String, Value>)) {
        match v {
            Value::Object(o) => {
                f(o);
                o.values().for_each(|c| walk(c, f));
            }
            Value::Array(list) => list.iter().for_each(|c| walk(c, f)),
            _ => {}
        }
    }

    #[test]
    fn schemas_fit_the_structured_output_limits() {
        for pass in PASSES {
            let s = response(pass);
            let (mut optional, mut unions) = (Vec::new(), Vec::new());
            complexity(&s, &mut optional, &mut unions, "");
            assert!(
                optional.len() <= 24,
                "{pass:?}: {} campos opcionales (máximo 24): {optional:?}",
                optional.len()
            );
            assert!(
                unions.len() <= 16,
                "{pass:?}: {} uniones (máximo 16): {unions:?}",
                unions.len()
            );
            walk(&s, &mut |o| {
                // Sin uniones: los enums de schemars quedan como `enum`.
                for k in DROP.iter().chain(&["oneOf", "anyOf"]) {
                    assert!(!o.contains_key(*k), "{pass:?}: queda `{k}`");
                }
                if let Some(f) = o.get("format").and_then(Value::as_str) {
                    assert!(FORMATS.contains(&f), "{pass:?}: formato {f}");
                }
                if o.get("type").and_then(Value::as_str) == Some("object")
                    || o.contains_key("properties")
                {
                    assert_eq!(
                        o.get("additionalProperties"),
                        Some(&Value::Bool(false)),
                        "{pass:?}: objeto sin additionalProperties: false (¿un mapa?): {o:?}"
                    );
                }
            });
        }
    }

    #[test]
    fn every_reference_has_its_definition() {
        for pass in PASSES {
            let s = response(pass);
            let mut used = BTreeSet::new();
            refs(&s, &mut used);
            for name in used {
                assert!(
                    s["$defs"].get(&name).is_some(),
                    "{pass:?}: falta la definición {name}"
                );
            }
        }
    }

    #[test]
    fn operations_leave_the_flow_out() {
        let s = response(Pass::Operations);
        assert!(s["$defs"]["Operation"]["properties"].get("flow").is_none());
        assert!(s["$defs"].get("FlowStep").is_none());
    }

    /// Lo que el modelo devuelve con el esquema lo siguen leyendo los tipos
    /// de `myfactory-rules`.
    #[test]
    fn a_minimal_answer_reads_as_rules_v1() {
        let s = response(Pass::Vocabulary);
        assert!(s["properties"].get("read").is_some());
        let term = json!({"id": "order", "name": "Pedido", "attributes": [], "trace": [],
                          "confidence": "high", "status": "extracted"});
        serde_json::from_value::<myfactory_rules::Term>(term).unwrap();
    }
}
