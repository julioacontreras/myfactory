//! El trabajador: toma las validaciones de la cola y las ejecuta.

use std::sync::Arc;

use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, ListModulesRequest, ModuleKind, ReleaseWorktreeRequest, WorktreeMode,
};
use myfactory_proto::tracking::v1::StepStatus;
use uuid::Uuid;

use crate::run::{self, Ctx, Progress};
use crate::store::{self, ModuleOut, Outcome, ValidationRow};
use crate::{Context, tracker};

pub async fn run(ctx: Arc<Context>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    loop {
        match store::claim(&ctx.pool).await {
            Ok(Some(job)) => {
                process(&ctx, job).await;
                continue;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "no se pudo leer la cola"),
        }
        tokio::select! {
            _ = ctx.wake.notified() => {}
            _ = tokio::time::sleep(ctx.poll_interval) => {}
            _ = shutdown.changed() => return,
        }
    }
}

struct JobProgress<'a> {
    ctx: &'a Context,
    job: &'a ValidationRow,
}

impl Progress for JobProgress<'_> {
    async fn stage(&self, stage: &str, message: &str) {
        let _ = store::set_stage(&self.ctx.pool, self.job.id, stage, None).await;
        self.ctx
            .tracker
            .step(
                &self.job.project_id.to_string(),
                &self.job.id.to_string(),
                "",
                &format!("validation.{stage}"),
                StepStatus::Progress,
                message,
            )
            .await;
    }

    async fn partial(&self, out: &Outcome) {
        let _ = store::save_partial(&self.ctx.pool, self.job.id, out).await;
    }

    async fn cancelled(&self) -> bool {
        store::cancel_requested(&self.ctx.pool, self.job.id).await
    }
}

async fn process(ctx: &Arc<Context>, job: ValidationRow) {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    ctx.tracker
        .step(
            &project,
            &id,
            "",
            "validation.start",
            StepStatus::Started,
            "Validación de los módulos en el sandbox",
        )
        .await;
    let mut out = Outcome::default();
    let result = execute(ctx, &job, &mut out).await;
    let cancelled = store::cancel_requested(&ctx.pool, job.id).await;
    let (p, f, s) = out.counts();
    let not_built = out.modules.iter().filter(|m| !m.built).count();
    let (status, error, step_status, message) = match result {
        Err(e) => (
            "error",
            format!("{e:#}"),
            StepStatus::Failed,
            format!("No se pudo validar: {e:#}"),
        ),
        Ok(()) if cancelled => (
            "cancelled",
            String::new(),
            StepStatus::Failed,
            "Validación parada".to_owned(),
        ),
        Ok(()) if f > 0 || not_built > 0 => (
            "failed",
            String::new(),
            StepStatus::Failed,
            format!(
                "{f} casos fallan, {p} pasan, {s} sin ejecutar; {not_built} módulos no compilan"
            ),
        ),
        Ok(()) => (
            "passed",
            String::new(),
            StepStatus::Succeeded,
            format!("{p} casos pasan ({s} sin ejecutar)"),
        ),
    };
    if let Err(e) = store::finish(&ctx.pool, job.id, status, &error, &out).await {
        tracing::error!(error = %e, "no se pudo guardar el resultado de la validación");
    }
    ctx.tracker
        .step(&project, &id, "", "validation.done", step_status, message)
        .await;
}

async fn execute(ctx: &Arc<Context>, job: &ValidationRow, out: &mut Outcome) -> anyhow::Result<()> {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    let progress = JobProgress { ctx, job };
    let modules = ctx
        .memory
        .modules
        .clone()
        .list_modules(ListModulesRequest {
            project_id: project.clone(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
        .into_inner()
        .modules;
    let wanted: Vec<String> = job.module_ids.iter().map(Uuid::to_string).collect();
    let chosen: Vec<_> = modules
        .into_iter()
        .filter(|m| {
            let k = ModuleKind::try_from(m.kind).unwrap_or(ModuleKind::Unspecified);
            matches!(k, ModuleKind::Api | ModuleKind::Service)
        })
        .filter(|m| wanted.is_empty() || wanted.contains(&m.id))
        .collect();
    if chosen.is_empty() {
        anyhow::bail!("no hay módulos api ni service que validar");
    }

    // 1. La copia del commit actual de main.
    progress
        .stage("copy", "Copiando el repositorio al sandbox")
        .await;
    let wt = ctx
        .memory
        .workspace
        .clone()
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: project.clone(),
            mode: WorktreeMode::Read as i32,
            base_commit: String::new(),
            holder: tracker::SERVICE.to_owned(),
            job_id: id.clone(),
            ttl_seconds: 1800,
        })
        .await
        .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
        .into_inner();
    let scratch = ctx.sandbox.root.join(&project).join("validation");
    // Data en develop tiene su base de datos sobre estos ficheros: fuera.
    ctx.devdata.stop_project(&ctx.runner, &project).await;
    let (src, dst) = (std::path::PathBuf::from(&wt.path), scratch.clone());
    let copied = tokio::task::spawn_blocking(move || myfactory_sandbox::mirror(&src, &dst)).await;
    if let Err(e) = ctx
        .memory
        .workspace
        .clone()
        .release_worktree(ReleaseWorktreeRequest {
            worktree_id: wt.id.clone(),
        })
        .await
    {
        tracing::warn!(error = %e.message(), "no se pudo devolver el worktree");
    }
    copied??;
    let _ = store::set_stage(&ctx.pool, job.id, "copy", Some(&wt.base_commit)).await;

    // 1b. Las copias con datos de las bases de datos con plan de migración
    // (fase legacy). Sin copia, esa fase lo dice en sus casos.
    let dbs = crate::legacy::databases_with_migration(&scratch);
    if !dbs.is_empty() {
        progress
            .stage("dumps", "Copiando los datos del legacy al sandbox")
            .await;
    }
    for db in dbs {
        let path = scratch
            .join(crate::legacy::DUMPS_DIR)
            .join(format!("{db}.dump"));
        if let Err(e) = download_dump(&ctx.memory, &project, &db, &path).await {
            let _ = tokio::fs::remove_file(&path).await;
            tracing::warn!(database = %db, error = format!("{e:#}"), "no se pudo copiar la copia con datos");
        }
    }

    // 1c. Fase `schema`: la IR de cada módulo contra el reparto aprobado de
    // cada base de datos. No corta las fases siguientes.
    let names: Vec<&str> = chosen.iter().map(|m| m.name.as_str()).collect();
    let schema_cases = schema_phase(&ctx.memory, &project, &names).await;
    if !schema_cases.is_empty() {
        progress
            .stage(crate::schema::PHASE, "Schema contra el reparto aprobado")
            .await;
        out.cases.extend(schema_cases);
        progress.partial(out).await;
    }

    // 2. Casos y build de cada módulo.
    let subpath = run::subpath(&project);
    let mut prepared = Vec::new();
    for m in &chosen {
        let is_api = ModuleKind::try_from(m.kind) == Ok(ModuleKind::Api);
        let mut mo = ModuleOut {
            module_id: m.id.clone(),
            module: m.name.clone(),
            kind: if is_api { "api" } else { "service" }.into(),
            ..Default::default()
        };
        match run::prepare(&scratch, &m.id, &m.name, is_api) {
            Err(e) => mo.build_output = e,
            Ok(p) => {
                progress
                    .stage("build", &format!("Compilando {}", m.name))
                    .await;
                ctx.tracker
                    .step(
                        &project,
                        &id,
                        &m.id,
                        "validation.build",
                        StepStatus::Progress,
                        format!("Compilando {}", m.name),
                    )
                    .await;
                let (ok, output) = ctx
                    .runner
                    .build(&scratch, &subpath, &m.name, &p.binary)
                    .await;
                mo.built = ok;
                if !ok {
                    mo.build_output = output;
                }
                prepared.push(p);
            }
        }
        out.modules.push(mo);
        progress.partial(out).await;
        if progress.cancelled().await {
            return Ok(());
        }
    }

    // 3. Fases en la red interna.
    let network = run::network_name(&id);
    let secrets = run::test_secrets(&scratch, &prepared);
    let c = Ctx {
        id: &id,
        project_id: &project,
        scratch: &scratch,
        subpath: &subpath,
        network: &network,
        all: prepared,
        secrets,
    };
    run::phases(&ctx.runner, &c, &progress, out).await
}

/// Los casos de la fase `schema` de las bases de datos con reparto aprobado.
/// Sin bases de datos o sin reparto aprobado, ninguno.
async fn schema_phase(
    memory: &crate::Memory,
    project_id: &str,
    modules: &[&str],
) -> Vec<store::CaseOut> {
    use myfactory_proto::memory::v1::{ListDatabasesRequest, VerifyDatabaseSplitRequest};
    let dbs = match memory
        .databases
        .clone()
        .list_databases(ListDatabasesRequest {
            project_id: project_id.to_owned(),
        })
        .await
    {
        Ok(r) => r.into_inner().databases,
        Err(s) => {
            tracing::warn!(error = %s.message(), "no se pudieron listar las bases de datos");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for db in dbs.iter().filter(|d| !d.split_commit.is_empty()) {
        let report = memory
            .databases
            .clone()
            .verify_database_split(VerifyDatabaseSplitRequest {
                project_id: project_id.to_owned(),
                name: db.name.clone(),
                split_json: String::new(),
            })
            .await;
        match report {
            Ok(r) => match crate::schema::cases(&db.name, &r.into_inner().report_json, modules) {
                Ok(cs) => out.extend(cs),
                Err(e) => out.extend(crate::schema::skipped(&db.name, &e, modules)),
            },
            Err(s) => out.extend(crate::schema::skipped(
                &db.name,
                &format!("myfactory-memory: {}", s.message()),
                modules,
            )),
        }
    }
    out
}

/// Baja la copia con datos de `database` a `path`. Sin copia (NOT_FOUND), no
/// escribe nada.
pub(crate) async fn download_dump(
    memory: &crate::Memory,
    project_id: &str,
    database: &str,
    path: &std::path::Path,
) -> anyhow::Result<()> {
    use myfactory_proto::memory::v1::{GetDatabaseDumpRequest, database_dump_chunk::Payload};
    use tokio::io::AsyncWriteExt;
    let mut stream = match memory
        .databases
        .clone()
        .get_database_dump(GetDatabaseDumpRequest {
            project_id: project_id.to_owned(),
            name: database.to_owned(),
        })
        .await
    {
        Ok(r) => r.into_inner(),
        Err(s) if s.code() == tonic::Code::NotFound => return Ok(()),
        Err(s) => anyhow::bail!("myfactory-memory: {}", s.message()),
    };
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let mut file = tokio::fs::File::create(path).await?;
    while let Some(chunk) = stream
        .message()
        .await
        .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
    {
        if let Some(Payload::Data(d)) = chunk.payload {
            file.write_all(&d).await?;
        }
    }
    file.flush().await?;
    Ok(())
}
