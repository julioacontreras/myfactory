//! Módulos del proyecto: cada uno tiene su nombre, su tipo, su carpeta y su
//! plan. Se crean a mano o a partir de los que propone un análisis; en los
//! dos casos el nombre lo pone una persona.

use axum::Json;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use myfactory_proto::analyzer::v1 as an;
use myfactory_proto::code::v1 as code;
use myfactory_proto::memory::v1 as mem;
use myfactory_rpc::json::{json_to_struct, struct_to_json};

use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::models::{
    JsonObject, Module, ModuleEndpoint, ModuleEndpoints, ModuleEndpointsIn, ModuleEndpointsSaved,
    ModuleList, ModulePatch, ModuleRename, ModuleRules, ModuleRulesIn, ModuleRulesSaved, ModulesIn,
    RulesExtraction, kind_to_proto,
};
use crate::routes::databases::{
    DatabaseSchema, DatabaseSchemaPlan, SchemaEditIn, SchemaSaveIn, bad_json, renames_json,
};
use crate::state::AppState;

const TAG: &str = "modules";
const USER: &str = "usuario";

/// Módulos del proyecto, por orden de creación.
#[utoipa::path(get, path = "/api/projects/{project_id}/modules", tag = TAG,
    responses((status = 200, body = ModuleList), (status = 404, body = ErrorBody)))]
pub async fn list_modules(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<ModuleList>> {
    let r = s
        .modules
        .clone()
        .list_modules(mem::ListModulesRequest { project_id })
        .await?
        .into_inner();
    // El estado de cada uno, por su última extracción de reglas (a la vez).
    let modules = futures_util::future::join_all(r.modules.into_iter().map(|m| {
        let s = s.clone();
        async move {
            // Uno importado no tiene reglas: no hay nada que preguntar.
            if m.imported {
                let mut out: Module = m.into();
                out.status = Some("imported");
                return out;
            }
            let last = s
                .analyzer
                .clone()
                .list_rules_extractions(an::ListRulesExtractionsRequest {
                    module_id: m.id.clone(),
                    page_size: 1,
                })
                .await
                .ok()
                .and_then(|r| r.into_inner().extractions.into_iter().next());
            let mut out: Module = m.into();
            // Si el analizador no responde, sin estado (mejor que uno falso).
            let Some(e) = last.as_ref() else {
                out.status = Some("new");
                return out;
            };
            out.status = Some(crate::models::module_status(Some(e)));
            out.status_detail = match e.status() {
                an::RulesExtractionStatus::Queued => Some("Queued".into()),
                an::RulesExtractionStatus::Running => current_step(&s, &e.id).await,
                an::RulesExtractionStatus::Failed | an::RulesExtractionStatus::Blocked => {
                    e.error.lines().next().map(str::to_owned)
                }
                _ => None,
            };
            out
        }
    }))
    .await;
    Ok(Json(ModuleList {
        modules,
        commit: None,
    }))
}

/// El último paso de una extracción en marcha (`Reglas: operaciones`).
async fn current_step(s: &AppState, job_id: &str) -> Option<String> {
    let steps = s
        .tracking
        .clone()
        .list_steps(myfactory_proto::tracking::v1::ListStepsRequest {
            job_id: job_id.to_owned(),
            page_size: 30,
            ..Default::default()
        })
        .await
        .ok()?
        .into_inner()
        .steps;
    steps
        .iter()
        .find(|st| st.action == "rules.progress" || st.action == "rules.start")
        .map(|st| st.message.clone())
}

/// Crea uno o varios módulos en un solo commit.
///
/// - A mano: nombre, tipo y su plan (lo escribe la persona con la plantilla
///   de su tipo); la carpeta empieza vacía y sus reglas salen del plan.
/// - Desde un análisis (`analysis_id`): cada módulo indica el `source_path`
///   de la propuesta que confirma. Su carpeta también empieza vacía (el
///   código legacy no se copia); sus reglas salen del legacy, y su plan, si
///   lo tiene, son instrucciones para esa extracción.
///
/// - Importado (`imported`, desde un análisis): su carpeta empieza con una
///   copia del código de `source_path` y se queda con él. No tiene reglas.
///
/// Después se encola la escritura de las reglas de cada uno (salvo los
/// importados) en myfactory-analyzer: así un módulo nuevo y uno migrado
/// llegan al mismo punto, reglas que se revisan y aprueban antes de generar.
/// Y a todos se les prepara el Docker.
#[utoipa::path(post, path = "/api/projects/{project_id}/modules", tag = TAG,
    request_body = ModulesIn,
    responses((status = 201, body = ModuleList), (status = 400, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn create_modules(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<ModulesIn>,
) -> ApiResult<(StatusCode, Json<ModuleList>)> {
    // Propuestas del análisis, por carpeta de origen.
    let analysis_id = body.analysis_id.clone().unwrap_or_default();
    let mut proposals = Vec::new();
    if !analysis_id.is_empty() {
        let a = s
            .analyzer
            .clone()
            .get_analysis(an::GetAnalysisRequest {
                analysis_id: analysis_id.clone(),
            })
            .await?
            .into_inner();
        if a.project_id != project_id {
            return Err(ApiError::bad_request("the analysis does not belong to this project"));
        }
        let result = a.result.as_ref().map(struct_to_json).unwrap_or_default();
        proposals = result["proposed_modules"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if proposals.is_empty() {
            return Err(ApiError::bad_request(
                "the analysis has not finished or proposes no modules",
            ));
        }
    }

    let mut modules = Vec::with_capacity(body.modules.len());
    for m in body.modules {
        let kind = kind_to_proto(&m.kind)
            .ok_or_else(|| ApiError::bad_request("kind must be frontend, api or service"))?;
        let mut new = mem::NewModule {
            name: m.name,
            kind: kind as i32,
            plan_markdown: m.plan_markdown.unwrap_or_default(),
            from_project_plan: m.from_project_plan,
            imported: m.imported,
            ..Default::default()
        };
        let source = m.source_path.unwrap_or_default();
        if new.imported && (source.is_empty() || analysis_id.is_empty()) {
            return Err(ApiError::bad_request(
                "importing a module needs the source_path and the analysis_id of its proposal",
            ));
        }
        if !source.is_empty() {
            if analysis_id.is_empty() {
                // Solo el plan anterior a los módulos puede partir de legacy/ sin análisis.
                if !new.from_project_plan {
                    return Err(ApiError::bad_request(
                        "source_path needs the analysis_id that proposed the module",
                    ));
                }
            } else {
                let p = proposals
                    .iter()
                    .find(|p| p["source_path"] == source.as_str())
                    .ok_or_else(|| {
                        ApiError::bad_request(format!("the analysis does not propose {source}"))
                    })?;
                new.analysis = json_to_struct(&p["analysis"]);
                new.analysis_id = analysis_id.clone();
            }
            new.source_path = source;
        }
        modules.push(new);
    }

    let r = s
        .modules
        .clone()
        .create_modules(mem::CreateModulesRequest {
            project_id: project_id.clone(),
            modules,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();

    // Todo módulo se escribe desde sus reglas: se encola su escritura (del
    // legacy o del plan). Si no se puede, el módulo ya está creado y se puede
    // pedir después desde su página.
    for m in r.modules.iter().filter(|m| has_rules_source(m)) {
        queue_rules(&s, m).await;
    }
    // Y su Docker: Dockerfile y compose con el stack de su tipo (se rehacen al
    // generar su código), y el compose del proyecto al día. Si ship no
    // responde, se pide después desde la página del módulo o desde Ship.
    if let Some(first) = r.modules.first() {
        let one = r.modules.len() == 1;
        if let Err(e) = s
            .ship
            .clone()
            .start_ship(myfactory_proto::ship::v1::StartShipRequest {
                project_id: first.project_id.clone(),
                requested_by: USER.into(),
                // Uno: solo el suyo; varios: todos los del proyecto.
                module_id: if one { first.id.clone() } else { String::new() },
            })
            .await
        {
            tracing::warn!(error = %e.message(), "could not request the Docker setup of the new modules");
        }
    }
    Ok((
        StatusCode::CREATED,
        Json(ModuleList {
            modules: r.modules.into_iter().map(Into::into).collect(),
            commit: Some(r.commit),
        }),
    ))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
pub struct ModuleImportQuery {
    /// Nombre del módulo (minúsculas, números y guiones; no puede ser
    /// `legacy`). Es también su carpeta.
    name: String,
    /// frontend, api o service.
    kind: String,
}

/// Importa un módulo tal cual, sin legacy ni migración: el zip (campo `file`)
/// es su código y va directo a `<nombre>/`, en un commit que crea el módulo
/// (`imported`). No tiene reglas ni se genera. Después se analiza su carpeta
/// (el resumen queda en el módulo) y se prepara su Docker.
#[utoipa::path(post, path = "/api/projects/{project_id}/modules/import", tag = TAG,
    params(ModuleImportQuery),
    request_body(content = crate::routes::workspace::ImportForm, content_type = "multipart/form-data"),
    responses((status = 201, body = ModuleList), (status = 400, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn import_module(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<ModuleImportQuery>,
    form: Multipart,
) -> ApiResult<(StatusCode, Json<ModuleList>)> {
    let kind = kind_to_proto(&q.kind)
        .ok_or_else(|| ApiError::bad_request("kind must be frontend, api or service"))?;
    if q.name.trim().is_empty() {
        return Err(ApiError::bad_request("name is required"));
    }
    let r = crate::routes::workspace::send_zip(
        &s,
        form,
        mem::ImportZipMetadata {
            project_id: project_id.clone(),
            module_name: q.name,
            module_kind: kind as i32,
            ..Default::default()
        },
    )
    .await?;
    let module = r
        .module
        .ok_or_else(|| ApiError::from(anyhow::anyhow!("myfactory-memory did not return the module")))?;
    // Su análisis y su Docker. Si no se pueden pedir, el módulo ya está
    // creado: se piden después desde Analyze o desde su página.
    if let Err(e) = s
        .analyzer
        .clone()
        .start_analysis(an::StartAnalysisRequest {
            project_id: project_id.clone(),
            requested_by: USER.into(),
            path: module.path.clone(),
        })
        .await
    {
        tracing::warn!(module = %module.name, error = %e.message(), "could not request the analysis of the imported module");
    }
    if let Err(e) = s
        .ship
        .clone()
        .start_ship(myfactory_proto::ship::v1::StartShipRequest {
            project_id,
            requested_by: USER.into(),
            module_id: module.id.clone(),
        })
        .await
    {
        tracing::warn!(module = %module.name, error = %e.message(), "could not request the Docker setup of the imported module");
    }
    Ok((
        StatusCode::CREATED,
        Json(ModuleList {
            modules: vec![module.into()],
            commit: Some(r.commit),
        }),
    ))
}

#[utoipa::path(get, path = "/api/modules/{module_id}", tag = TAG,
    responses((status = 200, body = Module), (status = 404, body = ErrorBody)))]
pub async fn get_module(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<Module>> {
    let m = s
        .modules
        .clone()
        .get_module(mem::GetModuleRequest { module_id })
        .await?
        .into_inner();
    Ok(Json(m.into()))
}

/// Cambia el tipo o el plan del módulo. El nombre no cambia: es su carpeta.
#[utoipa::path(patch, path = "/api/modules/{module_id}", tag = TAG, request_body = ModulePatch,
    responses((status = 200, body = Module), (status = 400, body = ErrorBody)))]
pub async fn update_module(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
    Json(body): Json<ModulePatch>,
) -> ApiResult<Json<Module>> {
    let kind = match &body.kind {
        Some(k) => Some(
            kind_to_proto(k)
                .ok_or_else(|| ApiError::bad_request("kind must be frontend, api or service"))?
                as i32,
        ),
        None => None,
    };
    // Cambiar el plan vuelve a escribir las reglas (y quita su aprobación):
    // no mientras se genera código ni se escriben.
    let before = match &body.plan_markdown {
        Some(_) => {
            ensure_idle(&s, &module_id, "change the plan of").await?;
            Some(
                s.modules
                    .clone()
                    .get_module(mem::GetModuleRequest {
                        module_id: module_id.clone(),
                    })
                    .await?
                    .into_inner()
                    .plan_markdown,
            )
        }
        None => None,
    };
    let m = s
        .modules
        .clone()
        .update_module(mem::UpdateModuleRequest {
            module_id,
            kind,
            plan_markdown: body.plan_markdown,
            analysis: None,
        })
        .await?
        .into_inner();
    if before.is_some_and(|b| b != m.plan_markdown) && has_rules_source(&m) {
        queue_rules(&s, &m).await;
    }
    Ok(Json(m.into()))
}

/// El módulo tiene de dónde sacar sus reglas: su legacy o su plan. Uno
/// importado no tiene reglas: conserva su código.
pub(crate) fn has_rules_source(m: &mem::Module) -> bool {
    if m.imported {
        return false;
    }
    (!m.source_path.is_empty() && !m.analysis_id.is_empty())
        || !myfactory_rules::plan::is_blank(&m.plan_markdown)
}

/// Encola la escritura de las reglas del módulo. Si no se puede, se avisa en
/// el registro: se puede pedir después desde su página.
/// Devuelve si quedó encolada.
pub(crate) async fn queue_rules(s: &AppState, m: &mem::Module) -> bool {
    match s
        .analyzer
        .clone()
        .start_rules_extraction(an::StartRulesExtractionRequest {
            module_id: m.id.clone(),
            requested_by: USER.into(),
        })
        .await
    {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!(module = %m.name, error = %e.message(), "could not queue the rules writing");
            false
        }
    }
}

/// Rechaza cambiar la carpeta del módulo mientras myfactory-code genera código
/// en ella: sus tareas escribirían en la carpeta vieja. Si myfactory-code no
/// responde, tampoco se cambia (no se puede saber).
async fn ensure_idle(s: &AppState, module_id: &str, what: &str) -> ApiResult<()> {
    let module = s
        .modules
        .clone()
        .get_module(mem::GetModuleRequest {
            module_id: module_id.to_owned(),
        })
        .await?
        .into_inner();
    let plans = s
        .code
        .clone()
        .list_plans(code::ListPlansRequest {
            project_id: module.project_id,
            page_size: 100,
            module_id: module_id.to_owned(),
        })
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "cannot check whether a generation is running (myfactory-code: {}); \
                     try again later",
                    e.message()
                ),
            )
        })?
        .into_inner()
        .plans;
    let busy = plans.iter().any(|p| {
        matches!(
            p.status(),
            code::PlanStatus::Planning | code::PlanStatus::Running
        )
    });
    if busy {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "cannot {what} module {} while code is being generated in it: wait for its tasks \
                 to finish or cancel them",
                module.name
            ),
        ));
    }
    // Tampoco mientras se extraen sus reglas: se escribirían en la carpeta vieja.
    let extracting = s
        .analyzer
        .clone()
        .list_rules_extractions(an::ListRulesExtractionsRequest {
            module_id: module_id.to_owned(),
            page_size: 1,
        })
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "cannot check whether its rules are being extracted (myfactory-analyzer: \
                     {}); try again later",
                    e.message()
                ),
            )
        })?
        .into_inner()
        .extractions
        .first()
        .is_some_and(|e| {
            matches!(
                e.status(),
                an::RulesExtractionStatus::Queued | an::RulesExtractionStatus::Running
            )
        });
    if extracting {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "cannot {what} module {} while its rules are being extracted: wait for it \
                 to finish",
                module.name
            ),
        ));
    }
    Ok(())
}

/// Cambia el nombre del módulo y mueve su carpeta, en un commit. Las tareas
/// futuras escriben en la carpeta nueva. Vuelve a generar los ficheros de
/// despliegue después (Ship).
#[utoipa::path(post, path = "/api/modules/{module_id}/rename", tag = TAG, request_body = ModuleRename,
    responses((status = 200, body = Module), (status = 400, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn rename_module(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
    Json(body): Json<ModuleRename>,
) -> ApiResult<Json<Module>> {
    ensure_idle(&s, &module_id, "renombrar").await?;
    let r = s
        .modules
        .clone()
        .rename_module(mem::RenameModuleRequest {
            module_id,
            name: body.name,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    let module = r
        .module
        .ok_or_else(|| ApiError::from(anyhow::anyhow!("myfactory-memory did not return the module")))?;
    Ok(Json(module.into()))
}

/// Borra el módulo y su carpeta, en un commit (se puede deshacer con un
/// rollback). Sus planes, tickets y despliegues anteriores quedan como historial.
#[utoipa::path(delete, path = "/api/modules/{module_id}", tag = TAG,
    responses((status = 204), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn delete_module(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<StatusCode> {
    ensure_idle(&s, &module_id, "borrar").await?;
    s.modules
        .clone()
        .delete_module(mem::DeleteModuleRequest {
            module_id,
            requested_by: USER.into(),
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Guarda reglas editadas por una persona, en un commit. Se validan junto
/// con las que no cambian; si no pasan, no se guarda nada (400 con los
/// problemas). Quita la aprobación: hay que volver a aprobarlas (salvo si solo
/// cambia `scenarios.json`, que no cambia lo que se genera).
#[utoipa::path(put, path = "/api/modules/{module_id}/rules", tag = TAG,
    request_body = ModuleRulesIn,
    responses((status = 200, body = ModuleRulesSaved), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn save_module_rules(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
    Json(body): Json<ModuleRulesIn>,
) -> ApiResult<Json<ModuleRulesSaved>> {
    ensure_idle(&s, &module_id, "edit the rules of").await?;
    let files = body
        .files
        .into_iter()
        .map(|(name, value)| {
            let name = if name.ends_with(".json") {
                name
            } else {
                format!("{name}.json")
            };
            (name, value.to_string())
        })
        .collect();
    let r = s
        .modules
        .clone()
        .save_rules(mem::SaveRulesRequest {
            module_id,
            files,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    let module = r
        .module
        .ok_or_else(|| ApiError::from(anyhow::anyhow!("myfactory-memory did not return the module")))?;
    Ok(Json(ModuleRulesSaved {
        module: module.into(),
        commit: r.commit,
        warnings: r.warnings,
    }))
}

/// Las tablas del servicio (las que salen de su vocabulario, como en
/// `src/generated/schema.sql`) para el editor del schema, y el commit de main.
#[utoipa::path(get, path = "/api/modules/{module_id}/schema", tag = TAG,
    responses((status = 200, body = DatabaseSchema), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn get_module_schema(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<DatabaseSchema>> {
    let r = s
        .modules
        .clone()
        .get_service_schema(mem::GetServiceSchemaRequest { module_id })
        .await?
        .into_inner();
    Ok(Json(DatabaseSchema {
        commit: r.commit,
        schema: serde_json::from_str(&r.schema_json).map_err(|e| bad_json("schema", e))?,
    }))
}

/// Compara las tablas del servicio con un schema editado: el diff, el SQL
/// (orientativo) y lo que está mal, también lo que no cabe en el vocabulario
/// o no pasa el validador de las reglas. No escribe nada.
#[utoipa::path(post, path = "/api/modules/{module_id}/schema/plan", tag = TAG,
    request_body = SchemaEditIn,
    responses((status = 200, body = DatabaseSchemaPlan), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn plan_module_schema(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
    Json(body): Json<SchemaEditIn>,
) -> ApiResult<Json<DatabaseSchemaPlan>> {
    let r = s
        .modules
        .clone()
        .plan_service_schema(mem::PlanServiceSchemaRequest {
            module_id,
            schema_json: body.schema.to_string(),
            renames_json: renames_json(body.renames),
        })
        .await?
        .into_inner();
    let mut v: serde_json::Value =
        serde_json::from_str(&r.plan_json).map_err(|e| bad_json("plan", e))?;
    Ok(Json(DatabaseSchemaPlan {
        diff: v["diff"].take(),
        migration_sql: v["migration_sql"].as_str().unwrap_or_default().to_owned(),
        issues: v["issues"].take(),
        destructive: v["destructive"].as_bool().unwrap_or(false),
        empty: v["empty"].as_bool().unwrap_or(false),
    }))
}

/// Guarda el schema editado del servicio como su `vocabulary.json`, en un
/// commit, igual que `PUT .../rules`: se valida con el resto de las reglas y
/// quita su aprobación. 409 si el vocabulario cambió desde `base_commit`; 400
/// si tiene errores o no cambia nada.
#[utoipa::path(put, path = "/api/modules/{module_id}/schema", tag = TAG,
    request_body = SchemaSaveIn,
    responses((status = 200, body = ModuleRulesSaved), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn save_module_schema(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
    Json(body): Json<SchemaSaveIn>,
) -> ApiResult<Json<ModuleRulesSaved>> {
    ensure_idle(&s, &module_id, "edit the schema of").await?;
    let r = s
        .modules
        .clone()
        .save_service_schema(mem::SaveServiceSchemaRequest {
            module_id,
            base_commit: body.base_commit,
            schema_json: body.schema.to_string(),
            renames_json: renames_json(body.renames),
            message: body.message,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    let module = r
        .module
        .ok_or_else(|| ApiError::from(anyhow::anyhow!("myfactory-memory did not return the module")))?;
    Ok(Json(ModuleRulesSaved {
        module: module.into(),
        commit: r.commit,
        warnings: r.warnings,
    }))
}

/// Reglas del módulo (`<módulo>/rules/` en main), si están aprobadas y la
/// última extracción.
#[utoipa::path(get, path = "/api/modules/{module_id}/rules", tag = TAG,
    responses((status = 200, body = ModuleRules), (status = 404, body = ErrorBody)))]
pub async fn get_module_rules(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<ModuleRules>> {
    let module = s
        .modules
        .clone()
        .get_module(mem::GetModuleRequest {
            module_id: module_id.clone(),
        })
        .await?
        .into_inner();
    let dir = format!("{}/rules", module.path);
    let listed = s
        .workspace
        .clone()
        .list_files(mem::ListFilesRequest {
            project_id: module.project_id.clone(),
            commit: String::new(),
            prefix: dir,
            recursive: false,
        })
        .await;
    // Sin repositorio todavía o sin carpeta: no hay reglas.
    let (commit, paths) = match listed {
        Ok(r) => {
            let r = r.into_inner();
            let paths: Vec<String> = r
                .entries
                .into_iter()
                .filter(|e| !e.is_dir && e.path.ends_with(".json"))
                .map(|e| e.path)
                .collect();
            (r.commit, paths)
        }
        Err(e) if e.code() == tonic::Code::NotFound => (String::new(), Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut files = JsonObject::new();
    if !paths.is_empty() {
        let read = s
            .workspace
            .clone()
            .read_files(mem::ReadFilesRequest {
                project_id: module.project_id.clone(),
                commit: commit.clone(),
                paths,
            })
            .await?
            .into_inner();
        for f in read.files {
            let name = f
                .path
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .trim_end_matches(".json")
                .to_owned();
            // Un fichero que no es JSON se devuelve como texto, para verlo.
            let value = serde_json::from_slice(&f.content).unwrap_or_else(|_| {
                serde_json::Value::String(String::from_utf8_lossy(&f.content).into_owned())
            });
            files.insert(name, value);
        }
    }
    let extraction = s
        .analyzer
        .clone()
        .list_rules_extractions(an::ListRulesExtractionsRequest {
            module_id: module_id.clone(),
            page_size: 1,
        })
        .await?
        .into_inner()
        .extractions
        .into_iter()
        .next()
        .map(RulesExtraction::from);
    let module: Module = module.into();
    Ok(Json(ModuleRules {
        module_id,
        commit,
        files,
        approved: module.rules_commit.is_some(),
        rules_commit: module.rules_commit,
        rules_approved_by: module.rules_approved_by,
        rules_approved_at: module.rules_approved_at,
        extraction,
    }))
}

/// Los ficheros `.json` de `<módulo>/rules/` en main, por nombre, y el
/// commit. Vacío si todavía no hay repositorio o reglas.
pub(crate) async fn read_rules_files(
    s: &AppState,
    module: &mem::Module,
) -> ApiResult<(String, std::collections::BTreeMap<String, String>)> {
    let listed = s
        .workspace
        .clone()
        .list_files(mem::ListFilesRequest {
            project_id: module.project_id.clone(),
            commit: String::new(),
            prefix: format!("{}/rules", module.path),
            recursive: false,
        })
        .await;
    let (commit, paths) = match listed {
        Ok(r) => {
            let r = r.into_inner();
            let paths: Vec<String> = r
                .entries
                .into_iter()
                .filter(|e| !e.is_dir && e.path.ends_with(".json"))
                .map(|e| e.path)
                .collect();
            (r.commit, paths)
        }
        Err(e) if e.code() == tonic::Code::NotFound => (String::new(), Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut files = std::collections::BTreeMap::new();
    if !paths.is_empty() {
        let read = s
            .workspace
            .clone()
            .read_files(mem::ReadFilesRequest {
                project_id: module.project_id.clone(),
                commit: commit.clone(),
                paths,
            })
            .await?
            .into_inner();
        for f in read.files {
            let name = f.path.rsplit('/').next().unwrap_or_default().to_owned();
            files.insert(name, String::from_utf8_lossy(&f.content).into_owned());
        }
    }
    Ok((commit, files))
}

/// Los endpoints de una api para el paso Plan: sus operaciones públicas, si
/// están elegidas en `rules/endpoints.json` y si ya se implementaron (están
/// en un plan en marcha o terminado). Sin `endpoints.json`, ninguno elegido.
#[utoipa::path(get, path = "/api/modules/{module_id}/endpoints", tag = TAG,
    responses((status = 200, body = ModuleEndpoints), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody)))]
pub async fn get_module_endpoints(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<ModuleEndpoints>> {
    let module = s
        .modules
        .clone()
        .get_module(mem::GetModuleRequest {
            module_id: module_id.clone(),
        })
        .await?
        .into_inner();
    if module.kind() != mem::ModuleKind::Api {
        return Err(ApiError::bad_request(
            "only an api module has endpoints to choose",
        ));
    }
    let (commit, files) = read_rules_files(&s, &module).await?;
    let (set, _) = myfactory_rules::RuleSet::parse(&files);
    let chosen = set
        .endpoints
        .as_ref()
        .map(|e| e.selected())
        .unwrap_or_default();
    let plans = s
        .code
        .clone()
        .list_plans(code::ListPlansRequest {
            project_id: module.project_id.clone(),
            page_size: 100,
            module_id: module_id.clone(),
        })
        .await?
        .into_inner()
        .plans;
    let implemented: std::collections::BTreeSet<String> = plans
        .into_iter()
        .filter(|p| {
            matches!(
                p.status(),
                code::PlanStatus::Running | code::PlanStatus::Done
            )
        })
        .flat_map(|p| p.endpoints)
        .collect();
    // La ruta de cada uno, como la genera el codegen.
    let routes: std::collections::BTreeMap<String, (String, String)> =
        myfactory_ir::lower(&module.name, &set)
            .map(|ir| {
                ir.operations
                    .into_iter()
                    .filter_map(|o| Some((o.id, o.http?)))
                    .collect()
            })
            .unwrap_or_default();
    let endpoints = set
        .endpoint_operations()
        .map(|o| {
            let (method, path) = routes.get(&o.id).cloned().unwrap_or_else(|| match &o.http {
                Some(h) => (h.method.as_str().to_owned(), h.path.clone()),
                None => ("POST".to_owned(), String::new()),
            });
            ModuleEndpoint {
                operation: o.id.clone(),
                method,
                path,
                description: o.description.clone(),
                kind: enum_str(&o.kind),
                status: enum_str(&o.status),
                selected: chosen.contains(o.id.as_str()),
                implemented: implemented.contains(&o.id),
            }
        })
        .collect();
    Ok(Json(ModuleEndpoints {
        module_id,
        commit,
        endpoints,
    }))
}

/// Un enum de las reglas como su texto en el JSON (`needs_review`).
fn enum_str<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Guarda los endpoints que se implementan (`rules/endpoints.json`), en un
/// commit. No quita la aprobación de las reglas. El plan siguiente genera
/// solo esos endpoints y planifica los que no estaban implementados.
#[utoipa::path(put, path = "/api/modules/{module_id}/endpoints", tag = TAG,
    request_body = ModuleEndpointsIn,
    responses((status = 200, body = ModuleEndpointsSaved), (status = 400, body = ErrorBody),
              (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn save_module_endpoints(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
    Json(body): Json<ModuleEndpointsIn>,
) -> ApiResult<Json<ModuleEndpointsSaved>> {
    ensure_idle(&s, &module_id, "choose the endpoints of").await?;
    let module = s
        .modules
        .clone()
        .get_module(mem::GetModuleRequest {
            module_id: module_id.clone(),
        })
        .await?
        .into_inner();
    if module.kind() != mem::ModuleKind::Api {
        return Err(ApiError::bad_request(
            "only an api module has endpoints to choose",
        ));
    }
    let chosen =
        myfactory_rules::Endpoints::with_selected(body.selected.iter().map(String::as_str));
    let content = serde_json::to_string(&chosen)
        .map_err(|e| ApiError::from(anyhow::anyhow!("endpoints.json: {e}")))?;
    let r = s
        .modules
        .clone()
        .save_rules(mem::SaveRulesRequest {
            module_id,
            files: [(myfactory_rules::ENDPOINTS.to_owned(), content)].into(),
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(ModuleEndpointsSaved {
        commit: r.commit,
        warnings: r.warnings,
    }))
}

/// Extrae (otra vez) las reglas del módulo desde los hechos de su parte del
/// análisis. Sustituye las que tenga y quita su aprobación.
#[utoipa::path(post, path = "/api/modules/{module_id}/rules/extract", tag = TAG,
    responses((status = 202, body = RulesExtraction), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn extract_module_rules(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<(StatusCode, Json<RulesExtraction>)> {
    let e = s
        .analyzer
        .clone()
        .start_rules_extraction(an::StartRulesExtractionRequest {
            module_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok((StatusCode::ACCEPTED, Json(e.into())))
}

/// Para la escritura de las reglas del módulo (en cola o en marcha): se
/// corta su trabajo, no se escriben reglas y el módulo queda `stopped`.
#[utoipa::path(post, path = "/api/modules/{module_id}/rules/stop", tag = TAG,
    responses((status = 200, body = RulesExtraction), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn stop_module_rules(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<RulesExtraction>> {
    let e = s
        .analyzer
        .clone()
        .stop_rules_extraction(an::StopRulesExtractionRequest {
            module_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(e.into()))
}

/// Aprueba las reglas del módulo tal como están en main. Si no pasan el
/// validador, responde 409 con los problemas. Después se puede generar.
#[utoipa::path(post, path = "/api/modules/{module_id}/rules/approve", tag = TAG,
    responses((status = 200, body = Module), (status = 404, body = ErrorBody),
              (status = 409, body = ErrorBody)))]
pub async fn approve_module_rules(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<Module>> {
    let m = s
        .modules
        .clone()
        .approve_rules(mem::ApproveRulesRequest {
            module_id,
            requested_by: USER.into(),
        })
        .await?
        .into_inner();
    Ok(Json(m.into()))
}

/// Código del módulo en un zip: su carpeta tal como está en main (código,
/// `rules/` y `proto/`), sin trabajo a medias. El nombre lleva el commit.
#[utoipa::path(get, path = "/api/modules/{module_id}/export.zip", tag = TAG,
    responses((status = 200, content_type = "application/zip", body = Vec<u8>),
              (status = 404, body = ErrorBody)))]
pub async fn export_module_zip(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let module = s
        .modules
        .clone()
        .get_module(mem::GetModuleRequest { module_id })
        .await?
        .into_inner();
    let mut stream = s
        .workspace
        .clone()
        .export_zip(mem::ExportZipRequest {
            project_id: module.project_id.clone(),
            commit: String::new(),
            prefix: module.path.clone(),
        })
        .await?
        .into_inner();
    let mut commit = String::new();
    let mut zip = Vec::new();
    while let Some(chunk) = stream.message().await? {
        if commit.is_empty() {
            commit = chunk.commit;
        }
        zip.extend(chunk.data);
    }
    // El nombre del módulo solo tiene [a-z0-9-] (lo valida myfactory-memory).
    let name = format!("{}-{}.zip", module.name, &commit[..commit.len().min(8)]);
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        zip,
    ))
}
