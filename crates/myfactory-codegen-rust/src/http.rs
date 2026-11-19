//! Módulos `api`: el servidor HTTP (axum) sobre las operaciones y su
//! OpenAPI, desde la IR.
//!
//! Cada operación tiene su método y su ruta (`http` en `operations.json`; por
//! defecto `POST /<operación>`). Su entrada se arma con el cuerpo JSON, los
//! parámetros de la ruta y los de la query, y se lee como la petición del
//! dominio (`ConfirmOrderRequest`). La respuesta es la del dominio en JSON.
//! Los errores de negocio dan 404 (`*_NOT_FOUND`), 403 (`FORBIDDEN`), 401
//! (`UNAUTHORIZED`, `INVALID_*TOKEN`) o 422, con `{reason, description}`.

use std::collections::BTreeSet;
use std::fmt::Write;

use myfactory_ir::*;
use serde_json::{Map, Value, json};

use crate::emit::{header, op_types, rpcs};
use crate::names::quoted;

/// Parámetros entre llaves de una ruta (`/orders/{order_id}`).
fn path_params(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = path;
    while let Some(i) = rest.find('{') {
        let Some(j) = rest[i..].find('}') else { break };
        out.push(rest[i + 1..i + j].to_owned());
        rest = &rest[i + j + 1..];
    }
    out
}

fn has_body(method: &str) -> bool {
    !matches!(method, "GET" | "DELETE")
}

/// Cómo se lee un parámetro de texto de la ruta o de la query.
fn kind(ty: &IrType) -> &'static str {
    match ty {
        IrType::Integer => "Kind::Int",
        IrType::Boolean => "Kind::Bool",
        _ => "Kind::Text",
    }
}

/// `src/generated/http.rs`.
pub fn http_rs(ir: &Ir) -> String {
    let mut s = header();
    s.push_str(
        "//! La API HTTP sobre las operaciones: una ruta por operación, con su\n\
         //! entrada armada desde el cuerpo, la ruta y la query, y los errores como\n\
         //! códigos HTTP. El OpenAPI está en `/openapi.json`.\n\
         #![allow(unused_imports, dead_code, clippy::all)]\n\n\
         use std::collections::HashMap;\nuse std::sync::Arc;\n\n\
         use axum::body::Bytes;\nuse axum::extract::{Path, Query, State};\nuse axum::http::StatusCode;\n\
         use axum::response::{IntoResponse, Response};\nuse axum::routing::{delete, get, patch, post, put};\nuse axum::{Json, Router};\n\
         use serde_json::{Value, json};\n\n\
         use super::errors::{BusinessError, OpError};\nuse super::flows;\nuse super::types::*;\nuse crate::state::AppState;\n\n\
         const OPENAPI: &str = include_str!(\"openapi.json\");\n\n",
    );
    s.push_str("/// Las rutas de la API.\npub fn router(state: Arc<AppState>) -> Router {\n    Router::new()\n        .route(\"/openapi.json\", get(openapi))\n");
    for op in rpcs(ir) {
        let Some((method, path)) = &op.http else {
            continue;
        };
        let _ = writeln!(
            s,
            "        .route({}, {}({}))",
            quoted(path),
            method.to_ascii_lowercase(),
            op.fn_name
        );
    }
    s.push_str(
        "        .with_state(state)\n        .layer(axum::middleware::from_fn(tracked))\n}\n\n",
    );
    let _ = write!(
        s,
        "/// Módulo en los logs.\nconst MODULE: &str = {module:?};\n\n\
         /// Cada petición con su trackingId (el de `x-tracking-id` o uno nuevo):\n\
         /// todas las líneas de log de la petición lo llevan, se registra cómo\n\
         /// acabó y vuelve en la cabecera `x-tracking-id` de la respuesta.\n\
         async fn tracked(req: axum::extract::Request, next: axum::middleware::Next) -> Response {{\n\
         \x20   use tracing::Instrument;\n\
         \x20   use super::tracking;\n\
         \x20   let id = tracking::accept(req.headers().get(tracking::HEADER).and_then(|v| v.to_str().ok()));\n\
         \x20   let span = tracing::info_span!(\"http\", tracking_id = %id, module = MODULE, method = %req.method(), path = %req.uri().path());\n\
         \x20   let start = std::time::Instant::now();\n\
         \x20   let mut resp = tracking::scope(id.clone(), next.run(req).instrument(span.clone())).await;\n\
         \x20   let ms = start.elapsed().as_millis() as u64;\n\
         \x20   let status = resp.status().as_u16();\n\
         \x20   {{\n\
         \x20       let _enter = span.enter();\n\
         \x20       if status >= 500 {{\n            tracing::error!(ms, status, \"http\");\n        }} else if status >= 400 {{\n            tracing::warn!(ms, status, \"http\");\n        }} else {{\n            tracing::info!(ms, status, \"http\");\n        }}\n    }}\n\
         \x20   if let Ok(v) = axum::http::HeaderValue::from_str(&id) {{\n        resp.headers_mut().insert(tracking::HEADER, v);\n    }}\n\
         \x20   resp\n}}\n\n",
        module = ir.module
    );
    s.push_str(
        "async fn openapi() -> impl IntoResponse {\n    ([(axum::http::header::CONTENT_TYPE, \"application/json\")], OPENAPI)\n}\n\n\
         /// Código HTTP de un error de negocio: el suyo (el del legacy) o, si no\n\
         /// tiene, por su motivo.\n\
         fn status_of(reason: &str) -> StatusCode {\n\
         \x20   match reason {\n",
    );
    for e in ir.errors.iter().filter(|e| e.status.is_some()) {
        s.push_str(&format!(
            "        {:?} => StatusCode::from_u16({}).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY),\n",
            e.id,
            e.status.unwrap_or(422)
        ));
    }
    s.push_str(
        "        r if r.ends_with(\"NOT_FOUND\") => StatusCode::NOT_FOUND,\n\
         \x20       r if r == \"FORBIDDEN\" || r.ends_with(\"_FORBIDDEN\") => StatusCode::FORBIDDEN,\n\
         \x20       r if r == \"UNAUTHORIZED\" || (r.starts_with(\"INVALID_\") && r.ends_with(\"TOKEN\")) => StatusCode::UNAUTHORIZED,\n\
         \x20       _ => StatusCode::UNPROCESSABLE_ENTITY,\n    }\n}\n\n\
         impl IntoResponse for OpError {\n    fn into_response(self) -> Response {\n\
         \x20       let (status, reason, description) = match &self {\n\
         \x20           OpError::Business(b) => (status_of(b.reason()), b.reason().to_owned(), b.description().to_owned()),\n\
         \x20           OpError::Invalid(m) => (StatusCode::BAD_REQUEST, \"INVALID_INPUT\".to_owned(), m.clone()),\n\
         \x20           OpError::NotImplemented(m) => (StatusCode::NOT_IMPLEMENTED, \"NOT_IMPLEMENTED\".to_owned(), m.clone()),\n\
         \x20           OpError::Internal(m) => (StatusCode::INTERNAL_SERVER_ERROR, \"INTERNAL\".to_owned(), m.clone()),\n\
         \x20       };\n\
         \x20       tracing::warn!(reason = %reason, description = %description, \"error de la operación\");\n\
         \x20       let tracking_id = super::tracking::current();\n\
         \x20       (status, Json(json!({\"reason\": reason, \"description\": description, \"tracking_id\": tracking_id}))).into_response()\n    }\n}\n\n\
         #[derive(Clone, Copy)]\nenum Kind {\n    Text,\n    Int,\n    Bool,\n}\n\n\
         /// La entrada de una operación: el cuerpo (un objeto JSON, o nada) con los\n\
         /// parámetros de la ruta y de la query, cada uno con su tipo.\n\
         fn input<T: serde::de::DeserializeOwned>(\n    params: Vec<(String, String)>,\n    body: &[u8],\n    kinds: &[(&str, Kind)],\n) -> Result<T, OpError> {\n\
         \x20   let mut v: Value = if body.iter().all(u8::is_ascii_whitespace) {\n        json!({})\n    } else {\n\
         \x20       serde_json::from_slice(body).map_err(|e| OpError::Invalid(format!(\"el cuerpo no es JSON válido: {e}\")))?\n    };\n\
         \x20   let Some(obj) = v.as_object_mut() else {\n        return Err(OpError::Invalid(\"el cuerpo tiene que ser un objeto JSON\".to_owned()));\n    };\n\
         \x20   for (k, text) in params {\n\
         \x20       let Some((_, kind)) = kinds.iter().find(|(n, _)| *n == k) else { continue };\n\
         \x20       let value = match kind {\n\
         \x20           Kind::Text => Value::String(text),\n\
         \x20           Kind::Int => text.parse::<i64>().map(Value::from).map_err(|_| OpError::Invalid(format!(\"{k}: no es un número entero: {text}\")))?,\n\
         \x20           Kind::Bool => match text.as_str() {\n                \"true\" => Value::Bool(true),\n                \"false\" => Value::Bool(false),\n                _ => return Err(OpError::Invalid(format!(\"{k}: es true o false: {text}\"))),\n            },\n\
         \x20       };\n        obj.insert(k, value);\n    }\n\
         \x20   serde_json::from_value(v).map_err(|e| OpError::Invalid(format!(\"entrada no válida: {e}\")))\n}\n",
    );
    for op in rpcs(ir) {
        let Some((method, path)) = &op.http else {
            continue;
        };
        let (req, resp) = op_types(op);
        let params = path_params(path);
        // Lo que puede llegar como texto: los de la ruta y, sin cuerpo, los de la query.
        let kinds: Vec<String> = req
            .fields
            .iter()
            .filter(|f| !f.ty.is_list() && !matches!(f.ty, IrType::Ref(_)))
            .map(|f| format!("({}, {})", quoted(&f.name), kind(&f.ty)))
            .collect();
        let call = if op.flow.is_some() {
            format!("flows::{}(&state, input)", op.fn_name)
        } else {
            format!("crate::ops::{}::handle(&state, input)", op.fn_name)
        };
        let path_arg = if params.is_empty() {
            String::new()
        } else {
            "    Path(path): Path<HashMap<String, String>>,\n".to_owned()
        };
        let params_expr = if params.is_empty() {
            "query.into_iter().collect()"
        } else {
            "path.into_iter().chain(query).collect()"
        };
        let _ = write!(
            s,
            "\n/// {m} {p}: {id}.\nasync fn {f}(\n    State(state): State<Arc<AppState>>,\n{path_arg}    Query(query): Query<HashMap<String, String>>,\n    body: Bytes,\n) -> Result<Json<{resp}>, OpError> {{\n\
             \x20   let input: {req} = input({params_expr}, &body, &[{kinds}])?;\n\
             \x20   Ok(Json({call}.await?))\n}}\n",
            m = method,
            p = path,
            id = op.id,
            f = op.fn_name,
            resp = resp.name,
            req = req.name,
            kinds = kinds.join(", ")
        );
    }
    s
}

/// Esquema JSON del tipo de un campo.
fn schema_of(ir: &Ir, ty: &IrType) -> Value {
    match ty {
        IrType::String => json!({"type": "string"}),
        IrType::Integer => json!({"type": "integer", "format": "int64"}),
        IrType::Decimal => json!({"type": "string", "format": "decimal", "examples": ["12.50"]}),
        IrType::Boolean => json!({"type": "boolean"}),
        IrType::Date => json!({"type": "string", "format": "date"}),
        IrType::DateTime => json!({"type": "string", "format": "date-time"}),
        IrType::Duration => json!({"type": "string", "format": "duration"}),
        IrType::Enum(e) => match ir.enum_def(e) {
            Some(d) => json!({"type": "string", "enum": d.values}),
            None => json!({"type": "string"}),
        },
        IrType::Ref(t) => {
            let name = ir.type_def(t).map(|t| t.name.clone()).unwrap_or_default();
            json!({"$ref": format!("#/components/schemas/{name}")})
        }
        IrType::List(e) => json!({"type": "array", "items": schema_of(ir, e)}),
        IrType::Null => json!({"type": "null"}),
    }
}

fn object_schema(ir: &Ir, t: &TypeDef) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for f in &t.fields {
        let mut sch = schema_of(ir, &f.ty);
        if !f.doc.trim().is_empty()
            && let Some(o) = sch.as_object_mut()
        {
            o.insert("description".into(), Value::String(f.doc.trim().to_owned()));
        }
        props.insert(f.name.clone(), sch);
        if !f.optional && !f.ty.is_list() && !matches!(f.ty, IrType::Ref(_)) {
            required.push(Value::String(f.name.clone()));
        }
    }
    let mut o = json!({"type": "object", "properties": props});
    if !t.doc.trim().is_empty() {
        o["description"] = Value::String(t.doc.trim().to_owned());
    }
    if !required.is_empty() {
        o["required"] = Value::Array(required);
    }
    o
}

/// `src/generated/openapi.json`.
pub fn openapi_json(ir: &Ir) -> String {
    let mut schemas = Map::new();
    for t in &ir.types {
        schemas.insert(t.name.clone(), object_schema(ir, t));
    }
    let mut paths = Map::new();
    let mut reasons = BTreeSet::new();
    for op in rpcs(ir) {
        let Some((method, path)) = &op.http else {
            continue;
        };
        let (req, resp) = op_types(op);
        schemas.insert(req.name.clone(), object_schema(ir, &req));
        schemas.insert(resp.name.clone(), object_schema(ir, &resp));
        let in_path = path_params(path);
        let mut parameters = Vec::new();
        for f in &req.fields {
            let place = if in_path.contains(&f.name) {
                "path"
            } else if !has_body(method) && !f.ty.is_list() && !matches!(f.ty, IrType::Ref(_)) {
                "query"
            } else {
                continue;
            };
            parameters.push(json!({
                "name": f.name, "in": place,
                "required": place == "path" || (!f.optional),
                "schema": schema_of(ir, &f.ty)
            }));
        }
        let errors: Vec<&str> = op.errors.iter().map(String::as_str).collect();
        reasons.extend(errors.iter().map(|e| e.to_string()));
        let mut operation = json!({
            "operationId": op.id,
            "summary": op.description.split(". ").next().unwrap_or("").trim_end_matches('.'),
            "description": op.description,
            "responses": {
                "200": {"description": "Correcto", "content": {"application/json": {"schema": {"$ref": format!("#/components/schemas/{}", resp.name)}}}},
                "400": {"description": "Entrada no válida", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Error"}}}},
                "4XX": {"description": format!("Error de negocio: {}", if errors.is_empty() { "ninguno".to_owned() } else { errors.join(", ") }), "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Error"}}}}
            }
        });
        // Los errores con su código (el del legacy), cada uno en el suyo.
        for e in ir.errors.iter().filter(|e| errors.contains(&e.id.as_str())) {
            if let Some(st) = e.status {
                let entry = operation["responses"]
                    .as_object_mut()
                    .expect("respuestas")
                    .entry(st.to_string())
                    .or_insert_with(|| json!({"description": "", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Error"}}}}));
                let d = entry["description"].as_str().unwrap_or("").to_owned();
                entry["description"] = json!(if d.is_empty() {
                    e.id.clone()
                } else {
                    format!("{d}, {}", e.id)
                });
            }
        }
        if !parameters.is_empty() {
            operation["parameters"] = Value::Array(parameters);
        }
        if has_body(method) {
            operation["requestBody"] = json!({"required": true, "content": {"application/json": {"schema": {"$ref": format!("#/components/schemas/{}", req.name)}}}});
        }
        let entry = paths
            .entry(path.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        entry[method.to_ascii_lowercase()] = operation;
    }
    let mut all_reasons: Vec<String> = ["INVALID_INPUT", "NOT_IMPLEMENTED", "INTERNAL"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    all_reasons.extend(reasons);
    schemas.insert(
        "Error".into(),
        json!({"type": "object", "properties": {
            "reason": {"type": "string", "enum": all_reasons},
            "description": {"type": "string"}
        }, "required": ["reason", "description"]}),
    );
    let doc = json!({
        "openapi": "3.1.0",
        "info": {"title": ir.module, "version": "1", "description": format!("API de {} generada desde sus reglas (rules/).", ir.module)},
        "paths": paths,
        "components": {"schemas": schemas}
    });
    let mut out = serde_json::to_string_pretty(&doc).expect("JSON");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_of_a_path() {
        assert_eq!(
            path_params("/orders/{order_id}/lines/{n}"),
            ["order_id", "n"]
        );
        assert!(path_params("/orders").is_empty());
    }
}
