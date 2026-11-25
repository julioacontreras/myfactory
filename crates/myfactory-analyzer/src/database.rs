//! Análisis de una base de datos del legacy (`databases/<nombre>/`).
//!
//! 1. Lee `schema.sql` (el DDL de PostgreSQL) con `myfactory-dbschema`.
//! 2. Junta lo que el código de cada módulo hace con cada tabla: los hechos
//!    `DataAccess` y los modelos de ORM (`Type` con `orm_model`) del último
//!    análisis de cada parte del legacy. El módulo de una parte es el que
//!    tiene esa carpeta como origen; si aún no hay módulos, el propuesto.
//! 3. Propone el reparto de las tablas por módulo (sin IA). La persona lo
//!    revisa y lo aprueba en memory (`split.json`).
//!
//! El informe (`kind: database`) va en `analyses.result`, como los demás.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use myfactory_dbschema::{Access, ModuleUsage};
use myfactory_proto::memory::v1::ListModulesRequest;
use myfactory_proto::tracking::v1::StepStatus;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::analysis::facts::{FactData, FactSet};
use crate::store::{self, AnalysisRow};
use crate::{Ctx, tracker};

pub const DATABASES_DIR: &str = "databases";
pub const REPORT_VERSION: u32 = 1;

pub fn is_database(root: &str) -> bool {
    root.starts_with(&format!("{DATABASES_DIR}/")) && root.split('/').count() == 2
}

/// Lo que el código de una parte hace con las tablas.
pub fn accesses(facts: &FactSet) -> Vec<Access> {
    let mut by: BTreeMap<(String, String), (u32, String)> = BTreeMap::new();
    for f in &facts.facts {
        let (entity, op) = match &f.data {
            FactData::DataAccess {
                entity, operation, ..
            } => (entity.clone(), operation.clone()),
            // Un modelo de ORM declarado en la parte: la usa (lee y escribe).
            FactData::Type {
                source,
                table,
                name,
                ..
            } if source == "orm_model" => (
                if table.is_empty() {
                    name.clone()
                } else {
                    table.clone()
                },
                "unknown".to_owned(),
            ),
            _ => continue,
        };
        let e = by
            .entry((entity, op))
            .or_insert_with(|| (0, format!("{}:{}", f.file, f.line)));
        e.0 += 1;
    }
    by.into_iter()
        .map(|((entity, operation), (count, example))| Access {
            entity,
            operation,
            count,
            example,
        })
        .collect()
}

/// El uso de las tablas por módulo en el proyecto.
pub(crate) async fn usage(
    ctx: &Arc<Ctx>,
    project_id: Uuid,
) -> anyhow::Result<(Vec<ModuleUsage>, Value)> {
    let parts = store::latest_facts_by_source(&ctx.pool, project_id).await?;
    let modules = ctx
        .memory
        .modules
        .clone()
        .list_modules(ListModulesRequest {
            project_id: project_id.to_string(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudieron leer los módulos: {}", s.message()))?
        .into_inner()
        .modules;
    let mut by_module: BTreeMap<String, Vec<Access>> = BTreeMap::new();
    let mut origin = Vec::new();
    for p in parts {
        // El módulo que viene de esa carpeta; si no hay, el nombre propuesto.
        let (module, created) = match modules.iter().find(|m| m.source_path == p.source_path) {
            Some(m) => (m.name.clone(), true),
            None if !p.suggested_name.is_empty() => (p.suggested_name.clone(), false),
            None => continue,
        };
        let acc = accesses(&p.facts);
        origin.push(json!({
            "module": module,
            "source_path": p.source_path,
            "created": created,
            "accesses": acc.len(),
        }));
        by_module.entry(module).or_default().extend(acc);
    }
    let usage = by_module
        .into_iter()
        .map(|(module, accesses)| ModuleUsage { module, accesses })
        .collect();
    Ok((usage, Value::Array(origin)))
}

/// Analiza `databases/<nombre>/` en el worktree. Devuelve el texto final.
pub async fn analyze(
    ctx: &Arc<Ctx>,
    job: &AnalysisRow,
    worktree: &str,
    commit: &str,
) -> anyhow::Result<String> {
    store::set_commit(&ctx.pool, job.id, commit).await?;
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    let progress = |stage: &str| {
        let mut step = tracker::step(
            &project,
            &id,
            "analysis.progress",
            StepStatus::Progress,
            stage.to_owned(),
        );
        step.commit = commit.to_owned();
        tracker::record_best_effort(&ctx.tracker, step)
    };
    let root = job.root.as_str();
    let name = root
        .trim_start_matches(&format!("{DATABASES_DIR}/"))
        .to_owned();
    let dir = Path::new(worktree).join(root);
    let sql = std::fs::read_to_string(dir.join("schema.sql"))
        .with_context(|| format!("{root}/schema.sql no está en el workspace: sube antes el DDL"))?;

    progress("Leyendo el DDL").await;
    let parsed = tokio::task::spawn_blocking(move || myfactory_dbschema::parse(&sql))
        .await
        .context("la lectura del DDL falló")?;
    let s = &parsed.schema;

    progress("Uso de las tablas en el código").await;
    let (usage, origin) = usage(ctx, job.project_id).await?;

    progress("Reparto por servicio").await;
    let mut proposal = myfactory_dbschema::split(s, &usage);
    // La IA, solo en las tablas en las que duda la regla fija. Si falla, el
    // análisis sigue sin sus propuestas y lo avisa.
    let mut warnings = parsed.warnings.clone();
    if !crate::split_ai::doubtful(&proposal).is_empty() {
        progress("Propuesta de la IA para las tablas dudosas").await;
        if let Err(w) =
            crate::split_ai::suggest(ctx, job.project_id, job.id, s, &mut proposal, &usage).await
        {
            warnings.push(format!("Propuesta de la IA: {w}"));
        }
    }
    let ai_suggestions = proposal
        .tables
        .iter()
        .filter(|t| t.suggestion.is_some())
        .count();
    // El reparto que ya guardó la persona, si lo hay.
    let saved: Option<myfactory_dbschema::Split> = std::fs::read_to_string(dir.join("split.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());

    let columns: usize = s.tables.iter().map(|t| t.columns.len()).sum();
    let fks: usize = s.tables.iter().map(|t| t.foreign_keys.len()).sum();
    let indexes: usize = s.tables.iter().map(|t| t.indexes.len()).sum();
    let count =
        |st: myfactory_dbschema::Status| proposal.tables.iter().filter(|t| t.status == st).count();
    let result = json!({
        "version": REPORT_VERSION,
        "kind": "database",
        "analysis_id": id,
        "commit": commit,
        "root": root,
        "database": name,
        "generated_at": chrono::Utc::now().to_rfc3339(),
        "stats": {
            "statements": parsed.statements,
            "tables": s.tables.len(),
            "columns": columns,
            "foreign_keys": fks,
            "indexes": indexes,
            "enums": s.enums.len(),
            "views": s.views.len(),
            "sequences": s.sequences.len(),
        },
        "ignored": parsed.ignored,
        "warnings": warnings,
        "schema": s,
        "usage": origin,
        "proposal": proposal,
        "proposal_stats": {
            "owned": count(myfactory_dbschema::Status::Owned),
            "read_only": count(myfactory_dbschema::Status::ReadOnly),
            "shared": count(myfactory_dbschema::Status::Shared),
            "inherited": count(myfactory_dbschema::Status::Inherited),
            "unowned": count(myfactory_dbschema::Status::Unowned),
            "cross_fks": proposal.cross_fks.len(),
            "ai_suggestions": ai_suggestions,
        },
        "saved_split": saved,
        "has_pdf": false,
    });
    store::succeed(&ctx.pool, job.id, &result, None).await?;
    Ok(format!(
        "Base de datos {name}: {} tablas, {fks} FKs; reparto propuesto: {} con dueño, {} compartidas, {} sin dueño, {} FKs que cruzan servicios",
        s.tables.len(),
        count(myfactory_dbschema::Status::Owned)
            + count(myfactory_dbschema::Status::ReadOnly)
            + count(myfactory_dbschema::Status::Inherited),
        count(myfactory_dbschema::Status::Shared),
        count(myfactory_dbschema::Status::Unowned),
        proposal.cross_fks.len(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::facts::Fact;

    #[test]
    fn roots() {
        assert!(is_database("databases/tienda"));
        assert!(!is_database("databases"));
        assert!(!is_database("databases/tienda/split"));
        assert!(!is_database("legacy/app"));
    }

    #[test]
    fn accesses_from_facts() {
        let f = |line, data| Fact {
            id: String::new(),
            file: "legacy/app/Order.php".into(),
            line,
            scope: String::new(),
            data,
        };
        let set = FactSet::new(vec![
            f(
                1,
                FactData::DataAccess {
                    entity: "orders".into(),
                    operation: "write".into(),
                    via: "sql".into(),
                },
            ),
            f(
                2,
                FactData::DataAccess {
                    entity: "orders".into(),
                    operation: "write".into(),
                    via: "sql".into(),
                },
            ),
            f(
                3,
                FactData::Type {
                    name: "Customer".into(),
                    source: "orm_model".into(),
                    extends: "Model".into(),
                    table: "clientes".into(),
                    fields: vec![],
                },
            ),
        ]);
        let a = accesses(&set);
        assert_eq!(a.len(), 2);
        let orders = a.iter().find(|x| x.entity == "orders").unwrap();
        assert_eq!(
            (orders.count, orders.example.as_str()),
            (2, "legacy/app/Order.php:1")
        );
        let customer = a.iter().find(|x| x.entity == "clientes").unwrap();
        assert_eq!(customer.operation, "unknown");
    }
}
