//! Enlace de una base de datos legacy con las de los servicios
//! (`databases/<nombre>/link`, un análisis aparte del de la base de datos).
//!
//! 1. Lee `schema.sql` y el dueño de cada tabla: el del reparto guardado
//!    (`split.json`) o, si no hay, el de la propuesta sin IA.
//! 2. Lee el vocabulario de cada módulo (`<módulo>/rules/vocabulary.json`):
//!    sus términos son las tablas destino y sus atributos, las columnas.
//! 3. Enlaza lo que se sabe sin IA ([`myfactory_dbschema::seed`]) y pregunta
//!    a la IA por el resto ([`crate::link_ai`]).
//!
//! El informe (`kind: database_link`) lleva la propuesta y el enlace ya
//! guardado (`link.json`), si lo hay. La persona lo revisa y lo guarda en
//! memory; la migración de datos lo aplica sobre el vocabulario.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use myfactory_dbschema::{Link, Target, TargetAttribute, TargetTerm};
use myfactory_proto::memory::v1::ListModulesRequest;
use myfactory_proto::tracking::v1::StepStatus;
use serde_json::json;

use crate::database::DATABASES_DIR;
use crate::store::{self, AnalysisRow};
use crate::{Ctx, tracker};

/// Última parte del `root` de un análisis de enlace.
pub const LINK_SUFFIX: &str = "link";
pub const REPORT_VERSION: u32 = 1;

/// `databases/<nombre>/link`.
pub fn is_database_link(root: &str) -> bool {
    let parts: Vec<&str> = root.split('/').collect();
    matches!(parts.as_slice(), [d, _, l] if *d == DATABASES_DIR && *l == LINK_SUFFIX)
}

/// Lo que hay para enlazar en un módulo, desde sus reglas en el worktree.
pub fn target_from_rules(module: &str, files: &BTreeMap<String, String>) -> Target {
    let (set, _) = myfactory_rules::RuleSet::parse(files);
    let terms = set
        .vocabulary
        .map(|v| v.terms)
        .unwrap_or_default()
        .into_iter()
        .map(|t| TargetTerm {
            attributes: t
                .attributes
                .iter()
                .map(|a| TargetAttribute {
                    id: a.id.clone(),
                    value_type: serde_json::to_value(a.value_type)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default(),
                    column: a.column.clone(),
                })
                .collect(),
            id: t.id,
            name: t.name,
            table: t.table,
        })
        .collect();
    Target {
        module: module.to_owned(),
        terms,
    }
}

/// Los ficheros `.json` de `<worktree>/<módulo>/rules/`.
fn read_rules(worktree: &str, module: &str) -> BTreeMap<String, String> {
    let dir = Path::new(worktree).join(module).join("rules");
    let mut files = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return files;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".json") {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(e.path()) {
            files.insert(name, text);
        }
    }
    files
}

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
    let db_root = job
        .root
        .strip_suffix(&format!("/{LINK_SUFFIX}"))
        .unwrap_or(&job.root)
        .to_owned();
    let name = db_root
        .trim_start_matches(&format!("{DATABASES_DIR}/"))
        .to_owned();
    let dir = Path::new(worktree).join(&db_root);
    let sql = std::fs::read_to_string(dir.join("schema.sql")).with_context(|| {
        format!("{db_root}/schema.sql no está en el workspace: conecta o sube antes la base de datos")
    })?;

    progress("Leyendo el DDL").await;
    let parsed = tokio::task::spawn_blocking(move || myfactory_dbschema::parse(&sql))
        .await
        .context("la lectura del DDL falló")?;
    let schema = parsed.schema;

    progress("Dueño de cada tabla").await;
    let saved_split: Option<myfactory_dbschema::Split> =
        std::fs::read_to_string(dir.join("split.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
    let (split, split_source) = match saved_split {
        Some(s) => (s, "saved"),
        None => {
            let (usage, _) = crate::database::usage(ctx, job.project_id).await?;
            (myfactory_dbschema::split(&schema, &usage), "proposal")
        }
    };

    progress("Vocabulario de cada módulo").await;
    let modules = ctx
        .memory
        .modules
        .clone()
        .list_modules(ListModulesRequest {
            project_id: project.clone(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudieron leer los módulos: {}", s.message()))?
        .into_inner()
        .modules;
    let targets: Vec<Target> = modules
        .iter()
        .map(|m| target_from_rules(&m.name, &read_rules(worktree, &m.name)))
        .collect();

    progress("Enlace sin IA").await;
    let mut link = myfactory_dbschema::seed(
        &schema,
        |t| split.owner_of(t).map(str::to_owned),
        &targets,
    );
    let seeded = link.tables.len();
    let pending = myfactory_dbschema::needs_ai(&schema, &link, &targets);
    let mut warnings = Vec::new();
    let mut ai = 0;
    if !pending.is_empty() {
        progress("Propuesta de la IA para el enlace").await;
        match crate::link_ai::suggest(
            ctx,
            job.project_id,
            job.id,
            &schema,
            &mut link,
            &targets,
            &pending,
        )
        .await
        {
            Ok(n) => ai = n,
            Err(w) => warnings.push(format!("Propuesta de la IA: {w}")),
        }
    }
    link.tables.sort_by(|a, b| {
        (a.module.as_str(), a.legacy_table.as_str()).cmp(&(b.module.as_str(), b.legacy_table.as_str()))
    });
    let saved: Option<Link> = std::fs::read_to_string(dir.join("link.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let problems = myfactory_dbschema::link::check(&link, &schema, &targets);
    let columns: usize = link.tables.iter().map(|t| t.columns.len()).sum();

    let result = json!({
        "version": REPORT_VERSION,
        "kind": "database_link",
        "analysis_id": id,
        "commit": commit,
        "root": job.root,
        "database": name,
        "generated_at": chrono::Utc::now().to_rfc3339(),
        "split_source": split_source,
        "targets": targets,
        "proposal": link,
        "saved_link": saved,
        "problems": problems,
        "warnings": warnings,
        "stats": {
            "tables": schema.tables.len(),
            "linked": link.tables.len(),
            "unlinked": link.unlinked.len(),
            "columns": columns,
            "by_rule": seeded,
            "ai_links": ai,
        },
    });
    store::succeed(&ctx.pool, job.id, &result, None).await?;
    Ok(format!(
        "Enlace de {name}: {} de {} tablas con término, {columns} columnas enlazadas ({ai} enlaces de la IA)",
        link.tables.len(),
        schema.tables.len(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots() {
        assert!(is_database_link("databases/tienda/link"));
        assert!(!is_database_link("databases/tienda"));
        assert!(!is_database_link("databases/tienda/split"));
        assert!(!crate::database::is_database("databases/tienda/link"));
    }

    #[test]
    fn target_from_vocabulary() {
        let vocabulary = json!({
            "version": myfactory_rules::VERSION,
            "terms": [{
                "id": "order", "name": "Pedido", "table": "public.orders",
                "attributes": [
                    {"id": "total", "type": "decimal", "column": "total"},
                    {"id": "customer", "type": "ref", "ref": "customer"}
                ],
                "trace": [{"file": "legacy/x", "line": 1}],
                "confidence": "high", "status": "extracted"
            }]
        });
        let files = BTreeMap::from([("vocabulary.json".to_owned(), vocabulary.to_string())]);
        let t = target_from_rules("shop", &files);
        assert_eq!(t.terms.len(), 1, "{t:?}");
        let order = &t.terms[0];
        assert_eq!(order.table.as_deref(), Some("public.orders"));
        assert_eq!(order.attributes[0].value_type, "decimal");
        assert_eq!(order.attributes[1].value_type, "ref");
        assert_eq!(order.attributes[0].column.as_deref(), Some("total"));
    }
}
