//! Data: las tablas de la base de datos de cada servicio, leídas en vivo
//! (solo lectura), por entorno:
//! - `develop` (por defecto): la que dejó la última validación en el
//!   sandbox (myfactory-validation).
//! - `production`: con conector de servicio, la lee memory con él; sin él,
//!   ship lee la del módulo desplegado por SSH.
//!
//! Migrar (`POST .../migration/{módulo}/migrate`) escribe en esa misma base
//! de datos, por el mismo camino: la copia con datos de cada BD legacy y su
//! script de main (`databases/<bd>/migration/<módulo>.sql`). En develop,
//! antes se comprueba (`GET .../migration/{módulo}/check`) que la base de
//! datos tiene las tablas y columnas del vocabulario: si no, el script
//! fallaría a medias, y se dice por qué va por detrás.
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

/// Si la base de datos de develop de un servicio está al día con su
/// vocabulario, y si no, por qué.
#[derive(Serialize, ToSchema)]
pub struct MigrationCheck {
    pub module: String,
    pub module_id: String,
    /// `ok`, `behind` (le faltan tablas o columnas: migrar fallaría) o
    /// `types` (todo está, pero alguna columna tiene otro tipo).
    pub status: String,
    /// Por qué va por detrás: `rules_unapproved` (hay que aprobar las
    /// reglas), `code_stale` (el código es anterior a las reglas: hay que
    /// regenerarlo y validar) o `db_stale` (el código está al día, pero la
    /// base de datos es de una validación anterior: hay que validar). Vacío
    /// si `ok`.
    pub cause: String,
    /// Lo mismo, en una frase.
    pub message: String,
    /// `{missing_tables, missing_columns: [{table, column, data_type}],
    /// type_mismatches: [{table, column, expected, actual}]}`.
    #[schema(value_type = Object)]
    pub drift: Value,
    /// De qué base de datos es (la de qué validación).
    pub source: String,
}

async fn module_by_name(s: &AppState, project_id: &str, name: &str) -> ApiResult<mem::Module> {
    s.modules
        .clone()
        .list_modules(mem::ListModulesRequest {
            project_id: project_id.to_owned(),
        })
        .await?
        .into_inner()
        .modules
        .into_iter()
        .find(|m| m.name == name)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("no hay módulo {name}")))
}

/// El `src/generated/schema.sql` del módulo en main, si está.
async fn generated_schema(s: &AppState, m: &mem::Module) -> ApiResult<Option<String>> {
    let path = format!("{}/src/generated/schema.sql", m.path);
    let read = s
        .workspace
        .clone()
        .read_files(mem::ReadFilesRequest {
            project_id: m.project_id.clone(),
            commit: String::new(),
            paths: vec![path.clone()],
        })
        .await;
    match read {
        Ok(r) => Ok(r
            .into_inner()
            .files
            .into_iter()
            .find(|f| f.path == path && !f.truncated)
            .map(|f| String::from_utf8_lossy(&f.content).into_owned())),
        Err(e) if e.code() == tonic::Code::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Compara la base de datos de develop de `module` con su vocabulario de
/// main y, si va por detrás, mira por qué: reglas sin aprobar, código
/// anterior a las reglas (su `schema.sql` no es el que sale de ellas) o una
/// base de datos de una validación anterior. Determinista: no cambia nada.
async fn check(s: &AppState, project_id: &str, module: &str) -> ApiResult<MigrationCheck> {
    use myfactory_codegen_rust::drift::drift;
    let m = module_by_name(s, project_id, module).await?;
    let (_, files) = super::modules::read_rules_files(s, &m).await?;
    let (mut set, _) = myfactory_rules::RuleSet::parse(&files);
    if m.kind() == mem::ModuleKind::Api {
        set = set.selected();
    }
    let Some(vocabulary) = set.vocabulary.clone() else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("{module} no tiene vocabulario: no hay tablas que comprobar"),
        ));
    };
    let dev = s
        .validation
        .clone()
        .get_dev_schema(val::GetServiceDataRequest {
            project_id: project_id.to_owned(),
            module: module.to_owned(),
        })
        .await?
        .into_inner();
    let live: myfactory_dbschema::Schema = serde_json::from_str(&dev.schema_json)
        .map_err(|e| anyhow::anyhow!("el schema de develop no se entiende: {e}"))?;
    let d = drift(module, &vocabulary, &live);

    let status = if d.behind() {
        "behind"
    } else if !d.type_mismatches.is_empty() {
        "types"
    } else {
        "ok"
    };
    let (cause, why) = if status == "ok" {
        ("", String::new())
    } else if m.rules_commit.is_empty() {
        (
            "rules_unapproved",
            "sus reglas cambiaron y no están aprobadas: apruébalas, regenera su código y valida"
                .to_owned(),
        )
    } else {
        let expected = myfactory_ir::lower(module, &set)
            .ok()
            .map(|ir| myfactory_codegen_rust::pg_schema_sql(&ir));
        let current = generated_schema(s, &m).await?;
        if expected.is_some() && expected != current {
            (
                "code_stale",
                "su código es anterior a sus reglas: hay que regenerarlo y validar".to_owned(),
            )
        } else {
            (
                "db_stale",
                "su código está al día, pero la base de datos es de una validación anterior: \
                 hay que validar otra vez"
                    .to_owned(),
            )
        }
    };
    let message = match status {
        "ok" => format!("la base de datos de develop de {module} está al día con su vocabulario"),
        "types" => format!(
            "en la base de datos de develop de {module}, {} columnas tienen otro tipo que en el \
             vocabulario ({}); validar no lo cambia: {why}",
            d.type_mismatches.len(),
            d.type_mismatches
                .iter()
                .map(|t| format!(
                    "{}.{}: {} en vez de {}",
                    t.table, t.column, t.actual, t.expected
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => {
            let mut missing: Vec<String> = d
                .missing_tables
                .iter()
                .map(|t| format!("tabla {t}"))
                .collect();
            missing.extend(
                d.missing_columns
                    .iter()
                    .map(|c| format!("{}.{}", c.table, c.column)),
            );
            format!(
                "a la base de datos de develop de {module} {} ({}): {why}",
                if missing.len() == 1 {
                    "le falta 1 cosa".to_owned()
                } else {
                    format!("le faltan {} cosas", missing.len())
                },
                missing.join(", ")
            )
        }
    };
    Ok(MigrationCheck {
        module: module.to_owned(),
        module_id: m.id,
        status: status.to_owned(),
        cause: cause.to_owned(),
        message,
        drift: serde_json::to_value(&d).map_err(anyhow::Error::from)?,
        source: dev.source,
    })
}

/// Comprueba la base de datos de develop de un servicio antes de migrar:
/// si tiene las tablas y columnas de su vocabulario y, si no, por qué.
#[utoipa::path(get, path = "/api/projects/{project_id}/migration/{module}/check", tag = TAG,
    responses((status = 200, body = MigrationCheck), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn check_migration(
    State(s): State<AppState>,
    Path((project_id, module)): Path<(String, String)>,
) -> ApiResult<Json<MigrationCheck>> {
    Ok(Json(check(&s, &project_id, module.trim()).await?))
}

/// El término de cada tabla legacy según el enlace del módulo:
/// `(bd, esquema.tabla)` → término.
type LinkNames = std::collections::BTreeMap<(String, String), String>;

/// Los scripts de migración de `module` en main, uno por BD legacy, con sus
/// recuentos, y el término de cada tabla legacy según su enlace.
async fn sources(
    s: &AppState,
    project_id: &str,
    module: &str,
) -> ApiResult<(Vec<myfactory_dbschema::migrate::Source>, LinkNames)> {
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
    let names: LinkNames = {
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
            .filter_map(|t| {
                let db = t["legacy_db"].as_str().filter(|d| !d.is_empty())?;
                Some((
                    (db.to_owned(), t["legacy_table"].as_str()?.to_owned()),
                    t["term"].as_str()?.to_owned(),
                ))
            })
            .collect()
    };
    let linked: std::collections::BTreeSet<String> =
        names.keys().map(|(db, _)| db.clone()).collect();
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
    Ok((out, names))
}

/// Las tablas legacy que el script copia a un término que no es el del
/// enlace: el script se generó con unas reglas que le cambiaron el nombre
/// (se volvieron a extraer), y la tabla del servicio que espera no es la
/// que el enlace conectó. `None` si todo cuadra.
fn renamed_terms(
    module: &str,
    sources: &[myfactory_dbschema::migrate::Source],
    names: &LinkNames,
) -> Option<String> {
    let mut found = Vec::new();
    for src in sources {
        for c in &src.checks {
            if let Some(term) = names.get(&(src.database.clone(), c.legacy_table.clone()))
                && *term != c.term
            {
                found.push(format!(
                    "{} de {}: el enlace la conectó con {module}.{term} y el script la copia a {module}.{}",
                    c.legacy_table, src.database, c.term
                ));
            }
        }
    }
    if found.is_empty() {
        return None;
    }
    Some(format!(
        "La migración de {module} no usa los nombres del enlace ({}). Las reglas de {module} se \
         volvieron a extraer y le cambiaron el nombre al término. Vuelve a extraer sus reglas \
         (conservan el nombre del enlace), regenera su código y genera otra vez la migración",
        found.join("; ")
    ))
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
    // En develop, una base de datos sin las tablas o columnas del
    // vocabulario haría fallar el script a medias: se dice antes y por qué.
    // Si no se puede comprobar, se migra como siempre.
    if q.env == Env::Develop
        && let Ok(c) = check(&s, &project_id, &module).await
        && c.status == "behind"
    {
        return Err(ApiError::new(StatusCode::CONFLICT, c.message));
    }
    let skip = csv(&q.skip);
    let drop = csv(&q.drop);
    let (sources, names) = sources(&s, &project_id, &module).await?;
    let sources: Vec<_> = sources
        .into_iter()
        .map(|src| src.without(&skip).dropping(&drop))
        .collect();
    // Antes de cargar nada: si el script copia una tabla legacy a otro
    // término que el del enlace, fallaría (o la dejaría en otra tabla).
    if let Some(message) = renamed_terms(&module, &sources, &names) {
        return Err(ApiError::new(StatusCode::CONFLICT, message));
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use myfactory_dbschema::migrate::{Check, Source};

    fn source(term: &str) -> Source {
        Source {
            database: "maia".into(),
            sql: String::new(),
            checks: vec![Check {
                term: term.into(),
                legacy_table: "public.booking_reschedule_history".into(),
                query: String::new(),
            }],
            skipped: Vec::new(),
            refs: Vec::new(),
            drop: Vec::new(),
        }
    }

    #[test]
    fn a_script_with_another_name_than_the_link_is_stopped() {
        let names: LinkNames = [(
            (
                "maia".to_owned(),
                "public.booking_reschedule_history".to_owned(),
            ),
            "booking_reschedule".to_owned(),
        )]
        .into();
        let m = renamed_terms("booking", &[source("booking_reschedule_history")], &names)
            .expect("no cuadra");
        assert!(
            m.contains("el enlace la conectó con booking.booking_reschedule y el script la copia a booking.booking_reschedule_history"),
            "{m}"
        );
        assert_eq!(
            renamed_terms("booking", &[source("booking_reschedule")], &names),
            None
        );
        // Una tabla sin enlace (o de otra BD) no se compara.
        assert_eq!(
            renamed_terms("booking", &[source("x")], &LinkNames::new()),
            None
        );
    }
}
