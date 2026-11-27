//! Bases de datos del legacy: subir su DDL (que se analiza enseguida), ver
//! el reparto propuesto, guardarlo revisado y aprobarlo (myfactory-memory
//! escribe entonces el DDL de cada servicio).

use axum::Json;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use myfactory_proto::analyzer::v1 as an;
use myfactory_proto::memory::v1 as mem;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::models::Analysis;
use crate::state::AppState;

const TAG: &str = "databases";
const USER: &str = "usuario";
/// Lo mismo que admite myfactory-memory.
const MAX_SCHEMA_BYTES: usize = 32 * 1024 * 1024;

/// Una base de datos del legacy (`databases/<nombre>/`).
#[derive(Serialize, ToSchema)]
pub struct Database {
    pub name: String,
    /// `databases/<nombre>`: la carpeta que se analiza.
    pub path: String,
    /// upload, legacy, connection o editor.
    pub source: String,
    pub tables: i32,
    pub schema_commit: String,
    /// `split.json` (dbschema/v1); nulo si aún no se ha guardado.
    pub split: Option<Value>,
    /// El enlace revisado de las tablas y columnas legacy de esta BD con los
    /// términos y atributos de cada módulo (guardado en Postgres); nulo si no
    /// hay.
    pub link: Option<Value>,
    /// Commit aprobado del reparto; vacío = sin aprobar.
    pub split_commit: String,
    pub approved_by: String,
    pub approved_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    /// `split/<módulo>.sql` escritos al aprobar.
    pub ddl_files: Vec<String>,
    /// `migration/<módulo>.sql` y `migration/README.md` (plan de migración).
    pub migration_files: Vec<String>,
    /// Tamaño de la copia con datos guardada (subida como `.dump` de pg_dump);
    /// 0 = solo la estructura. Con ella, la validación prueba los servicios
    /// con los datos reales.
    pub dump_bytes: i64,
    /// Al aprobar el reparto: módulos cuyas reglas se han vuelto a extraer
    /// (para que el vocabulario diga de qué tabla sale cada término). Vacío
    /// en el resto de respuestas.
    pub rules_requeued: Vec<String>,
}

fn ts(t: Option<prost_types::Timestamp>) -> Option<DateTime<Utc>> {
    t.and_then(|t| DateTime::from_timestamp(t.seconds, t.nanos.max(0) as u32))
}

impl From<mem::Database> for Database {
    fn from(d: mem::Database) -> Self {
        Self {
            split: (!d.split_json.is_empty())
                .then(|| serde_json::from_str(&d.split_json).ok())
                .flatten(),
            link: (!d.link_json.is_empty())
                .then(|| serde_json::from_str(&d.link_json).ok())
                .flatten(),
            name: d.name,
            path: d.path,
            source: d.source,
            tables: d.tables,
            schema_commit: d.schema_commit,
            split_commit: d.split_commit,
            approved_by: d.approved_by,
            approved_at: ts(d.approved_at),
            updated_at: ts(d.updated_at),
            ddl_files: d.ddl_files,
            migration_files: d.migration_files,
            dump_bytes: d.dump_bytes,
            rules_requeued: Vec::new(),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct DatabaseList {
    pub databases: Vec<Database>,
}

/// Lo que devuelve la subida: la base de datos y su análisis (ya en cola).
#[derive(Serialize, ToSchema)]
pub struct DatabaseImported {
    pub database: Database,
    pub analysis: Analysis,
}

/// Formulario de subida (multipart/form-data): el DDL en `file` (SQL o una
/// copia `.dump` de `pg_dump -Fc`/`-Ft`).
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct SchemaForm {
    #[schema(format = Binary, content_media_type = "application/sql")]
    file: Vec<u8>,
}

#[derive(Deserialize, IntoParams)]
pub struct ImportQuery {
    /// Nombre de la base de datos (minúsculas, números y guiones).
    name: String,
}

#[derive(Deserialize, ToSchema)]
pub struct SplitIn {
    /// El reparto revisado (`split.json`, dbschema/v1).
    pub split: Value,
}

#[derive(Deserialize, ToSchema)]
pub struct LinkIn {
    /// El enlace revisado de esta BD (Link de dbschema).
    pub link: Value,
}

/// Formato de copia que entiende `pg_restore` (lo mismo que en
/// myfactory-memory): propio (`PGDMP`) o tar (`ustar` en el byte 257).
fn is_archive(head: &[u8]) -> bool {
    head.starts_with(b"PGDMP") || head.get(257..262) == Some(b"ustar")
}

/// Reenvía una copia de pg_dump a `ImportDatabaseDump` de myfactory-memory,
/// en trozos según llega del formulario (`head`: lo ya leído).
async fn send_dump(
    s: &AppState,
    mut field: axum::extract::multipart::Field<'_>,
    head: Vec<u8>,
    meta: mem::DatabaseDumpMetadata,
) -> ApiResult<mem::Database> {
    use mem::database_dump_chunk::Payload;
    let bad = |e: axum::extract::multipart::MultipartError| ApiError::bad_request(e.body_text());
    let (tx, rx) = tokio::sync::mpsc::channel::<mem::DatabaseDumpChunk>(8);
    let mut client = s.databases.clone();
    let call = tokio::spawn(async move {
        client
            .import_database_dump(tokio_stream::wrappers::ReceiverStream::new(rx))
            .await
    });
    let send = |payload| mem::DatabaseDumpChunk {
        payload: Some(payload),
    };
    let max = s.config.max_dump_bytes;
    let chunk = s.config.upload_chunk_bytes;
    let mut size = head.len() as u64;
    let mut buf = head;
    let mut ok = tx.send(send(Payload::Metadata(meta))).await.is_ok();
    while ok {
        let Some(bytes) = field.chunk().await.map_err(bad)? else {
            break;
        };
        size += bytes.len() as u64;
        if size > max {
            call.abort();
            return Err(ApiError::bad_request(format!(
                "la copia supera {} MiB (DATABASE_DUMP_MAX_BYTES)",
                max / 1024 / 1024
            )));
        }
        buf.extend_from_slice(&bytes);
        if buf.len() >= chunk {
            let data = std::mem::replace(&mut buf, Vec::with_capacity(chunk));
            // Si myfactory-memory cortó, su error llega con la llamada.
            ok = tx.send(send(Payload::Data(data))).await.is_ok();
        }
    }
    if ok && !buf.is_empty() {
        let _ = tx.send(send(Payload::Data(buf))).await;
    }
    drop(tx);
    Ok(call
        .await
        .map_err(|e| ApiError::from(anyhow::anyhow!(e)))??
        .into_inner())
}

/// Sube el DDL de una base de datos (`pg_dump --schema-only`) a
/// `databases/<nombre>/schema.sql` y encola su análisis (tablas y reparto
/// propuesto por servicio). Una copia `pg_dump -Fc`/`-Ft` con datos se
/// guarda además entera, fuera de git, para validar los servicios con los
/// datos reales (hasta `DATABASE_DUMP_MAX_BYTES`; el SQL, hasta 32 MiB).
#[utoipa::path(post, path = "/api/projects/{project_id}/databases", tag = TAG, params(ImportQuery),
    request_body(content = SchemaForm, content_type = "multipart/form-data"),
    responses((status = 201, body = DatabaseImported), (status = 400, body = ErrorBody)))]
pub async fn import_database(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<ImportQuery>,
    mut form: Multipart,
) -> ApiResult<(StatusCode, Json<DatabaseImported>)> {
    let bad = |e: axum::extract::multipart::MultipartError| ApiError::bad_request(e.body_text());
    let mut field = loop {
        match form.next_field().await.map_err(bad)? {
            Some(f) if f.name() == Some("file") => break f,
            Some(_) => continue,
            None => return Err(ApiError::bad_request("falta el campo file")),
        }
    };
    // Los primeros bytes dicen si es una copia de pg_dump o SQL.
    let mut head = Vec::new();
    while head.len() < 512 {
        match field.chunk().await.map_err(bad)? {
            Some(b) => head.extend_from_slice(&b),
            None => break,
        }
    }
    let db = if is_archive(&head) {
        send_dump(
            &s,
            field,
            head,
            mem::DatabaseDumpMetadata {
                project_id: project_id.clone(),
                name: q.name,
                requested_by: USER.into(),
            },
        )
        .await?
    } else {
        // SQL: entero (un DDL cabe en memoria).
        let mut sql = head;
        while let Some(bytes) = field.chunk().await.map_err(bad)? {
            sql.extend_from_slice(&bytes);
            if sql.len() > MAX_SCHEMA_BYTES {
                return Err(ApiError::bad_request(format!(
                    "el DDL supera {} MiB",
                    MAX_SCHEMA_BYTES / 1024 / 1024
                )));
            }
        }
        s.databases
            .clone()
            .import_database_schema(mem::ImportDatabaseSchemaRequest {
                project_id: project_id.clone(),
                name: q.name,
                sql,
                source: "upload".into(),
                requested_by: USER.into(),
            })
            .await?
            .into_inner()
    };
    let analysis = s
        .analyzer
        .clone()
        .start_analysis(an::StartAnalysisRequest {
            project_id,
            requested_by: USER.into(),
            path: db.path.clone(),
        })
        .await?
        .into_inner();
    Ok((
        StatusCode::CREATED,
        Json(DatabaseImported {
            database: db.into(),
            analysis: analysis.into(),
        }),
    ))
}

#[utoipa::path(get, path = "/api/projects/{project_id}/databases", tag = TAG,
    responses((status = 200, body = DatabaseList), (status = 404, body = ErrorBody)))]
pub async fn list_databases(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<DatabaseList>> {
    let r = s
        .databases
        .clone()
        .list_databases(mem::ListDatabasesRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(DatabaseList {
        databases: r.databases.into_iter().map(Into::into).collect(),
    }))
}

/// Una base de datos con su reparto guardado.
#[utoipa::path(get, path = "/api/projects/{project_id}/databases/{name}", tag = TAG,
    responses((status = 200, body = Database), (status = 404, body = ErrorBody)))]
pub async fn get_database(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<Json<Database>> {
    let d = s
        .databases
        .clone()
        .get_database(mem::GetDatabaseRequest {
            project_id,
            name,
            with_schema: false,
        })
        .await?
        .into_inner();
    Ok(Json(d.into()))
}

#[derive(Deserialize, IntoParams)]
pub struct CompareQuery {
    /// La otra base de datos del proyecto (el destino).
    pub to: String,
}

/// Lo que cambia de una base de datos a otra.
#[derive(Serialize, ToSchema)]
pub struct DatabaseComparison {
    pub from: String,
    pub to: String,
    /// `SchemaDiff` (myfactory-dbschema): tablas, columnas, claves, índices,
    /// enums y vistas que aparecen, desaparecen o cambian.
    pub diff: Value,
    /// SQL de PostgreSQL para pasar de `from` a `to`. Lo que borra datos va
    /// comentado. No se aplica en ningún sitio.
    pub migration_sql: String,
}

/// Compara el schema de esta base de datos con el de otra del proyecto y
/// genera el SQL para pasar de esta a la otra. No escribe nada.
#[utoipa::path(get, path = "/api/projects/{project_id}/databases/{name}/compare", tag = TAG,
    params(CompareQuery),
    responses((status = 200, body = DatabaseComparison), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn compare_databases(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
    Query(q): Query<CompareQuery>,
) -> ApiResult<Json<DatabaseComparison>> {
    let r = s
        .databases
        .clone()
        .compare_databases(mem::CompareDatabasesRequest {
            project_id,
            from: name.clone(),
            to: q.to.clone(),
        })
        .await?
        .into_inner();
    let diff = serde_json::from_str(&r.diff_json).map_err(|e| {
        tracing::error!(error = %e, "diff de myfactory-memory no válido");
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "comparación no válida")
    })?;
    Ok(Json(DatabaseComparison {
        from: name,
        to: q.to,
        diff,
        migration_sql: r.migration_sql,
    }))
}

/// El schema guardado de una base de datos, para el editor (pestaña Edit).
#[derive(Serialize, ToSchema)]
pub struct DatabaseSchema {
    /// Commit que guardó `schema.sql`: se manda de vuelta al guardar.
    pub commit: String,
    /// `Schema` (dbschema/v1): tablas, columnas, claves, índices, enums...
    pub schema: Value,
}

/// Un schema editado y sus renombres.
#[derive(Deserialize, ToSchema)]
pub struct SchemaEditIn {
    /// `Schema` (dbschema/v1) editado.
    pub schema: Value,
    /// `Renames` (`{tables, columns, enums}`): lo que cambió de nombre, para
    /// que la migración lo renombre en vez de borrarlo y crearlo.
    #[serde(default)]
    pub renames: Option<Value>,
}

/// Un schema editado para guardar.
#[derive(Deserialize, ToSchema)]
pub struct SchemaSaveIn {
    /// El `commit` que dio `GET .../schema` al abrir el editor.
    pub base_commit: String,
    pub schema: Value,
    #[serde(default)]
    pub renames: Option<Value>,
    /// Mensaje del commit (opcional).
    #[serde(default)]
    pub message: String,
}

/// Qué cambia del schema guardado al editado.
#[derive(Serialize, ToSchema)]
pub struct DatabaseSchemaPlan {
    /// `SchemaDiff` (myfactory-dbschema).
    pub diff: Value,
    /// SQL de PostgreSQL: renombres, cambios y comentarios. Lo que borra
    /// datos va comentado. No se aplica en ningún sitio.
    pub migration_sql: String,
    /// `{level: error|warning, at, message}`. Con errores no se guarda.
    pub issues: Value,
    /// Si quita tablas, columnas, enums o valores, o cambia tipos.
    pub destructive: bool,
    /// Si no cambia nada.
    pub empty: bool,
}

pub(crate) fn renames_json(r: Option<Value>) -> String {
    r.filter(|v| !v.is_null())
        .map(|v| v.to_string())
        .unwrap_or_default()
}

pub(crate) fn bad_json(what: &str, e: serde_json::Error) -> ApiError {
    tracing::error!(error = %e, "{what} de myfactory-memory no válido");
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("{what} no válido"),
    )
}

/// El schema guardado (`schema.sql` de main) para editarlo, y su commit.
#[utoipa::path(get, path = "/api/projects/{project_id}/databases/{name}/schema", tag = TAG,
    responses((status = 200, body = DatabaseSchema), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn get_database_schema(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<Json<DatabaseSchema>> {
    let r = s
        .databases
        .clone()
        .get_database_schema(mem::GetDatabaseRequest {
            project_id,
            name,
            ..Default::default()
        })
        .await?
        .into_inner();
    Ok(Json(DatabaseSchema {
        commit: r.commit,
        schema: serde_json::from_str(&r.schema_json).map_err(|e| bad_json("schema", e))?,
    }))
}

/// Compara el schema guardado con uno editado: el diff, el SQL de la
/// migración y lo que está mal. No escribe nada.
#[utoipa::path(post, path = "/api/projects/{project_id}/databases/{name}/schema/plan", tag = TAG,
    request_body = SchemaEditIn,
    responses((status = 200, body = DatabaseSchemaPlan), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn plan_database_schema(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
    Json(body): Json<SchemaEditIn>,
) -> ApiResult<Json<DatabaseSchemaPlan>> {
    let r = s
        .databases
        .clone()
        .plan_database_schema(mem::PlanDatabaseSchemaRequest {
            project_id,
            name,
            schema_json: body.schema.to_string(),
            renames_json: renames_json(body.renames),
        })
        .await?
        .into_inner();
    let mut v: Value = serde_json::from_str(&r.plan_json).map_err(|e| bad_json("plan", e))?;
    Ok(Json(DatabaseSchemaPlan {
        diff: v["diff"].take(),
        migration_sql: v["migration_sql"].as_str().unwrap_or_default().to_owned(),
        issues: v["issues"].take(),
        destructive: v["destructive"].as_bool().unwrap_or(false),
        empty: v["empty"].as_bool().unwrap_or(false),
    }))
}

/// Guarda el schema editado en un commit: `schema.sql` (regenerado) y
/// `changes/<fecha>.sql` (la migración), y encola su análisis (como al
/// importar). 409 si el schema cambió desde `base_commit`; 400 si tiene
/// errores o no cambia nada. Quita la aprobación del reparto.
#[utoipa::path(put, path = "/api/projects/{project_id}/databases/{name}/schema", tag = TAG,
    request_body = SchemaSaveIn,
    responses((status = 200, body = DatabaseImported), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn save_database_schema(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
    Json(body): Json<SchemaSaveIn>,
) -> ApiResult<Json<DatabaseImported>> {
    let d = s
        .databases
        .clone()
        .save_database_schema(mem::SaveDatabaseSchemaRequest {
            project_id: project_id.clone(),
            name,
            base_commit: body.base_commit,
            schema_json: body.schema.to_string(),
            renames_json: renames_json(body.renames),
            message: body.message,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    let analysis = s
        .analyzer
        .clone()
        .start_analysis(an::StartAnalysisRequest {
            project_id,
            requested_by: USER.into(),
            path: d.path.clone(),
        })
        .await?
        .into_inner();
    Ok(Json(DatabaseImported {
        database: d.into(),
        analysis: analysis.into(),
    }))
}

#[derive(Deserialize, ToSchema, Default)]
pub struct VerifyIn {
    /// El reparto a verificar (`split.json`, dbschema/v1), aunque no esté
    /// guardado. Sin él, el guardado.
    #[serde(default)]
    pub split: Option<Value>,
}

/// Verificación de un reparto con la IR de cada servicio.
#[derive(Serialize, ToSchema)]
pub struct SplitVerification {
    /// Por módulo: tablas que le da el reparto (`owned`), las que su IR lee y
    /// escribe, términos con tabla y cuántos errores y avisos tiene.
    pub modules: Value,
    /// `{severity: error|warning|info, kind, module, table?, term?, column?, message}`.
    pub issues: Value,
    pub errors: u64,
    pub warnings: u64,
}

/// Verifica el reparto con la IR de cada servicio: qué tablas lee y escribe
/// cada uno, si son suyas en el reparto, y sus columnas y tipos. No guarda
/// nada.
#[utoipa::path(post, path = "/api/projects/{project_id}/databases/{name}/verify", tag = TAG,
    request_body = VerifyIn,
    responses((status = 200, body = SplitVerification), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn verify_database_split(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
    body: Option<Json<VerifyIn>>,
) -> ApiResult<Json<SplitVerification>> {
    let split_json = body
        .and_then(|Json(b)| b.split)
        .map(|v| v.to_string())
        .unwrap_or_default();
    let r = s
        .databases
        .clone()
        .verify_database_split(mem::VerifyDatabaseSplitRequest {
            project_id,
            name,
            split_json,
        })
        .await?
        .into_inner();
    let mut v: Value = serde_json::from_str(&r.report_json).map_err(|e| {
        tracing::error!(error = %e, "informe de myfactory-memory no válido");
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "verificación no válida")
    })?;
    Ok(Json(SplitVerification {
        modules: v["modules"].take(),
        issues: v["issues"].take(),
        errors: v["errors"].as_u64().unwrap_or(0),
        warnings: v["warnings"].as_u64().unwrap_or(0),
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct LinkTablesIn {
    /// El módulo para el que se buscan tablas.
    pub module: String,
    /// El reparto con el que se ve de quién es cada tabla, aunque no esté
    /// guardado. Sin él, el guardado.
    #[serde(default)]
    pub split: Option<Value>,
}

/// Propuesta de tablas para un módulo.
#[derive(Serialize, ToSchema)]
pub struct TableLinks {
    pub module: String,
    /// `false` si sus reglas no bajan a IR: entonces todo cuenta como leído.
    pub has_ir: bool,
    /// `{table, role: own|read|child, terms, reason, current_owner?}`.
    pub tables: Value,
    /// Términos sin tabla en esta base de datos.
    pub unmatched_terms: Vec<String>,
    /// `{table, owner, terms}`: tablas que solo lee y son de otro servicio.
    pub cross_reads: Value,
}

/// «Linkar tablas»: las tablas de esta base de datos que necesita un
/// módulo según su IR (los términos que lee y escribe), por tabla anotada,
/// nombre o columnas, y las tablas hijas por FK. No guarda nada.
#[utoipa::path(post, path = "/api/projects/{project_id}/databases/{name}/link-tables", tag = TAG,
    request_body = LinkTablesIn,
    responses((status = 200, body = TableLinks), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn link_module_tables(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
    Json(body): Json<LinkTablesIn>,
) -> ApiResult<Json<TableLinks>> {
    let r = s
        .databases
        .clone()
        .link_module_tables(mem::LinkModuleTablesRequest {
            project_id,
            name,
            module: body.module,
            split_json: body.split.map(|v| v.to_string()).unwrap_or_default(),
        })
        .await?
        .into_inner();
    let mut v: Value = serde_json::from_str(&r.report_json).map_err(|e| {
        tracing::error!(error = %e, "propuesta de myfactory-memory no válida");
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "propuesta no válida")
    })?;
    Ok(Json(TableLinks {
        module: v["module"].as_str().unwrap_or_default().to_owned(),
        has_ir: v["has_ir"].as_bool().unwrap_or(false),
        tables: v["tables"].take(),
        unmatched_terms: serde_json::from_value(v["unmatched_terms"].take()).unwrap_or_default(),
        cross_reads: v["cross_reads"].take(),
    }))
}

/// Guarda el reparto revisado. Se valida contra el schema y los módulos del
/// proyecto (400 con los problemas). Quita la aprobación.
#[utoipa::path(put, path = "/api/projects/{project_id}/databases/{name}/split", tag = TAG,
    request_body = SplitIn,
    responses((status = 200, body = Database), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn save_database_split(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
    Json(body): Json<SplitIn>,
) -> ApiResult<Json<Database>> {
    let d = s
        .databases
        .clone()
        .save_database_split(mem::SaveDatabaseSplitRequest {
            project_id,
            name,
            split_json: body.split.to_string(),
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(d.into()))
}

/// Encola la propuesta de enlace de la base de datos con las de los
/// servicios: para cada tabla legacy, el término (tabla destino) de su
/// módulo dueño y, por columna, el atributo. Lo que no se sabe sin IA lo
/// propone la IA. El resultado es un análisis (`kind: database_link`); la
/// persona lo revisa y lo guarda con `PUT .../link`.
#[utoipa::path(post, path = "/api/projects/{project_id}/databases/{name}/link", tag = TAG,
    responses((status = 201, body = Analysis), (status = 404, body = ErrorBody)))]
pub async fn link_database(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<(StatusCode, Json<Analysis>)> {
    let d = s
        .databases
        .clone()
        .get_database(mem::GetDatabaseRequest {
            project_id: project_id.clone(),
            name,
            ..Default::default()
        })
        .await?
        .into_inner();
    let analysis = s
        .analyzer
        .clone()
        .start_analysis(an::StartAnalysisRequest {
            project_id,
            requested_by: USER.into(),
            path: format!("{}/link", d.path),
        })
        .await?
        .into_inner();
    Ok((StatusCode::CREATED, Json(analysis.into())))
}

/// Guarda el enlace revisado de la BD (en Postgres; sustituye al suyo). Se valida
/// contra el schema y el vocabulario de los módulos (400 con los
/// problemas). La migración de datos lo aplica sobre el vocabulario.
#[utoipa::path(put, path = "/api/projects/{project_id}/databases/{name}/link", tag = TAG,
    request_body = LinkIn,
    responses((status = 200, body = Database), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn save_database_link(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
    Json(body): Json<LinkIn>,
) -> ApiResult<Json<Database>> {
    let d = s
        .databases
        .clone()
        .save_database_link(mem::SaveDatabaseLinkRequest {
            project_id,
            name,
            link_json: body.link.to_string(),
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(d.into()))
}

/// Aprueba el reparto guardado y escribe el DDL de cada servicio
/// (`databases/<nombre>/split/<módulo>.sql`). Las tablas sin dueño se quedan
/// fuera hasta que se les asigne uno. Se puede aprobar otra vez: vuelve a
/// escribir el DDL y a extraer las reglas de los dueños.
#[utoipa::path(post, path = "/api/projects/{project_id}/databases/{name}/approve", tag = TAG,
    responses((status = 200, body = Database), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn approve_database_split(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<Json<Database>> {
    let d = s
        .databases
        .clone()
        .approve_database_split(mem::ApproveDatabaseSplitRequest {
            project_id: project_id.clone(),
            name,
            approved_by: USER.into(),
        })
        .await?
        .into_inner();
    let mut out: Database = d.into();
    out.rules_requeued = requeue_owners(&s, &project_id, out.split.as_ref()).await;
    Ok(Json(out))
}

/// Dueños de un reparto (`tables[].owner`), sin repetir y en orden.
fn split_owners(split: Option<&Value>) -> Vec<String> {
    let mut owners: Vec<String> = split
        .and_then(|v| v.get("tables"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("owner").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    owners.sort();
    owners.dedup();
    owners
}

/// Vuelve a extraer las reglas de los dueños del reparto que tienen de dónde
/// sacarlas, para que la IA anote la tabla y la columna de cada término con
/// el reparto ya aprobado. Sustituye sus reglas y les quita la aprobación.
/// Si algo falla, se avisa en el registro: se puede pedir desde el módulo.
async fn requeue_owners(s: &AppState, project_id: &str, split: Option<&Value>) -> Vec<String> {
    let owners = split_owners(split);
    if owners.is_empty() {
        return Vec::new();
    }
    let modules = match s
        .modules
        .clone()
        .list_modules(mem::ListModulesRequest {
            project_id: project_id.to_owned(),
        })
        .await
    {
        Ok(r) => r.into_inner().modules,
        Err(e) => {
            tracing::warn!(error = %e.message(), "no se pudieron listar los módulos para volver a extraer sus reglas");
            return Vec::new();
        }
    };
    let mut queued = Vec::new();
    for m in modules
        .iter()
        .filter(|m| owners.contains(&m.name) && super::modules::has_rules_source(m))
    {
        if super::modules::queue_rules(s, m).await {
            queued.push(m.name.clone());
        }
    }
    queued
}

/// Con el reparto aprobado, escribe el plan de migración de datos
/// (`databases/<nombre>/migration/`) desde el vocabulario de cada módulo
/// (`table` y `column`) y el schema legacy.
#[utoipa::path(post, path = "/api/projects/{project_id}/databases/{name}/migration", tag = TAG,
    responses((status = 200, body = Database), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn write_database_migration(
    State(s): State<AppState>,
    Path((project_id, name)): Path<(String, String)>,
) -> ApiResult<Json<Database>> {
    let d = s
        .databases
        .clone()
        .write_database_migration(mem::WriteDatabaseMigrationRequest {
            project_id,
            name,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(d.into()))
}

/// Una base de datos que se puede leer del legacy.
#[derive(Serialize, ToSchema)]
pub struct LegacyDatabase {
    /// prisma, migrations o sql.
    pub kind: String,
    /// Fichero o carpeta en legacy/.
    pub path: String,
    pub tables: i32,
    pub files: i32,
    pub suggested_name: String,
    pub warnings: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct LegacyDatabaseList {
    pub databases: Vec<LegacyDatabase>,
}

#[derive(Deserialize, ToSchema)]
pub struct LegacyDatabaseIn {
    pub name: String,
    pub kind: String,
    pub path: String,
}

/// Bases de datos que se pueden leer del código importado: `schema.prisma`,
/// carpetas de migraciones SQL (en orden) y ficheros `.sql` con tablas.
#[utoipa::path(get, path = "/api/projects/{project_id}/legacy-databases", tag = TAG,
    responses((status = 200, body = LegacyDatabaseList), (status = 404, body = ErrorBody)))]
pub async fn detect_legacy_databases(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<LegacyDatabaseList>> {
    let r = s
        .databases
        .clone()
        .detect_legacy_databases(mem::DetectLegacyDatabasesRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(LegacyDatabaseList {
        databases: r
            .databases
            .into_iter()
            .map(|d| LegacyDatabase {
                kind: d.kind,
                path: d.path,
                tables: d.tables,
                files: d.files,
                suggested_name: d.suggested_name,
                warnings: d.warnings,
            })
            .collect(),
    }))
}

/// Guarda el DDL de una base de datos del legacy en
/// `databases/<nombre>/schema.sql` y encola su análisis.
#[utoipa::path(post, path = "/api/projects/{project_id}/legacy-databases", tag = TAG,
    request_body = LegacyDatabaseIn,
    responses((status = 201, body = DatabaseImported), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn import_legacy_database(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<LegacyDatabaseIn>,
) -> ApiResult<(StatusCode, Json<DatabaseImported>)> {
    let db = s
        .databases
        .clone()
        .import_legacy_database(mem::ImportLegacyDatabaseRequest {
            project_id: project_id.clone(),
            name: body.name,
            kind: body.kind,
            path: body.path,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    let analysis = s
        .analyzer
        .clone()
        .start_analysis(an::StartAnalysisRequest {
            project_id,
            requested_by: USER.into(),
            path: db.path.clone(),
        })
        .await?
        .into_inner();
    Ok((
        StatusCode::CREATED,
        Json(DatabaseImported {
            database: db.into(),
            analysis: analysis.into(),
        }),
    ))
}

#[derive(Deserialize, ToSchema)]
pub struct ConnectIn {
    pub name: String,
    /// `postgres://usuario:clave@host:5432/bd`. No se guarda ni se registra.
    pub url: String,
}

/// Lee el schema de una base de datos PostgreSQL en marcha (en una
/// transacción de solo lectura), lo guarda como `databases/<nombre>/schema.sql`
/// y encola su análisis. La URL no se guarda.
#[utoipa::path(post, path = "/api/projects/{project_id}/databases/connect", tag = TAG,
    request_body = ConnectIn,
    responses((status = 201, body = DatabaseImported), (status = 400, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn connect_database(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<ConnectIn>,
) -> ApiResult<(StatusCode, Json<DatabaseImported>)> {
    let db = s
        .databases
        .clone()
        .connect_database(mem::ConnectDatabaseRequest {
            project_id: project_id.clone(),
            name: body.name,
            url: body.url,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    let analysis = s
        .analyzer
        .clone()
        .start_analysis(an::StartAnalysisRequest {
            project_id,
            requested_by: USER.into(),
            path: db.path.clone(),
        })
        .await?
        .into_inner();
    Ok((
        StatusCode::CREATED,
        Json(DatabaseImported {
            database: db.into(),
            analysis: analysis.into(),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owners_of_a_split() {
        let v = serde_json::json!({"tables": [
            {"table": "a", "owner": "pedidos"},
            {"table": "b", "owner": null},
            {"table": "c", "owner": "clientes"},
            {"table": "d", "owner": "pedidos"}
        ]});
        assert_eq!(split_owners(Some(&v)), ["clientes", "pedidos"]);
        assert!(split_owners(None).is_empty());
    }
}
