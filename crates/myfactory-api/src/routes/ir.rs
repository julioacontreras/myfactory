//! El modelo genérico de un módulo (la IR) y el recorrido de su conversión:
//! legacy → hechos → reglas (rules/v1) → IR (tipada) → código.
//!
//! La IR se calcula aquí, sin LLM, con las reglas que hay en main: es lo
//! mismo que usa el generador de código (myfactory-codegen-rust, desde
//! myfactory-code).

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, State};
use myfactory_proto::analyzer::v1 as an;
use myfactory_proto::memory::v1 as mem;
use myfactory_rpc::json::struct_to_json;
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::error::{ApiResult, ErrorBody};
use crate::state::AppState;

const TAG: &str = "modules";

/// El modelo genérico del módulo y de dónde sale.
#[derive(Serialize, ToSchema)]
pub struct ModuleIr {
    /// Las cinco etapas, con lo que hay en cada una.
    #[schema(value_type = Object)]
    pub pipeline: Value,
    /// La IR (tipos, enums, reglas, decisiones, operaciones, errores), o
    /// `null` si todavía no hay reglas o no pasan la comprobación de tipos.
    #[schema(value_type = Option<Object>)]
    pub ir: Option<Value>,
    /// Por qué no hay IR (reglas que no pasan el validador o los tipos).
    pub problems: Vec<String>,
}

/// Ficheros de una carpeta de main (rutas), o nada si no existe.
async fn list(
    s: &AppState,
    project: &str,
    prefix: String,
    recursive: bool,
) -> ApiResult<Vec<String>> {
    match s
        .workspace
        .clone()
        .list_files(mem::ListFilesRequest {
            project_id: project.to_owned(),
            commit: String::new(),
            prefix,
            recursive,
        })
        .await
    {
        Ok(r) => Ok(r
            .into_inner()
            .entries
            .into_iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.path)
            .collect()),
        Err(e) if e.code() == tonic::Code::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

/// La IR del módulo, con el recorrido legacy → hechos → reglas → IR → código.
#[utoipa::path(get, path = "/api/modules/{module_id}/ir", tag = TAG,
    responses((status = 200, body = ModuleIr), (status = 404, body = ErrorBody)))]
pub async fn get_module_ir(
    State(s): State<AppState>,
    Path(module_id): Path<String>,
) -> ApiResult<Json<ModuleIr>> {
    let module = s
        .modules
        .clone()
        .get_module(mem::GetModuleRequest {
            module_id: module_id.clone(),
        })
        .await?
        .into_inner();
    let project = module.project_id.clone();

    // Reglas en main.
    let paths: Vec<String> = list(&s, &project, format!("{}/rules", module.path), false)
        .await?
        .into_iter()
        .filter(|p| p.ends_with(".json"))
        .collect();
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    if !paths.is_empty() {
        let read = s
            .workspace
            .clone()
            .read_files(mem::ReadFilesRequest {
                project_id: project.clone(),
                commit: String::new(),
                paths,
            })
            .await?
            .into_inner();
        for f in read.files {
            let name = f.path.rsplit('/').next().unwrap_or_default().to_owned();
            files.insert(name, String::from_utf8_lossy(&f.content).into_owned());
        }
    }

    // La IR, si las reglas pasan el validador y los tipos.
    let mut problems = Vec::new();
    let mut ir_view = None;
    let mut ir_counts = json!(null);
    if !files.is_empty() {
        let (set, issues) = myfactory_rules::RuleSet::parse(&files);
        let errors: Vec<String> = issues
            .iter()
            .filter(|i| i.severity == myfactory_rules::Severity::Error)
            .map(ToString::to_string)
            .collect();
        if errors.is_empty() {
            match myfactory_ir::lower(&module.path, &set) {
                Ok(ir) => {
                    ir_counts = json!({
                        "types": ir.types.len(), "enums": ir.enums.len(),
                        "rules": ir.rules.len(), "decisions": ir.decisions.len(),
                        "operations": ir.operations.len(),
                        "generated": ir.operations.iter().filter(|o| o.flow.as_ref().is_some_and(|f| f.hooks.is_empty())).count(),
                        "errors": ir.errors.len(), "tests": ir.cases.len(),
                    });
                    ir_view = Some(myfactory_ir::view::view(&ir, &set));
                }
                Err(issues) => problems.extend(issues.iter().map(ToString::to_string)),
            }
        } else {
            problems.extend(errors);
        }
        problems.truncate(50);
    }

    // Legacy: lo que dijo el análisis de su parte.
    let analysis = module
        .analysis
        .as_ref()
        .map(struct_to_json)
        .unwrap_or(Value::Null);
    let legacy = if module.source_path.is_empty() {
        json!({"source": null, "note": "New module: its rules come from its plan, not from a legacy."})
    } else {
        json!({
            "source": module.source_path,
            "files": analysis["totals"]["files"],
            "lines": analysis["totals"]["lines"],
            "endpoints": analysis["totals"]["endpoints"],
            "languages": analysis["languages"],
        })
    };

    // Hechos y reglas: la última extracción.
    let extraction = s
        .analyzer
        .clone()
        .list_rules_extractions(an::ListRulesExtractionsRequest {
            module_id: module_id.clone(),
            page_size: 1,
        })
        .await
        .ok()
        .and_then(|r| r.into_inner().extractions.into_iter().next());
    let report = extraction
        .as_ref()
        .and_then(|e| e.report.as_ref())
        .map(struct_to_json)
        .unwrap_or(Value::Null);
    let facts = json!({
        "logic": report["coverage"]["total"],
        "covered": report["coverage"]["covered"],
        "percent": report["coverage"]["percent"],
    });
    let rules = json!({
        "files": files.keys().collect::<Vec<_>>(),
        "counts": report["counts"],
        "approved": !module.rules_commit.is_empty(),
    });

    // Código: lo generado desde la IR y lo que escribió el programador.
    // Solo una api o un servicio sale de la IR (src/generated + src/ops); un
    // frontend lo escriben enteros los programadores: todo su src/ es a mano.
    let from_ir = matches!(
        mem::ModuleKind::try_from(module.kind),
        Ok(mem::ModuleKind::Api | mem::ModuleKind::Service)
    );
    let code = if from_ir {
        json!({
            "from_ir": true,
            "generated": list(&s, &project, format!("{}/src/generated", module.path), true).await?,
            "hand_written": list(&s, &project, format!("{}/src/ops", module.path), true).await?,
        })
    } else {
        json!({
            "from_ir": false,
            "generated": [],
            "hand_written": list(&s, &project, format!("{}/src", module.path), true).await?,
        })
    };

    Ok(Json(ModuleIr {
        pipeline: json!({
            "legacy": legacy,
            "facts": facts,
            "rules": rules,
            "ir": ir_counts,
            "code": code,
        }),
        ir: ir_view,
        problems,
    }))
}
