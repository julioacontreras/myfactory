//! Data: lo que se enseña de la base de datos de un servicio en marcha, en
//! solo lectura. Lo usan memory (con un conector de servicio) y ship (por un
//! túnel SSH al servidor), así las dos dan lo mismo.
//!
//! Los errores llevan la URL y la clave tapadas ([`scrub`]).

use serde_json::{Value, json};

use crate::introspect;

/// Tablas que se listan como mucho.
pub const MAX_TABLES: usize = 5000;

/// Quita de `message` la URL y la clave que va en ella.
pub fn scrub(message: &str, url: &str) -> String {
    let mut out = message.replace(url, "<url>");
    // La clave, tal cual va en la URL (entre `usuario:` y `@`).
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or_default();
    if let Some((user_info, _)) = rest.rsplit_once('@')
        && let Some((_, pass)) = user_info.split_once(':')
        && !pass.is_empty()
    {
        out = out.replace(pass, "****");
    }
    out
}

/// El schema de la base de datos de `url`, leído (solo lectura).
pub async fn read_schema(url: &str) -> Result<crate::Schema, String> {
    let ddl = introspect::introspect(url)
        .await
        .map_err(|e| format!("no se pudo leer la base de datos: {}", scrub(&e, url)))?;
    Ok(crate::parse(&ddl).schema)
}

/// `{connector, tables: [{id, schema, name, columns, rows_estimate}],
/// warnings}`: un resumen por tabla (la estructura va con sus filas).
pub async fn tables(url: &str, connector: Value) -> Result<Value, String> {
    let schema = read_schema(url).await?;
    let mut warnings = Vec::new();
    let estimates: std::collections::BTreeMap<String, i64> =
        match introspect::row_estimates(url).await {
            Ok(v) => v.into_iter().collect(),
            Err(e) => {
                warnings.push(format!("sin recuento de filas: {}", scrub(&e, url)));
                Default::default()
            }
        };
    if schema.tables.len() > MAX_TABLES {
        warnings.push(format!(
            "la base de datos tiene {} tablas: se enseñan las {MAX_TABLES} primeras",
            schema.tables.len()
        ));
    }
    let tables: Vec<Value> = schema
        .tables
        .iter()
        .take(MAX_TABLES)
        .map(|t| {
            json!({
                "id": t.id(),
                "schema": t.schema,
                "name": t.name,
                "columns": t.columns.len(),
                "rows_estimate": estimates.get(&t.id()).copied().unwrap_or(-1),
            })
        })
        .collect();
    Ok(json!({
        "connector": connector,
        "tables": tables,
        "warnings": warnings,
    }))
}

/// Error de [`rows`]: la tabla no está, u otro fallo.
#[derive(Debug)]
pub enum RowsError {
    NoTable(String),
    Failed(String),
}

impl std::fmt::Display for RowsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoTable(m) | Self::Failed(m) => f.write_str(m),
        }
    }
}

/// `{table, structure, rows, total, limit, offset}`: una página de filas de
/// `table` (`esquema.tabla`, comprobada contra el catálogo), en el orden de
/// su clave primaria.
pub async fn rows(url: &str, table: &str, limit: i64, offset: i64) -> Result<Value, RowsError> {
    let schema = read_schema(url).await.map_err(RowsError::Failed)?;
    let t = schema.table(table.trim()).ok_or_else(|| {
        RowsError::NoTable(format!("la tabla {table} no está en la base de datos"))
    })?;
    let limit = if limit <= 0 { 50 } else { limit };
    let page = introspect::table_rows(url, &t.id(), &t.primary_key, limit, offset)
        .await
        .map_err(|e| {
            RowsError::Failed(format!("no se pudieron leer las filas: {}", scrub(&e, url)))
        })?;
    let mut body = serde_json::to_value(&page).map_err(|e| RowsError::Failed(e.to_string()))?;
    body["structure"] = serde_json::to_value(t).map_err(|e| RowsError::Failed(e.to_string()))?;
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_removes_url_and_password() {
        let url = "postgres://lector:s3cr3t@db.local:5433/erp";
        let out = scrub(&format!("falló {url}: password s3cr3t rechazada"), url);
        assert!(!out.contains("s3cr3t"), "{out}");
        assert!(out.contains("<url>"), "{out}");
    }
}
