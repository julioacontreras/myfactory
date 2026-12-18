//! Editor del schema de un servicio (pestaña Edit de Database).
//!
//! Las tablas de un servicio no se guardan en un `schema.sql`: salen de su
//! vocabulario (`<módulo>/rules/vocabulary.json`, ver
//! `myfactory_codegen_rust::servicedb`). El editor las ve como un
//! [`Schema`](myfactory_dbschema::Schema) y, al guardar, el schema editado
//! vuelve a ser el vocabulario, que se guarda como con `SaveRules`: se valida
//! con el resto de las reglas y quita su aprobación.

use std::collections::{BTreeMap, BTreeSet};

use myfactory_codegen_rust::servicedb;
use myfactory_dbschema::{Issue, Level, Plan, Renames, Schema};
use myfactory_proto::memory::v1::{
    DatabaseSchema, DatabaseSchemaPlan, GetServiceSchemaRequest, PlanServiceSchemaRequest,
    SaveRulesResponse, SaveServiceSchemaRequest,
};
use myfactory_rules::{
    FlowStep, OPERATIONS, Operations, RuleSet, Severity, VOCABULARY, Vocabulary, feel,
};
use uuid::Uuid;

use crate::error::{Error, Result, invalid, parse_uuid};
use crate::git;
use crate::modules::{Modules, WriteRules, load_module};
use crate::projects::load;

/// Tamaño máximo del schema editado (en JSON).
const MAX_SCHEMA_BYTES: usize = 16 * 1024 * 1024;

/// Cabecera del SQL de un servicio: no es una migración que se guarde.
const SQL_NOTE: &str = "-- For reference: a service creates its tables with src/generated/schema.sql,\n\
     -- which is regenerated from its vocabulary and only adds new tables and columns.\n\n";

/// Lo que está mal en las reglas, como problemas del editor.
fn rule_issues(set: &RuleSet, module: &str) -> Vec<Issue> {
    let mut issues = myfactory_rules::validate(set, &myfactory_rules::Options::default()).issues;
    if issues.iter().all(|i| i.severity != Severity::Error) {
        issues.extend(myfactory_ir::type_issues(module, set));
    }
    issues
        .into_iter()
        .map(|i| Issue {
            level: match i.severity {
                Severity::Error => Level::Error,
                Severity::Warning => Level::Warning,
            },
            at: if i.path.is_empty() {
                i.file
            } else {
                format!("{} {}", i.file, i.path)
            },
            message: i.message,
        })
        .collect()
}

fn edited(schema_json: &str, renames_json: &str) -> Result<(Schema, Renames)> {
    if schema_json.len() > MAX_SCHEMA_BYTES {
        return Err(invalid(format!(
            "the schema exceeds {} MiB",
            MAX_SCHEMA_BYTES / 1024 / 1024
        )));
    }
    let mut schema: Schema = serde_json::from_str(schema_json)
        .map_err(|e| invalid(format!("the schema is not valid: {e}")))?;
    schema.version = myfactory_dbschema::VERSION.into();
    let renames = if renames_json.trim().is_empty() {
        Renames::default()
    } else {
        serde_json::from_str(renames_json)
            .map_err(|e| invalid(format!("the renames are not valid: {e}")))?
    };
    Ok((schema, renames))
}

/// El plan del editor y el vocabulario nuevo (si cambia).
struct ServicePlan {
    plan: Plan,
    vocabulary: Vocabulary,
    changed: bool,
    /// `operations.json` con las referencias a tablas borradas o renombradas
    /// arregladas, si cambia.
    operations: Option<Operations>,
}

fn notice(at: String, message: String) -> Issue {
    Issue {
        level: Level::Warning,
        at: format!("{OPERATIONS} {at}"),
        message,
    }
}

/// Si la expresión usa alguna de las variables `vars`. Si no se puede leer,
/// solo cuenta si es justo el nombre de una.
fn uses(expr: &str, vars: &BTreeSet<String>) -> bool {
    match feel::parse_expr(expr) {
        Ok(e) => e
            .paths()
            .iter()
            .any(|p| p.first().is_some_and(|v| vars.contains(v))),
        Err(_) => vars.iter().any(|v| expr.trim() == v),
    }
}

/// Lleva a `operations.json` las tablas que se borran (`removed`) o se
/// renombran (`renamed`, id viejo → nuevo): quita de cada operación lo que
/// solo existe por un término borrado (`reads`/`writes`, campos `ref`, los
/// pasos que lo cargan, crean, guardan o borran, y lo que devuelve de él) y
/// cambia el id de los renombrados. Lo que además lo use en una condición o
/// una regla se queda: la validación lo marca y se arregla a mano. Devuelve
/// las operaciones nuevas (si cambian) y un aviso por cada cambio.
fn cascade(
    ops: &Operations,
    removed: &BTreeSet<String>,
    renamed: &BTreeMap<String, String>,
) -> (Option<Operations>, Vec<Issue>) {
    let mut next = ops.clone();
    let mut notes = Vec::new();
    let rename = |t: &mut String| {
        if let Some(to) = renamed.get(t.as_str()) {
            *t = to.clone();
        }
    };
    for o in &mut next.operations {
        let op = o.id.clone();
        for (field, list) in [("reads", &mut o.reads), ("writes", &mut o.writes)] {
            list.retain(|t| {
                let keep = !removed.contains(t);
                if !keep {
                    notes.push(notice(
                        format!("{op}.{field}"),
                        format!("`{t}` is removed (the table is deleted)"),
                    ));
                }
                keep
            });
            list.iter_mut().for_each(rename);
        }
        for (field, attrs) in [("input", &mut o.input), ("output", &mut o.output)] {
            attrs.retain(|a| {
                let gone = a.reference.as_ref().is_some_and(|r| removed.contains(r));
                if gone {
                    notes.push(notice(
                        format!("{op}.{field}"),
                        format!(
                            "field `{}` is removed (`ref: {}`, the table is deleted)",
                            a.id,
                            a.reference.as_deref().unwrap_or_default()
                        ),
                    ));
                }
                !gone
            });
            for a in attrs.iter_mut() {
                if let Some(r) = a.reference.as_mut() {
                    rename(r);
                }
            }
        }

        // Pasos que cargan, listan o crean un término borrado: su variable
        // queda muerta.
        let mut dead: BTreeSet<String> = BTreeSet::new();
        let mut flow = Vec::with_capacity(o.flow.len());
        for (i, step) in std::mem::take(&mut o.flow).into_iter().enumerate() {
            let at = format!("{op}.flow[{i}]");
            let (kind, var, term) = match &step {
                FlowStep::Load { var, term, .. } => ("load", var, Some(term)),
                FlowStep::List { var, term, .. } => ("list", var, Some(term)),
                FlowStep::Create { var, term, .. } => ("create", var, Some(term)),
                _ => ("", &String::new(), None),
            };
            if let Some(t) = term
                && removed.contains(t)
            {
                notes.push(notice(
                    at,
                    format!("the {kind} step of `{t}` is removed (the table is deleted)"),
                ));
                dead.insert(var.clone());
                continue;
            }
            let drop = match &step {
                FlowStep::Save { var, .. } | FlowStep::Delete { var, .. } => dead.contains(var),
                FlowStep::Set { target, .. } | FlowStep::Append { target, .. } => {
                    target.split('.').next().is_some_and(|v| dead.contains(v))
                }
                _ => false,
            };
            if drop {
                notes.push(notice(
                    at,
                    "the step is removed: it uses a variable from a table that is deleted".to_owned(),
                ));
                continue;
            }
            flow.push((i, step));
        }
        for (i, step) in flow.iter_mut() {
            match step {
                FlowStep::Load { term, .. }
                | FlowStep::List { term, .. }
                | FlowStep::Create { term, .. } => rename(term),
                FlowStep::Return { values } if !dead.is_empty() => {
                    values.retain(|field, expr| {
                        let gone = uses(expr, &dead);
                        if gone {
                            notes.push(notice(
                                format!("{op}.flow[{i}].values"),
                                format!("it no longer returns `{field}` (the table is deleted)"),
                            ));
                        }
                        !gone
                    });
                }
                _ => {}
            }
        }
        o.flow = flow.into_iter().map(|(_, s)| s).collect();
    }
    // Un aviso por cada término renombrado que usaban las operaciones.
    let before = serde_json::to_value(ops).unwrap_or_default().to_string();
    for (from, to) in renamed {
        if before.contains(&format!("\"{from}\"")) {
            notes.push(notice(
                "operations".to_owned(),
                format!("`{from}` becomes `{to}` (the table is renamed)"),
            ));
        }
    }
    if next == *ops {
        (None, notes)
    } else {
        (Some(next), notes)
    }
}

/// Compara el vocabulario de `files` con el schema editado. Pura: se prueba
/// sin base de datos.
fn plan(
    module: &str,
    files: &BTreeMap<String, String>,
    to: &Schema,
    renames: &Renames,
) -> ServicePlan {
    let (set, _) = RuleSet::parse(files);
    let old = set.vocabulary.clone().unwrap_or_else(|| Vocabulary {
        version: myfactory_rules::VERSION.into(),
        terms: Vec::new(),
    });
    let from = servicedb::to_schema(module, &old);
    let mut plan = myfactory_dbschema::plan(module, &from, to, renames);
    let applied = servicedb::to_vocabulary(module, &old, to, renames);
    let fits = !myfactory_dbschema::has_errors(&applied.issues);
    plan.issues.extend(applied.issues);
    let changed = applied.vocabulary != old;
    let mut operations = None;
    if fits && changed {
        let mut next = set.clone();
        next.vocabulary = Some(applied.vocabulary.clone());
        if let Some(ops) = &set.operations {
            let renamed = servicedb::term_renames(module, renames);
            let kept: BTreeSet<&str> = applied
                .vocabulary
                .terms
                .iter()
                .map(|t| t.id.as_str())
                .collect();
            let removed: BTreeSet<String> = old
                .terms
                .iter()
                .map(|t| t.id.clone())
                .filter(|t| !kept.contains(t.as_str()) && !renamed.contains_key(t))
                .collect();
            let (ops, notes) = cascade(ops, &removed, &renamed);
            plan.issues.extend(notes);
            if let Some(ops) = ops {
                next.operations = Some(ops.clone());
                operations = Some(ops);
            }
        }
        plan.issues.extend(rule_issues(&next, module));
    }
    if fits && !changed {
        plan.empty = true;
    }
    if !plan.empty {
        plan.migration_sql = format!("{SQL_NOTE}{}", plan.migration_sql);
    }
    ServicePlan {
        plan,
        vocabulary: applied.vocabulary,
        changed,
        operations,
    }
}

/// Un commit de git (para no pasar a git algo que no lo es).
fn check_commit(c: &str) -> Result<&str> {
    let c = c.trim();
    if c.len() < 7 || c.len() > 64 || !c.chars().all(|x| x.is_ascii_hexdigit()) {
        return Err(invalid(
            "base_commit is not valid: the commit returned by GET .../schema",
        ));
    }
    Ok(c)
}

impl Modules {
    /// Las reglas del módulo en main, el commit y el nombre del módulo.
    async fn service_rules(&self, id: Uuid) -> Result<(String, String, BTreeMap<String, String>)> {
        let module = load_module(&self.ctx.pool, id).await?;
        if module.kind == "frontend" {
            return Err(Error::FailedPrecondition(format!(
                "{} is a frontend: it has no database",
                module.name
            )));
        }
        if module.imported {
            return Err(Error::FailedPrecondition(format!(
                "{} is imported: its database does not come from rules",
                module.name
            )));
        }
        let project = load(&self.ctx.pool, module.project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let files = Self::read_rules(&repo, &main, &module.name).await?;
        Ok((module.name, main, files))
    }

    pub async fn get_service_schema(&self, req: GetServiceSchemaRequest) -> Result<DatabaseSchema> {
        let id = parse_uuid(&req.module_id, "module_id")?;
        let (module, main, files) = self.service_rules(id).await?;
        let (set, _) = RuleSet::parse(&files);
        let voc = set.vocabulary.unwrap_or_else(|| Vocabulary {
            version: myfactory_rules::VERSION.into(),
            terms: Vec::new(),
        });
        let schema = servicedb::to_schema(&module, &voc);
        Ok(DatabaseSchema {
            commit: main,
            schema_json: serde_json::to_string(&schema).map_err(|e| Error::Internal(e.into()))?,
        })
    }

    pub async fn plan_service_schema(
        &self,
        req: PlanServiceSchemaRequest,
    ) -> Result<DatabaseSchemaPlan> {
        let id = parse_uuid(&req.module_id, "module_id")?;
        let (to, renames) = edited(&req.schema_json, &req.renames_json)?;
        let (module, _, files) = self.service_rules(id).await?;
        let p = tokio::task::spawn_blocking(move || plan(&module, &files, &to, &renames))
            .await
            .map_err(|e| Error::Internal(e.into()))?;
        Ok(DatabaseSchemaPlan {
            plan_json: serde_json::to_string(&p.plan).map_err(|e| Error::Internal(e.into()))?,
        })
    }

    pub async fn save_service_schema(
        &self,
        req: SaveServiceSchemaRequest,
    ) -> Result<SaveRulesResponse> {
        let id = parse_uuid(&req.module_id, "module_id")?;
        let base = check_commit(&req.base_commit)?.to_owned();
        let (to, renames) = edited(&req.schema_json, &req.renames_json)?;
        // Se compara con el vocabulario de base_commit, el que se editó.
        let module = load_module(&self.ctx.pool, id).await?;
        let project = load(&self.ctx.pool, module.project_id).await?;
        let files = Self::read_rules(&project.repo(), &base, &module.name).await?;
        let name = module.name.clone();
        let p = tokio::task::spawn_blocking(move || plan(&name, &files, &to, &renames))
            .await
            .map_err(|e| Error::Internal(e.into()))?;
        let errors: Vec<String> = p
            .plan
            .issues
            .iter()
            .filter(|i| i.level == Level::Error)
            .take(30)
            .map(|i| format!("{}: {}", i.at, i.message))
            .collect();
        if !errors.is_empty() {
            return Err(invalid(format!(
                "the schema has errors; nothing was saved:\n{}",
                errors.join("\n")
            )));
        }
        if !p.changed {
            return Err(invalid("there are no changes to save"));
        }
        let content =
            serde_json::to_string_pretty(&p.vocabulary).map_err(|e| Error::Internal(e.into()))?;
        let mut files = BTreeMap::from([(VOCABULARY.to_owned(), content)]);
        if let Some(ops) = p.operations {
            // Mismo formato que el resto de las reglas.
            let set = RuleSet {
                operations: Some(ops),
                ..RuleSet::default()
            };
            files.extend(set.to_files());
        }
        let note = req.message.trim();
        let message = if note.is_empty() {
            "vocabulary edited in the schema editor".to_owned()
        } else {
            note.to_owned()
        };
        // write_rules comprueba (con el bloqueo del proyecto) que el
        // vocabulario no cambió desde base_commit y vuelve a validarlo todo.
        self.write_rules(
            id,
            files,
            &req.requested_by,
            WriteRules {
                base_commit: Some(base),
                message: Some(message),
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> BTreeMap<String, String> {
        let voc = serde_json::json!({
            "version": "rules/v1",
            "terms": [{
                "id": "order",
                "name": "Pedido",
                "attributes": [{"id": "total", "type": "decimal", "required": true}],
                "trace": [],
                "confidence": "high",
                "status": "edited"
            }]
        });
        BTreeMap::from([(VOCABULARY.to_owned(), voc.to_string())])
    }

    #[test]
    fn without_changes_the_plan_is_empty() {
        let f = files();
        let (set, _) = RuleSet::parse(&f);
        let s = servicedb::to_schema("orders", set.vocabulary.as_ref().unwrap());
        let p = plan("orders", &f, &s, &Renames::default());
        assert!(p.plan.empty);
        assert!(!p.changed);
    }

    #[test]
    fn a_new_column_is_a_new_attribute() {
        let f = files();
        let (set, _) = RuleSet::parse(&f);
        let mut s = servicedb::to_schema("orders", set.vocabulary.as_ref().unwrap());
        s.tables[0].columns.push(myfactory_dbschema::Column {
            name: "paid".into(),
            data_type: "boolean".into(),
            nullable: true,
            ..Default::default()
        });
        let p = plan("orders", &f, &s, &Renames::default());
        assert!(p.changed);
        assert!(!p.plan.empty);
        assert!(p.plan.migration_sql.starts_with("-- For reference"));
        assert!(
            !myfactory_dbschema::has_errors(&p.plan.issues),
            "{:?}",
            p.plan.issues
        );
        assert_eq!(p.vocabulary.terms[0].attributes[1].id, "paid");
    }

    /// Un vocabulario con `user` y `profile`, y una operación que lee los dos.
    fn with_profile(fail_on_profile: bool) -> BTreeMap<String, String> {
        let term = |id: &str| {
            serde_json::json!({
                "id": id, "name": id,
                "attributes": [{"id": "id", "type": "string", "required": true}],
                "trace": [], "confidence": "high", "status": "edited"
            })
        };
        let voc =
            serde_json::json!({"version": "rules/v1", "terms": [term("user"), term("profile")]});
        let mut flow = vec![
            serde_json::json!({"step": "load", "as": "user", "term": "user", "key": "input.id", "error": "NOT_FOUND"}),
            serde_json::json!({"step": "load", "as": "profile", "term": "profile", "key": "input.id"}),
        ];
        if fail_on_profile {
            flow.push(
                serde_json::json!({"step": "fail", "when": "profile = null", "error": "NOT_FOUND"}),
            );
        }
        flow.push(
            serde_json::json!({"step": "return", "values": {"user": "user", "profile": "profile"}}),
        );
        let ops = serde_json::json!({
            "version": "rules/v1",
            "operations": [{
                "id": "GetUser", "kind": "query", "description": "Un usuario.",
                "exposure": "internal",
                "input": [{"id": "id", "type": "string", "required": true}],
                "output": [
                    {"id": "user", "type": "ref", "required": true, "ref": "user"},
                    {"id": "profile", "type": "ref", "required": false, "ref": "profile"}
                ],
                "errors": [{"id": "NOT_FOUND", "description": "No está."}],
                "reads": ["user", "profile"],
                "flow": flow,
                "trace": [], "confidence": "high", "status": "edited"
            }]
        });
        BTreeMap::from([
            (VOCABULARY.to_owned(), voc.to_string()),
            (OPERATIONS.to_owned(), ops.to_string()),
        ])
    }

    fn schema_of(f: &BTreeMap<String, String>) -> Schema {
        let (set, issues) = RuleSet::parse(f);
        assert!(issues.is_empty(), "{issues:?}");
        servicedb::to_schema("users", set.vocabulary.as_ref().unwrap())
    }

    #[test]
    fn removing_a_table_removes_it_from_the_operations() {
        let f = with_profile(false);
        let mut s = schema_of(&f);
        s.tables.retain(|t| !t.name.ends_with("profile"));
        let p = plan("users", &f, &s, &Renames::default());
        assert!(
            !myfactory_dbschema::has_errors(&p.plan.issues),
            "{:?}",
            p.plan.issues
        );
        let ops = p.operations.expect("operations.json cambia");
        let o = &ops.operations[0];
        assert_eq!(o.reads, ["user"]);
        assert_eq!(o.output.len(), 1);
        assert_eq!(o.flow.len(), 2);
        let FlowStep::Return { values } = &o.flow[1] else {
            panic!("{:?}", o.flow[1]);
        };
        assert_eq!(values.keys().collect::<Vec<_>>(), ["user"]);
        assert!(
            p.plan
                .issues
                .iter()
                .any(|i| i.at.starts_with("operations.json GetUser.flow[1]"))
        );
    }

    #[test]
    fn a_condition_on_a_removed_table_stays_and_is_an_error() {
        let f = with_profile(true);
        let mut s = schema_of(&f);
        s.tables.retain(|t| !t.name.ends_with("profile"));
        let p = plan("users", &f, &s, &Renames::default());
        let ops = p.operations.expect("operations.json cambia");
        assert!(
            ops.operations[0]
                .flow
                .iter()
                .any(|s| matches!(s, FlowStep::Fail { .. }))
        );
        assert!(myfactory_dbschema::has_errors(&p.plan.issues));
    }

    #[test]
    fn renaming_a_table_renames_it_in_the_operations() {
        let f = with_profile(false);
        let mut s = schema_of(&f);
        let t = s
            .tables
            .iter_mut()
            .find(|t| t.name.ends_with("profile"))
            .unwrap();
        let from = format!("{}.{}", t.schema, t.name);
        t.name = "person".into();
        let to = format!("{}.person", t.schema);
        let renames = Renames {
            tables: vec![myfactory_dbschema::Rename { from, to }],
            ..Default::default()
        };
        let p = plan("users", &f, &s, &renames);
        assert!(
            !myfactory_dbschema::has_errors(&p.plan.issues),
            "{:?}",
            p.plan.issues
        );
        let o = &p.operations.expect("operations.json cambia").operations[0];
        assert_eq!(o.reads, ["user", "person"]);
        assert_eq!(o.output[1].reference.as_deref(), Some("person"));
        assert!(matches!(&o.flow[1], FlowStep::Load { term, .. } if term == "person"));
        assert!(
            p.plan
                .issues
                .iter()
                .any(|i| i.at == "operations.json operations" && i.message.contains("`person`"))
        );
    }

    #[test]
    fn an_index_cannot_be_saved() {
        let f = files();
        let (set, _) = RuleSet::parse(&f);
        let mut s = servicedb::to_schema("orders", set.vocabulary.as_ref().unwrap());
        s.tables[0].indexes.push(myfactory_dbschema::Index {
            name: None,
            columns: vec!["total".into()],
            unique: false,
        });
        let p = plan("orders", &f, &s, &Renames::default());
        assert!(myfactory_dbschema::has_errors(&p.plan.issues));
        assert!(!p.plan.empty);
    }
}
