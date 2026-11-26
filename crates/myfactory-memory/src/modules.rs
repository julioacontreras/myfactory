//! Servicio `ModuleService`: los módulos de cada proyecto.
//!
//! Un módulo es un nombre, un tipo, una carpeta `<nombre>/` en el repositorio
//! del proyecto y su propio plan. myfactory-memory es el único servicio que
//! crea, cambia y borra módulos. Crear y borrar cambian el repositorio, así
//! que van con el bloqueo del proyecto y en un solo commit.
//!
//! Un módulo creado desde un análisis se migra o se importa:
//! - Migrado: empieza vacío (el código legacy no se copia). Su contenido sale
//!   de sus reglas (`<módulo>/rules/`), que extrae myfactory-analyzer y
//!   aprueba una persona ([`Modules::approve_rules`]).
//! - Importado (`imported`): empieza con una copia de su carpeta de legacy/ y
//!   se queda con ese código; no tiene reglas, solo se despliega.
//!
//! Un módulo también se importa sin legacy: su código llega en un zip que va
//! directo a su carpeta (`ImportZip` con `module_name`, ver
//! [`insert_imported`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use myfactory_proto::memory::v1::{
    ApproveRulesRequest, CreateModulesRequest, CreateModulesResponse, DatabaseSchema,
    DatabaseSchemaPlan, DeleteModuleRequest, DeleteModuleResponse, GetModuleRequest,
    GetServiceSchemaRequest, ListModulesRequest, ListModulesResponse, Module, ModuleKind,
    NewModule, PlanServiceSchemaRequest, RenameModuleRequest, RenameModuleResponse,
    SaveRulesRequest, SaveRulesResponse, SaveServiceSchemaRequest, UpdateModuleRequest,
    module_service_server::ModuleService,
};
use myfactory_proto::tracking::v1::StepStatus;
use myfactory_rpc::json::{json_to_struct, struct_to_json};
use sqlx::{Row, postgres::PgRow};
use tonic::{Request, Response, Status};
use uuid::Uuid;

use crate::error::{Error, Result, invalid, not_found, parse_uuid};
use crate::projects::{load, timestamp};
use crate::workspace::{LEGACY_DIR, SLUG, sync_graph, validate_path};
use crate::{Ctx, git, lock, tracker};

/// Módulos que se pueden crear en una petición.
const MAX_MODULES: usize = 50;
const MAX_PLAN_BYTES: usize = 1024 * 1024;

/// Fila de `modules`.
pub struct ModuleRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub kind: String,
    pub source_path: String,
    pub analysis_id: Option<Uuid>,
    pub analysis: Option<serde_json::Value>,
    pub plan_markdown: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub rules_commit: String,
    pub rules_approved_by: String,
    pub rules_approved_at: Option<DateTime<Utc>>,
    pub imported: bool,
    pub port: i32,
}

const COLUMNS: &str = "id, project_id, name, kind, source_path, analysis_id, analysis, \
    plan_markdown, created_at, updated_at, rules_commit, rules_approved_by, rules_approved_at, \
    imported, port";

/// Primer puerto de cada tipo de módulo. Cada tipo tiene 1000 puertos.
pub fn base_port(kind: &str) -> i32 {
    match kind {
        "frontend" => 9000,
        "api" => 7000,
        _ => 6000,
    }
}

/// Siguiente puerto libre del tipo que empieza en `base` en el proyecto
/// `project` (expresiones SQL): uno más que el mayor que ya tenga ese tipo
/// (los huecos de módulos borrados no se reutilizan).
fn next_port_sql(project: &str, base: &str) -> String {
    format!(
        "(SELECT COALESCE(MAX(port) + 1, {base}) FROM modules \
          WHERE project_id = {project} AND port >= {base} AND port < {base} + 1000)"
    )
}

impl ModuleRow {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            name: row.try_get("name")?,
            kind: row.try_get("kind")?,
            source_path: row.try_get("source_path")?,
            analysis_id: row.try_get("analysis_id")?,
            analysis: row.try_get("analysis")?,
            plan_markdown: row.try_get("plan_markdown")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            rules_commit: row.try_get("rules_commit")?,
            rules_approved_by: row.try_get("rules_approved_by")?,
            rules_approved_at: row.try_get("rules_approved_at")?,
            imported: row.try_get("imported")?,
            port: row.try_get("port")?,
        })
    }

    pub fn to_proto(&self) -> Module {
        Module {
            id: self.id.to_string(),
            project_id: self.project_id.to_string(),
            name: self.name.clone(),
            kind: kind_from_db(&self.kind) as i32,
            path: self.name.clone(),
            source_path: self.source_path.clone(),
            analysis_id: self.analysis_id.map(|a| a.to_string()).unwrap_or_default(),
            analysis: self.analysis.as_ref().and_then(json_to_struct),
            plan_markdown: self.plan_markdown.clone(),
            created_at: Some(timestamp(self.created_at)),
            updated_at: Some(timestamp(self.updated_at)),
            rules_commit: self.rules_commit.clone(),
            rules_approved_by: self.rules_approved_by.clone(),
            rules_approved_at: self.rules_approved_at.map(timestamp),
            imported: self.imported,
            port: self.port as u32,
        }
    }
}

fn kind_from_db(kind: &str) -> ModuleKind {
    match kind {
        "frontend" => ModuleKind::Frontend,
        "api" => ModuleKind::Api,
        "service" => ModuleKind::Service,
        _ => ModuleKind::Unspecified,
    }
}

pub fn kind_to_db(kind: i32) -> Result<&'static str> {
    match ModuleKind::try_from(kind) {
        Ok(ModuleKind::Frontend) => Ok("frontend"),
        Ok(ModuleKind::Api) => Ok("api"),
        Ok(ModuleKind::Service) => Ok("service"),
        _ => Err(invalid("kind debe ser frontend, api o service")),
    }
}

/// Nombre de módulo: válido como carpeta y distinto de los reservados.
pub fn validate_name(name: &str) -> Result<String> {
    let name = name.trim();
    if !SLUG.is_match(name) {
        return Err(invalid(format!(
            "el nombre del módulo '{name}' no es válido: usa minúsculas, números y guiones, \
             empieza por una letra y no pases de 40 caracteres"
        )));
    }
    if name == LEGACY_DIR {
        return Err(invalid(format!(
            "'{LEGACY_DIR}' está reservado para el código importado"
        )));
    }
    if name == crate::databases::DATABASES_DIR {
        return Err(invalid(format!(
            "'{}' está reservado para las bases de datos del legacy",
            crate::databases::DATABASES_DIR
        )));
    }
    Ok(name.to_owned())
}

fn validate_plan(plan: &str) -> Result<()> {
    if plan.len() > MAX_PLAN_BYTES {
        return Err(invalid("el plan supera 1 MiB"));
    }
    Ok(())
}

/// Carpeta de origen: vacía o dentro de `legacy/`.
fn validate_source(source: &str) -> Result<String> {
    let source = validate_path(source, "source_path")?;
    if !source.is_empty() && source != LEGACY_DIR && !source.starts_with(&format!("{LEGACY_DIR}/"))
    {
        return Err(invalid(format!(
            "source_path debe estar dentro de {LEGACY_DIR}/"
        )));
    }
    Ok(source)
}

pub(crate) async fn load_module<'e, E>(executor: E, id: Uuid) -> Result<ModuleRow>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM modules WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(executor)
    .await?
    .ok_or_else(|| not_found("el módulo no existe"))?;
    Ok(ModuleRow::from_row(&row)?)
}

/// Módulo ya validado, listo para crear.
struct Prepared {
    name: String,
    kind: &'static str,
    source_path: String,
    analysis_id: Option<Uuid>,
    analysis: Option<serde_json::Value>,
    plan_markdown: String,
    from_project_plan: bool,
    imported: bool,
}

fn prepare(m: &NewModule) -> Result<Prepared> {
    validate_plan(&m.plan_markdown)?;
    let source_path = validate_source(&m.source_path)?;
    if m.imported && source_path.is_empty() {
        return Err(invalid(
            "un módulo importado necesita source_path: la carpeta de legacy/ que se copia",
        ));
    }
    Ok(Prepared {
        name: validate_name(&m.name)?,
        kind: kind_to_db(m.kind)?,
        source_path,
        analysis_id: if m.analysis_id.is_empty() {
            None
        } else {
            Some(parse_uuid(&m.analysis_id, "analysis_id")?)
        },
        analysis: m.analysis.as_ref().map(struct_to_json),
        plan_markdown: m.plan_markdown.clone(),
        from_project_plan: m.from_project_plan,
        imported: m.imported,
    })
}

/// Crea la fila de un módulo importado sin legacy (su código llega en un zip
/// a su carpeta). Se llama con el bloqueo del proyecto, en la transacción del
/// commit que escribe la carpeta.
pub async fn insert_imported<'e, E>(
    executor: E,
    project_id: Uuid,
    name: &str,
    kind: &'static str,
) -> Result<ModuleRow>
where
    E: sqlx::PgExecutor<'e>,
{
    let inserted = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO modules (id, project_id, name, kind, imported, port) \
         VALUES ($1, $2, $3, $4, true, {}) RETURNING {COLUMNS}",
        next_port_sql("$2", "$5")
    )))
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(name)
    .bind(kind)
    .bind(base_port(kind))
    .fetch_one(executor)
    .await;
    match inserted {
        Ok(r) => Ok(ModuleRow::from_row(&r)?),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(Error::AlreadyExists(
            format!("ya existe un módulo llamado {name}"),
        )),
        Err(e) => Err(e.into()),
    }
}

pub struct Modules {
    pub ctx: Arc<Ctx>,
}

impl Modules {
    async fn create(&self, req: CreateModulesRequest) -> Result<CreateModulesResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        if req.modules.is_empty() {
            return Err(invalid("modules es obligatorio"));
        }
        if req.modules.len() > MAX_MODULES {
            return Err(invalid(format!(
                "como máximo {MAX_MODULES} módulos por petición"
            )));
        }
        let mut new = req
            .modules
            .iter()
            .map(prepare)
            .collect::<Result<Vec<_>>>()?;
        for (i, m) in new.iter().enumerate() {
            if new[..i].iter().any(|o| o.name == m.name) {
                return Err(invalid(format!("el nombre '{}' está repetido", m.name)));
            }
        }
        if new.iter().filter(|m| m.from_project_plan).count() > 1 {
            return Err(invalid(
                "el plan anterior del proyecto solo se puede asignar a un módulo",
            ));
        }

        let mut tx = lock::project(&self.ctx.pool, project_id).await?;
        let project = load(&mut *tx, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;

        // Comprobaciones contra el repositorio antes de tocar nada.
        let mut ops = Vec::with_capacity(new.len());
        for m in &mut new {
            if m.from_project_plan {
                m.plan_markdown = project
                    .pending_plan_markdown
                    .clone()
                    .filter(|p| !p.trim().is_empty())
                    .ok_or_else(|| {
                        Error::FailedPrecondition(
                            "el proyecto no tiene un plan anterior pendiente".into(),
                        )
                    })?;
            }
            let taken = git::run_raw(
                &repo,
                ["cat-file", "-e", &format!("{main}:{}", m.name)],
                None,
            )
            .await?
            .status
                == 0;
            if taken {
                return Err(Error::AlreadyExists(format!(
                    "ya existe {}/ en el repositorio",
                    m.name
                )));
            }
            // El origen tiene que existir: de ahí salen sus hechos y sus
            // reglas (migrado) o su código (importado).
            if !m.source_path.is_empty()
                && git::ls_tree(&repo, &main, &m.source_path, false)
                    .await?
                    .is_none()
            {
                return Err(not_found(format!(
                    "la carpeta {} no existe en el repositorio",
                    m.source_path
                )));
            }
            // Importado: copia de su código. Migrado: la carpeta empieza vacía.
            ops.push(if m.imported {
                git::TreeOp::CopyTree {
                    from: m.source_path.clone(),
                    to: m.name.clone(),
                }
            } else {
                git::TreeOp::EmptyDir {
                    path: m.name.clone(),
                }
            });
        }

        let mut rows = Vec::with_capacity(new.len());
        for m in &new {
            let inserted = sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO modules (id, project_id, name, kind, source_path, analysis_id, \
                 analysis, plan_markdown, imported, port) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, {}) RETURNING {COLUMNS}",
                next_port_sql("$2", "$10")
            )))
            .bind(Uuid::now_v7())
            .bind(project_id)
            .bind(&m.name)
            .bind(m.kind)
            .bind(&m.source_path)
            .bind(m.analysis_id)
            .bind(&m.analysis)
            .bind(&m.plan_markdown)
            .bind(m.imported)
            .bind(base_port(m.kind))
            .fetch_one(&mut *tx)
            .await;
            match inserted {
                Ok(r) => rows.push(ModuleRow::from_row(&r)?),
                Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
                    return Err(Error::AlreadyExists(format!(
                        "ya existe un módulo llamado {}",
                        m.name
                    )));
                }
                Err(e) => return Err(e.into()),
            }
        }
        if new.iter().any(|m| m.from_project_plan) {
            sqlx::query(
                "UPDATE projects SET pending_plan_markdown = NULL, updated_at = now() WHERE id = $1",
            )
            .bind(project_id)
            .execute(&mut *tx)
            .await?;
        }

        // Un solo commit con todas las carpetas, sin ficheros en disco.
        let names: Vec<&str> = new.iter().map(|m| m.name.as_str()).collect();
        let message = if names.len() == 1 {
            format!("Módulo {} creado", names[0])
        } else {
            format!("Módulos creados: {}", names.join(", "))
        };
        let commit = self.commit_ops(&repo, &main, &ops, &message).await?;
        let changed = git::changed_paths(&repo, &main, &commit).await?;
        tx.commit().await?;

        let who = if req.requested_by.trim().is_empty() {
            "usuario"
        } else {
            req.requested_by.trim()
        };
        for row in &rows {
            let mut step = tracker::step(
                &req.project_id,
                "module.create",
                StepStatus::Succeeded,
                if row.source_path.is_empty() {
                    format!("Módulo {} ({}) creado por {who}", row.name, row.kind)
                } else if row.imported {
                    format!(
                        "Módulo {} ({}) importado por {who} desde {}, sin migrar",
                        row.name, row.kind, row.source_path
                    )
                } else {
                    format!(
                        "Módulo {} ({}) creado por {who} a partir de {}",
                        row.name, row.kind, row.source_path
                    )
                },
            );
            step.module_id = row.id.to_string();
            step.commit = commit.clone();
            tracker::record_best_effort(&self.ctx.tracker, step).await;
        }
        sync_graph(&self.ctx, &project, &main, &commit, &changed).await;

        Ok(CreateModulesResponse {
            modules: rows.iter().map(ModuleRow::to_proto).collect(),
            commit,
        })
    }

    /// Aplica `ops` sobre main en un worktree sin checkout y avanza main.
    /// Debe llamarse con el bloqueo del proyecto.
    pub(crate) async fn commit_ops(
        &self,
        repo: &std::path::Path,
        main: &str,
        ops: &[git::TreeOp],
        message: &str,
    ) -> Result<String> {
        let staging = tempfile::Builder::new()
            .prefix(".module-")
            .tempdir_in(&self.ctx.config.worktrees_dir)
            .map_err(|e| Error::Internal(e.into()))?;
        let wt_path = staging.path().join("worktree");
        git::worktree_add(repo, &wt_path, main, None, true).await?;
        let result = async {
            let commit = git::commit_tree_ops(&wt_path, ops, message).await?;
            if commit != main {
                git::update_ref(repo, &commit, Some(main)).await?;
            }
            Ok::<_, Error>(commit)
        }
        .await;
        let _ = git::worktree_remove(repo, &wt_path, None).await;
        result
    }

    async fn list(&self, req: ListModulesRequest) -> Result<ListModulesResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        load(&self.ctx.pool, project_id).await?;
        // Los UUID v7 crecen con el tiempo: ordenar por id es ordenar por creación.
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM modules WHERE project_id = $1 ORDER BY id"
        )))
        .bind(project_id)
        .fetch_all(&self.ctx.pool)
        .await?;
        let mut modules = Vec::with_capacity(rows.len());
        for r in &rows {
            modules.push(ModuleRow::from_row(r)?.to_proto());
        }
        Ok(ListModulesResponse { modules })
    }

    async fn update(&self, req: UpdateModuleRequest) -> Result<Module> {
        let id = parse_uuid(&req.module_id, "module_id")?;
        let kind = req.kind.map(kind_to_db).transpose()?;
        if let Some(plan) = &req.plan_markdown {
            validate_plan(plan)?;
        }
        let analysis = req.analysis.as_ref().map(struct_to_json);
        // Si cambia de tipo, cambia también de rango de puertos.
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE modules m SET \
               port = CASE WHEN $2::text IS NULL OR $2::text = m.kind THEN m.port ELSE {} END, \
               kind = COALESCE($2, kind), \
               plan_markdown = COALESCE($3, plan_markdown), \
               analysis = CASE WHEN $4 THEN $5 ELSE analysis END, \
               updated_at = now() \
             WHERE id = $1 RETURNING {COLUMNS}",
            next_port_sql("m.project_id", "$6")
        )))
        .bind(id)
        .bind(kind)
        .bind(&req.plan_markdown)
        .bind(analysis.is_some())
        .bind(&analysis)
        .bind(kind.map(base_port).unwrap_or(0))
        .fetch_optional(&self.ctx.pool)
        .await?
        .ok_or_else(|| not_found("el módulo no existe"))?;
        let row = ModuleRow::from_row(&row)?;
        let mut changed = Vec::new();
        if kind.is_some() {
            changed.push("tipo");
        }
        if req.plan_markdown.is_some() {
            changed.push("plan");
        }
        if analysis.is_some() {
            changed.push("análisis");
        }
        if !changed.is_empty() {
            let mut step = tracker::step(
                &row.project_id.to_string(),
                "module.update",
                StepStatus::Succeeded,
                format!("Módulo {} actualizado: {}", row.name, changed.join(", ")),
            );
            step.module_id = row.id.to_string();
            tracker::record_best_effort(&self.ctx.tracker, step).await;
        }
        Ok(row.to_proto())
    }

    /// Cambia el nombre y mueve la carpeta en un commit (copia a la carpeta
    /// nueva y quita la vieja, sin ficheros en disco).
    async fn rename(&self, req: RenameModuleRequest) -> Result<RenameModuleResponse> {
        let id = parse_uuid(&req.module_id, "module_id")?;
        let name = validate_name(&req.name)?;
        let module = load_module(&self.ctx.pool, id).await?;
        let mut tx = lock::project(&self.ctx.pool, module.project_id).await?;
        let project = load(&mut *tx, module.project_id).await?;
        let module = load_module(&mut *tx, id).await?;
        if module.name == name {
            return Err(invalid("el módulo ya se llama así"));
        }
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let taken = git::run_raw(&repo, ["cat-file", "-e", &format!("{main}:{name}")], None)
            .await?
            .status
            == 0;
        if taken {
            return Err(Error::AlreadyExists(format!(
                "ya existe {name}/ en el repositorio"
            )));
        }
        let updated = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE modules SET name = $2, updated_at = now() WHERE id = $1 RETURNING {COLUMNS}"
        )))
        .bind(id)
        .bind(&name)
        .fetch_one(&mut *tx)
        .await;
        let row = match updated {
            Ok(r) => ModuleRow::from_row(&r)?,
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
                return Err(Error::AlreadyExists(format!(
                    "ya existe un módulo llamado {name}"
                )));
            }
            Err(e) => return Err(e.into()),
        };
        // Si la carpeta no está en el repositorio (no debería pasar), solo
        // cambia el nombre.
        let has_dir = git::ls_tree(&repo, &main, &module.name, false)
            .await?
            .is_some();
        let ops = if has_dir {
            vec![
                git::TreeOp::CopyTree {
                    from: module.name.clone(),
                    to: name.clone(),
                },
                git::TreeOp::Remove {
                    path: module.name.clone(),
                },
            ]
        } else {
            vec![git::TreeOp::EmptyDir { path: name.clone() }]
        };
        let commit = self
            .commit_ops(
                &repo,
                &main,
                &ops,
                &format!("Módulo {} renombrado a {name}", module.name),
            )
            .await?;
        let changed = git::changed_paths(&repo, &main, &commit).await?;
        tx.commit().await?;

        let who = if req.requested_by.trim().is_empty() {
            "usuario"
        } else {
            req.requested_by.trim()
        };
        let mut step = tracker::step(
            &module.project_id.to_string(),
            "module.rename",
            StepStatus::Succeeded,
            format!("Módulo {} renombrado a {name} por {who}", module.name),
        );
        step.module_id = module.id.to_string();
        step.commit = commit.clone();
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        sync_graph(&self.ctx, &project, &main, &commit, &changed).await;
        Ok(RenameModuleResponse {
            module: Some(row.to_proto()),
            commit,
        })
    }

    async fn delete(&self, req: DeleteModuleRequest) -> Result<DeleteModuleResponse> {
        let id = parse_uuid(&req.module_id, "module_id")?;
        let module = load_module(&self.ctx.pool, id).await?;
        let mut tx = lock::project(&self.ctx.pool, module.project_id).await?;
        let project = load(&mut *tx, module.project_id).await?;
        let module = load_module(&mut *tx, id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        sqlx::query("DELETE FROM modules WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        let ops = [git::TreeOp::Remove {
            path: module.name.clone(),
        }];
        let commit = self
            .commit_ops(
                &repo,
                &main,
                &ops,
                &format!("Módulo {} borrado", module.name),
            )
            .await?;
        let changed = git::changed_paths(&repo, &main, &commit).await?;
        tx.commit().await?;

        let who = if req.requested_by.trim().is_empty() {
            "usuario"
        } else {
            req.requested_by.trim()
        };
        let mut step = tracker::step(
            &module.project_id.to_string(),
            "module.delete",
            StepStatus::Succeeded,
            format!("Módulo {} borrado por {who}", module.name),
        );
        step.module_id = module.id.to_string();
        step.commit = commit.clone();
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        sync_graph(&self.ctx, &project, &main, &commit, &changed).await;
        Ok(DeleteModuleResponse { commit })
    }
}

impl Modules {
    /// Aprueba las reglas del módulo tal como están en main. Si no pasan el
    /// validador, no se aprueban y el error lista los problemas.
    pub async fn approve_rules(&self, req: ApproveRulesRequest) -> Result<Module> {
        let id = parse_uuid(&req.module_id, "module_id")?;
        let module = load_module(&self.ctx.pool, id).await?;
        let mut tx = lock::project(&self.ctx.pool, module.project_id).await?;
        let project = load(&mut *tx, module.project_id).await?;
        let module = load_module(&mut *tx, id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        let dir = format!("{}/rules", module.name);
        let files = Self::read_rules(&repo, &main, &module.name).await?;
        if files.is_empty() {
            return Err(Error::FailedPrecondition(format!(
                "el módulo {} no tiene reglas en {dir}/",
                module.name
            )));
        }
        let (set, mut issues) = myfactory_rules::RuleSet::parse(&files);
        let mut report = myfactory_rules::validate(&set, &myfactory_rules::Options::default());
        issues.append(&mut report.issues);
        // Si pasan el validador, también tienen que tener tipos coherentes
        // (los necesita el generador de código).
        if issues
            .iter()
            .all(|i| i.severity != myfactory_rules::Severity::Error)
        {
            issues.extend(myfactory_ir::type_issues(&module.name, &set));
        }
        let report = myfactory_rules::Report { issues };
        if !report.is_valid() {
            let errors: Vec<String> = report.errors().take(20).map(ToString::to_string).collect();
            return Err(Error::FailedPrecondition(format!(
                "las reglas de {} no son válidas:\n{}",
                module.name,
                errors.join("\n")
            )));
        }
        let who = if req.requested_by.trim().is_empty() {
            "usuario".to_owned()
        } else {
            req.requested_by.trim().chars().take(100).collect()
        };
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE modules SET rules_commit = $2, rules_approved_by = $3, \
             rules_approved_at = now(), updated_at = now() WHERE id = $1 RETURNING {COLUMNS}"
        )))
        .bind(id)
        .bind(&main)
        .bind(&who)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        let row = ModuleRow::from_row(&row)?;
        let mut step = tracker::step(
            &row.project_id.to_string(),
            "module.rules_approved",
            StepStatus::Succeeded,
            format!("Reglas de {} aprobadas por {who}", row.name),
        );
        step.module_id = row.id.to_string();
        step.commit = main;
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        Ok(row.to_proto())
    }
}

/// Tamaño máximo de un fichero de reglas.
const MAX_RULES_FILE: u64 = 8 * 1024 * 1024;

impl Modules {
    /// Reglas del módulo en `commit`, por nombre de fichero.
    pub(crate) async fn read_rules(
        repo: &std::path::Path,
        commit: &str,
        module: &str,
    ) -> Result<BTreeMap<String, String>> {
        let dir = format!("{module}/rules");
        let entries = git::ls_tree(repo, commit, &dir, false)
            .await?
            .unwrap_or_default();
        let mut files = BTreeMap::new();
        for e in entries
            .iter()
            .filter(|e| !e.is_dir && e.path.ends_with(".json"))
        {
            let Some((bytes, truncated)) =
                git::read_blob(repo, commit, &e.path, MAX_RULES_FILE).await?
            else {
                continue;
            };
            if truncated {
                return Err(Error::FailedPrecondition(format!(
                    "{} supera {} MiB",
                    e.path,
                    MAX_RULES_FILE / 1024 / 1024
                )));
            }
            let name = e.path.rsplit('/').next().unwrap_or_default().to_owned();
            files.insert(name, String::from_utf8_lossy(&bytes).into_owned());
        }
        Ok(files)
    }

    /// Guarda ficheros de reglas escritos por una persona (ver el .proto).
    pub async fn save_rules(&self, req: SaveRulesRequest) -> Result<SaveRulesResponse> {
        let id = parse_uuid(&req.module_id, "module_id")?;
        if req.files.is_empty() {
            return Err(invalid("files es obligatorio"));
        }
        for (name, content) in &req.files {
            if !myfactory_rules::FILES.contains(&name.as_str()) {
                return Err(invalid(format!(
                    "{name} no es un fichero de reglas: solo {}",
                    myfactory_rules::FILES.join(", ")
                )));
            }
            if content.len() as u64 > MAX_RULES_FILE {
                return Err(invalid(format!("{name} supera 8 MiB")));
            }
        }
        let files: BTreeMap<String, String> = req.files.into_iter().collect();
        self.write_rules(id, files, &req.requested_by, WriteRules::default())
            .await
    }

    /// Valida y guarda ficheros de reglas en un commit (ver
    /// [`Modules::save_rules`]). `opts` dice si hay que comprobar que no
    /// cambiaron desde otro commit y el mensaje del commit.
    pub(crate) async fn write_rules(
        &self,
        id: Uuid,
        files: BTreeMap<String, String>,
        requested_by: &str,
        opts: WriteRules,
    ) -> Result<SaveRulesResponse> {
        let module = load_module(&self.ctx.pool, id).await?;
        let mut tx = lock::project(&self.ctx.pool, module.project_id).await?;
        let project = load(&mut *tx, module.project_id).await?;
        let module = load_module(&mut *tx, id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;

        let current = Self::read_rules(&repo, &main, &module.name).await?;
        if let Some(base) = opts.base_commit.as_deref() {
            let before = Self::read_rules(&repo, base, &module.name).await?;
            let changed: Vec<&str> = files
                .keys()
                .filter(|n| before.get(*n) != current.get(*n))
                .map(String::as_str)
                .collect();
            if !changed.is_empty() {
                return Err(Error::FailedPrecondition(format!(
                    "{} de {} ha cambiado desde que lo abriste: recarga y vuelve a hacer los cambios",
                    changed.join(", "),
                    module.name
                )));
            }
        }
        // Se valida lo que quedará: lo que hay más lo que llega.
        let mut all = current;
        for (name, content) in &files {
            all.insert(name.clone(), content.clone());
        }
        let (set, mut issues) = myfactory_rules::RuleSet::parse(&all);
        let mut report = myfactory_rules::validate(&set, &myfactory_rules::Options::default());
        issues.append(&mut report.issues);
        // Si pasan el validador, también tienen que tener tipos coherentes
        // (los necesita el generador de código).
        if issues
            .iter()
            .all(|i| i.severity != myfactory_rules::Severity::Error)
        {
            issues.extend(myfactory_ir::type_issues(&module.name, &set));
        }
        let report = myfactory_rules::Report { issues };
        if !report.is_valid() {
            let errors: Vec<String> = report.errors().take(30).map(ToString::to_string).collect();
            return Err(invalid(format!(
                "las reglas no son válidas; no se ha guardado nada:\n{}",
                errors.join("\n")
            )));
        }
        // Se guardan con el formato de siempre (dos espacios): así los diffs
        // entre versiones se leen bien.
        let formatted = set.to_files();
        let ops: Vec<git::TreeOp> = files
            .keys()
            .map(|name| git::TreeOp::WriteFile {
                path: format!("{}/rules/{name}", module.name),
                content: formatted
                    .get(name)
                    .cloned()
                    .unwrap_or_default()
                    .into_bytes(),
            })
            .collect();
        let who: String = if requested_by.trim().is_empty() {
            "usuario".to_owned()
        } else {
            requested_by.trim().chars().take(100).collect()
        };
        let names: Vec<&str> = files.keys().map(String::as_str).collect();
        let message = match opts.message.as_deref().map(str::trim) {
            Some(m) if !m.is_empty() => format!(
                "rules: {}: {} (por {who})",
                module.name,
                m.chars().take(200).collect::<String>()
            ),
            _ => format!(
                "rules: {} editadas por {who} ({})",
                module.name,
                names.join(", ")
            ),
        };
        let commit = self.commit_ops(&repo, &main, &ops, &message).await?;
        let changed = git::changed_paths(&repo, &main, &commit).await?;
        invalidate_rules(&mut *tx, module.project_id, &changed).await?;
        let row = load_module(&mut *tx, id).await?;
        tx.commit().await?;

        let mut step = tracker::step(
            &module.project_id.to_string(),
            "module.rules_edited",
            StepStatus::Succeeded,
            if changed.is_empty() {
                format!("Reglas de {} guardadas por {who} sin cambios", module.name)
            } else if modules_with_rules_changes(&changed).is_empty() {
                format!(
                    "Reglas de {} editadas por {who} ({}): siguen aprobadas",
                    module.name,
                    names.join(", ")
                )
            } else {
                format!(
                    "Reglas de {} editadas por {who}: hay que volver a aprobarlas",
                    module.name
                )
            },
        );
        step.module_id = module.id.to_string();
        step.commit = commit.clone();
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        sync_graph(&self.ctx, &project, &main, &commit, &changed).await;
        Ok(SaveRulesResponse {
            module: Some(row.to_proto()),
            commit,
            warnings: report
                .warnings()
                .take(100)
                .map(ToString::to_string)
                .collect(),
        })
    }
}

/// Opciones de [`Modules::write_rules`].
#[derive(Default)]
pub(crate) struct WriteRules {
    /// Rechaza el cambio si los ficheros que se escriben no están en main
    /// como estaban en este commit.
    pub base_commit: Option<String>,
    /// Mensaje del commit, en vez del de siempre.
    pub message: Option<String>,
}

/// Módulos cuyo `rules/` aparece en `changed` (rutas del repositorio).
pub fn modules_with_rules_changes(changed: &[String]) -> Vec<String> {
    let names: BTreeSet<String> = changed
        .iter()
        .filter_map(|p| {
            let mut parts = p.split('/');
            let module = parts.next()?;
            let in_rules = parts.next()? == "rules";
            // Los escenarios son pruebas del Verifier y endpoints.json es la
            // selección del paso Plan: no cambian las reglas, así que no
            // quitan la aprobación.
            let file = parts.next();
            let keeps = matches!(
                file,
                Some(myfactory_rules::SCENARIOS | myfactory_rules::ENDPOINTS)
            );
            (in_rules && !keeps).then(|| module.to_owned())
        })
        .collect();
    names.into_iter().collect()
}

/// Quita la aprobación de las reglas de los módulos cuyo `rules/` cambió.
/// Se llama dentro de la transacción del cambio (integración o rollback).
/// Devuelve los módulos que la perdieron.
pub async fn invalidate_rules<'e, E>(
    executor: E,
    project_id: Uuid,
    changed: &[String],
) -> Result<Vec<String>>
where
    E: sqlx::PgExecutor<'e>,
{
    let names = modules_with_rules_changes(changed);
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        "UPDATE modules SET rules_commit = '', rules_approved_by = '', rules_approved_at = NULL, \
         updated_at = now() \
         WHERE project_id = $1 AND name = ANY($2) AND rules_commit <> '' RETURNING name",
    )
    .bind(project_id)
    .bind(&names)
    .fetch_all(executor)
    .await?;
    Ok(rows)
}

#[tonic::async_trait]
impl ModuleService for Modules {
    async fn create_modules(
        &self,
        r: Request<CreateModulesRequest>,
    ) -> std::result::Result<Response<CreateModulesResponse>, Status> {
        Ok(Response::new(self.create(r.into_inner()).await?))
    }

    async fn list_modules(
        &self,
        r: Request<ListModulesRequest>,
    ) -> std::result::Result<Response<ListModulesResponse>, Status> {
        Ok(Response::new(self.list(r.into_inner()).await?))
    }

    async fn get_module(
        &self,
        r: Request<GetModuleRequest>,
    ) -> std::result::Result<Response<Module>, Status> {
        let id = parse_uuid(&r.get_ref().module_id, "module_id")?;
        Ok(Response::new(
            load_module(&self.ctx.pool, id).await?.to_proto(),
        ))
    }

    async fn update_module(
        &self,
        r: Request<UpdateModuleRequest>,
    ) -> std::result::Result<Response<Module>, Status> {
        Ok(Response::new(self.update(r.into_inner()).await?))
    }

    async fn delete_module(
        &self,
        r: Request<DeleteModuleRequest>,
    ) -> std::result::Result<Response<DeleteModuleResponse>, Status> {
        Ok(Response::new(self.delete(r.into_inner()).await?))
    }

    async fn rename_module(
        &self,
        r: Request<RenameModuleRequest>,
    ) -> std::result::Result<Response<RenameModuleResponse>, Status> {
        Ok(Response::new(self.rename(r.into_inner()).await?))
    }

    async fn approve_rules(
        &self,
        r: Request<ApproveRulesRequest>,
    ) -> std::result::Result<Response<Module>, Status> {
        Ok(Response::new(self.approve_rules(r.into_inner()).await?))
    }

    async fn save_rules(
        &self,
        r: Request<SaveRulesRequest>,
    ) -> std::result::Result<Response<SaveRulesResponse>, Status> {
        Ok(Response::new(self.save_rules(r.into_inner()).await?))
    }

    async fn get_service_schema(
        &self,
        r: Request<GetServiceSchemaRequest>,
    ) -> std::result::Result<Response<DatabaseSchema>, Status> {
        Ok(Response::new(
            self.get_service_schema(r.into_inner()).await?,
        ))
    }

    async fn plan_service_schema(
        &self,
        r: Request<PlanServiceSchemaRequest>,
    ) -> std::result::Result<Response<DatabaseSchemaPlan>, Status> {
        Ok(Response::new(
            self.plan_service_schema(r.into_inner()).await?,
        ))
    }

    async fn save_service_schema(
        &self,
        r: Request<SaveServiceSchemaRequest>,
    ) -> std::result::Result<Response<SaveRulesResponse>, Status> {
        Ok(Response::new(
            self.save_service_schema(r.into_inner()).await?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenarios_do_not_invalidate_rules() {
        let changed = |p: &[&str]| {
            modules_with_rules_changes(&p.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(
            changed(&["api/rules/rules.json", "api/src/main.rs"]),
            ["api"]
        );
        assert!(changed(&["api/rules/scenarios.json"]).is_empty());
        assert!(changed(&["api/rules/endpoints.json"]).is_empty());
        assert_eq!(
            changed(&["api/rules/scenarios.json", "auth/rules/operations.json"]),
            ["auth"]
        );
    }

    #[test]
    fn names() {
        assert_eq!(validate_name(" web ").unwrap(), "web");
        assert!(validate_name("api-pagos2").is_ok());
        for bad in ["", "Web", "1api", "a b", "a/b", "..", "legacy", "-x", "ñu"] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
        assert!(validate_name(&"a".repeat(41)).is_err());
    }

    #[test]
    fn sources() {
        assert_eq!(validate_source("").unwrap(), "");
        assert_eq!(
            validate_source("legacy/shop/web/").unwrap(),
            "legacy/shop/web"
        );
        assert_eq!(validate_source("legacy").unwrap(), "legacy");
        assert!(validate_source("web").is_err());
        assert!(validate_source("legacy/../x").is_err());
        assert!(validate_source("legacyx/a").is_err());
    }
}
