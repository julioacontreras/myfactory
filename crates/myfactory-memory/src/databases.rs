//! Bases de datos del legacy: `databases/<nombre>/` en el workspace.
//!
//! - `schema.sql`: el DDL de la base de datos grande, tal cual llegó (si
//!   llegó como copia `.dump` de pg_dump, el SQL que sale de `pg_restore`).
//! - `split.json`: el reparto de sus tablas por módulo (`dbschema/v1`), que
//!   propone myfactory-analyzer y revisa una persona.
//! - `split/<módulo>.sql`: el DDL de cada servicio, escrito al aprobar el
//!   reparto (en el mismo commit que la aprobación).
//! - `changes/<fecha>.sql`: la migración de cada cambio hecho en el editor
//!   del schema, que además regenera `schema.sql` (source = editor).
//!
//! En la tabla `databases` solo va lo que no es contenido: de dónde salió el
//! DDL, cuántas tablas tiene y la aprobación del reparto. El enlace de sus
//! tablas y columnas con los servicios está en Postgres ([`crate::links`]):
//! un `link.json` que quede de antes se pasa allí y se borra de git
//! ([`Databases::import_link_files`]).
//!
//! Una copia de pg_dump con datos (`ImportDatabaseDump`) se guarda además
//! fuera de git, en `<workspaces>/data/<proyecto>/databases/<nombre>.dump`
//! ([`dump_path`]), para validar los servicios con los datos reales. Deja
//! de valer (y se borra) cuando el schema se vuelve a importar de otra forma.

use anyhow::Context;
use chrono::{DateTime, Utc};
use myfactory_proto::memory::v1::{
    ApproveDatabaseSplitRequest, CompareDatabasesRequest, CompareDatabasesResponse,
    ConnectDatabaseRequest, Connector, ConnectorRequest, Database, DatabaseDumpChunk,
    DatabaseSchema, DatabaseSchemaPlan, DeleteConnectorResponse, DetectLegacyDatabasesRequest,
    DetectLegacyDatabasesResponse, GetDatabaseDumpRequest, GetDatabaseRequest,
    GetModuleMigrationRequest, GetServiceDataRequest, GetServiceRowsRequest,
    ImportDatabaseSchemaRequest, ImportLegacyDatabaseRequest, LegacyDatabase,
    LinkModuleTablesRequest, LinkModuleTablesResponse, ListConnectorsRequest,
    ListConnectorsResponse, ListDatabasesRequest, ListDatabasesResponse, MigrateServiceRequest,
    MigrateServiceResponse, ModuleMigration, PlanDatabaseSchemaRequest, SaveConnectorRequest,
    SaveDatabaseLinkRequest, SaveDatabaseSchemaRequest, SaveDatabaseSplitRequest,
    SaveModuleLinksRequest, ServiceData, ServiceRows, VerifyDatabaseSplitRequest,
    VerifyDatabaseSplitResponse, WriteDatabaseMigrationRequest,
    database_service_server::DatabaseService,
};
use myfactory_proto::tracking::v1::StepStatus;
use sqlx::{Row, postgres::PgRow};
use tonic::{Request, Response, Status};
use uuid::Uuid;

use crate::error::{Error, Result, invalid, not_found, parse_uuid};
use crate::links::{self, Scope};
use crate::projects::{load, timestamp};
use crate::workspace::{SLUG, sync_graph};
use crate::{Ctx, git, lock, modules, tracker};

/// Carpeta de las bases de datos en el workspace (reservada, como `legacy/`).
pub const DATABASES_DIR: &str = "databases";
pub const SCHEMA_FILE: &str = "schema.sql";
pub const SPLIT_FILE: &str = "split.json";
/// Las migraciones del editor del schema (`changes/<fecha>.sql`).
pub const CHANGES_DIR: &str = "changes";
/// Donde estaba el enlace antes de pasar a Postgres.
pub const LINK_FILE: &str = "link.json";
/// Tamaño máximo del DDL.
pub const MAX_SCHEMA_BYTES: usize = 32 * 1024 * 1024;
const MAX_SPLIT_BYTES: u64 = 16 * 1024 * 1024;

const COLUMNS: &str = "project_id, name, source, tables, schema_commit, split_commit, \
    approved_by, approved_at, updated_at, dump_bytes";
/// Trozos en que se sirve una copia guardada.
const DUMP_CHUNK: usize = 1024 * 1024;

pub struct Databases {
    pub ctx: std::sync::Arc<Ctx>,
}

struct Row_ {
    project_id: Uuid,
    name: String,
    source: String,
    tables: i32,
    schema_commit: String,
    split_commit: String,
    approved_by: String,
    approved_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
    dump_bytes: i64,
}

impl Row_ {
    fn from_row(r: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            project_id: r.try_get("project_id")?,
            name: r.try_get("name")?,
            source: r.try_get("source")?,
            tables: r.try_get("tables")?,
            schema_commit: r.try_get("schema_commit")?,
            split_commit: r.try_get("split_commit")?,
            approved_by: r.try_get("approved_by")?,
            approved_at: r.try_get("approved_at")?,
            updated_at: r.try_get("updated_at")?,
            dump_bytes: r.try_get("dump_bytes")?,
        })
    }

    fn to_proto(&self, split_json: String, ddl_files: Vec<String>) -> Database {
        Database {
            project_id: self.project_id.to_string(),
            name: self.name.clone(),
            path: dir(&self.name),
            source: self.source.clone(),
            tables: self.tables,
            schema_commit: self.schema_commit.clone(),
            split_json,
            split_commit: self.split_commit.clone(),
            approved_by: self.approved_by.clone(),
            approved_at: self.approved_at.map(timestamp),
            updated_at: Some(timestamp(self.updated_at)),
            ddl_files,
            schema_sql: String::new(),
            migration_files: Vec::new(),
            dump_bytes: self.dump_bytes,
            link_json: String::new(),
        }
    }
}

pub fn dir(name: &str) -> String {
    format!("{DATABASES_DIR}/{name}")
}

/// Lo que hay para enlazar en un módulo: los términos de su vocabulario
/// (la misma conversión que hace myfactory-analyzer al proponer el enlace).
pub fn link_target(
    module: &str,
    vocabulary: Option<&myfactory_rules::Vocabulary>,
) -> myfactory_dbschema::Target {
    let terms = vocabulary
        .map(|v| v.terms.as_slice())
        .unwrap_or_default()
        .iter()
        .map(|t| myfactory_dbschema::TargetTerm {
            id: t.id.clone(),
            name: t.name.clone(),
            table: t.table.clone(),
            attributes: t
                .attributes
                .iter()
                .map(|a| myfactory_dbschema::TargetAttribute {
                    id: a.id.clone(),
                    value_type: serde_json::to_value(a.value_type)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default(),
                    column: a.column.clone(),
                })
                .collect(),
        })
        .collect();
    myfactory_dbschema::Target {
        module: module.to_owned(),
        terms,
    }
}

/// Aplica el enlace guardado sobre el vocabulario de `module`: lo que dice
/// el enlace manda sobre `table` y `column`. Devuelve los enlaces que no se
/// pudieron aplicar porque su término ya no está en el vocabulario (las
/// reglas se volvieron a extraer y le cambiaron el nombre), con lo que se
/// hace en su lugar.
pub fn apply_link(
    vocabulary: &mut myfactory_rules::Vocabulary,
    link: &myfactory_dbschema::Link,
    module: &str,
) -> Vec<String> {
    let mut missing = Vec::new();
    for l in link.tables.iter().filter(|l| l.module == module) {
        let Some(term) = vocabulary.terms.iter_mut().find(|t| t.id == l.term) else {
            let instead = vocabulary
                .terms
                .iter()
                .find(|t| t.table.as_deref() == Some(l.legacy_table.as_str()))
                .map(|t| {
                    format!(
                        "; se migra a {}, que es el término que sale de esa tabla en las reglas",
                        t.id
                    )
                })
                .unwrap_or_else(|| "; no se migra".to_owned());
            missing.push(format!(
                "el enlace pone {} en el término {}, que no está en el vocabulario de {module} \
                 (las reglas le cambiaron el nombre){instead}. Vuelve a extraer las reglas: \
                 conservan el nombre del enlace",
                l.legacy_table, l.term
            ));
            continue;
        };
        term.table = Some(l.legacy_table.clone());
        for c in &l.columns {
            if let Some(a) = term.attributes.iter_mut().find(|a| a.id == c.attribute) {
                a.column = Some(c.legacy_column.clone());
            }
        }
    }
    missing
}

/// Donde se guarda la copia con datos de una base de datos (fuera de git).
pub fn dump_path(data_dir: &std::path::Path, project_id: Uuid, name: &str) -> std::path::PathBuf {
    data_dir
        .join(project_id.to_string())
        .join(DATABASES_DIR)
        .join(format!("{name}.dump"))
}

fn validate_name(name: &str) -> Result<String> {
    let name = name.trim();
    if !SLUG.is_match(name) {
        return Err(invalid(format!(
            "el nombre de la base de datos '{name}' no es válido: usa minúsculas, números y guiones y empieza por una letra"
        )));
    }
    // `connect` es una ruta de la API (POST .../databases/connect).
    if name == "connect" {
        return Err(invalid("'connect' está reservado: elige otro nombre"));
    }
    Ok(name.to_owned())
}

fn who(s: &str) -> String {
    if s.trim().is_empty() {
        "usuario".to_owned()
    } else {
        s.trim().chars().take(100).collect()
    }
}

async fn load_db<'e, E>(executor: E, project_id: Uuid, name: &str) -> Result<Row_>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM databases WHERE project_id = $1 AND name = $2"
    )))
    .bind(project_id)
    .bind(name)
    .fetch_optional(executor)
    .await?
    .ok_or_else(|| not_found(format!("la base de datos {name} no existe")))?;
    Ok(Row_::from_row(&row)?)
}

/// Un fichero de `databases/<nombre>/` en `commit`, como texto.
async fn read(repo: &std::path::Path, commit: &str, path: &str) -> Result<Option<String>> {
    match git::read_blob(
        repo,
        commit,
        path,
        MAX_SPLIT_BYTES.max(MAX_SCHEMA_BYTES as u64),
    )
    .await?
    {
        Some((_, true)) => Err(Error::FailedPrecondition(format!(
            "{path} es demasiado grande"
        ))),
        Some((bytes, false)) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        None => Ok(None),
    }
}

/// Los ficheros de `databases/<nombre>/<sub>/` que hay en `commit`.
async fn files_in(repo: &std::path::Path, commit: &str, name: &str, sub: &str) -> Vec<String> {
    git::ls_tree(repo, commit, &format!("{}/{sub}", dir(name)), false)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| !e.is_dir)
        .map(|e| e.path)
        .collect()
}

impl Databases {
    fn modules(&self) -> modules::Modules {
        modules::Modules {
            ctx: self.ctx.clone(),
        }
    }

    async fn proto(&self, row: &Row_) -> Result<Database> {
        let project = load(&self.ctx.pool, row.project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let split = read(&repo, &main, &format!("{}/{SPLIT_FILE}", dir(&row.name)))
            .await?
            .unwrap_or_default();
        let files = files_in(&repo, &main, &row.name, "split").await;
        let mut db = row.to_proto(split, files);
        db.migration_files = files_in(&repo, &main, &row.name, "migration").await;
        let mut conn = self.ctx.pool.acquire().await?;
        let link = links::load(&mut conn, row.project_id, Scope::Database(&row.name)).await?;
        if !(link.tables.is_empty() && link.unlinked.is_empty()) {
            db.link_json = serde_json::to_string(&link).map_err(|e| Error::Internal(e.into()))?;
        }
        Ok(db)
    }

    /// Pasa a Postgres el `link.json` que quede en git de antes (si la BD aún
    /// no tiene enlace guardado allí) y lo borra de git, en un commit.
    pub async fn import_link_files(&self, project_id: Uuid) -> Result<()> {
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let names: Vec<String> =
            sqlx::query_scalar("SELECT name FROM databases WHERE project_id = $1 ORDER BY name")
                .bind(project_id)
                .fetch_all(&self.ctx.pool)
                .await?;
        let mut found = Vec::new();
        for n in names {
            if let Some(text) = read(&repo, &main, &format!("{}/{LINK_FILE}", dir(&n))).await? {
                found.push((n, text));
            }
        }
        if found.is_empty() {
            return Ok(());
        }
        let mut tx = lock::project(&self.ctx.pool, project_id).await?;
        let main = git::head(&repo).await?;
        let mut ops = Vec::new();
        for (name, text) in &found {
            ops.push(git::TreeOp::Remove {
                path: format!("{}/{LINK_FILE}", dir(name)),
            });
            if links::has_any(&mut tx, project_id, name).await? {
                continue;
            }
            let imported = async {
                let mut link: myfactory_dbschema::Link = serde_json::from_str(text)
                    .map_err(|e| invalid(format!("{LINK_FILE} no es válido: {e}")))?;
                links::normalize(&mut link, Scope::Database(name))?;
                // En un punto de guardado: si falla, se sigue con las demás.
                let mut sp = sqlx::Acquire::begin(&mut *tx).await?;
                links::replace(&mut sp, project_id, Scope::Database(name), &link, LINK_FILE)
                    .await?;
                sp.commit().await?;
                Ok::<_, Error>(())
            }
            .await;
            if let Err(e) = imported {
                tracing::warn!(database = %name, error = %e, "no se pudo pasar link.json a Postgres");
            }
        }
        let commit = self
            .modules()
            .commit_ops(
                &repo,
                &main,
                &ops,
                "databases: el enlace pasa de link.json a la base de datos de myfactory",
            )
            .await?;
        tx.commit().await?;
        self.sync_graph(&project, &main, &commit).await;
        Ok(())
    }

    /// Rehace en el grafo lo enlazado de la BD legacy `name`.
    async fn graph_links(&self, project: &crate::projects::ProjectRow, name: &str) {
        let link = async {
            let mut conn = self.ctx.pool.acquire().await?;
            links::load(&mut conn, project.id, Scope::Database(name)).await
        }
        .await;
        let result = match link {
            Ok(link) => self
                .ctx
                .graph
                .set_links(&project.graph_database, name, &link)
                .await
                .map_err(|e| format!("{e:#}")),
            Err(e) => Err(e.to_string()),
        };
        if let Err(e) = result {
            tracing::warn!(database = %name, error = %e, "no se pudo actualizar el enlace en el grafo");
        }
    }

    /// Verifica un reparto (el dado o el guardado) con la IR de cada módulo.
    pub async fn verify_split(
        &self,
        req: VerifyDatabaseSplitRequest,
    ) -> Result<VerifyDatabaseSplitResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = validate_name(&req.name)?;
        if req.split_json.len() as u64 > MAX_SPLIT_BYTES {
            return Err(invalid("el reparto supera 16 MiB"));
        }
        load_db(&self.ctx.pool, project_id, &name).await?;
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let text = if req.split_json.trim().is_empty() {
            read(&repo, &main, &format!("{}/{SPLIT_FILE}", dir(&name)))
                .await?
                .ok_or_else(|| {
                    Error::FailedPrecondition(
                        "aún no hay reparto guardado: analiza la base de datos o envía uno".into(),
                    )
                })?
        } else {
            req.split_json
        };
        let split: myfactory_dbschema::Split = serde_json::from_str(&text)
            .map_err(|e| invalid(format!("el reparto no es válido: {e}")))?;
        let (schema, mut names) = self
            .schema_and_modules(&repo, &main, project_id, &name)
            .await?;
        // También los dueños del reparto que ya no son módulos del proyecto.
        for m in split.modules() {
            if !names.contains(&m) {
                names.push(m);
            }
        }
        let mut inputs = Vec::new();
        for m in names {
            inputs.push(module_input(&repo, &main, m).await?);
        }
        let report = crate::splitcheck::verify(&schema, &split, &inputs);
        Ok(VerifyDatabaseSplitResponse {
            report_json: serde_json::to_string(&report).map_err(|e| Error::Internal(e.into()))?,
        })
    }

    /// Propone las tablas de esta base de datos que necesita un módulo según
    /// su IR. No escribe nada.
    pub async fn link_tables(
        &self,
        req: LinkModuleTablesRequest,
    ) -> Result<LinkModuleTablesResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = validate_name(&req.name)?;
        if req.split_json.len() as u64 > MAX_SPLIT_BYTES {
            return Err(invalid("el reparto supera 16 MiB"));
        }
        load_db(&self.ctx.pool, project_id, &name).await?;
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let (schema, names) = self
            .schema_and_modules(&repo, &main, project_id, &name)
            .await?;
        let module = req.module.trim().to_owned();
        if !names.contains(&module) {
            return Err(Error::NotFound(format!(
                "el proyecto no tiene el módulo {module}"
            )));
        }
        let text = if req.split_json.trim().is_empty() {
            read(&repo, &main, &format!("{}/{SPLIT_FILE}", dir(&name))).await?
        } else {
            Some(req.split_json)
        };
        let split = match text {
            Some(t) => serde_json::from_str(&t)
                .map_err(|e| invalid(format!("el reparto no es válido: {e}")))?,
            None => myfactory_dbschema::Split {
                version: "dbschema/v1".into(),
                tables: Vec::new(),
                cross_fks: Vec::new(),
                unmatched: Vec::new(),
            },
        };
        let input = module_input(&repo, &main, module.clone()).await?;
        if input.vocabulary.is_none() {
            return Err(Error::FailedPrecondition(format!(
                "{module} aún no tiene vocabulario: extrae o escribe primero sus reglas"
            )));
        }
        let report = crate::splitlink::link(&schema, &split, &input);
        Ok(LinkModuleTablesResponse {
            report_json: serde_json::to_string(&report).map_err(|e| Error::Internal(e.into()))?,
        })
    }

    /// Compara el schema.sql de dos bases de datos en main.
    pub async fn compare(&self, req: CompareDatabasesRequest) -> Result<CompareDatabasesResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let from = validate_name(&req.from)?;
        let to = validate_name(&req.to)?;
        // Que existan las dos (404 con su nombre).
        load_db(&self.ctx.pool, project_id, &from).await?;
        load_db(&self.ctx.pool, project_id, &to).await?;
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let mut schemas = Vec::new();
        for name in [&from, &to] {
            let sql = read(&repo, &main, &format!("{}/{SCHEMA_FILE}", dir(name)))
                .await?
                .ok_or_else(|| not_found(format!("{name} no tiene {SCHEMA_FILE}")))?;
            schemas.push(sql);
        }
        let (diff, sql) = tokio::task::spawn_blocking(move || {
            let a = myfactory_dbschema::parse(&schemas[0]).schema;
            let b = myfactory_dbschema::parse(&schemas[1]).schema;
            let d = myfactory_dbschema::diff(&a, &b);
            let sql = myfactory_dbschema::migration_sql(&from, &to, &b, &d);
            (d, sql)
        })
        .await
        .map_err(|e| Error::Internal(e.into()))?;
        Ok(CompareDatabasesResponse {
            diff_json: serde_json::to_string(&diff).map_err(|e| Error::Internal(e.into()))?,
            migration_sql: sql,
        })
    }

    /// El schema.sql de main y el commit que lo guardó.
    async fn saved_schema(&self, project_id: Uuid, name: &str) -> Result<(Row_, String)> {
        let row = load_db(&self.ctx.pool, project_id, name).await?;
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let sql = read(&repo, &main, &format!("{}/{SCHEMA_FILE}", dir(&row.name)))
            .await?
            .ok_or_else(|| {
                Error::FailedPrecondition(format!("{}/{SCHEMA_FILE} no está en main", dir(name)))
            })?;
        Ok((row, sql))
    }

    /// Editor del schema: el schema guardado, como `Schema`.
    pub async fn get_schema(&self, req: GetDatabaseRequest) -> Result<DatabaseSchema> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let (row, sql) = self.saved_schema(project_id, req.name.trim()).await?;
        let schema = tokio::task::spawn_blocking(move || myfactory_dbschema::parse(&sql).schema)
            .await
            .map_err(|e| Error::Internal(e.into()))?;
        Ok(DatabaseSchema {
            commit: row.schema_commit,
            schema_json: serde_json::to_string(&schema).map_err(|e| Error::Internal(e.into()))?,
        })
    }

    /// El schema y los renombres que manda el editor.
    fn edited(
        schema_json: &str,
        renames_json: &str,
    ) -> Result<(myfactory_dbschema::Schema, myfactory_dbschema::Renames)> {
        if schema_json.len() > MAX_SCHEMA_BYTES {
            return Err(invalid(format!(
                "el schema supera {} MiB",
                MAX_SCHEMA_BYTES / 1024 / 1024
            )));
        }
        let mut schema: myfactory_dbschema::Schema = serde_json::from_str(schema_json)
            .map_err(|e| invalid(format!("el schema no es válido: {e}")))?;
        schema.version = myfactory_dbschema::VERSION.into();
        schema.tables.sort_by_key(myfactory_dbschema::Table::id);
        let renames = if renames_json.trim().is_empty() {
            Default::default()
        } else {
            serde_json::from_str(renames_json)
                .map_err(|e| invalid(format!("los renombres no son válidos: {e}")))?
        };
        Ok((schema, renames))
    }

    /// Editor del schema: qué cambia del guardado al editado. No escribe nada.
    pub async fn plan_schema(&self, req: PlanDatabaseSchemaRequest) -> Result<DatabaseSchemaPlan> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = validate_name(&req.name)?;
        let (to, renames) = Self::edited(&req.schema_json, &req.renames_json)?;
        let (_, sql) = self.saved_schema(project_id, &name).await?;
        let plan = tokio::task::spawn_blocking(move || {
            let from = myfactory_dbschema::parse(&sql).schema;
            myfactory_dbschema::plan(&name, &from, &to, &renames)
        })
        .await
        .map_err(|e| Error::Internal(e.into()))?;
        Ok(DatabaseSchemaPlan {
            plan_json: serde_json::to_string(&plan).map_err(|e| Error::Internal(e.into()))?,
        })
    }

    /// Editor del schema: guarda el editado (schema.sql y la migración en
    /// `changes/`) en un commit.
    pub async fn save_schema(&self, req: SaveDatabaseSchemaRequest) -> Result<Database> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = validate_name(&req.name)?;
        if req.base_commit.trim().is_empty() {
            return Err(invalid(
                "falta base_commit: el commit del schema que se editó",
            ));
        }
        let (to, renames) = Self::edited(&req.schema_json, &req.renames_json)?;
        let (row, previous) = self.saved_schema(project_id, &name).await?;
        if row.schema_commit != req.base_commit.trim() {
            return Err(Error::FailedPrecondition(format!(
                "el schema de {name} ha cambiado desde que lo abriste (ahora {}): recarga y vuelve a hacer los cambios",
                short_commit(&row.schema_commit)
            )));
        }
        let plan_name = name.clone();
        let (plan, ddl, tables) = tokio::task::spawn_blocking(move || {
            let from = myfactory_dbschema::parse(&previous).schema;
            let plan = myfactory_dbschema::plan(&plan_name, &from, &to, &renames);
            let ddl = myfactory_dbschema::editor_ddl(&to, &previous);
            (plan, ddl, to.tables.len() as i32)
        })
        .await
        .map_err(|e| Error::Internal(e.into()))?;
        if myfactory_dbschema::has_errors(&plan.issues) {
            let errors: Vec<String> = plan
                .issues
                .iter()
                .filter(|i| i.level == myfactory_dbschema::Level::Error)
                .map(|i| format!("{}: {}", i.at, i.message))
                .collect();
            return Err(invalid(format!(
                "el schema tiene errores: {}",
                errors.join("; ")
            )));
        }
        if plan.empty {
            return Err(invalid("no hay cambios que guardar"));
        }
        if tables == 0 {
            return Err(invalid("el schema debe tener al menos una tabla"));
        }
        let who = who(&req.requested_by);
        let stamp = Utc::now().format("%Y%m%d%H%M%S");
        let schema_path = format!("{}/{SCHEMA_FILE}", dir(&name));
        let change_path = format!("{}/{CHANGES_DIR}/{stamp}.sql", dir(&name));
        let note = req.message.trim().chars().take(200).collect::<String>();
        let message = if note.is_empty() {
            format!("databases: {name} editado ({tables} tablas) por {who}")
        } else {
            format!("databases: {name}: {note} (por {who})")
        };
        let row = self
            .commit_schema(SchemaCommit {
                project_id,
                name: &name,
                source: "editor",
                tables,
                base_commit: Some(req.base_commit.trim()),
                ops: vec![
                    git::TreeOp::WriteFile {
                        path: schema_path.clone(),
                        content: ddl.into_bytes(),
                    },
                    git::TreeOp::WriteFile {
                        path: change_path.clone(),
                        content: plan.migration_sql.into_bytes(),
                    },
                ],
                paths: vec![schema_path, change_path],
                message,
                action: "database.schema_edited",
                summary: format!(
                    "Schema de la base de datos {name} editado: {tables} tablas, por {who}"
                ),
            })
            .await?;
        // La copia con datos era del schema de antes.
        let _ =
            tokio::fs::remove_file(dump_path(&self.ctx.config.data_dir, project_id, &name)).await;
        self.proto(&row).await
    }

    pub async fn import(&self, req: ImportDatabaseSchemaRequest) -> Result<Database> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = validate_name(&req.name)?;
        let source = match req.source.trim() {
            "" | "upload" => "upload",
            "legacy" => "legacy",
            "connection" => "connection",
            other => return Err(invalid(format!("source no válido: {other}"))),
        };
        if req.sql.len() > MAX_SCHEMA_BYTES {
            return Err(invalid(format!(
                "el DDL supera {} MiB",
                MAX_SCHEMA_BYTES / 1024 / 1024
            )));
        }
        // Copia de pg_dump en formato propio o tar (`.dump`): a SQL.
        let sql = if crate::pgdump::is_archive(&req.sql) {
            let sql = crate::pgdump::to_sql(&req.sql, &self.ctx.config.pg_restore).await?;
            if sql.len() > MAX_SCHEMA_BYTES {
                return Err(invalid(format!(
                    "el DDL de la copia supera {} MiB",
                    MAX_SCHEMA_BYTES / 1024 / 1024
                )));
            }
            sql
        } else {
            req.sql
        };
        let sql = String::from_utf8(sql).map_err(|_| {
            invalid("el DDL debe ser SQL en texto UTF-8 o una copia de pg_dump (-Fc o -Ft)")
        })?;
        let parsed = myfactory_dbschema::parse(&sql);
        if parsed.schema.tables.is_empty() {
            return Err(invalid(format!(
                "no hay ninguna tabla en el DDL ({} sentencias leídas): sube un `pg_dump --schema-only`",
                parsed.statements
            )));
        }
        let tables = parsed.schema.tables.len() as i32;
        let who = who(&req.requested_by);
        let path = format!("{}/{SCHEMA_FILE}", dir(&name));
        let row = self
            .commit_schema(SchemaCommit {
                project_id,
                name: &name,
                source,
                tables,
                base_commit: None,
                ops: vec![git::TreeOp::WriteFile {
                    path: path.clone(),
                    content: sql.into_bytes(),
                }],
                paths: vec![path],
                message: format!(
                    "databases: schema de {name} ({tables} tablas, {source}) por {who}"
                ),
                action: "database.schema_imported",
                summary: format!(
                    "Schema de la base de datos {name}: {tables} tablas ({source}), por {who}"
                ),
            })
            .await?;
        // Una copia con datos de antes ya no corresponde a este schema
        // (import_dump guarda la nueva después).
        let _ =
            tokio::fs::remove_file(dump_path(&self.ctx.config.data_dir, project_id, &name)).await;
        self.proto(&row).await
    }

    /// Una copia de pg_dump entera: su estructura como en [`Self::import`] y,
    /// si trae filas, la copia en [`dump_path`].
    pub async fn import_dump(
        &self,
        mut stream: tonic::Streaming<DatabaseDumpChunk>,
    ) -> Result<Database> {
        use myfactory_proto::memory::v1::database_dump_chunk::Payload;
        use tokio::io::AsyncWriteExt;
        use tokio_stream::StreamExt;

        let first = stream
            .next()
            .await
            .ok_or_else(|| invalid("falta el primer mensaje con los metadatos"))?
            .map_err(|s| invalid(format!("error al recibir la copia: {}", s.message())))?;
        let Some(Payload::Metadata(meta)) = first.payload else {
            return Err(invalid("el primer mensaje debe llevar los metadatos"));
        };
        let project_id = parse_uuid(&meta.project_id, "project_id")?;
        let name = validate_name(&meta.name)?;
        load(&self.ctx.pool, project_id).await?;

        // A un fichero temporal junto al destino (se borra solo si algo falla).
        let target = dump_path(&self.ctx.config.data_dir, project_id, &name);
        let parent = target.parent().expect("dump_path tiene carpeta");
        tokio::fs::create_dir_all(parent)
            .await
            .context("no se pudo crear la carpeta de datos")?;
        let tmp = tempfile::Builder::new()
            .prefix(".upload-")
            .tempfile_in(parent)
            .context("no se pudo crear el fichero temporal")?
            .into_temp_path();
        let mut file = tokio::fs::File::create(&tmp)
            .await
            .context("no se pudo escribir la copia")?;
        let max = self.ctx.config.dump_max_bytes;
        let mut size: u64 = 0;
        let mut head: Vec<u8> = Vec::new();
        while let Some(msg) = stream.next().await {
            let msg =
                msg.map_err(|s| invalid(format!("error al recibir la copia: {}", s.message())))?;
            let Some(Payload::Data(data)) = msg.payload else {
                return Err(invalid("solo el primer mensaje lleva metadatos"));
            };
            size += data.len() as u64;
            if size > max {
                return Err(invalid(format!(
                    "la copia supera {} MiB (DATABASE_DUMP_MAX_BYTES)",
                    max / 1024 / 1024
                )));
            }
            if head.len() < 512 {
                head.extend(data.iter().take(512 - head.len()));
            }
            file.write_all(&data)
                .await
                .context("no se pudo escribir la copia")?;
        }
        file.flush().await.context("no se pudo escribir la copia")?;
        drop(file);
        if !crate::pgdump::is_archive(&head) {
            return Err(invalid(
                "no es una copia de pg_dump en formato propio (-Fc) ni tar (-Ft)",
            ));
        }
        let config = &self.ctx.config.pg_restore;
        let sql = crate::pgdump::to_sql_file(&tmp, config).await?;
        let data = crate::pgdump::has_data(&tmp, config).await?;
        if sql.len() > MAX_SCHEMA_BYTES {
            return Err(invalid(format!(
                "el DDL de la copia supera {} MiB",
                MAX_SCHEMA_BYTES / 1024 / 1024
            )));
        }
        let mut db = self
            .import(ImportDatabaseSchemaRequest {
                project_id: project_id.to_string(),
                name: name.clone(),
                sql,
                source: "upload".into(),
                requested_by: meta.requested_by,
            })
            .await?;
        if !data {
            // Solo estructura: no hay nada con lo que validar.
            return Ok(db);
        }
        tmp.persist(&target)
            .map_err(|e| Error::Internal(anyhow::anyhow!("no se pudo guardar la copia: {e}")))?;
        sqlx::query("UPDATE databases SET dump_bytes = $3 WHERE project_id = $1 AND name = $2")
            .bind(project_id)
            .bind(&name)
            .bind(size as i64)
            .execute(&self.ctx.pool)
            .await?;
        db.dump_bytes = size as i64;
        Ok(db)
    }

    /// La copia con datos guardada, en trozos.
    pub async fn get_dump(
        &self,
        req: GetDatabaseDumpRequest,
    ) -> Result<tokio::sync::mpsc::Receiver<std::result::Result<DatabaseDumpChunk, Status>>> {
        use myfactory_proto::memory::v1::database_dump_chunk::Payload;
        use tokio::io::AsyncReadExt;

        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let row = load_db(&self.ctx.pool, project_id, req.name.trim()).await?;
        let path = dump_path(&self.ctx.config.data_dir, project_id, &row.name);
        if row.dump_bytes == 0 {
            return Err(not_found(format!(
                "{} no tiene copia con datos: sube un pg_dump -Fc o -Ft con datos",
                row.name
            )));
        }
        let mut file = tokio::fs::File::open(&path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                not_found(format!("la copia de {} ya no está", row.name))
            } else {
                Error::Internal(anyhow::anyhow!("no se pudo abrir la copia: {e}"))
            }
        })?;
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            let mut buf = vec![0u8; DUMP_CHUNK];
            loop {
                let msg = match file.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => Ok(DatabaseDumpChunk {
                        payload: Some(Payload::Data(buf[..n].to_vec())),
                    }),
                    Err(e) => Err(Status::internal(format!("no se pudo leer la copia: {e}"))),
                };
                let stop = msg.is_err();
                if tx.send(msg).await.is_err() || stop {
                    break;
                }
            }
        });
        Ok(rx)
    }

    pub async fn list(&self, req: ListDatabasesRequest) -> Result<ListDatabasesResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let project = load(&self.ctx.pool, project_id).await?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM databases WHERE project_id = $1 ORDER BY name"
        )))
        .bind(project_id)
        .fetch_all(&self.ctx.pool)
        .await?;
        let repo = project.repo();
        let main = git::head(&repo).await.ok();
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            // En el listado, sin el contenido del reparto; con la migración
            // escrita (Migrate la mira para saber si está generada).
            let row = Row_::from_row(r)?;
            let mut db = row.to_proto(String::new(), Vec::new());
            if let Some(main) = &main {
                db.migration_files = files_in(&repo, main, &row.name, "migration").await;
            }
            out.push(db);
        }
        Ok(ListDatabasesResponse { databases: out })
    }

    pub async fn get(&self, req: GetDatabaseRequest) -> Result<Database> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let row = load_db(&self.ctx.pool, project_id, req.name.trim()).await?;
        self.import_link_files(project_id).await?;
        let mut db = self.proto(&row).await?;
        if req.with_schema {
            let project = load(&self.ctx.pool, project_id).await?;
            let repo = project.repo();
            let main = git::head(&repo).await?;
            db.schema_sql = read(&repo, &main, &format!("{}/{SCHEMA_FILE}", dir(&row.name)))
                .await?
                .unwrap_or_default();
        }
        Ok(db)
    }

    /// Lleva el grafo de `main` a `commit` (las tablas, ver crate::dbgraph).
    async fn sync_graph(&self, project: &crate::projects::ProjectRow, main: &str, commit: &str) {
        if main == commit {
            return;
        }
        match git::changed_paths(&project.repo(), main, commit).await {
            Ok(changed) => sync_graph(&self.ctx, project, main, commit, &changed).await,
            Err(e) => tracing::warn!(
                error = format!("{e:#}"),
                "no se pudo calcular el diff para el grafo"
            ),
        }
    }

    /// El schema y los módulos con los que se valida un reparto.
    async fn schema_and_modules(
        &self,
        repo: &std::path::Path,
        commit: &str,
        project_id: Uuid,
        name: &str,
    ) -> Result<(myfactory_dbschema::Schema, Vec<String>)> {
        let sql = read(repo, commit, &format!("{}/{SCHEMA_FILE}", dir(name)))
            .await?
            .ok_or_else(|| {
                Error::FailedPrecondition(format!("{}/{SCHEMA_FILE} no está en main", dir(name)))
            })?;
        let schema = myfactory_dbschema::parse(&sql).schema;
        let modules: Vec<String> =
            sqlx::query_scalar("SELECT name FROM modules WHERE project_id = $1 ORDER BY name")
                .bind(project_id)
                .fetch_all(&self.ctx.pool)
                .await?;
        Ok((schema, modules))
    }

    pub async fn save_split(&self, req: SaveDatabaseSplitRequest) -> Result<Database> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = validate_name(&req.name)?;
        if req.split_json.len() as u64 > MAX_SPLIT_BYTES {
            return Err(invalid("el reparto supera 16 MiB"));
        }
        let mut split: myfactory_dbschema::Split = serde_json::from_str(&req.split_json)
            .map_err(|e| invalid(format!("el reparto no es válido: {e}")))?;
        let who = who(&req.requested_by);
        let mut tx = lock::project(&self.ctx.pool, project_id).await?;
        load_db(&mut *tx, project_id, &name).await?;
        let project = load(&mut *tx, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let (schema, modules) = self
            .schema_and_modules(&repo, &main, project_id, &name)
            .await?;
        let problems = myfactory_dbschema::check(&schema, &split, &modules);
        if !problems.is_empty() {
            return Err(invalid(format!(
                "el reparto no es válido; no se ha guardado nada:\n{}",
                problems.into_iter().take(30).collect::<Vec<_>>().join("\n")
            )));
        }
        // Las FKs que cruzan, con lo que decidió la persona.
        split.cross_fks = myfactory_dbschema::cross_fks(&schema, &split);
        split.version = myfactory_dbschema::VERSION.into();
        let mut text =
            serde_json::to_string_pretty(&split).map_err(|e| Error::Internal(e.into()))?;
        text.push('\n');
        let ops = vec![git::TreeOp::WriteFile {
            path: format!("{}/{SPLIT_FILE}", dir(&name)),
            content: text.into_bytes(),
        }];
        let commit = self
            .modules()
            .commit_ops(
                &repo,
                &main,
                &ops,
                &format!("databases: reparto de {name} por {who}"),
            )
            .await?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE databases SET split_commit = '', approved_by = '', approved_at = NULL, updated_at = now() \
             WHERE project_id = $1 AND name = $2 RETURNING {COLUMNS}"
        )))
        .bind(project_id)
        .bind(&name)
        .fetch_one(&mut *tx)
        .await?;
        let row = Row_::from_row(&row)?;
        tx.commit().await?;
        let mut step = tracker::step(
            &project_id.to_string(),
            "database.split_saved",
            StepStatus::Succeeded,
            format!("Reparto de {name} guardado por {who}: hay que aprobarlo"),
        );
        step.commit = commit.clone();
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        self.sync_graph(&project, &main, &commit).await;
        self.proto(&row).await
    }

    /// Lo que hay para enlazar en cada módulo (su vocabulario en `commit`).
    async fn link_targets(
        repo: &std::path::Path,
        commit: &str,
        modules: &[String],
    ) -> Vec<myfactory_dbschema::Target> {
        let mut out = Vec::new();
        for m in modules {
            let files = modules::Modules::read_rules(repo, commit, m)
                .await
                .unwrap_or_default();
            let (set, _) = myfactory_rules::RuleSet::parse(&files);
            out.push(link_target(m, set.vocabulary.as_ref()));
        }
        out
    }

    pub async fn save_link(&self, req: SaveDatabaseLinkRequest) -> Result<Database> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = validate_name(&req.name)?;
        if req.link_json.len() as u64 > MAX_SPLIT_BYTES {
            return Err(invalid("el enlace supera 16 MiB"));
        }
        let mut link: myfactory_dbschema::Link = serde_json::from_str(&req.link_json)
            .map_err(|e| invalid(format!("el enlace no es válido: {e}")))?;
        links::normalize(&mut link, Scope::Database(&name))?;
        let who = who(&req.requested_by);
        self.import_link_files(project_id).await?;
        let mut tx = lock::project(&self.ctx.pool, project_id).await?;
        let row = load_db(&mut *tx, project_id, &name).await?;
        let project = load(&mut *tx, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let (schema, modules) = self
            .schema_and_modules(&repo, &main, project_id, &name)
            .await?;
        let targets = Self::link_targets(&repo, &main, &modules).await;
        let problems = myfactory_dbschema::link::check(&link, &schema, &targets);
        if !problems.is_empty() {
            return Err(invalid(format!(
                "el enlace no es válido; no se ha guardado nada:\n{}",
                problems.into_iter().take(30).collect::<Vec<_>>().join("\n")
            )));
        }
        link.version = myfactory_dbschema::link::LINK_VERSION.into();
        links::replace(&mut tx, project_id, Scope::Database(&name), &link, &who).await?;
        tx.commit().await?;
        let step = tracker::step(
            &project_id.to_string(),
            "database.link_saved",
            StepStatus::Succeeded,
            format!(
                "Enlace de {name} guardado por {who}: {} tablas con término",
                link.tables.len()
            ),
        );
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        self.graph_links(&project, &name).await;
        self.proto(&row).await
    }

    /// Las BD legacy del proyecto con su schema (en `commit`).
    async fn legacy_schemas(
        &self,
        repo: &std::path::Path,
        commit: &str,
        project_id: Uuid,
    ) -> Result<Vec<(Row_, myfactory_dbschema::Schema)>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM databases WHERE project_id = $1 ORDER BY name"
        )))
        .bind(project_id)
        .fetch_all(&self.ctx.pool)
        .await?;
        let mut out = Vec::new();
        for r in rows {
            let row = Row_::from_row(&r)?;
            let sql = read(repo, commit, &format!("{}/{SCHEMA_FILE}", dir(&row.name)))
                .await?
                .unwrap_or_default();
            out.push((row, myfactory_dbschema::parse(&sql).schema));
        }
        Ok(out)
    }

    async fn module_exists(&self, project_id: Uuid, module: &str) -> Result<()> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM modules WHERE project_id = $1 AND name = $2)",
        )
        .bind(project_id)
        .bind(module)
        .fetch_one(&self.ctx.pool)
        .await?;
        if exists {
            Ok(())
        } else {
            Err(not_found(format!("el módulo {module} no existe")))
        }
    }

    /// Lo que hace falta para enlazar el módulo: sus términos, las BD legacy
    /// con sus tablas y conector, y lo que ya está enlazado.
    pub async fn module_migration(
        &self,
        req: GetModuleMigrationRequest,
    ) -> Result<ModuleMigration> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let module = req.module.trim().to_owned();
        self.module_exists(project_id, &module).await?;
        self.import_link_files(project_id).await?;
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let target = Self::link_targets(&repo, &main, std::slice::from_ref(&module))
            .await
            .remove(0);
        let mut conn = self.ctx.pool.acquire().await?;
        let link = links::load(&mut conn, project_id, Scope::Module(&module)).await?;
        drop(conn);
        let connectors = self.legacy_connectors(project_id).await?;
        let mut schemas = std::collections::BTreeMap::new();
        let mut databases = Vec::new();
        for (row, schema) in self.legacy_schemas(&repo, &main, project_id).await? {
            let split: Option<myfactory_dbschema::Split> =
                read(&repo, &main, &format!("{}/{SPLIT_FILE}", dir(&row.name)))
                    .await?
                    .and_then(|t| serde_json::from_str(&t).ok());
            let owned: Vec<String> = split
                .map(|sp| {
                    sp.tables
                        .into_iter()
                        .filter(|t| t.owner.as_deref() == Some(module.as_str()))
                        .map(|t| t.table)
                        .collect()
                })
                .unwrap_or_default();
            let tables: Vec<serde_json::Value> = schema
                .tables
                .iter()
                .map(|t| {
                    serde_json::json!({
                        "id": t.id(),
                        "columns": t.columns.iter().map(|c| serde_json::json!({
                            "name": c.name,
                            "data_type": c.data_type,
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect();
            databases.push(serde_json::json!({
                "name": row.name,
                "source": row.source,
                "connector": connectors.get(&row.name),
                "approved": !row.split_commit.is_empty(),
                "tables": tables,
                "owned": owned,
            }));
            schemas.insert(row.name.clone(), schema);
        }
        let problems =
            myfactory_dbschema::check_multi(&link, &schemas, std::slice::from_ref(&target));
        let body = serde_json::json!({
            "module": module,
            "link": link,
            "target": target,
            "databases": databases,
            "problems": problems,
        });
        Ok(ModuleMigration {
            project_id: project_id.to_string(),
            module,
            migration_json: body.to_string(),
        })
    }

    /// Sustituye las tablas legacy enlazadas con el módulo (de cualquier BD).
    pub async fn save_module_links(&self, req: SaveModuleLinksRequest) -> Result<ModuleMigration> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let module = req.module.trim().to_owned();
        if req.link_json.len() as u64 > MAX_SPLIT_BYTES {
            return Err(invalid("el enlace supera 16 MiB"));
        }
        let mut link: myfactory_dbschema::Link = serde_json::from_str(&req.link_json)
            .map_err(|e| invalid(format!("el enlace no es válido: {e}")))?;
        links::normalize(&mut link, Scope::Module(&module))?;
        self.module_exists(project_id, &module).await?;
        let who = who(&req.requested_by);
        self.import_link_files(project_id).await?;
        let mut tx = lock::project(&self.ctx.pool, project_id).await?;
        let project = load(&mut *tx, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let targets = Self::link_targets(&repo, &main, std::slice::from_ref(&module)).await;
        let schemas: std::collections::BTreeMap<String, myfactory_dbschema::Schema> = self
            .legacy_schemas(&repo, &main, project_id)
            .await?
            .into_iter()
            .map(|(r, s)| (r.name, s))
            .collect();
        let problems = myfactory_dbschema::check_multi(&link, &schemas, &targets);
        if !problems.is_empty() {
            return Err(invalid(format!(
                "el enlace no es válido; no se ha guardado nada:\n{}",
                problems.into_iter().take(30).collect::<Vec<_>>().join("\n")
            )));
        }
        // Las BD que cambian en el grafo: las de antes y las de ahora.
        let before = links::load(&mut tx, project_id, Scope::Module(&module)).await?;
        let mut touched: std::collections::BTreeSet<String> =
            before.tables.iter().map(|t| t.legacy_db.clone()).collect();
        touched.extend(link.tables.iter().map(|t| t.legacy_db.clone()));
        links::replace(&mut tx, project_id, Scope::Module(&module), &link, &who).await?;
        tx.commit().await?;
        let step = tracker::step(
            &project_id.to_string(),
            "database.module_links_saved",
            StepStatus::Succeeded,
            format!(
                "Enlace de {module} guardado por {who}: {} tablas legacy de {} bases de datos",
                link.tables.len(),
                link.tables
                    .iter()
                    .map(|t| t.legacy_db.as_str())
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
            ),
        );
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        for db in &touched {
            self.graph_links(&project, db).await;
        }
        self.module_migration(GetModuleMigrationRequest {
            project_id: req.project_id,
            module,
        })
        .await
    }

    pub async fn approve_split(&self, req: ApproveDatabaseSplitRequest) -> Result<Database> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = validate_name(&req.name)?;
        let who = who(&req.approved_by);
        let mut tx = lock::project(&self.ctx.pool, project_id).await?;
        load_db(&mut *tx, project_id, &name).await?;
        let project = load(&mut *tx, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let text = read(&repo, &main, &format!("{}/{SPLIT_FILE}", dir(&name)))
            .await?
            .ok_or_else(|| {
                Error::FailedPrecondition(
                    "no hay reparto guardado: guárdalo antes de aprobarlo".into(),
                )
            })?;
        let split: myfactory_dbschema::Split = serde_json::from_str(&text)
            .map_err(|e| Error::FailedPrecondition(format!("split.json no es válido: {e}")))?;
        let (schema, modules) = self
            .schema_and_modules(&repo, &main, project_id, &name)
            .await?;
        let problems = myfactory_dbschema::check(&schema, &split, &modules);
        if !problems.is_empty() {
            return Err(Error::FailedPrecondition(format!(
                "el reparto ya no encaja con el schema o los módulos:\n{}",
                problems.into_iter().take(30).collect::<Vec<_>>().join("\n")
            )));
        }
        // Las tablas sin dueño no bloquean: se quedan fuera del DDL y de la
        // migración hasta que se les asigne uno y se vuelva a aprobar. Así se
        // migra un servicio cada vez.
        // El DDL de cada servicio, en el mismo commit. Se quitan los de
        // módulos que ya no tienen tablas.
        let mut ops = vec![git::TreeOp::Remove {
            path: format!("{}/split", dir(&name)),
        }];
        for m in split.modules() {
            ops.push(git::TreeOp::WriteFile {
                path: format!("{}/split/{m}.sql", dir(&name)),
                content: myfactory_dbschema::ddl_for(&schema, &split, &m).into_bytes(),
            });
        }
        let commit = self
            .modules()
            .commit_ops(
                &repo,
                &main,
                &ops,
                &format!("databases: reparto de {name} aprobado por {who} (DDL por servicio)"),
            )
            .await?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE databases SET split_commit = $3, approved_by = $4, approved_at = now(), updated_at = now() \
             WHERE project_id = $1 AND name = $2 RETURNING {COLUMNS}"
        )))
        .bind(project_id)
        .bind(&name)
        .bind(&commit)
        .bind(&who)
        .fetch_one(&mut *tx)
        .await?;
        let row = Row_::from_row(&row)?;
        tx.commit().await?;
        let mut step = tracker::step(
            &project_id.to_string(),
            "database.split_approved",
            StepStatus::Succeeded,
            format!(
                "Reparto de {name} aprobado por {who}: DDL de {} servicios",
                split.modules().len()
            ),
        );
        step.commit = commit.clone();
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        self.sync_graph(&project, &main, &commit).await;
        self.proto(&row).await
    }
}

impl Databases {
    pub async fn write_migration(&self, req: WriteDatabaseMigrationRequest) -> Result<Database> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = validate_name(&req.name)?;
        let who = who(&req.requested_by);
        self.import_link_files(project_id).await?;
        let mut tx = lock::project(&self.ctx.pool, project_id).await?;
        let row = load_db(&mut *tx, project_id, &name).await?;
        if row.split_commit.is_empty() {
            return Err(Error::FailedPrecondition(
                "el reparto no está aprobado: apruébalo antes de preparar la migración".into(),
            ));
        }
        let project = load(&mut *tx, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let text = read(&repo, &main, &format!("{}/{SPLIT_FILE}", dir(&name)))
            .await?
            .ok_or_else(|| Error::FailedPrecondition("no hay split.json".into()))?;
        let split: myfactory_dbschema::Split = serde_json::from_str(&text)
            .map_err(|e| Error::FailedPrecondition(format!("split.json no es válido: {e}")))?;
        let sql = read(&repo, &main, &format!("{}/{SCHEMA_FILE}", dir(&name)))
            .await?
            .unwrap_or_default();
        let legacy = myfactory_dbschema::parse(&sql).schema;
        // El enlace revisado de esta BD, si lo hay: manda sobre el vocabulario.
        let link = links::load(&mut tx, project_id, Scope::Database(&name)).await?;
        let link = (!link.tables.is_empty()).then_some(link);
        // Los módulos del reparto y los que reciben tablas de esta BD por el
        // enlace (un servicio puede recibir tablas de varias BD legacy).
        let mut targets: std::collections::BTreeSet<String> = split.modules().into_iter().collect();
        targets.extend(links::modules_of(&mut tx, project_id, &name).await?);
        let schema_name = myfactory_codegen_rust::migration::legacy_schema(&name, "public");

        let mut ops = vec![git::TreeOp::Remove {
            path: format!("{}/migration", dir(&name)),
        }];
        let mut readme = format!(
            "# Migración de datos de {name}\n\n\
             Generado por myfactory desde el reparto aprobado (commit {split_commit}) y el vocabulario de cada módulo \
             (`table` y `column`){link_note}. Cada `<módulo>.sql` copia sus tablas legacy a las del servicio, en orden de \
             dependencias, y se puede repetir.\n\n\
             1. Arranca el servicio con su base de datos vacía: crea sus tablas (`src/generated/schema.sql`).\n\
             2. Monta la BD legacy en esa base de datos como el esquema `{schema_name}` (instrucciones al principio de cada fichero).\n\
             3. `psql \"$DATABASE_URL\" -v ON_ERROR_STOP=1 -f <módulo>.sql`.\n",
            split_commit = &row.split_commit[..row.split_commit.len().min(12)],
            link_note = if link.is_some() {
                ", con el enlace revisado por encima".to_owned()
            } else {
                String::new()
            },
        );
        let mut written = 0;
        for m in targets {
            let owned = split
                .tables
                .iter()
                .filter(|t| t.owner.as_deref() == Some(m.as_str()))
                .count();
            let linked = link
                .as_ref()
                .map(|l| l.tables.iter().filter(|t| t.module == m).count())
                .unwrap_or_default();
            let tables = owned.max(linked);
            let _ = std::fmt::Write::write_fmt(
                &mut readme,
                format_args!("\n## {m} ({tables} tablas)\n\n"),
            );
            let rules = modules::Modules::read_rules(&repo, &main, &m)
                .await
                .unwrap_or_default();
            let (set, issues) = myfactory_rules::RuleSet::parse(&rules);
            let mut vocabulary =
                set.vocabulary
                    .clone()
                    .unwrap_or_else(|| myfactory_rules::Vocabulary {
                        version: myfactory_rules::VERSION.into(),
                        terms: Vec::new(),
                    });
            let unlinked = match &link {
                Some(link) => apply_link(&mut vocabulary, link, &m),
                None => Vec::new(),
            };
            if !vocabulary.terms.iter().any(|t| t.table.is_some()) {
                readme.push_str(
                    "Pendiente: su vocabulario no dice de qué tablas sale. Vuelve a extraer sus reglas con el reparto aprobado.\n",
                );
                continue;
            }
            let ir = if issues.is_empty() {
                myfactory_ir::lower(&m, &set).ok()
            } else {
                None
            };
            let Some(ir) = ir else {
                readme.push_str("Pendiente: sus reglas tienen problemas; corrígelas y vuelve a generar la migración.\n");
                continue;
            };
            let mut mig =
                myfactory_codegen_rust::migration::migration_sql(&ir, &vocabulary, &legacy, &name);
            mig.pending.splice(0..0, unlinked);
            for l in &mig.mapped {
                let _ = std::fmt::Write::write_fmt(&mut readme, format_args!("- {l}\n"));
            }
            if !mig.pending.is_empty() {
                readme.push_str("\nA mano:\n\n");
                for p in &mig.pending {
                    let _ = std::fmt::Write::write_fmt(&mut readme, format_args!("- {p}\n"));
                }
            }
            if !mig.mapped.is_empty() {
                written += 1;
                // Los recuentos que la validación comprueba tras migrar.
                ops.push(git::TreeOp::WriteFile {
                    path: format!("{}/migration/{m}.checks.json", dir(&name)),
                    content: mig.checks_json().into_bytes(),
                });
                ops.push(git::TreeOp::WriteFile {
                    path: format!("{}/migration/{m}.sql", dir(&name)),
                    content: mig.sql.into_bytes(),
                });
            }
        }
        ops.push(git::TreeOp::WriteFile {
            path: format!("{}/migration/README.md", dir(&name)),
            content: readme.into_bytes(),
        });
        let commit = self
            .modules()
            .commit_ops(
                &repo,
                &main,
                &ops,
                &format!("databases: plan de migración de {name} ({written} servicios) por {who}"),
            )
            .await?;
        tx.commit().await?;
        let mut step = tracker::step(
            &project_id.to_string(),
            "database.migration_written",
            StepStatus::Succeeded,
            format!("Plan de migración de {name}: {written} servicios, por {who}"),
        );
        step.commit = commit.clone();
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        self.sync_graph(&project, &main, &commit).await;
        self.proto(&row).await
    }
}

/// Una base de datos que se puede leer del legacy, antes de leerla.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// prisma, migrations o sql.
    pub kind: &'static str,
    /// Fichero o carpeta.
    pub path: String,
    /// En el orden en que se leen.
    pub files: Vec<String>,
}

/// Orden natural: `V2__x.sql` antes que `V10__x.sql`.
fn natural_key(s: &str) -> Vec<(u8, u64, String)> {
    let mut out = Vec::new();
    let mut num = String::new();
    let mut text = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            if !text.is_empty() {
                out.push((1, 0, std::mem::take(&mut text)));
            }
            num.push(c);
        } else {
            if !num.is_empty() {
                out.push((0, num.parse().unwrap_or(u64::MAX), std::mem::take(&mut num)));
            }
            text.push(c);
        }
    }
    if !num.is_empty() {
        out.push((0, num.parse().unwrap_or(u64::MAX), num));
    }
    if !text.is_empty() {
        out.push((1, 0, text));
    }
    out
}

/// Agrupa los ficheros de `legacy/` en posibles bases de datos.
pub fn candidates(paths: &[String]) -> Vec<Candidate> {
    const SKIP: &[&str] = &[
        "/node_modules/",
        "/vendor/",
        "/dist/",
        "/build/",
        "/.git/",
        "/test/",
        "/tests/",
        "/__tests__/",
    ];
    let paths: Vec<&String> = paths
        .iter()
        .filter(|p| p.starts_with(&format!("{}/", crate::workspace::LEGACY_DIR)))
        .filter(|p| !SKIP.iter().any(|s| format!("/{p}").contains(s)))
        .collect();
    let mut out = Vec::new();
    // schema.prisma (o varios .prisma en una carpeta `schema/`).
    let mut prisma: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for p in paths.iter().filter(|p| p.ends_with(".prisma")) {
        let (dir, _) = p.rsplit_once('/').unwrap_or(("", p));
        let key = if dir.ends_with("/schema") {
            dir.to_owned()
        } else {
            (*p).clone()
        };
        prisma.entry(key).or_default().push((*p).clone());
    }
    for (path, mut files) in prisma {
        files.sort();
        out.push(Candidate {
            kind: "prisma",
            path,
            files,
        });
    }
    // Carpetas de migraciones: todo .sql por debajo, en orden natural.
    let mut migrations: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    let mut in_migrations: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for p in paths.iter().filter(|p| p.ends_with(".sql")) {
        if let Some(i) = p.rfind("/migrations/") {
            let dir = p[..i + "/migrations".len()].to_owned();
            migrations.entry(dir).or_default().push((*p).clone());
            in_migrations.insert((*p).clone());
        }
    }
    for (path, mut files) in migrations {
        // Sin las de deshacer (`down.sql`, `*.down.sql`, `U1__x.sql`).
        files.retain(|f| {
            let name = f.rsplit('/').next().unwrap_or(f).to_ascii_lowercase();
            !(name == "down.sql"
                || name.ends_with(".down.sql")
                || name.starts_with('u') && name.contains("__"))
        });
        files.sort_by_key(|f| natural_key(f));
        if !files.is_empty() {
            out.push(Candidate {
                kind: "migrations",
                path,
                files,
            });
        }
    }
    // Otros .sql sueltos (volcados).
    for p in paths
        .iter()
        .filter(|p| p.ends_with(".sql") && !in_migrations.contains(p.as_str()))
    {
        out.push(Candidate {
            kind: "sql",
            path: (*p).clone(),
            files: vec![(*p).clone()],
        });
    }
    out
}

/// Nombre propuesto: el de la importación (`legacy/<importación>/...`).
fn suggested(path: &str) -> String {
    let import = path.split('/').nth(1).unwrap_or("legacy");
    let slug: String = import
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug.trim_matches('-').to_owned();
    if slug.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        slug
    } else {
        format!("db-{slug}")
    }
}

impl Databases {
    /// El schema de un candidato (y su DDL para guardar como schema.sql).
    async fn read_candidate(
        &self,
        repo: &std::path::Path,
        commit: &str,
        c: &Candidate,
    ) -> Result<(myfactory_dbschema::Parsed, String)> {
        let mut text = String::new();
        for f in &c.files {
            let content = read(repo, commit, f).await?.unwrap_or_default();
            text.push_str(&content);
            text.push('\n');
            if text.len() > MAX_SCHEMA_BYTES {
                return Err(invalid(format!(
                    "{} supera {} MiB",
                    c.path,
                    MAX_SCHEMA_BYTES / 1024 / 1024
                )));
            }
        }
        Ok(match c.kind {
            "prisma" => {
                let p = myfactory_dbschema::from_prisma(&text);
                let ddl = myfactory_dbschema::schema_ddl(&p.schema, &c.path);
                (p, ddl)
            }
            "migrations" => {
                let p = myfactory_dbschema::parse(&text);
                let ddl = myfactory_dbschema::schema_ddl(
                    &p.schema,
                    &format!("{} ({} migraciones)", c.path, c.files.len()),
                );
                (p, ddl)
            }
            _ => {
                let p = myfactory_dbschema::parse(&text);
                (p, text)
            }
        })
    }

    async fn legacy_candidates(
        &self,
        repo: &std::path::Path,
        commit: &str,
    ) -> Result<Vec<Candidate>> {
        let entries = git::ls_tree(repo, commit, crate::workspace::LEGACY_DIR, true)
            .await?
            .unwrap_or_default();
        let paths: Vec<String> = entries
            .into_iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.path)
            .collect();
        Ok(candidates(&paths))
    }

    pub async fn detect_legacy(
        &self,
        req: DetectLegacyDatabasesRequest,
    ) -> Result<DetectLegacyDatabasesResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let mut out = Vec::new();
        // Como mucho 100: un legacy grande puede tener muchos .sql sueltos.
        for c in self
            .legacy_candidates(&repo, &main)
            .await?
            .into_iter()
            .take(100)
        {
            let Ok((p, _)) = self.read_candidate(&repo, &main, &c).await else {
                continue;
            };
            if p.schema.tables.is_empty() {
                continue;
            }
            let mut warnings = p.warnings.clone();
            for i in p.ignored.iter().filter(|i| i.unparsed) {
                warnings.push(format!(
                    "{} × {} sin entender ({})",
                    i.kind, i.count, i.sample
                ));
            }
            out.push(LegacyDatabase {
                kind: c.kind.to_owned(),
                suggested_name: suggested(&c.path),
                path: c.path,
                tables: p.schema.tables.len() as i32,
                files: c.files.len() as i32,
                warnings,
            });
        }
        Ok(DetectLegacyDatabasesResponse { databases: out })
    }

    pub async fn import_legacy(&self, req: ImportLegacyDatabaseRequest) -> Result<Database> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let c = self
            .legacy_candidates(&repo, &main)
            .await?
            .into_iter()
            .find(|c| c.kind == req.kind && c.path == req.path)
            .ok_or_else(|| {
                not_found(format!(
                    "no hay una base de datos {} en {}",
                    req.kind, req.path
                ))
            })?;
        let (_, ddl) = self.read_candidate(&repo, &main, &c).await?;
        self.import(ImportDatabaseSchemaRequest {
            project_id: req.project_id,
            name: req.name,
            sql: ddl.into_bytes(),
            source: "legacy".into(),
            requested_by: req.requested_by,
        })
        .await
    }
}

impl Databases {
    pub async fn connect(&self, req: ConnectDatabaseRequest) -> Result<Database> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        load(&self.ctx.pool, project_id).await?;
        let name = validate_name(&req.name)?;
        let url = req.url.trim();
        if !(url.starts_with("postgres://") || url.starts_with("postgresql://")) {
            return Err(invalid(
                "la URL debe ser de PostgreSQL: postgres://usuario:clave@host:5432/bd",
            ));
        }
        let ddl = myfactory_dbschema::introspect::introspect(url)
            .await
            .map_err(|e| {
                Error::FailedPrecondition(format!("no se pudo leer la base de datos: {e}"))
            })?;
        self.import(ImportDatabaseSchemaRequest {
            project_id: req.project_id,
            name,
            sql: ddl.into_bytes(),
            source: "connection".into(),
            requested_by: req.requested_by,
        })
        .await
    }
}

/// Un commit que cambia el schema de una base de datos (ver
/// [`Databases::commit_schema`]).
struct SchemaCommit<'a> {
    project_id: Uuid,
    name: &'a str,
    source: &'a str,
    tables: i32,
    /// Si se da, el `schema_commit` que debe tener aún la base de datos.
    base_commit: Option<&'a str>,
    ops: Vec<git::TreeOp>,
    /// Los ficheros que cambian (para el grafo).
    paths: Vec<String>,
    message: String,
    /// Acción y resumen del paso en tracking.
    action: &'static str,
    summary: String,
}

impl Databases {
    /// Escribe `ops` en un commit sobre main y actualiza la fila de la base de
    /// datos. Si el schema cambia, el reparto aprobado deja de valer.
    async fn commit_schema(&self, c: SchemaCommit<'_>) -> Result<Row_> {
        let mut tx = lock::project(&self.ctx.pool, c.project_id).await?;
        if let Some(base) = c.base_commit {
            let current = load_db(&mut *tx, c.project_id, c.name).await?;
            if current.schema_commit != base {
                return Err(Error::FailedPrecondition(format!(
                    "el schema de {} ha cambiado desde que lo abriste (ahora {}): recarga y vuelve a hacer los cambios",
                    c.name,
                    short_commit(&current.schema_commit)
                )));
            }
        }
        let project = load(&mut *tx, c.project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let commit = self
            .modules()
            .commit_ops(&repo, &main, &c.ops, &c.message)
            .await?;
        let changed = commit != main;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO databases (project_id, name, source, tables, schema_commit) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (project_id, name) DO UPDATE SET source = EXCLUDED.source, \
               tables = EXCLUDED.tables, schema_commit = EXCLUDED.schema_commit, \
               split_commit = CASE WHEN $6 THEN '' ELSE databases.split_commit END, \
               approved_by = CASE WHEN $6 THEN '' ELSE databases.approved_by END, \
               approved_at = CASE WHEN $6 THEN NULL ELSE databases.approved_at END, \
               dump_bytes = 0, updated_at = now() \
             RETURNING {COLUMNS}"
        )))
        .bind(c.project_id)
        .bind(c.name)
        .bind(c.source)
        .bind(c.tables)
        .bind(&commit)
        .bind(changed)
        .fetch_one(&mut *tx)
        .await?;
        let row = Row_::from_row(&row)?;
        tx.commit().await?;

        let mut step = tracker::step(
            &c.project_id.to_string(),
            c.action,
            StepStatus::Succeeded,
            c.summary,
        );
        step.commit = commit.clone();
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        if changed {
            sync_graph(&self.ctx, &project, &main, &commit, &c.paths).await;
        }
        Ok(row)
    }
}

fn short_commit(c: &str) -> &str {
    c.get(..8).unwrap_or(c)
}

/// Las reglas de un módulo en `commit` y su IR, si bajan.
async fn module_input(
    repo: &std::path::Path,
    commit: &str,
    module: String,
) -> Result<crate::splitcheck::ModuleInput> {
    let files = modules::Modules::read_rules(repo, commit, &module).await?;
    let (set, issues) = myfactory_rules::RuleSet::parse(&files);
    let ir = if issues.is_empty() && set.vocabulary.is_some() {
        myfactory_ir::lower(&module, &set).ok()
    } else {
        None
    };
    Ok(crate::splitcheck::ModuleInput {
        module,
        vocabulary: set.vocabulary,
        ir,
    })
}

#[tonic::async_trait]
impl DatabaseService for Databases {
    async fn import_database_schema(
        &self,
        r: Request<ImportDatabaseSchemaRequest>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(self.import(r.into_inner()).await?))
    }

    async fn import_database_dump(
        &self,
        r: Request<tonic::Streaming<DatabaseDumpChunk>>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(self.import_dump(r.into_inner()).await?))
    }

    type GetDatabaseDumpStream = std::pin::Pin<
        Box<dyn tokio_stream::Stream<Item = std::result::Result<DatabaseDumpChunk, Status>> + Send>,
    >;

    async fn get_database_dump(
        &self,
        r: Request<GetDatabaseDumpRequest>,
    ) -> std::result::Result<Response<Self::GetDatabaseDumpStream>, Status> {
        let rx = self.get_dump(r.into_inner()).await?;
        Ok(Response::new(Box::pin(
            tokio_stream::wrappers::ReceiverStream::new(rx),
        )))
    }

    async fn list_databases(
        &self,
        r: Request<ListDatabasesRequest>,
    ) -> std::result::Result<Response<ListDatabasesResponse>, Status> {
        Ok(Response::new(self.list(r.into_inner()).await?))
    }

    async fn get_database(
        &self,
        r: Request<GetDatabaseRequest>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(self.get(r.into_inner()).await?))
    }

    async fn save_database_split(
        &self,
        r: Request<SaveDatabaseSplitRequest>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(self.save_split(r.into_inner()).await?))
    }

    async fn save_database_link(
        &self,
        r: Request<SaveDatabaseLinkRequest>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(self.save_link(r.into_inner()).await?))
    }

    async fn write_database_migration(
        &self,
        r: Request<WriteDatabaseMigrationRequest>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(self.write_migration(r.into_inner()).await?))
    }

    async fn verify_database_split(
        &self,
        r: Request<VerifyDatabaseSplitRequest>,
    ) -> std::result::Result<Response<VerifyDatabaseSplitResponse>, Status> {
        Ok(Response::new(self.verify_split(r.into_inner()).await?))
    }

    async fn link_module_tables(
        &self,
        r: Request<LinkModuleTablesRequest>,
    ) -> std::result::Result<Response<LinkModuleTablesResponse>, Status> {
        Ok(Response::new(self.link_tables(r.into_inner()).await?))
    }

    async fn compare_databases(
        &self,
        r: Request<CompareDatabasesRequest>,
    ) -> std::result::Result<Response<CompareDatabasesResponse>, Status> {
        Ok(Response::new(self.compare(r.into_inner()).await?))
    }

    async fn get_database_schema(
        &self,
        r: Request<GetDatabaseRequest>,
    ) -> std::result::Result<Response<DatabaseSchema>, Status> {
        Ok(Response::new(self.get_schema(r.into_inner()).await?))
    }

    async fn plan_database_schema(
        &self,
        r: Request<PlanDatabaseSchemaRequest>,
    ) -> std::result::Result<Response<DatabaseSchemaPlan>, Status> {
        Ok(Response::new(self.plan_schema(r.into_inner()).await?))
    }

    async fn save_database_schema(
        &self,
        r: Request<SaveDatabaseSchemaRequest>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(self.save_schema(r.into_inner()).await?))
    }

    async fn detect_legacy_databases(
        &self,
        r: Request<DetectLegacyDatabasesRequest>,
    ) -> std::result::Result<Response<DetectLegacyDatabasesResponse>, Status> {
        Ok(Response::new(self.detect_legacy(r.into_inner()).await?))
    }

    async fn import_legacy_database(
        &self,
        r: Request<ImportLegacyDatabaseRequest>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(self.import_legacy(r.into_inner()).await?))
    }

    async fn list_connectors(
        &self,
        r: Request<ListConnectorsRequest>,
    ) -> std::result::Result<Response<ListConnectorsResponse>, Status> {
        Ok(Response::new(self.list_connectors(r.into_inner()).await?))
    }

    async fn save_connector(
        &self,
        r: Request<SaveConnectorRequest>,
    ) -> std::result::Result<Response<Connector>, Status> {
        Ok(Response::new(self.save_connector(r.into_inner()).await?))
    }

    async fn delete_connector(
        &self,
        r: Request<ConnectorRequest>,
    ) -> std::result::Result<Response<DeleteConnectorResponse>, Status> {
        self.delete_connector(r.into_inner()).await?;
        Ok(Response::new(DeleteConnectorResponse {}))
    }

    async fn test_connector(
        &self,
        r: Request<ConnectorRequest>,
    ) -> std::result::Result<Response<Connector>, Status> {
        Ok(Response::new(self.test_connector(r.into_inner()).await?))
    }

    async fn refresh_connector(
        &self,
        r: Request<ConnectorRequest>,
    ) -> std::result::Result<Response<Connector>, Status> {
        Ok(Response::new(self.refresh_connector(r.into_inner()).await?))
    }

    async fn snapshot_connector(
        &self,
        r: Request<ConnectorRequest>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(
            self.snapshot_connector(r.into_inner()).await?,
        ))
    }

    async fn get_module_migration(
        &self,
        r: Request<GetModuleMigrationRequest>,
    ) -> std::result::Result<Response<ModuleMigration>, Status> {
        Ok(Response::new(self.module_migration(r.into_inner()).await?))
    }

    async fn save_module_links(
        &self,
        r: Request<SaveModuleLinksRequest>,
    ) -> std::result::Result<Response<ModuleMigration>, Status> {
        Ok(Response::new(self.save_module_links(r.into_inner()).await?))
    }

    async fn get_service_data(
        &self,
        r: Request<GetServiceDataRequest>,
    ) -> std::result::Result<Response<ServiceData>, Status> {
        Ok(Response::new(self.service_data(r.into_inner()).await?))
    }

    async fn get_service_rows(
        &self,
        r: Request<GetServiceRowsRequest>,
    ) -> std::result::Result<Response<ServiceRows>, Status> {
        Ok(Response::new(self.service_rows(r.into_inner()).await?))
    }

    async fn migrate_service(
        &self,
        r: Request<MigrateServiceRequest>,
    ) -> std::result::Result<Response<MigrateServiceResponse>, Status> {
        Ok(Response::new(self.migrate_service(r.into_inner()).await?))
    }

    async fn connect_database(
        &self,
        r: Request<ConnectDatabaseRequest>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(self.connect(r.into_inner()).await?))
    }

    async fn approve_database_split(
        &self,
        r: Request<ApproveDatabaseSplitRequest>,
    ) -> std::result::Result<Response<Database>, Status> {
        Ok(Response::new(self.approve_split(r.into_inner()).await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_completes_the_vocabulary_for_the_migration() {
        let legacy = myfactory_dbschema::parse(
            "CREATE TABLE public.tbl_ped (id bigint PRIMARY KEY, importe numeric);
             CREATE TABLE public.users (id bigint PRIMARY KEY, email text);",
        )
        .schema;
        let tr = serde_json::json!([{"file": "legacy/x", "line": 1}]);
        // El vocabulario no dice de qué tabla sale el pedido.
        let vocabulary = serde_json::json!({"version": "rules/v1", "terms": [
            {"id": "order", "name": "Pedido", "attributes": [
                {"id": "amount", "type": "decimal"}
            ], "trace": tr, "confidence": "high", "status": "extracted"}
        ]});
        let files = std::collections::BTreeMap::from([(
            "vocabulary.json".to_owned(),
            vocabulary.to_string(),
        )]);
        let (set, issues) = myfactory_rules::RuleSet::parse(&files);
        assert!(issues.is_empty(), "{issues:?}");
        let ir = myfactory_ir::lower("tienda", &set).unwrap();
        let mut vocab = set.vocabulary.clone().unwrap();
        let before = myfactory_codegen_rust::migration::migration_sql(&ir, &vocab, &legacy, "");
        assert!(before.mapped.is_empty(), "{before:?}");

        let target = link_target("tienda", Some(&vocab));
        assert_eq!(target.terms[0].attributes[0].value_type, "decimal");
        let link = myfactory_dbschema::Link {
            version: "2".into(),
            tables: vec![myfactory_dbschema::TableLink {
                legacy_db: String::new(),
                legacy_table: "public.tbl_ped".into(),
                module: "tienda".into(),
                term: "order".into(),
                by: "ia".into(),
                confidence: myfactory_dbschema::Confidence::High,
                reason: String::new(),
                columns: vec![myfactory_dbschema::ColumnLink {
                    legacy_column: "importe".into(),
                    attribute: "amount".into(),
                    by: "ia".into(),
                    reason: String::new(),
                }],
            }],
            unlinked: vec![],
        };
        assert!(myfactory_dbschema::link::check(&link, &legacy, &[target]).is_empty());
        // De otro módulo: no se aplica.
        assert!(apply_link(&mut vocab, &link, "otro").is_empty());
        assert!(apply_link(&mut vocab, &link, "tienda").is_empty());
        let after = myfactory_codegen_rust::migration::migration_sql(&ir, &vocab, &legacy, "");
        assert_eq!(after.mapped.len(), 1, "{after:?}");
        assert!(after.sql.contains("l.\"importe\""), "{}", after.sql);
        assert!(
            after.sql.contains("FROM \"legacy\".\"tbl_ped\""),
            "{}",
            after.sql
        );
        // Las reglas se volvieron a extraer y el término se llama de otra
        // forma: el enlace no se aplica, y lo dice.
        let mut renamed = link.clone();
        renamed.tables[0].term = "pedido".into();
        let missing = apply_link(&mut vocab, &renamed, "tienda");
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert!(
            missing[0].contains("término pedido, que no está en el vocabulario de tienda"),
            "{missing:?}"
        );
        assert!(missing[0].contains("se migra a order"), "{missing:?}");
    }

    #[test]
    fn groups_legacy_files() {
        let paths: Vec<String> = [
            "legacy/maia-db/prisma/schema.prisma",
            "legacy/maia-db/prisma/migrations/20260101_init/migration.sql",
            "legacy/maia-db/prisma/migrations/20260102_more/migration.sql",
            "legacy/shop/db/migrations/V10__c.sql",
            "legacy/shop/db/migrations/V2__b.sql",
            "legacy/shop/db/migrations/V1__a.sql",
            "legacy/shop/db/migrations/U1__a.sql",
            "legacy/shop/dump.sql",
            "legacy/web/node_modules/x/schema.prisma",
            "legacy/multi/prisma/schema/a.prisma",
            "legacy/multi/prisma/schema/b.prisma",
            "otro/schema.sql",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let c = candidates(&paths);
        let find =
            |kind: &str, path: &str| c.iter().find(|x| x.kind == kind && x.path == path).cloned();
        assert_eq!(
            find("prisma", "legacy/maia-db/prisma/schema.prisma")
                .unwrap()
                .files
                .len(),
            1
        );
        assert_eq!(
            find("prisma", "legacy/multi/prisma/schema")
                .unwrap()
                .files
                .len(),
            2
        );
        assert_eq!(
            find("migrations", "legacy/maia-db/prisma/migrations")
                .unwrap()
                .files
                .len(),
            2
        );
        let flyway = find("migrations", "legacy/shop/db/migrations").unwrap();
        assert_eq!(
            flyway.files,
            [
                "legacy/shop/db/migrations/V1__a.sql",
                "legacy/shop/db/migrations/V2__b.sql",
                "legacy/shop/db/migrations/V10__c.sql"
            ]
        );
        assert!(find("sql", "legacy/shop/dump.sql").is_some());
        assert_eq!(c.len(), 5, "{c:#?}");
        assert_eq!(suggested("legacy/maia-db/prisma/schema.prisma"), "maia-db");
        assert_eq!(suggested("legacy/2024_app/x.sql"), "db-2024-app");
    }
}
