//! Data: las tablas de la base de datos de cada servicio, leídas en vivo
//! con su conector (`kind = service`), en solo lectura. La URL se descifra
//! solo para esta lectura y no sale en las respuestas ni en los errores.

use myfactory_proto::memory::v1::{
    GetServiceDataRequest, GetServiceRowsRequest, ServiceData, ServiceRows,
};
use sqlx::Row;
use uuid::Uuid;

use crate::connectors::{decrypt, scrub};
use crate::databases::Databases;
use crate::error::{Error, Result, not_found, parse_uuid};

/// Tablas que se listan como mucho.
const MAX_TABLES: usize = 5000;

/// Lo que se lee de la BD de un servicio: sus tablas.
async fn read_schema(url: &str) -> Result<myfactory_dbschema::Schema> {
    let ddl = myfactory_dbschema::introspect::introspect(url)
        .await
        .map_err(|e| {
            Error::FailedPrecondition(format!(
                "no se pudo leer la base de datos: {}",
                scrub(&e, url)
            ))
        })?;
    Ok(myfactory_dbschema::parse(&ddl).schema)
}

impl Databases {
    /// El conector de servicio de `module`: (nombre, url_hint, URL).
    async fn service_url(
        &self,
        project_id: Uuid,
        module: &str,
    ) -> Result<(String, String, String)> {
        let row = sqlx::query(
            "SELECT name, url_hint, url_enc FROM db_connectors \
             WHERE project_id = $1 AND kind = 'service' AND module = $2",
        )
        .bind(project_id)
        .bind(module)
        .fetch_optional(&self.ctx.pool)
        .await?
        .ok_or_else(|| {
            not_found(format!(
                "{module} no tiene conector de servicio: añádelo en Database → Migrate"
            ))
        })?;
        let sealed: Vec<u8> = row.try_get("url_enc")?;
        let url = decrypt(&self.connector_identity()?, &sealed)?;
        Ok((row.try_get("name")?, row.try_get("url_hint")?, url))
    }

    pub async fn service_data(&self, req: GetServiceDataRequest) -> Result<ServiceData> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let module = req.module.trim().to_owned();
        let (name, hint, url) = self.service_url(project_id, &module).await?;
        let schema = match read_schema(&url).await {
            Ok(s) => {
                let _ = self.connector_result(project_id, &name, None).await;
                s
            }
            Err(e) => {
                let _ = self
                    .connector_result(project_id, &name, Some(&e.to_string()))
                    .await;
                return Err(e);
            }
        };
        let mut warnings = Vec::new();
        let estimates: std::collections::BTreeMap<String, i64> =
            match myfactory_dbschema::introspect::row_estimates(&url).await {
                Ok(v) => v.into_iter().collect(),
                Err(e) => {
                    warnings.push(format!("sin recuento de filas: {}", scrub(&e, &url)));
                    Default::default()
                }
            };
        // Solo un resumen por tabla: la estructura entera va con sus filas.
        if schema.tables.len() > MAX_TABLES {
            warnings.push(format!(
                "la base de datos tiene {} tablas: se enseñan las {MAX_TABLES} primeras",
                schema.tables.len()
            ));
        }
        let tables: Vec<serde_json::Value> = schema
            .tables
            .iter()
            .take(MAX_TABLES)
            .map(|t| {
                serde_json::json!({
                    "id": t.id(),
                    "schema": t.schema,
                    "name": t.name,
                    "columns": t.columns.len(),
                    "rows_estimate": estimates.get(&t.id()).copied().unwrap_or(-1),
                })
            })
            .collect();
        let body = serde_json::json!({
            "connector": {"name": name, "url_hint": hint},
            "tables": tables,
            "warnings": warnings,
        });
        Ok(ServiceData {
            project_id: project_id.to_string(),
            module,
            data_json: body.to_string(),
        })
    }

    pub async fn service_rows(&self, req: GetServiceRowsRequest) -> Result<ServiceRows> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let (_, _, url) = self.service_url(project_id, req.module.trim()).await?;
        let schema = read_schema(&url).await?;
        let table = schema.table(req.table.trim()).ok_or_else(|| {
            not_found(format!(
                "la tabla {} no está en la base de datos",
                req.table
            ))
        })?;
        let limit = if req.limit <= 0 { 50 } else { req.limit };
        let page = myfactory_dbschema::introspect::table_rows(
            &url,
            &table.id(),
            &table.primary_key,
            limit,
            req.offset,
        )
        .await
        .map_err(|e| {
            Error::FailedPrecondition(format!(
                "no se pudieron leer las filas: {}",
                scrub(&e, &url)
            ))
        })?;
        let mut body = serde_json::to_value(&page).map_err(|e| Error::Internal(e.into()))?;
        body["structure"] = serde_json::to_value(table).map_err(|e| Error::Internal(e.into()))?;
        Ok(ServiceRows {
            rows_json: body.to_string(),
        })
    }
}
