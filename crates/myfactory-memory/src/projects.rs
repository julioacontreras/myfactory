//! Servicio `ProjectService`: proyectos y ajustes de IA.

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use myfactory_proto::memory::v1::{
    CreateProjectRequest, DeleteProjectRequest, DeleteProjectResponse, GetLlmSettingsRequest,
    GetProjectRequest, ListProjectsRequest, ListProjectsResponse, LlmSettings, Project,
    UpdateLlmSettingsRequest, UpdateProjectRequest, project_service_server::ProjectService,
};
use myfactory_proto::tracking::v1::StepStatus;
use myfactory_rpc::json::{json_to_struct, struct_to_json};
use sqlx::{Row, postgres::PgRow};
use tonic::{Request, Response, Status};
use uuid::Uuid;

use crate::error::{Error, Result, invalid, not_found, parse_uuid};
use crate::{Ctx, git, llm, lock, tracker};

const DEFAULT_PAGE_SIZE: i64 = 50;
const MAX_PAGE_SIZE: i64 = 200;
const MAX_NAME_LEN: usize = 100;

/// Fila de `projects`.
pub struct ProjectRow {
    pub id: Uuid,
    pub name: String,
    pub workspace_path: String,
    pub graph_database: String,
    pub analysis: Option<serde_json::Value>,
    pub plan_markdown: Option<String>,
    pub llm_settings: serde_json::Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ProjectRow {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            workspace_path: row.try_get("workspace_path")?,
            graph_database: row.try_get("graph_database")?,
            analysis: row.try_get("analysis")?,
            plan_markdown: row.try_get("plan_markdown")?,
            llm_settings: row.try_get("llm_settings")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }

    pub fn repo(&self) -> PathBuf {
        PathBuf::from(&self.workspace_path)
    }
}

const COLUMNS: &str = "id, name, workspace_path, graph_database, analysis, plan_markdown, \
    llm_settings, created_at, updated_at";

/// Busca un proyecto o devuelve NotFound.
pub async fn load<'e, E>(executor: E, id: Uuid) -> Result<ProjectRow>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM projects WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(executor)
    .await?
    .ok_or_else(|| not_found("el proyecto no existe"))?;
    Ok(ProjectRow::from_row(&row)?)
}

pub fn timestamp(t: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: t.timestamp(),
        nanos: t.timestamp_subsec_nanos() as i32,
    }
}

async fn to_proto(row: &ProjectRow) -> Result<Project> {
    let head_commit = git::head(&row.repo()).await?;
    Ok(Project {
        id: row.id.to_string(),
        name: row.name.clone(),
        workspace_path: row.workspace_path.clone(),
        graph_database: row.graph_database.clone(),
        analysis: row.analysis.as_ref().and_then(json_to_struct),
        plan_markdown: row.plan_markdown.clone().unwrap_or_default(),
        head_commit,
        created_at: Some(timestamp(row.created_at)),
        updated_at: Some(timestamp(row.updated_at)),
    })
}

fn validate_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("name es obligatorio"));
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(invalid(format!(
            "name admite como máximo {MAX_NAME_LEN} caracteres"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(invalid("name no puede tener caracteres de control"));
    }
    Ok(name.to_owned())
}

/// Nombre de la base de datos del proyecto en MyGraph.
pub fn graph_database_name(id: Uuid) -> String {
    format!("p_{}", id.simple())
}

pub struct Projects {
    pub ctx: Arc<Ctx>,
}

impl Projects {
    async fn create(&self, req: CreateProjectRequest) -> Result<Project> {
        let name = validate_name(&req.name)?;
        let id = Uuid::now_v7();
        let repo = self.ctx.config.repos_dir.join(format!("{id}.git"));
        let graph_database = graph_database_name(id);

        let mut tx = self.ctx.pool.begin().await?;
        let inserted = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO projects (id, name, workspace_path, graph_database) \
             VALUES ($1, $2, $3, $4) RETURNING {COLUMNS}"
        )))
        .bind(id)
        .bind(&name)
        .bind(repo.to_string_lossy().as_ref())
        .bind(&graph_database)
        .fetch_one(&mut *tx)
        .await;
        let row = match inserted {
            Ok(r) => ProjectRow::from_row(&r)?,
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
                return Err(Error::AlreadyExists(format!(
                    "ya existe un proyecto llamado {name}"
                )));
            }
            Err(e) => return Err(e.into()),
        };
        // Si git falla, la transacción se descarta y se borra lo creado.
        if let Err(e) = git::init_repo(&repo, "Proyecto creado").await {
            let _ = tokio::fs::remove_dir_all(&repo).await;
            return Err(e.into());
        }
        if let Err(e) = self.ctx.graph.create_database(&graph_database).await {
            let _ = tokio::fs::remove_dir_all(&repo).await;
            return Err(e.into());
        }
        tx.commit().await?;

        tracker::record_best_effort(
            &self.ctx.tracker,
            tracker::step(
                &id.to_string(),
                "project.create",
                StepStatus::Succeeded,
                format!("Proyecto {name} creado"),
            ),
        )
        .await;
        to_proto(&row).await
    }

    async fn list(&self, req: ListProjectsRequest) -> Result<ListProjectsResponse> {
        let limit = match req.page_size {
            n if n <= 0 => DEFAULT_PAGE_SIZE,
            n => i64::from(n).min(MAX_PAGE_SIZE),
        };
        let after = if req.page_token.is_empty() {
            None
        } else {
            Some(parse_uuid(&req.page_token, "page_token")?)
        };
        // Los UUID v7 crecen con el tiempo: ordenar por id es ordenar por creación.
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM projects WHERE ($1::uuid IS NULL OR id > $1) \
             ORDER BY id LIMIT $2"
        )))
        .bind(after)
        .bind(limit + 1)
        .fetch_all(&self.ctx.pool)
        .await?;
        let mut projects = Vec::with_capacity(rows.len());
        for r in rows.iter().take(limit as usize) {
            projects.push(to_proto(&ProjectRow::from_row(r)?).await?);
        }
        let next_page_token = if rows.len() as i64 > limit {
            projects.last().map(|p| p.id.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        Ok(ListProjectsResponse {
            projects,
            next_page_token,
        })
    }

    async fn update(&self, req: UpdateProjectRequest) -> Result<Project> {
        let id = parse_uuid(&req.project_id, "project_id")?;
        let analysis = req.analysis.as_ref().map(struct_to_json);
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE projects SET \
               analysis = CASE WHEN $2 THEN $3 ELSE analysis END, \
               plan_markdown = CASE WHEN $4 THEN $5 ELSE plan_markdown END, \
               updated_at = now() \
             WHERE id = $1 RETURNING {COLUMNS}"
        )))
        .bind(id)
        .bind(analysis.is_some())
        .bind(&analysis)
        .bind(req.plan_markdown.is_some())
        .bind(&req.plan_markdown)
        .fetch_optional(&self.ctx.pool)
        .await?
        .ok_or_else(|| not_found("el proyecto no existe"))?;
        let row = ProjectRow::from_row(&row)?;
        let mut changed = Vec::new();
        if analysis.is_some() {
            changed.push("análisis");
        }
        if req.plan_markdown.is_some() {
            changed.push("plan");
        }
        if !changed.is_empty() {
            tracker::record_best_effort(
                &self.ctx.tracker,
                tracker::step(
                    &req.project_id,
                    "project.update",
                    StepStatus::Succeeded,
                    format!("Actualizado: {}", changed.join(", ")),
                ),
            )
            .await;
        }
        to_proto(&row).await
    }

    async fn delete(&self, req: DeleteProjectRequest) -> Result<()> {
        let id = parse_uuid(&req.project_id, "project_id")?;
        let mut tx = lock::project(&self.ctx.pool, id).await?;
        let row = load(&mut *tx, id).await?;
        let worktrees: Vec<String> = sqlx::query_scalar(
            "SELECT path FROM worktrees WHERE project_id = $1 AND released_at IS NULL",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        // Los ficheros se borran después de confirmar el borrado en Postgres.
        for path in worktrees {
            let _ = tokio::fs::remove_dir_all(path).await;
        }
        if let Err(e) = tokio::fs::remove_dir_all(row.repo()).await {
            tracing::warn!(error = %e, "no se pudo borrar el repositorio");
        }
        if let Err(e) = self.ctx.graph.drop_database(&row.graph_database).await {
            tracing::warn!(error = %e, "no se pudo borrar la base de datos de grafos");
        }
        tracker::record_best_effort(
            &self.ctx.tracker,
            tracker::step(
                &req.project_id,
                "project.delete",
                StepStatus::Succeeded,
                format!("Proyecto {} borrado", row.name),
            ),
        )
        .await;
        Ok(())
    }

    async fn llm_settings(&self, id: Uuid) -> Result<LlmSettings> {
        let row = load(&self.ctx.pool, id).await?;
        Ok(self.settings_proto(id, &row.llm_settings))
    }

    fn settings_proto(&self, id: Uuid, overrides: &serde_json::Value) -> LlmSettings {
        let effective = llm::effective(&self.ctx.config.llm_defaults, overrides);
        LlmSettings {
            project_id: id.to_string(),
            effective: json_to_struct(&effective),
            overrides: json_to_struct(overrides),
        }
    }

    async fn update_llm_settings(&self, req: UpdateLlmSettingsRequest) -> Result<LlmSettings> {
        let id = parse_uuid(&req.project_id, "project_id")?;
        let overrides = req
            .overrides
            .as_ref()
            .map(struct_to_json)
            .unwrap_or_else(|| serde_json::json!({}));
        llm::validate_overrides(&self.ctx.config.llm_defaults, &overrides)?;
        let updated =
            sqlx::query("UPDATE projects SET llm_settings = $2, updated_at = now() WHERE id = $1")
                .bind(id)
                .bind(&overrides)
                .execute(&self.ctx.pool)
                .await?;
        if updated.rows_affected() == 0 {
            return Err(not_found("el proyecto no existe"));
        }
        tracker::record_best_effort(
            &self.ctx.tracker,
            tracker::step(
                &req.project_id,
                "project.llm_settings",
                StepStatus::Succeeded,
                "Ajustes de IA actualizados",
            ),
        )
        .await;
        Ok(self.settings_proto(id, &overrides))
    }
}

#[tonic::async_trait]
impl ProjectService for Projects {
    async fn create_project(
        &self,
        r: Request<CreateProjectRequest>,
    ) -> std::result::Result<Response<Project>, Status> {
        Ok(Response::new(self.create(r.into_inner()).await?))
    }

    async fn get_project(
        &self,
        r: Request<GetProjectRequest>,
    ) -> std::result::Result<Response<Project>, Status> {
        let id = parse_uuid(&r.get_ref().project_id, "project_id")?;
        let row = load(&self.ctx.pool, id).await?;
        Ok(Response::new(to_proto(&row).await?))
    }

    async fn list_projects(
        &self,
        r: Request<ListProjectsRequest>,
    ) -> std::result::Result<Response<ListProjectsResponse>, Status> {
        Ok(Response::new(self.list(r.into_inner()).await?))
    }

    async fn update_project(
        &self,
        r: Request<UpdateProjectRequest>,
    ) -> std::result::Result<Response<Project>, Status> {
        Ok(Response::new(self.update(r.into_inner()).await?))
    }

    async fn delete_project(
        &self,
        r: Request<DeleteProjectRequest>,
    ) -> std::result::Result<Response<DeleteProjectResponse>, Status> {
        self.delete(r.into_inner()).await?;
        Ok(Response::new(DeleteProjectResponse {}))
    }

    async fn get_llm_settings(
        &self,
        r: Request<GetLlmSettingsRequest>,
    ) -> std::result::Result<Response<LlmSettings>, Status> {
        let id = parse_uuid(&r.get_ref().project_id, "project_id")?;
        Ok(Response::new(self.llm_settings(id).await?))
    }

    async fn update_llm_settings(
        &self,
        r: Request<UpdateLlmSettingsRequest>,
    ) -> std::result::Result<Response<LlmSettings>, Status> {
        Ok(Response::new(
            self.update_llm_settings(r.into_inner()).await?,
        ))
    }
}
