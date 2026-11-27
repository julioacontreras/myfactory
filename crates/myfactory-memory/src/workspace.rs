//! Servicio `WorkspaceService`: importación de zips, worktrees, integración
//! en `main`, rollback y lectura directa de ficheros.
//!
//! Toda operación que cambia un repositorio se hace con el bloqueo del
//! proyecto (`lock::project`), porque git no admite dos a la vez.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, DeleteGitRepoResponse, ExportZipChunk, ExportZipRequest, FileContent,
    FileEntry, GitRepo, GitRepoRequest, ImportZipChunk, ImportZipResponse, IntegrateConflict,
    IntegrateRequest, IntegrateResponse, IntegrateSuccess, ListFilesRequest, ListFilesResponse,
    ListGitReposRequest, ListGitReposResponse, ReadFilesRequest, ReadFilesResponse,
    ReleaseWorktreeRequest, ReleaseWorktreeResponse, RenewWorktreeRequest, RollbackRequest,
    RollbackResponse, SaveGitRepoRequest, Worktree, WorktreeMode, import_zip_chunk::Payload,
    integrate_response::Result as IntegrateResult, workspace_service_server::WorkspaceService,
};
use myfactory_proto::tracking::v1::StepStatus;
use regex::Regex;
use sqlx::{Postgres, Row, Transaction, postgres::PgRow};
use tokio::io::AsyncWriteExt;
use tokio_stream::StreamExt;
use tonic::{Request, Response, Status, Streaming};
use uuid::Uuid;

use crate::error::{Error, Result, invalid, not_found, parse_uuid};

/// Tamaño de cada trozo de un zip exportado.
const EXPORT_CHUNK: usize = 1024 * 1024;
use crate::projects::{ProjectRow, load, timestamp};
use crate::{Ctx, git, lock, modules, tracker, zipimport};

/// Carpeta del workspace donde va el código importado: cada zip en
/// `legacy/<importación>/`. Nadie escribe en ella después de importar.
pub const LEGACY_DIR: &str = "legacy";

/// Nombres de importación y de módulo: válidos como carpeta.
pub static SLUG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{0,39}$").expect("regex válida"));

/// Nombre de importación a partir del nombre del zip (`Mi App v2.zip` → `mi-app-v2`).
pub fn import_name_from_file(file_name: &str) -> String {
    let stem = file_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim_end_matches(".zip")
        .trim_end_matches(".ZIP")
        .to_lowercase();
    let slug = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug: String = slug
        .trim_start_matches(|c: char| !c.is_ascii_lowercase())
        .chars()
        .take(40)
        .collect();
    let slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() {
        "import".into()
    } else {
        slug
    }
}
/// Número máximo de ficheros en una lectura directa.
const MAX_READ_FILES: usize = 50;
const MAX_MESSAGE_LEN: usize = 2000;

static HOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{0,63}$").expect("regex válida"));

/// Fila de `worktrees`.
pub struct WorktreeRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub mode: String,
    pub path: String,
    pub branch: Option<String>,
    pub base_commit: String,
    pub holder: String,
    pub job_id: Option<String>,
    pub expires_at: DateTime<Utc>,
    pub released_at: Option<DateTime<Utc>>,
}

impl WorktreeRow {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            mode: row.try_get("mode")?,
            path: row.try_get("path")?,
            branch: row.try_get("branch")?,
            base_commit: row.try_get("base_commit")?,
            holder: row.try_get("holder")?,
            job_id: row.try_get("job_id")?,
            expires_at: row.try_get("expires_at")?,
            released_at: row.try_get("released_at")?,
        })
    }

    fn to_proto(&self) -> Worktree {
        Worktree {
            id: self.id.to_string(),
            project_id: self.project_id.to_string(),
            mode: if self.mode == "write" {
                WorktreeMode::Write
            } else {
                WorktreeMode::Read
            } as i32,
            path: self.path.clone(),
            branch: self.branch.clone().unwrap_or_default(),
            base_commit: self.base_commit.clone(),
            holder: self.holder.clone(),
            expires_at: Some(timestamp(self.expires_at)),
        }
    }

    /// Sigue en uso: no devuelto y sin caducar.
    fn is_active(&self) -> bool {
        self.released_at.is_none() && self.expires_at > Utc::now()
    }
}

const WT_COLUMNS: &str = "id, project_id, mode, path, branch, base_commit, holder, job_id, \
    expires_at, released_at";

async fn load_worktree<'e, E>(executor: E, id: Uuid) -> Result<WorktreeRow>
where
    E: sqlx::PgExecutor<'e>,
{
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {WT_COLUMNS} FROM worktrees WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(executor)
    .await?
    .ok_or_else(|| not_found("el worktree no existe"))?;
    Ok(WorktreeRow::from_row(&row)?)
}

/// Devuelve un worktree: lo marca como devuelto y borra su carpeta y su rama.
/// Debe llamarse con el bloqueo del proyecto.
pub async fn release(
    tx: &mut Transaction<'static, Postgres>,
    repo: &Path,
    wt: &WorktreeRow,
) -> Result<()> {
    sqlx::query("UPDATE worktrees SET released_at = now() WHERE id = $1 AND released_at IS NULL")
        .bind(wt.id)
        .execute(&mut **tx)
        .await?;
    git::worktree_remove(repo, Path::new(&wt.path), wt.branch.as_deref()).await?;
    Ok(())
}

/// Valida una ruta relativa dentro del repositorio.
pub fn validate_path(path: &str, field: &str) -> Result<String> {
    let trimmed = path.trim_matches('/');
    if path.contains('\0') || path.starts_with('/') {
        return Err(invalid(format!("{field} no es una ruta relativa válida")));
    }
    if Path::new(trimmed)
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(invalid(format!("{field} no puede tener '..' ni '.'")));
    }
    Ok(trimmed.to_owned())
}

fn validate_message(msg: &str) -> Result<String> {
    let msg = msg.trim();
    if msg.is_empty() {
        return Err(invalid("commit_message es obligatorio"));
    }
    if msg.chars().count() > MAX_MESSAGE_LEN {
        return Err(invalid(format!(
            "commit_message admite como máximo {MAX_MESSAGE_LEN} caracteres"
        )));
    }
    Ok(msg.to_owned())
}

/// Resuelve un commit del proyecto o devuelve NotFound.
async fn resolve(repo: &Path, commit: &str) -> Result<String> {
    git::resolve_commit(repo, commit)
        .await?
        .ok_or_else(|| not_found(format!("el commit {commit} no existe")))
}

/// Resultado de [`Workspace::commit_content`].
pub(crate) struct Committed {
    pub project: ProjectRow,
    /// main antes del commit.
    pub main: String,
    pub commit: String,
    pub changed: Vec<String>,
    /// El módulo importado que se creó, si había.
    pub row: Option<modules::ModuleRow>,
}

pub struct Workspace {
    pub ctx: Arc<Ctx>,
}

impl Workspace {
    /// Registra que las reglas de estos módulos dejaron de estar aprobadas.
    async fn record_unapproved(&self, project_id: &str, commit: &str, modules: &[String]) {
        for name in modules {
            let mut step = tracker::step(
                project_id,
                "module.rules_unapproved",
                StepStatus::Progress,
                format!("Las reglas de {name} cambiaron: hay que volver a aprobarlas"),
            );
            step.commit = commit.to_owned();
            tracker::record_best_effort(&self.ctx.tracker, step).await;
        }
    }

    fn ttl(&self, requested: i32) -> Result<Duration> {
        if requested < 0 {
            return Err(invalid("ttl_seconds no puede ser negativo"));
        }
        let ttl = if requested == 0 {
            self.ctx.config.worktree_ttl
        } else {
            Duration::from_secs(requested as u64)
        };
        Ok(ttl.min(self.ctx.config.worktree_max_ttl))
    }

    async fn acquire(&self, req: AcquireWorktreeRequest) -> Result<Worktree> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let mode = WorktreeMode::try_from(req.mode)
            .ok()
            .filter(|m| *m != WorktreeMode::Unspecified)
            .ok_or_else(|| invalid("mode no válido"))?;
        if !HOLDER.is_match(&req.holder) {
            return Err(invalid(
                "holder debe ser el nombre del servicio (minúsculas, números y -)",
            ));
        }
        let ttl = self.ttl(req.ttl_seconds)?;

        let mut tx = lock::project(&self.ctx.pool, project_id).await?;
        let project = load(&mut *tx, project_id).await?;
        let repo = project.repo();
        let base = resolve(&repo, &req.base_commit).await?;
        let id = Uuid::new_v4();
        let path = self.ctx.config.worktrees_dir.join(id.to_string());
        let write = mode == WorktreeMode::Write;
        let branch = write.then(|| format!("wt/{}/{}", req.holder, &id.simple().to_string()[..12]));

        git::worktree_add(&repo, &path, &base, branch.as_deref(), false).await?;
        let inserted = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO worktrees (id, project_id, mode, path, branch, base_commit, holder, job_id, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now() + make_interval(secs => $9)) \
             RETURNING {WT_COLUMNS}"
        )))
        .bind(id)
        .bind(project_id)
        .bind(if write { "write" } else { "read" })
        .bind(path.to_string_lossy().as_ref())
        .bind(&branch)
        .bind(&base)
        .bind(&req.holder)
        .bind((!req.job_id.is_empty()).then_some(&req.job_id))
        .bind(ttl.as_secs_f64())
        .fetch_one(&mut *tx)
        .await;
        let row = match inserted {
            Ok(r) => WorktreeRow::from_row(&r)?,
            Err(e) => {
                let _ = git::worktree_remove(&repo, &path, branch.as_deref()).await;
                return Err(e.into());
            }
        };
        tx.commit().await?;

        let mut step = tracker::step(
            &req.project_id,
            "worktree.acquire",
            StepStatus::Succeeded,
            format!(
                "Worktree de {} para {}",
                if write { "escritura" } else { "lectura" },
                req.holder
            ),
        );
        step.job_id = req.job_id.clone();
        step.commit = base;
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        Ok(row.to_proto())
    }

    async fn renew(&self, req: RenewWorktreeRequest) -> Result<Worktree> {
        let id = parse_uuid(&req.worktree_id, "worktree_id")?;
        let ttl = self.ttl(req.ttl_seconds)?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE worktrees SET expires_at = now() + make_interval(secs => $2) \
             WHERE id = $1 AND released_at IS NULL AND expires_at > now() \
             RETURNING {WT_COLUMNS}"
        )))
        .bind(id)
        .bind(ttl.as_secs_f64())
        .fetch_optional(&self.ctx.pool)
        .await?;
        match row {
            Some(r) => Ok(WorktreeRow::from_row(&r)?.to_proto()),
            None => {
                load_worktree(&self.ctx.pool, id).await?;
                Err(Error::FailedPrecondition(
                    "el worktree ya se devolvió o caducó".into(),
                ))
            }
        }
    }

    async fn release_request(&self, req: ReleaseWorktreeRequest) -> Result<()> {
        let id = parse_uuid(&req.worktree_id, "worktree_id")?;
        let wt = load_worktree(&self.ctx.pool, id).await?;
        if wt.released_at.is_some() {
            return Ok(()); // devolverlo dos veces no es un error
        }
        let mut tx = lock::project(&self.ctx.pool, wt.project_id).await?;
        let project = load(&mut *tx, wt.project_id).await?;
        let wt = load_worktree(&mut *tx, id).await?;
        if wt.released_at.is_none() {
            release(&mut tx, &project.repo(), &wt).await?;
        }
        tx.commit().await?;
        let mut step = tracker::step(
            &wt.project_id.to_string(),
            "worktree.release",
            StepStatus::Succeeded,
            format!("Worktree devuelto por {}", wt.holder),
        );
        step.job_id = wt.job_id.clone().unwrap_or_default();
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        Ok(())
    }

    async fn integrate(&self, req: IntegrateRequest) -> Result<IntegrateResponse> {
        let id = parse_uuid(&req.worktree_id, "worktree_id")?;
        let message = validate_message(&req.commit_message)?;
        let wt = load_worktree(&self.ctx.pool, id).await?;
        let mut tx = lock::project(&self.ctx.pool, wt.project_id).await?;
        let project = load(&mut *tx, wt.project_id).await?;
        let wt = load_worktree(&mut *tx, id).await?;
        if !wt.is_active() {
            return Err(Error::FailedPrecondition(
                "el worktree ya se devolvió o caducó".into(),
            ));
        }
        if wt.mode != "write" {
            return Err(Error::FailedPrecondition(
                "solo se integran worktrees de escritura".into(),
            ));
        }
        let repo = project.repo();
        let job_id = if req.job_id.is_empty() {
            wt.job_id.clone().unwrap_or_default()
        } else {
            req.job_id.clone()
        };

        // Los servicios no ejecutan git: myfactory-memory confirma sus cambios.
        let tip = git::commit_all(Path::new(&wt.path), &message).await?;
        let main = git::head(&repo).await?;

        let new_head = if git::is_ancestor(&repo, &tip, &main).await? {
            // Nada nuevo que integrar.
            main.clone()
        } else if git::is_ancestor(&repo, &main, &tip).await? {
            tip.clone() // avance rápido
        } else {
            match git::merge_tree(&repo, &main, &tip).await? {
                git::Merge::Clean { tree } => {
                    git::commit_merge(&repo, &tree, &main, &tip, &message).await?
                }
                git::Merge::Conflict { paths } => {
                    // Se rechaza; el worktree sigue disponible para rehacer los cambios.
                    tx.commit().await?;
                    let mut step = tracker::step(
                        &wt.project_id.to_string(),
                        "workspace.integrate",
                        StepStatus::Failed,
                        format!("Conflicto al integrar el trabajo de {}", wt.holder),
                    );
                    step.job_id = job_id;
                    step.commit = main.clone();
                    step.details = myfactory_rpc::json::json_to_struct(
                        &serde_json::json!({"conflicting_paths": paths, "worktree": wt.id.to_string()}),
                    );
                    tracker::record_best_effort(&self.ctx.tracker, step).await;
                    return Ok(IntegrateResponse {
                        result: Some(IntegrateResult::Conflict(IntegrateConflict {
                            head_commit: main,
                            conflicting_paths: paths,
                        })),
                    });
                }
            }
        };
        if new_head != main {
            git::update_ref(&repo, &new_head, Some(&main)).await?;
        }
        let changed = git::changed_paths(&repo, &main, &new_head).await?;
        release(&mut tx, &repo, &wt).await?;
        // Si cambian las reglas de un módulo, hay que volver a aprobarlas.
        let unapproved =
            crate::modules::invalidate_rules(&mut *tx, wt.project_id, &changed).await?;
        tx.commit().await?;
        self.record_unapproved(&wt.project_id.to_string(), &new_head, &unapproved)
            .await;

        let mut step = tracker::step(
            &wt.project_id.to_string(),
            "workspace.integrate",
            StepStatus::Succeeded,
            if changed.is_empty() {
                format!("Trabajo de {} integrado sin cambios", wt.holder)
            } else {
                format!(
                    "Trabajo de {} integrado: {} ficheros",
                    wt.holder,
                    changed.len()
                )
            },
        );
        step.job_id = job_id;
        step.commit = new_head.clone();
        step.details = myfactory_rpc::json::json_to_struct(&serde_json::json!({
            "previous_commit": main,
            "changed_files": changed.len(),
            "worktree": wt.id.to_string(),
        }));
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        self.sync_graph(&project, &main, &new_head, &changed).await;

        Ok(IntegrateResponse {
            result: Some(IntegrateResult::Success(IntegrateSuccess {
                commit: new_head,
                changed_paths: changed,
            })),
        })
    }

    async fn rollback(&self, req: RollbackRequest) -> Result<RollbackResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        if req.requested_by.trim().is_empty() {
            return Err(invalid("requested_by es obligatorio"));
        }
        let mut tx = lock::project(&self.ctx.pool, project_id).await?;
        let project = load(&mut *tx, project_id).await?;
        let repo = project.repo();
        let target = resolve(&repo, &req.target_commit).await?;
        let main = git::head(&repo).await?;
        if target == main {
            return Err(Error::FailedPrecondition(
                "main ya está en ese commit".into(),
            ));
        }
        if !git::is_ancestor(&repo, &target, &main).await? {
            return Err(invalid("target_commit no es un commit anterior de main"));
        }
        git::update_ref(&repo, &target, Some(&main)).await?;

        // Los worktrees que parten de commits deshechos reintroducirían esos
        // cambios al integrarse: se cancelan.
        let active = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {WT_COLUMNS} FROM worktrees WHERE project_id = $1 AND released_at IS NULL"
        )))
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut cancelled = Vec::new();
        for r in &active {
            let wt = WorktreeRow::from_row(r)?;
            if !git::is_ancestor(&repo, &wt.base_commit, &target).await? {
                release(&mut tx, &repo, &wt).await?;
                cancelled.push(wt.id.to_string());
            }
        }
        let changed = git::changed_paths(&repo, &main, &target).await?;
        let unapproved = crate::modules::invalidate_rules(&mut *tx, project_id, &changed).await?;
        tx.commit().await?;
        self.record_unapproved(&project_id.to_string(), &target, &unapproved)
            .await;

        let mut step = tracker::step(
            &req.project_id,
            "workspace.rollback",
            StepStatus::Succeeded,
            format!("Rollback pedido por {}: {}", req.requested_by, req.reason),
        );
        step.commit = target.clone();
        step.details = myfactory_rpc::json::json_to_struct(&serde_json::json!({
            "previous_commit": main,
            "requested_by": req.requested_by,
            "reason": req.reason,
            "cancelled_worktrees": cancelled,
        }));
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        self.sync_graph(&project, &main, &target, &changed).await;

        Ok(RollbackResponse {
            previous_commit: main,
            head_commit: target,
        })
    }

    async fn import_zip(&self, mut stream: Streaming<ImportZipChunk>) -> Result<ImportZipResponse> {
        let first = stream
            .next()
            .await
            .ok_or_else(|| invalid("falta el primer mensaje con los metadatos"))?
            .map_err(|s| invalid(format!("error al recibir el zip: {}", s.message())))?;
        let Some(Payload::Metadata(meta)) = first.payload else {
            return Err(invalid("el primer mensaje debe llevar los metadatos"));
        };
        let project_id = parse_uuid(&meta.project_id, "project_id")?;
        load(&self.ctx.pool, project_id).await?;
        // Con module_name: el código de un módulo importado, a su carpeta.
        let module = if meta.module_name.trim().is_empty() {
            None
        } else {
            Some((
                modules::validate_name(&meta.module_name)?,
                modules::kind_to_db(meta.module_kind)?,
            ))
        };
        let import_name = if let Some((name, _)) = &module {
            name.clone()
        } else if meta.import_name.trim().is_empty() {
            import_name_from_file(&meta.file_name)
        } else {
            meta.import_name.trim().to_owned()
        };
        if !SLUG.is_match(&import_name) {
            return Err(invalid(
                "el nombre de la importación solo admite minúsculas, números y guiones, y empieza por una letra",
            ));
        }
        let import_dir = match &module {
            Some((name, _)) => name.clone(),
            None => format!("{LEGACY_DIR}/{import_name}"),
        };
        let limits = self.ctx.config.zip;
        if meta.size_bytes as u64 > limits.max_zip_bytes {
            return Err(invalid(format!(
                "el zip supera {} bytes",
                limits.max_zip_bytes
            )));
        }

        // El zip y su contenido se preparan en el mismo volumen que los
        // worktrees, para moverlos sin copiar.
        let staging = tempfile::Builder::new()
            .prefix(".import-")
            .tempdir_in(&self.ctx.config.worktrees_dir)
            .map_err(|e| Error::Internal(e.into()))?;
        let zip_path = staging.path().join("upload.zip");
        let mut file = tokio::fs::File::create(&zip_path)
            .await
            .map_err(|e| Error::Internal(e.into()))?;
        let mut received: u64 = 0;
        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|s| invalid(format!("error al recibir el zip: {}", s.message())))?;
            match chunk.payload {
                Some(Payload::Data(data)) => {
                    received += data.len() as u64;
                    if received > limits.max_zip_bytes {
                        return Err(invalid(format!(
                            "el zip supera {} bytes",
                            limits.max_zip_bytes
                        )));
                    }
                    file.write_all(&data)
                        .await
                        .map_err(|e| Error::Internal(e.into()))?;
                }
                _ => return Err(invalid("solo el primer mensaje lleva metadatos")),
            }
        }
        file.flush().await.map_err(|e| Error::Internal(e.into()))?;
        drop(file);

        let content = staging.path().join("content");
        std::fs::create_dir(&content).map_err(|e| Error::Internal(e.into()))?;
        let (zp, cp) = (zip_path.clone(), content.clone());
        let extracted = tokio::task::spawn_blocking(move || zipimport::extract(&zp, &cp, limits))
            .await
            .map_err(|e| Error::Internal(e.into()))??;

        let label = if meta.file_name.is_empty() {
            "zip".to_owned()
        } else {
            meta.file_name.clone()
        };
        let Committed {
            project,
            main,
            commit,
            changed,
            row,
        } = self
            .commit_content(
                project_id,
                &content,
                staging.path(),
                &import_dir,
                module.as_ref().map(|(n, k)| (n.as_str(), *k)),
                &format!("Importado {label} en {import_dir}"),
            )
            .await?;

        let mut step = tracker::step(
            &meta.project_id,
            "workspace.import",
            StepStatus::Succeeded,
            format!(
                "Importado {} en {import_dir} ({} ficheros{})",
                meta.file_name,
                extracted.file_count,
                if extracted.skipped_files > 0 {
                    format!(
                        "; descartados {} de dependencias, builds y temporales",
                        extracted.skipped_files
                    )
                } else {
                    String::new()
                }
            ),
        );
        step.commit = commit.clone();
        if let Some(row) = &row {
            step.module_id = row.id.to_string();
        }
        step.details = myfactory_rpc::json::json_to_struct(&serde_json::json!({
            "file_name": meta.file_name,
            "import_name": import_name,
            "path": import_dir,
            "file_count": extracted.file_count,
            "total_bytes": extracted.total_bytes,
            "skipped_files": extracted.skipped_files,
            "skipped_dirs": extracted.skipped_dirs.iter().take(100).collect::<Vec<_>>(),
        }));
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        if let Some(row) = &row {
            let mut step = tracker::step(
                &meta.project_id,
                "module.create",
                StepStatus::Succeeded,
                format!(
                    "Módulo {} ({}) importado de {}, sin migrar",
                    row.name,
                    row.kind,
                    if meta.file_name.is_empty() {
                        "un zip"
                    } else {
                        &meta.file_name
                    }
                ),
            );
            step.module_id = row.id.to_string();
            step.commit = commit.clone();
            tracker::record_best_effort(&self.ctx.tracker, step).await;
        }
        self.sync_graph(&project, &main, &commit, &changed).await;

        Ok(ImportZipResponse {
            commit,
            file_count: extracted.file_count as i32,
            import_name,
            path: import_dir,
            module: row.as_ref().map(modules::ModuleRow::to_proto),
        })
    }

    /// Con el bloqueo del proyecto: worktree sin checkout sobre main, se mueve
    /// `content` a `import_dir` (`legacy/<importación>/` o la carpeta de un
    /// módulo importado), se confirma y se avanza main. En el commit, esa
    /// carpeta tiene exactamente `content` y el resto del workspace no cambia.
    /// El worktree se crea dentro de `staging`.
    pub(crate) async fn commit_content(
        &self,
        project_id: Uuid,
        content: &Path,
        staging: &Path,
        import_dir: &str,
        module: Option<(&str, &'static str)>,
        message: &str,
    ) -> Result<Committed> {
        let mut tx = lock::project(&self.ctx.pool, project_id).await?;
        let project = load(&mut *tx, project_id).await?;
        let repo = project.repo();
        let main = git::head(&repo).await?;
        // El módulo no puede pisar una carpeta que ya existe (la importación
        // a legacy/ sí sustituye la suya).
        let row = match module {
            Some((name, kind)) => {
                let taken =
                    git::run_raw(&repo, ["cat-file", "-e", &format!("{main}:{name}")], None)
                        .await?
                        .status
                        == 0;
                if taken {
                    return Err(Error::AlreadyExists(format!(
                        "ya existe {name}/ en el repositorio"
                    )));
                }
                Some(modules::insert_imported(&mut *tx, project_id, name, kind).await?)
            }
            None => None,
        };
        let wt_path = staging.join("worktree");
        git::worktree_add(&repo, &wt_path, &main, None, true).await?;
        let result = async {
            if module.is_none() {
                std::fs::create_dir_all(wt_path.join(LEGACY_DIR))
                    .map_err(|e| Error::Internal(e.into()))?;
            }
            std::fs::rename(content, wt_path.join(import_dir))
                .map_err(|e| Error::Internal(e.into()))?;
            let commit = git::commit_replacing_dir(&wt_path, import_dir, message).await?;
            if commit != main {
                git::update_ref(&repo, &commit, Some(&main)).await?;
            }
            Ok::<_, Error>(commit)
        }
        .await;
        let _ = git::worktree_remove(&repo, &wt_path, None).await;
        let commit = result?;
        let changed = git::changed_paths(&repo, &main, &commit).await?;
        tx.commit().await?;
        Ok(Committed {
            project,
            main,
            commit,
            changed,
            row,
        })
    }

    /// Zip de una carpeta en un commit, en trozos de [`EXPORT_CHUNK`].
    async fn export_zip(&self, req: ExportZipRequest) -> Result<Vec<ExportZipChunk>> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let prefix = validate_path(&req.prefix, "prefix")?;
        if prefix.is_empty() {
            return Err(invalid("prefix es obligatorio: la carpeta que se exporta"));
        }
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let commit = resolve(&repo, &req.commit).await?;
        if git::ls_tree(&repo, &commit, &prefix, false)
            .await?
            .is_none()
        {
            return Err(not_found(format!("la carpeta {prefix} no existe")));
        }
        let zip = git::archive_zip(&repo, &commit, &prefix).await?;
        let mut chunks: Vec<ExportZipChunk> = zip
            .chunks(EXPORT_CHUNK)
            .map(|c| ExportZipChunk {
                commit: String::new(),
                data: c.to_vec(),
            })
            .collect();
        match chunks.first_mut() {
            Some(first) => first.commit = commit,
            None => chunks.push(ExportZipChunk {
                commit,
                data: Vec::new(),
            }),
        }
        Ok(chunks)
    }

    async fn list_files(&self, req: ListFilesRequest) -> Result<ListFilesResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let prefix = validate_path(&req.prefix, "prefix")?;
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let commit = resolve(&repo, &req.commit).await?;
        let entries = git::ls_tree(&repo, &commit, &prefix, req.recursive)
            .await?
            .ok_or_else(|| not_found(format!("la carpeta {prefix} no existe")))?;
        Ok(ListFilesResponse {
            commit,
            entries: entries
                .into_iter()
                .map(|e| FileEntry {
                    path: e.path,
                    is_dir: e.is_dir,
                    size_bytes: e.size,
                })
                .collect(),
        })
    }

    async fn read_files(&self, req: ReadFilesRequest) -> Result<ReadFilesResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        if req.paths.is_empty() {
            return Err(invalid("paths es obligatorio"));
        }
        if req.paths.len() > MAX_READ_FILES {
            return Err(invalid(format!(
                "como máximo {MAX_READ_FILES} ficheros por petición; para más, pide un worktree"
            )));
        }
        let paths = req
            .paths
            .iter()
            .map(|p| validate_path(p, "paths"))
            .collect::<Result<Vec<_>>>()?;
        let project = load(&self.ctx.pool, project_id).await?;
        let repo = project.repo();
        let commit = resolve(&repo, &req.commit).await?;
        let mut files = Vec::with_capacity(paths.len());
        for path in paths {
            let (content, truncated) =
                git::read_blob(&repo, &commit, &path, self.ctx.config.read_max_bytes)
                    .await?
                    .ok_or_else(|| not_found(format!("el fichero {path} no existe")))?;
            files.push(FileContent {
                path,
                content,
                truncated,
            });
        }
        Ok(ReadFilesResponse { commit, files })
    }

    /// Lleva el grafo del proyecto al commit nuevo. Si falla, se registra y no
    /// se deshace la operación: el grafo se puede regenerar desde git.
    pub(crate) async fn sync_graph(
        &self,
        project: &ProjectRow,
        from: &str,
        to: &str,
        changed: &[String],
    ) {
        sync_graph(&self.ctx, project, from, to, changed).await;
    }
}

/// Lleva el grafo del proyecto al commit nuevo (ver `Workspace::sync_graph`).
pub async fn sync_graph(ctx: &Ctx, project: &ProjectRow, from: &str, to: &str, changed: &[String]) {
    {
        if from == to {
            return;
        }
        // El enlace de las BD legacy que cambian está en Postgres, no en git.
        let dbs = crate::dbgraph::databases_in(changed);
        let links = if dbs.is_empty() {
            Default::default()
        } else {
            crate::links::by_database(&ctx.pool, project.id, &dbs)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "no se pudo leer el enlace para el grafo");
                    Default::default()
                })
        };
        if let Err(e) = ctx
            .graph
            .sync(
                &project.graph_database,
                &project.repo(),
                to,
                changed,
                &links,
            )
            .await
        {
            tracing::warn!(error = format!("{e:#}"), project = %project.id, "no se pudo actualizar el grafo");
            let step = tracker::step(
                &project.id.to_string(),
                "graph.sync",
                StepStatus::Failed,
                "No se pudo actualizar el grafo; se reindexará",
            );
            tracker::record_best_effort(&ctx.tracker, step).await;
        }
    }
}

/// Devuelve los worktrees caducados. Lo llama una tarea periódica.
pub async fn sweep_expired(ctx: &Ctx) -> Result<usize> {
    let expired = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {WT_COLUMNS} FROM worktrees WHERE released_at IS NULL AND expires_at <= now()"
    )))
    .fetch_all(&ctx.pool)
    .await?;
    let mut count = 0;
    for r in &expired {
        let wt = WorktreeRow::from_row(r)?;
        let mut tx = lock::project(&ctx.pool, wt.project_id).await?;
        let Ok(project) = load(&mut *tx, wt.project_id).await else {
            continue;
        };
        let current = load_worktree(&mut *tx, wt.id).await?;
        if current.released_at.is_some() || current.expires_at > Utc::now() {
            continue; // se devolvió o renovó mientras tanto
        }
        release(&mut tx, &project.repo(), &current).await?;
        tx.commit().await?;
        count += 1;
        let mut step = tracker::step(
            &wt.project_id.to_string(),
            "worktree.expire",
            StepStatus::Succeeded,
            format!("Worktree de {} caducado y borrado", wt.holder),
        );
        step.job_id = wt.job_id.clone().unwrap_or_default();
        tracker::record_best_effort(&ctx.tracker, step).await;
    }
    Ok(count)
}

/// Ruta de un worktree (para pruebas y diagnóstico).
pub fn worktree_path(ctx: &Ctx, id: Uuid) -> PathBuf {
    ctx.config.worktrees_dir.join(id.to_string())
}

#[tonic::async_trait]
impl WorkspaceService for Workspace {
    async fn list_git_repos(
        &self,
        r: Request<ListGitReposRequest>,
    ) -> std::result::Result<Response<ListGitReposResponse>, Status> {
        Ok(Response::new(self.list_git_repos(r.into_inner()).await?))
    }

    async fn save_git_repo(
        &self,
        r: Request<SaveGitRepoRequest>,
    ) -> std::result::Result<Response<GitRepo>, Status> {
        Ok(Response::new(self.save_git_repo(r.into_inner()).await?))
    }

    async fn delete_git_repo(
        &self,
        r: Request<GitRepoRequest>,
    ) -> std::result::Result<Response<DeleteGitRepoResponse>, Status> {
        self.delete_git_repo(r.into_inner()).await?;
        Ok(Response::new(DeleteGitRepoResponse {}))
    }

    async fn test_git_repo(
        &self,
        r: Request<GitRepoRequest>,
    ) -> std::result::Result<Response<GitRepo>, Status> {
        Ok(Response::new(self.test_git_repo(r.into_inner()).await?))
    }

    async fn sync_git_repo(
        &self,
        r: Request<GitRepoRequest>,
    ) -> std::result::Result<Response<ImportZipResponse>, Status> {
        Ok(Response::new(self.sync_git_repo(r.into_inner()).await?))
    }

    async fn import_zip(
        &self,
        r: Request<Streaming<ImportZipChunk>>,
    ) -> std::result::Result<Response<ImportZipResponse>, Status> {
        Ok(Response::new(self.import_zip(r.into_inner()).await?))
    }

    async fn acquire_worktree(
        &self,
        r: Request<AcquireWorktreeRequest>,
    ) -> std::result::Result<Response<Worktree>, Status> {
        Ok(Response::new(self.acquire(r.into_inner()).await?))
    }

    async fn renew_worktree(
        &self,
        r: Request<RenewWorktreeRequest>,
    ) -> std::result::Result<Response<Worktree>, Status> {
        Ok(Response::new(self.renew(r.into_inner()).await?))
    }

    async fn release_worktree(
        &self,
        r: Request<ReleaseWorktreeRequest>,
    ) -> std::result::Result<Response<ReleaseWorktreeResponse>, Status> {
        self.release_request(r.into_inner()).await?;
        Ok(Response::new(ReleaseWorktreeResponse {}))
    }

    async fn integrate(
        &self,
        r: Request<IntegrateRequest>,
    ) -> std::result::Result<Response<IntegrateResponse>, Status> {
        Ok(Response::new(self.integrate(r.into_inner()).await?))
    }

    async fn rollback(
        &self,
        r: Request<RollbackRequest>,
    ) -> std::result::Result<Response<RollbackResponse>, Status> {
        Ok(Response::new(self.rollback(r.into_inner()).await?))
    }

    type ExportZipStream = std::pin::Pin<
        Box<dyn tokio_stream::Stream<Item = std::result::Result<ExportZipChunk, Status>> + Send>,
    >;

    async fn export_zip(
        &self,
        r: Request<ExportZipRequest>,
    ) -> std::result::Result<Response<Self::ExportZipStream>, Status> {
        let chunks = self.export_zip(r.into_inner()).await?;
        Ok(Response::new(Box::pin(tokio_stream::iter(
            chunks.into_iter().map(Ok),
        ))))
    }

    async fn list_files(
        &self,
        r: Request<ListFilesRequest>,
    ) -> std::result::Result<Response<ListFilesResponse>, Status> {
        Ok(Response::new(self.list_files(r.into_inner()).await?))
    }

    async fn read_files(
        &self,
        r: Request<ReadFilesRequest>,
    ) -> std::result::Result<Response<ReadFilesResponse>, Status> {
        Ok(Response::new(self.read_files(r.into_inner()).await?))
    }
}
