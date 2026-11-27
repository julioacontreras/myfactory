//! Data: las tablas de la base de datos de cada servicio, leídas en vivo
//! (solo lectura), por entorno:
//! - `develop` (por defecto): la que dejó la última validación en el
//!   sandbox (myfactory-validation).
//! - `production`: con conector de servicio, la lee memory con él; sin él,
//!   ship lee la del módulo desplegado por SSH.
//!
//! Migrar (`POST .../migration/{módulo}/migrate`) escribe en esa misma base
//! de datos, por el mismo camino: la copia con datos de cada BD legacy y su
//! script de main (`databases/<bd>/migration/<módulo>.sql`).
//!
//! La URL no sale nunca.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use myfactory_proto::memory::v1 as mem;
use myfactory_proto::ship::v1 as ship;
use myfactory_proto::validation::v1 as val;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::state::AppState;

const TAG: &str = "data";

fn json(text: &str) -> Result<Value, ApiError> {
    serde_json::from_str(text).map_err(|e| anyhow::anyhow!("respuesta no es JSON: {e}").into())
}

/// Las tablas del servicio: `connector` ({name, url_hint}), `tables`
/// ([{id, schema, name, columns, rows_estimate}]) y `warnings`.
#[derive(Serialize, ToSchema)]
pub struct ServiceData {
    pub module: String,
    #[schema(value_type = Object)]
    pub data: Value,
}

/// De qué entorno se lee.
#[derive(Clone, Copy, Debug, Default, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Env {
    /// La base de datos de la última validación, en el sandbox.
    #[default]
    Develop,
    /// La del servidor del proyecto (o la de su conector de servicio).
    Production,
}

#[derive(Deserialize, IntoParams)]
pub struct EnvQuery {
    /// `develop` (por defecto) o `production`.
    #[serde(default)]
    #[param(value_type = Option<String>)]
    env: Env,
}

#[derive(Deserialize, IntoParams)]
pub struct MigrateQuery {
    /// `develop` (por defecto) o `production`.
    #[serde(default)]
    #[param(value_type = Option<String>)]
    env: Env,
    /// Términos que no se migran, separados por comas (se ignoran).
    #[serde(default)]
    skip: String,
    /// Referencias (`<término>.<atributo>`, separadas por comas) cuyas filas
    /// sin ella (apuntan a algo que no está) se quitan del servicio.
    #[serde(default)]
    drop: String,
}

fn csv(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Deserialize, IntoParams)]
pub struct RowsQuery {
    /// `develop` (por defecto) o `production`.
    #[serde(default)]
    #[param(value_type = Option<String>)]
    env: Env,
    /// `esquema.tabla`.
    table: String,
    /// 1..200 (por defecto 50).
    #[serde(default)]
    limit: i64,
    #[serde(default)]
    offset: i64,
}

/// ¿Tiene `module` conector de servicio?
async fn has_connector(s: &AppState, project_id: &str, module: &str) -> ApiResult<bool> {
    let list = s
        .databases
        .clone()
        .list_connectors(mem::ListConnectorsRequest {
            project_id: project_id.to_owned(),
        })
        .await?
        .into_inner()
        .connectors;
    Ok(list
        .iter()
        .any(|c| c.kind == "service" && c.module == module.trim()))
}

/// Las tablas de la base de datos del servicio: en `develop`, la de la
/// última validación; en `production`, con su conector de servicio o la del
/// módulo desplegado en el servidor del proyecto.
#[utoipa::path(get, path = "/api/projects/{project_id}/data/{module}", tag = TAG,
    params(EnvQuery),
    responses((status = 200, body = ServiceData), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn get_service_data(
    State(s): State<AppState>,
    Path((project_id, module)): Path<(String, String)>,
    Query(q): Query<EnvQuery>,
) -> ApiResult<Json<ServiceData>> {
    let (module, data_json) = if q.env == Env::Develop {
        let r = s
            .validation
            .clone()
            .get_service_data(val::GetServiceDataRequest { project_id, module })
            .await?
            .into_inner();
        (r.module, r.data_json)
    } else if has_connector(&s, &project_id, &module).await? {
        let r = s
            .databases
            .clone()
            .get_service_data(mem::GetServiceDataRequest { project_id, module })
            .await?
            .into_inner();
        (r.module, r.data_json)
    } else {
        let r = s
            .ship
            .clone()
            .get_service_data(ship::GetServiceDataRequest { project_id, module })
            .await?
            .into_inner();
        (r.module, r.data_json)
    };
    Ok(Json(ServiceData {
        module,
        data: json(&data_json)?,
    }))
}

/// Una página de filas de una tabla del servicio, en el orden de su clave
/// primaria: `{table, structure, rows, total, limit, offset}`. Los textos
/// largos van recortados; `total` es -1 si contar tardó demasiado.
#[utoipa::path(get, path = "/api/projects/{project_id}/data/{module}/rows", tag = TAG,
    params(RowsQuery),
    responses((status = 200, body = Object), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn get_service_rows(
    State(s): State<AppState>,
    Path((project_id, module)): Path<(String, String)>,
    Query(q): Query<RowsQuery>,
) -> ApiResult<Json<Value>> {
    let rows_json = if q.env == Env::Develop {
        s.validation
            .clone()
            .get_service_rows(val::GetServiceRowsRequest {
                project_id,
                module,
                table: q.table,
                limit: q.limit,
                offset: q.offset,
            })
            .await?
            .into_inner()
            .rows_json
    } else if has_connector(&s, &project_id, &module).await? {
        s.databases
            .clone()
            .get_service_rows(mem::GetServiceRowsRequest {
                project_id,
                module,
                table: q.table,
                limit: q.limit,
                offset: q.offset,
            })
            .await?
            .into_inner()
            .rows_json
    } else {
        s.ship
            .clone()
            .get_service_rows(ship::GetServiceRowsRequest {
                project_id,
                module,
                table: q.table,
                limit: q.limit,
                offset: q.offset,
            })
            .await?
            .into_inner()
            .rows_json
    };
    Ok(Json(json(&rows_json)?))
}

/// Lo que pasó al migrar un servicio.
#[derive(Serialize, ToSchema)]
pub struct MigrationRun {
    pub module: String,
    /// `develop` o `production`.
    pub env: String,
    /// `{ok, databases: [{database, ok, tables, warnings, error, checks:
    /// [{term, legacy_table, legacy, service, ok, error}], ms}]}`.
    #[schema(value_type = Object)]
    pub report: Value,
}

/// Los scripts de migración de `module` en main, uno por BD legacy, con sus
/// recuentos.
async fn sources(
    s: &AppState,
    project_id: &str,
    module: &str,
) -> ApiResult<Vec<myfactory_dbschema::migrate::Source>> {
    use myfactory_dbschema::migrate::{Checks, Source};
    let entries = match s
        .workspace
        .clone()
        .list_files(mem::ListFilesRequest {
            project_id: project_id.to_owned(),
            commit: String::new(),
            prefix: "databases".into(),
            recursive: true,
        })
        .await
    {
        Ok(r) => r.into_inner().entries,
        Err(e) if e.code() == tonic::Code::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    // Solo las BD legacy con las que el servicio está enlazado ahora: el
    // script de una que ya no enlaza se queda en main hasta que se borre.
    let linked: std::collections::BTreeSet<String> = {
        let m = s
            .databases
            .clone()
            .get_module_migration(mem::GetModuleMigrationRequest {
                project_id: project_id.to_owned(),
                module: module.to_owned(),
            })
            .await?
            .into_inner();
        let v: Value = json(&m.migration_json)?;
        v["link"]["tables"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["legacy_db"].as_str())
            .filter(|d| !d.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let sql_name = format!("{module}.sql");
    let dbs: Vec<String> = entries
        .iter()
        .filter(|e| !e.is_dir)
        .filter_map(|e| {
            let parts: Vec<&str> = e.path.split('/').collect();
            match parts.as_slice() {
                ["databases", db, "migration", f] if *f == sql_name && linked.contains(*db) => {
                    Some((*db).to_owned())
                }
                _ => None,
            }
        })
        .collect();
    if dbs.is_empty() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("{module} no tiene migración generada: pulsa Generar migración primero"),
        ));
    }
    let checks_name = format!("{module}.checks.json");
    let mut paths = Vec::new();
    for db in &dbs {
        paths.push(format!("databases/{db}/migration/{sql_name}"));
        let checks = format!("databases/{db}/migration/{checks_name}");
        if entries.iter().any(|e| e.path == checks) {
            paths.push(checks);
        }
    }
    let files = s
        .workspace
        .clone()
        .read_files(mem::ReadFilesRequest {
            project_id: project_id.to_owned(),
            commit: String::new(),
            paths,
        })
        .await?
        .into_inner()
        .files;
    let mut out = Vec::new();
    for db in dbs {
        let file = |name: &str| {
            let path = format!("databases/{db}/migration/{name}");
            files.iter().find(|f| f.path == path)
        };
        let sql = file(&sql_name).ok_or_else(|| {
            anyhow::anyhow!("no se pudo leer databases/{db}/migration/{sql_name}")
        })?;
        if sql.truncated {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("databases/{db}/migration/{sql_name} es demasiado grande para leerlo"),
            ));
        }
        let checks = match file(&checks_name) {
            Some(f) if !f.truncated => serde_json::from_slice::<Checks>(&f.content)
                .map_err(|e| anyhow::anyhow!("{checks_name} de {db} no se entiende: {e}"))?,
            _ => Checks::default(),
        };
        out.push(Source {
            database: db,
            sql: String::from_utf8_lossy(&sql.content).into_owned(),
            checks: checks.checks,
            skipped: Vec::new(),
            refs: checks.refs,
            drop: Vec::new(),
        });
    }
    Ok(out)
}

/// Migrar: pasa los datos de la copia de cada BD legacy a la base de datos
/// del servicio con su script de main. En `develop`, la de la última
/// validación en el sandbox; en `production`, la del servidor del proyecto
/// (o la de su conector de servicio). Se puede repetir: lo que ya está no se
/// vuelve a copiar. Las copias se borran de la base de datos al acabar.
#[utoipa::path(post, path = "/api/projects/{project_id}/migration/{module}/migrate", tag = TAG,
    params(MigrateQuery),
    responses((status = 200, body = MigrationRun), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn migrate_service(
    State(s): State<AppState>,
    Path((project_id, module)): Path<(String, String)>,
    Query(q): Query<MigrateQuery>,
) -> ApiResult<Json<MigrationRun>> {
    let module = module.trim().to_owned();
    let skip = csv(&q.skip);
    let drop = csv(&q.drop);
    let sources: Vec<_> = sources(&s, &project_id, &module)
        .await?
        .into_iter()
        .map(|src| src.without(&skip).dropping(&drop))
        .collect();
    let sources_json = serde_json::to_string(&sources).map_err(anyhow::Error::from)?;
    let report_json = if q.env == Env::Develop {
        s.validation
            .clone()
            .migrate_service(val::MigrateServiceRequest {
                project_id,
                module: module.clone(),
                sources_json,
            })
            .await?
            .into_inner()
            .report_json
    } else if has_connector(&s, &project_id, &module).await? {
        s.databases
            .clone()
            .migrate_service(mem::MigrateServiceRequest {
                project_id,
                module: module.clone(),
                sources_json,
            })
            .await?
            .into_inner()
            .report_json
    } else {
        s.ship
            .clone()
            .migrate_service(ship::MigrateServiceRequest {
                project_id,
                module: module.clone(),
                sources_json,
            })
            .await?
            .into_inner()
            .report_json
    };
    Ok(Json(MigrationRun {
        module,
        env: match q.env {
            Env::Develop => "develop".into(),
            Env::Production => "production".into(),
        },
        report: json(&report_json)?,
    }))
}
