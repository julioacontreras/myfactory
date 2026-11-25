//! Data: las tablas de la base de datos de un servicio con conector de
//! servicio (`kind = service`), leídas en vivo y en solo lectura. La URL se
//! descifra solo para esta lectura y no sale en las respuestas ni en los
//! errores. Sin conector, la API lee la base de datos del servidor del
//! proyecto con myfactory-ship (por SSH).
//!
//! Migrar con el conector: la copia con datos de cada BD legacy (la que se
//! guarda aquí) se carga en la base de datos del servicio, se ejecuta su
//! script y se borra la copia (`dbschema::migrate`).

use myfactory_dbschema::live::{self, RowsError};
use myfactory_dbschema::migrate::{self, Source};
use myfactory_proto::memory::v1::{
    GetServiceDataRequest, GetServiceRowsRequest, MigrateServiceRequest, MigrateServiceResponse,
    ServiceData, ServiceRows,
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

    pub async fn migrate_service(
        &self,
        req: MigrateServiceRequest,
    ) -> Result<MigrateServiceResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let module = req.module.trim().to_owned();
        let sources = parse_sources(&req.sources_json)?;
        let (name, _, url) = self.service_url(project_id, &module).await?;
        let mut with_dumps = Vec::new();
        for s in sources {
            let dump =
                crate::databases::dump_path(&self.ctx.config.data_dir, project_id, &s.database);
            if !dump.is_file() {
                return Err(Error::FailedPrecondition(format!(
                    "{} no tiene copia con datos: súbela como .dump de pg_dump (-Fc o -Ft) en Import",
                    s.database
                )));
            }
            with_dumps.push((s, dump));
        }
        let cfg = migrate::Restore {
            bin: self.ctx.config.pg_restore.bin.clone(),
            ..Default::default()
        };
        let report = migrate::migrate(&url, &with_dumps, &cfg).await;
        drop(url);
        let failed = report.databases.iter().find_map(|d| d.error.clone());
        let _ = self
            .connector_result(project_id, &name, failed.as_deref())
            .await;
        Ok(MigrateServiceResponse {
            module,
            report_json: serde_json::to_string(&report).expect("JSON válido"),
        })
    }
}

/// Las BD legacy que se migran a un servicio, como llegan en la petición.
pub fn parse_sources(json: &str) -> Result<Vec<Source>> {
    let sources: Vec<Source> = serde_json::from_str(json)
        .map_err(|e| Error::InvalidArgument(format!("sources_json no se entiende: {e}")))?;
    if sources.is_empty() {
        return Err(Error::FailedPrecondition(
            "no hay migración generada para este servicio".into(),
        ));
    }
    Ok(sources)
}
