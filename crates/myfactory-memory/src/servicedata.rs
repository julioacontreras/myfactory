//! Data: las tablas de la base de datos de un servicio con conector de
//! servicio (`kind = service`), leídas en vivo y en solo lectura. La URL se
//! descifra solo para esta lectura y no sale en las respuestas ni en los
//! errores. Sin conector, la API lee la base de datos del servidor del
//! proyecto con myfactory-ship (por SSH).

use myfactory_dbschema::live::{self, RowsError};
use myfactory_proto::memory::v1::{
    GetServiceDataRequest, GetServiceRowsRequest, ServiceData, ServiceRows,
};
use sqlx::Row;
use uuid::Uuid;

use crate::connectors::decrypt;
use crate::databases::Databases;
use crate::error::{Error, Result, not_found, parse_uuid};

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
        .ok_or_else(|| not_found(format!("{module} no tiene conector de servicio")))?;
        let sealed: Vec<u8> = row.try_get("url_enc")?;
        let url = decrypt(&self.connector_identity()?, &sealed)?;
        Ok((row.try_get("name")?, row.try_get("url_hint")?, url))
    }

    pub async fn service_data(&self, req: GetServiceDataRequest) -> Result<ServiceData> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let module = req.module.trim().to_owned();
        let (name, hint, url) = self.service_url(project_id, &module).await?;
        let connector = serde_json::json!({"name": name, "url_hint": hint});
        let body = match live::tables(&url, connector).await {
            Ok(b) => {
                let _ = self.connector_result(project_id, &name, None).await;
                b
            }
            Err(e) => {
                let _ = self.connector_result(project_id, &name, Some(&e)).await;
                return Err(Error::FailedPrecondition(e));
            }
        };
        Ok(ServiceData {
            project_id: project_id.to_string(),
            module,
            data_json: body.to_string(),
        })
    }

    pub async fn service_rows(&self, req: GetServiceRowsRequest) -> Result<ServiceRows> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let (_, _, url) = self.service_url(project_id, req.module.trim()).await?;
        let body = live::rows(&url, &req.table, req.limit, req.offset)
            .await
            .map_err(|e| match e {
                RowsError::NoTable(m) => not_found(m),
                RowsError::Failed(m) => Error::FailedPrecondition(m),
            })?;
        Ok(ServiceRows {
            rows_json: body.to_string(),
        })
    }
}
