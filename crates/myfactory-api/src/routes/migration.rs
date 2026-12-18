//! Área de migración: los conectores (BD legacy y de los servicios, con la
//! URL cifrada en myfactory-memory) y el enlace de cada servicio con las
//! tablas y columnas de una o varias BD legacy, guardado en Postgres para
//! volver a generar la migración cuantas veces haga falta.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use myfactory_proto::analyzer::v1 as an;
use myfactory_proto::memory::v1 as mem;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::error::{ApiResult, ErrorBody};
use crate::models::Analysis;
use crate::state::AppState;

const TAG: &str = "migration";
const USER: &str = "usuario";

/// Una conexión guardada. La URL no sale nunca: solo `url_hint`.
#[derive(Serialize, ToSchema)]
pub struct Connector {
    pub name: String,
    /// `legacy` (su nombre es el de la base de datos que se lee) o `service`.
    pub kind: String,
    /// El módulo de un conector `service`.
    pub module: String,
    /// `usuario@host:puerto/bd`, sin clave.
    pub url_hint: String,
    pub last_ok_at: Option<DateTime<Utc>>,
    /// El último error al usarlo (vacío si fue bien).
    pub last_error: String,
    pub updated_at: Option<DateTime<Utc>>,
}

fn ts(t: Option<prost_types::Timestamp>) -> Option<DateTime<Utc>> {
    t.and_then(|t| DateTime::from_timestamp(t.seconds, t.nanos.max(0) as u32))
}

impl From<mem::Connector> for Connector {
    fn from(c: mem::Connector) -> Self {
        Self {
            name: c.name,
            kind: c.kind,
            module: c.module,
            url_hint: c.url_hint,
            last_ok_at: ts(c.last_ok_at),
            last_error: c.last_error,
            updated_at: ts(c.updated_at),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct ConnectorList {
    pub connectors: Vec<Connector>,
}

/// El conector y, si se leyó una BD legacy, su análisis (ya en cola).
#[derive(Serialize, ToSchema)]
pub struct ConnectorSaved {
    pub connector: Connector,
    pub analysis: Option<Analysis>,
}

#[derive(Deserialize, ToSchema)]
pub struct ConnectorIn {
    pub name: String,
    /// `legacy` o `service`.
    pub kind: String,
    /// Obligatorio con `service`.
    #[serde(default)]
    pub module: String,
    /// `postgres://usuario:clave@host:5432/bd`. Se guarda cifrada. Vacía al
    /// cambiar uno que existe: se queda la que tenía.
    #[serde(default)]
    pub url: String,
}

/// Lo que hace falta para enlazar un servicio (ver `ModuleMigration` en
/// memory.proto): `link`, `target` (sus términos y atributos), `databases`
/// (las BD legacy con su conector, sus tablas y columnas, y las tablas que
/// el reparto le da) y `problems`.
#[derive(Serialize, ToSchema)]
pub struct ModuleMigration {
    pub module: String,
    #[schema(value_type = Object)]
    pub migration: Value,
}

impl TryFrom<mem::ModuleMigration> for ModuleMigration {
    type Error = crate::error::ApiError;
    fn try_from(m: mem::ModuleMigration) -> Result<Self, Self::Error> {
        Ok(Self {
            module: m.module,
            migration: serde_json::from_str(&m.migration_json)
                .map_err(|e| anyhow::anyhow!("migration_json is not JSON: {e}"))?,
        })
    }
}

#[derive(Deserialize, ToSchema)]
pub struct ModuleLinksIn {
    /// Link (dbschema): tablas con `legacy_db`, todas hacia el módulo.
    #[schema(value_type = Object)]
    pub link: Value,
}

/// Si el conector legacy se leyó bien, encola el análisis de su BD.
async fn analyze(
    s: &AppState,
    project_id: &str,
    c: &mem::Connector,
) -> ApiResult<Option<Analysis>> {
    if c.kind != "legacy" || !c.last_error.is_empty() || c.last_ok_at.is_none() {
        return Ok(None);
    }
    let a = s
        .analyzer
        .clone()
        .start_analysis(an::StartAnalysisRequest {
            project_id: project_id.to_owned(),
            requested_by: USER.into(),
            path: format!("databases/{}", c.name),
        })
        .await?
        .into_inner();
    Ok(Some(a.into()))
}

/// Los conectores del proyecto.
#[utoipa::path(get, path = "/api/projects/{project_id}/connectors", tag = TAG,
    responses((status = 200, body = ConnectorList), (status = 404, body = ErrorBody)))]
pub async fn list_connectors(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<ConnectorList>> {
    let r = s
        .databases
        .clone()
        .list_connectors(mem::ListConnectorsRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(ConnectorList {
        connectors: r.connectors.into_iter().map(Into::into).collect(),
    }))
}

async fn save(s: &AppState, project_id: String, body: ConnectorIn) -> ApiResult<ConnectorSaved> {
    let c = s
        .databases
        .clone()
        .save_connector(mem::SaveConnectorRequest {
            project_id: project_id.clone(),
            name: body.name,
            kind: body.kind,
            module: body.module,
            url: body.url,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    let analysis = analyze(s, &project_id, &c).await?;
    Ok(ConnectorSaved {
        connector: c.into(),
        analysis,
    })
}

/// Crea un conector. Uno legacy se lee enseguida (su schema va a
/// `databases/<nombre>`) y se encola su análisis; si no se pudo leer, el
/// conector queda guardado con `last_error`.
#[utoipa::path(post, path = "/api/projects/{project_id}/connectors", tag = TAG,
    request_body = ConnectorIn,
    responses((status = 201, body = ConnectorSaved), (status = 400, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn create_connector(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<ConnectorIn>,
) -> ApiResult<(StatusCode, Json<ConnectorSaved>)> {
    Ok((StatusCode::CREATED, Json(save(&s, project_id, body).await?)))
}

/// Cambia un conector (sin `url`, se queda la que tenía).
#[utoipa::path(put, path = "/api/projects/{project_id}/connectors/{name}", tag = TAG,
    request_body = ConnectorIn,
    responses((status = 200, body = ConnectorSaved), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn update_connector(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
    Json(mut body): Json<ConnectorIn>,
) -> ApiResult<Json<ConnectorSaved>> {
    body.name = name;
    Ok(Json(save(&s, project_id, body).await?))
}

/// Borra el conector (la base de datos leída y su enlace se quedan).
#[utoipa::path(delete, path = "/api/projects/{project_id}/connectors/{name}", tag = TAG,
    responses((status = 204), (status = 404, body = ErrorBody)))]
pub async fn delete_connector(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    s.databases
        .clone()
        .delete_connector(mem::ConnectorRequest {
            project_id,
            name,
            requested_by: USER.into(),
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Prueba la conexión (solo lectura). El resultado queda en `last_ok_at` o
/// `last_error`.
#[utoipa::path(post, path = "/api/projects/{project_id}/connectors/{name}/test", tag = TAG,
    responses((status = 200, body = Connector), (status = 404, body = ErrorBody)))]
pub async fn test_connector(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<Json<Connector>> {
    let c = s
        .databases
        .clone()
        .test_connector(mem::ConnectorRequest {
            project_id,
            name,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(c.into()))
}

/// Vuelve a leer el schema de un conector legacy y encola su análisis.
#[utoipa::path(post, path = "/api/projects/{project_id}/connectors/{name}/refresh", tag = TAG,
    responses((status = 200, body = ConnectorSaved), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn refresh_connector(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<Json<ConnectorSaved>> {
    let c = s
        .databases
        .clone()
        .refresh_connector(mem::ConnectorRequest {
            project_id: project_id.clone(),
            name,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    let analysis = analyze(&s, &project_id, &c).await?;
    Ok(Json(ConnectorSaved {
        connector: c.into(),
        analysis,
    }))
}

/// Guarda la copia con datos de la BD de un conector legacy (`pg_dump
/// -Fc`): la que usan Migrar y la fase legacy de la validación. Sustituye la
/// que hubiera.
#[utoipa::path(post, path = "/api/projects/{project_id}/connectors/{name}/snapshot", tag = TAG,
    responses((status = 200, body = crate::routes::databases::Database),
              (status = 400, body = ErrorBody), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn snapshot_connector(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<Json<crate::routes::databases::Database>> {
    let d = s
        .databases
        .clone()
        .snapshot_connector(mem::ConnectorRequest {
            project_id,
            name,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(d.into()))
}

/// Lo que hace falta para enlazar un servicio con las BD legacy.
#[utoipa::path(get, path = "/api/projects/{project_id}/migration/{module}", tag = TAG,
    responses((status = 200, body = ModuleMigration), (status = 404, body = ErrorBody)))]
pub async fn get_module_migration(
    State(s): State<AppState>,
    Path((project_id, module)): Path<(String, String)>,
) -> ApiResult<Json<ModuleMigration>> {
    let m = s
        .databases
        .clone()
        .get_module_migration(mem::GetModuleMigrationRequest { project_id, module })
        .await?
        .into_inner();
    Ok(Json(m.try_into()?))
}

/// Sustituye las tablas legacy (de cualquier BD) enlazadas con el servicio.
/// Se valida contra el schema de cada BD y el vocabulario (400 con los
/// problemas). Una tabla enlazada con otro servicio pasa a este.
#[utoipa::path(put, path = "/api/projects/{project_id}/migration/{module}/links", tag = TAG,
    request_body = ModuleLinksIn,
    responses((status = 200, body = ModuleMigration), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn save_module_links(
    State(s): State<AppState>,
    Path((project_id, module)): Path<(String, String)>,
    Json(body): Json<ModuleLinksIn>,
) -> ApiResult<Json<ModuleMigration>> {
    let m = s
        .databases
        .clone()
        .save_module_links(mem::SaveModuleLinksRequest {
            project_id,
            module,
            link_json: body.link.to_string(),
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(m.try_into()?))
}
