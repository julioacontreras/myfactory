//! Extracción de reglas genéricas de un módulo creado desde un análisis.
//!
//! Un trabajo de la cola `rules_extractions` por módulo:
//! 1. Lee el módulo (myfactory-memory) y los hechos de su parte detectada.
//! 2. El agente ([`agent`]) escribe y valida las reglas.
//! 3. Las escribe en `<módulo>/rules/` en un worktree de escritura y pide a
//!    myfactory-memory que las integre (un commit).
//! 4. Rehace el plan del módulo a partir de ellas ([`plan`]).
//!
//! Si se agota un límite de coste, la extracción queda bloqueada para
//! revisión humana y no escribe nada.

pub mod agent;
pub mod config;
pub mod connections;
pub mod llm;
pub mod progress;
pub mod schema;
pub mod skeleton;
pub mod store;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use myfactory_llm::settings::LlmSettings;
use myfactory_llm::{Effort, LlmError, Message, Request, Response, StopReason};
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, GetLlmSettingsRequest, GetModuleRequest, IntegrateRequest, ModuleKind,
    ReadFilesRequest, ReleaseWorktreeRequest, WorktreeMode, integrate_response,
};
use myfactory_proto::tracking::v1::StepStatus;
use serde_json::Value;
use uuid::Uuid;

use crate::{Ctx, tracker};
use agent::Kind;
use llm::{CallError, Caller};
use store::ExtractionRow;

/// Bucle del trabajador de extracciones, hasta que `shutdown` se cierre.
pub async fn run(ctx: Arc<Ctx>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    loop {
        match store::claim(&ctx.pool).await {
            Ok(Some(job)) => {
                process(&ctx, job).await;
                continue;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "no se pudo leer la cola de extracciones"),
        }
        tokio::select! {
            _ = ctx.wake_rules.notified() => {}
            _ = tokio::time::sleep(ctx.config.poll_interval) => {}
            _ = shutdown.changed() => return,
        }
    }
}

enum JobError {
    /// Se agotó un límite: espera revisión humana.
    Blocked(String),
    Failed(anyhow::Error),
}

impl From<CallError> for JobError {
    fn from(e: CallError) -> Self {
        match e {
            CallError::Limit(m) => JobError::Blocked(m),
            other => JobError::Failed(anyhow::anyhow!(other)),
        }
    }
}

impl From<anyhow::Error> for JobError {
    fn from(e: anyhow::Error) -> Self {
        JobError::Failed(e)
    }
}

async fn process(ctx: &Arc<Ctx>, job: ExtractionRow) {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    tracing::info!(extraction = %id, module = %job.module_id, "extracción de reglas empezada");
    tracker::record_best_effort(
        &ctx.tracker,
        tracker::step(
            &project,
            &id,
            "rules.start",
            StepStatus::Started,
            "Extracción de reglas empezada",
        ),
    )
    .await;
    // Si una persona la para, se corta aquí: se suelta `execute` (y con él
    // las llamadas al LLM en curso) y no se escriben reglas.
    let result = tokio::select! {
        r = execute(ctx, &job) => r,
        () = stopped(ctx, job.id) => {
            tracing::info!(extraction = %id, "extracción de reglas parada");
            tracker::record_best_effort(
                &ctx.tracker,
                tracker::step(&project, &id, "rules.finish", StepStatus::Failed, "Extracción de reglas parada por una persona"),
            )
            .await;
            return;
        }
    };
    match result {
        Ok((commit, report, summary)) => {
            if let Err(e) = store::succeed(&ctx.pool, job.id, &commit, &report).await {
                tracing::error!(error = %e, "no se pudo guardar el final de la extracción");
            }
            let mut step = tracker::step(
                &project,
                &id,
                "rules.finish",
                StepStatus::Succeeded,
                summary,
            );
            step.commit = commit;
            tracker::record_best_effort(&ctx.tracker, step).await;
        }
        Err(e) => {
            let (status, step_status, message) = match e {
                JobError::Blocked(m) => ("blocked", StepStatus::Blocked, m),
                JobError::Failed(e) => ("failed", StepStatus::Failed, format!("{e:#}")),
            };
            tracing::warn!(extraction = %id, error = %message, status, "extracción de reglas sin terminar");
            if let Err(db) =
                store::finish_with_error(&ctx.pool, job.id, status, &message, None).await
            {
                tracing::error!(error = %db, "no se pudo guardar el fallo de la extracción");
            }
            let text = if status == "blocked" {
                format!("Extracción de reglas bloqueada para revisión: {message}")
            } else {
                format!("Extracción de reglas fallida: {message}")
            };
            tracker::record_best_effort(
                &ctx.tracker,
                tracker::step(&project, &id, "rules.finish", step_status, text),
            )
            .await;
        }
    }
}

/// Termina cuando la extracción deja de estar en marcha (la han parado).
async fn stopped(ctx: &Arc<Ctx>, id: Uuid) {
    loop {
        tokio::time::sleep(STOP_POLL).await;
        match store::status(&ctx.pool, id).await {
            Ok(Some(s)) if s == "running" => {}
            Ok(_) => return,
            Err(e) => tracing::warn!(error = %e, "no se pudo leer el estado de la extracción"),
        }
    }
}

const STOP_POLL: std::time::Duration = std::time::Duration::from_secs(2);

fn kind_of(k: i32) -> anyhow::Result<Kind> {
    Ok(match ModuleKind::try_from(k) {
        Ok(ModuleKind::Frontend) => Kind::Frontend,
        Ok(ModuleKind::Api) => Kind::Api,
        Ok(ModuleKind::Service) => Kind::Service,
        _ => anyhow::bail!("el módulo no tiene tipo"),
    })
}

/// Los otros módulos del proyecto, con las operaciones de sus reglas (si
/// las tienen). Lo que no se pueda leer se queda fuera: es una ayuda.
async fn other_modules(ctx: &Arc<Ctx>, project: &str, own: &str) -> Vec<connections::OtherModule> {
    let Ok(list) = ctx
        .memory
        .modules
        .clone()
        .list_modules(myfactory_proto::memory::v1::ListModulesRequest {
            project_id: project.to_owned(),
        })
        .await
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for m in list
        .into_inner()
        .modules
        .into_iter()
        .filter(|m| m.id != own)
    {
        let read = ctx
            .memory
            .workspace
            .clone()
            .read_files(ReadFilesRequest {
                project_id: project.to_owned(),
                commit: String::new(),
                paths: vec![format!("{}/rules/{}", m.path, myfactory_rules::OPERATIONS)],
            })
            .await;
        let operations = read
            .ok()
            .and_then(|r| r.into_inner().files.into_iter().next())
            .and_then(|f| serde_json::from_slice::<Value>(&f.content).ok())
            .map(|v| {
                v["operations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|o| {
                        let id = o["id"].as_str()?.to_owned();
                        let route = o["http"]["path"].as_str().map(|p| {
                            format!(
                                "{} {p}",
                                o["http"]["method"]
                                    .as_str()
                                    .unwrap_or("")
                                    .to_ascii_uppercase()
                            )
                        });
                        Some((id, route))
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.push(connections::OtherModule {
            kind: kind_of(m.kind)
                .map(|k| k.as_str().to_owned())
                .unwrap_or_default(),
            name: m.name,
            operations,
        });
    }
    out
}

/// Ejecuta la extracción. Devuelve el commit, el informe y el texto final.
async fn execute(ctx: &Arc<Ctx>, job: &ExtractionRow) -> Result<(String, Value, String), JobError> {
    let project = job.project_id.to_string();
    let began = std::time::Instant::now();
    let module = ctx
        .memory
        .modules
        .clone()
        .get_module(GetModuleRequest {
            module_id: job.module_id.to_string(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudo leer el módulo: {}", s.message()))?
        .into_inner();
    let kind = kind_of(module.kind)?;
    // Un módulo migrado parte de los hechos de su legacy (y su plan los
    // ajusta); uno nuevo, solo de su plan.
    let migrated = !module.source_path.is_empty() && !module.analysis_id.is_empty();
    let facts = if migrated {
        let analysis_id: Uuid = module
            .analysis_id
            .parse()
            .context("analysis_id del módulo no válido")?;
        crate::store::facts_by_source(&ctx.pool, analysis_id, &module.source_path)
            .await
            .context("no se pudieron leer los hechos")?
            .with_context(|| {
                format!(
                    "no hay hechos de {}/: vuelve a analizar la importación (los análisis anteriores a los hechos no los guardaron)",
                    module.source_path
                )
            })?
    } else {
        if myfactory_rules::plan::is_blank(&module.plan_markdown) {
            return Err(anyhow::anyhow!(
                "el módulo {} no tiene plan: escríbelo y sus reglas saldrán de él",
                module.name
            )
            .into());
        }
        Default::default()
    };

    // Copia de los ajustes de IA al empezar: no cambian a mitad.
    let settings = ctx
        .memory
        .projects
        .clone()
        .get_llm_settings(GetLlmSettingsRequest {
            project_id: project.clone(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudieron leer los ajustes de IA: {}", s.message()))?
        .into_inner();
    let effective = settings
        .effective
        .as_ref()
        .map(myfactory_rpc::json::struct_to_json)
        .unwrap_or_default();
    let settings = LlmSettings::from_json(&effective).context("ajustes de IA no válidos")?;
    let mut caller = Caller::new(ctx.clone(), job.project_id, job.id, settings)?;
    caller.read_prefix = module.source_path.clone();
    caller.parallel = ctx.config.rules_parallel_chunks;

    // El progreso se registra según llega, sin parar al agente. Cada paso
    // dice en qué fase va y cuánto queda (según las extracciones de antes
    // del mismo tipo: con pantallas o sin ellas).
    let history = match store::history(&ctx.pool, 20).await {
        Ok(runs) => progress::History::new(
            runs.into_iter()
                .filter(|(_, r)| {
                    let screens = r["passes"]
                        .as_array()
                        .is_some_and(|p| p.iter().any(|x| x["pass"] == "pantallas"));
                    screens == (kind == agent::Kind::Frontend)
                })
                .take(10)
                .collect(),
        ),
        Err(e) => {
            tracing::warn!(error = %e, "no se pudo leer el historial de extracciones: sin estimación");
            progress::History::default()
        }
    };
    let others = other_modules(ctx, &project, &module.id).await;
    let (tables, names) = legacy_tables(ctx, &project, &module.name).await;
    let input = agent::Input {
        module: &module.name,
        kind,
        source: &module.source_path,
        facts: &facts,
        plan: Some(&module.plan_markdown),
        others: &others,
        tables: &tables,
        names: &names,
    };
    // Su tamaño, para escalar la estimación (un módulo grande tarda más).
    let size = progress::Size {
        vocabulary_chunks: agent::vocabulary_chunks(&input),
    };
    let started = std::time::Instant::now();
    let prepared = (started - began).as_secs_f64().round();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let recorder = {
        let (ctx, project, id) = (ctx.clone(), project.clone(), job.id.to_string());
        tokio::spawn(async move {
            while let Some(stage) = rx.recv().await {
                let details = progress::details(
                    kind,
                    &stage,
                    started.elapsed().as_secs_f64(),
                    &history,
                    size,
                );
                let mut step =
                    tracker::step(&project, &id, "rules.progress", StepStatus::Progress, stage);
                step.details = myfactory_rpc::json::json_to_struct(&details);
                tracker::record_best_effort(&ctx.tracker, step).await;
            }
        })
    };
    let progress = move |s: String| {
        let _ = tx.send(s);
    };
    let result = agent::extract(&mut caller, &input, &progress).await;
    drop(progress);
    let _ = recorder.await;
    let mut outcome = result?;
    // Las tablas legacy del módulo: lo que no está en ellas se quita, y el
    // informe dice cuáles quedaron sin término.
    if !tables.is_empty() {
        let check = agent::check_tables(&mut outcome.set, &tables);
        if let Value::Object(map) = &mut outcome.report {
            map.insert("legacy_tables".into(), check);
        }
    }

    // La configuración del legacy, sin LLM: de los hechos `config`.
    if migrated {
        outcome.set.config = Some(config::from_facts(&facts));
    }

    let writing = std::time::Instant::now();
    let commit = write_rules(
        ctx,
        job,
        &module.name,
        kind.as_str(),
        &module.source_path,
        &outcome.set,
    )
    .await?;
    let written = writing.elapsed().as_secs_f64().round();

    if let Value::Object(map) = &mut outcome.report {
        // Lo de antes y después del agente, sin modelo: leer el módulo, los
        // hechos y los ajustes; escribir rules/ y su commit.
        if let Some(Value::Array(passes)) = map.get_mut("passes") {
            let none = agent::Spent::default();
            passes.insert(0, agent::pass_json("preparación", prepared, &none));
            passes.push(agent::pass_json("escritura y commit", written, &none));
        }
        map.insert(
            "total_seconds".into(),
            began.elapsed().as_secs_f64().round().into(),
        );
        let spent = agent::Ask::spent(&caller);
        map.insert("calls".into(), spent.calls.into());
        map.insert("cost_micros_usd".into(), spent.cost_micros_usd.into());
        map.insert("model".into(), caller.deep.model.clone().into());
        map.insert("light_model".into(), caller.light.model.clone().into());
    }
    let c = &outcome.report["counts"];
    let summary = format!(
        "Reglas de {}: {} términos, {} operaciones, {} reglas y {} decisiones; {} para revisar; cobertura {}%",
        module.name,
        c["terms"],
        c["operations"],
        c["rules"],
        c["decisions"],
        outcome.report["needs_review"],
        outcome.report["coverage"]["percent"],
    );
    Ok((commit, outcome.report, summary))
}

/// Las tablas de la base de datos legacy que son de `module` en los repartos
/// aprobados del proyecto (si el schema cambia, se pierde la aprobación:
/// el de main es el aprobado). Si no se pueden
/// leer, ninguna: la extracción sigue como sin base de datos.
async fn legacy_tables(
    ctx: &Arc<Ctx>,
    project: &str,
    module: &str,
) -> (
    Vec<myfactory_dbschema::Table>,
    std::collections::BTreeMap<String, String>,
) {
    use myfactory_proto::memory::v1::{GetDatabaseRequest, ListDatabasesRequest};
    let mut out = Vec::new();
    let mut names = std::collections::BTreeMap::new();
    let Ok(list) = ctx
        .memory
        .databases
        .clone()
        .list_databases(ListDatabasesRequest {
            project_id: project.to_owned(),
        })
        .await
    else {
        return (out, names);
    };
    for d in list.into_inner().databases {
        if d.split_commit.is_empty() {
            continue;
        }
        let Ok(db) = ctx
            .memory
            .databases
            .clone()
            .get_database(GetDatabaseRequest {
                project_id: project.to_owned(),
                name: d.name.clone(),
                with_schema: true,
            })
            .await
        else {
            continue;
        };
        let db = db.into_inner();
        let Ok(split) = serde_json::from_str::<myfactory_dbschema::Split>(&db.split_json) else {
            continue;
        };
        // El enlace guardado (Linkar): las tablas que van a este módulo y el
        // término de cada una. Manda sobre el reparto.
        let link = serde_json::from_str::<myfactory_dbschema::Link>(&db.link_json).ok();
        let linked: Vec<&myfactory_dbschema::link::TableLink> = link
            .iter()
            .flat_map(|l| &l.tables)
            .filter(|t| t.module == module)
            .collect();
        let mut mine: Vec<&str> = split
            .tables
            .iter()
            .filter(|t| t.owner.as_deref() == Some(module))
            .map(|t| t.table.as_str())
            .collect();
        mine.extend(linked.iter().map(|t| t.legacy_table.as_str()));
        if mine.is_empty() {
            continue;
        }
        for t in &linked {
            names.insert(t.legacy_table.clone(), t.term.clone());
        }
        let schema = myfactory_dbschema::parse(&db.schema_sql).schema;
        out.extend(
            schema
                .tables
                .into_iter()
                .filter(|t| mine.contains(&t.id().as_str())),
        );
    }
    (out, names)
}

/// Escribe `<módulo>/rules/` (sustituye los `.json` que hubiera) y su
/// `README.md` (con la configuración del legacy), y lo integra en un commit.
/// Si la integración da conflicto, lo reintenta una vez sobre el commit
/// nuevo.
async fn write_rules(
    ctx: &Arc<Ctx>,
    job: &ExtractionRow,
    module: &str,
    kind: &str,
    source: &str,
    set: &myfactory_rules::RuleSet,
) -> anyhow::Result<String> {
    let files = set.to_files();
    for _ in 0..2 {
        let wt = ctx
            .memory
            .workspace
            .clone()
            .acquire_worktree(AcquireWorktreeRequest {
                project_id: job.project_id.to_string(),
                mode: WorktreeMode::Write as i32,
                base_commit: String::new(),
                holder: tracker::SERVICE.to_owned(),
                job_id: job.id.to_string(),
                ttl_seconds: ctx.config.worktree_ttl_seconds,
            })
            .await
            .map_err(|s| anyhow::anyhow!("no se pudo pedir el worktree: {}", s.message()))?
            .into_inner();
        let written = async {
            let dir = Path::new(&wt.path).join(module).join("rules");
            if dir.is_dir() {
                let mut entries = tokio::fs::read_dir(&dir).await?;
                while let Some(e) = entries.next_entry().await? {
                    if e.file_name().to_string_lossy().ends_with(".json") {
                        tokio::fs::remove_file(e.path()).await?;
                    }
                }
            }
            tokio::fs::create_dir_all(&dir).await?;
            for (name, content) in &files {
                tokio::fs::write(dir.join(name), content).await?;
            }
            // El README, si no lo editó nadie a mano.
            myfactory_readme::write(Path::new(&wt.path), module, kind)?;
            anyhow::Ok(())
        }
        .await
        .with_context(|| format!("no se pudieron escribir {module}/rules/"));
        let integrated = match written {
            Ok(()) => ctx
                .memory
                .workspace
                .clone()
                .integrate(IntegrateRequest {
                    worktree_id: wt.id.clone(),
                    commit_message: format!("rules: reglas de {module} extraídas de {source}"),
                    job_id: job.id.to_string(),
                })
                .await
                .map(|r| r.into_inner().result)
                .map_err(|s| {
                    anyhow::anyhow!("no se pudieron integrar las reglas: {}", s.message())
                }),
            Err(e) => Err(e),
        };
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
        match integrated? {
            Some(integrate_response::Result::Success(s)) => return Ok(s.commit),
            Some(integrate_response::Result::Conflict(c)) => {
                tracing::warn!(paths = ?c.conflicting_paths, "conflicto al integrar las reglas: se reintenta");
            }
            None => anyhow::bail!("respuesta de integración vacía"),
        }
    }
    anyhow::bail!("las reglas dan conflicto con main dos veces seguidas")
}

/// Errores que pueden venir del esquema de respuesta (no de la cuota, la
/// red o las credenciales): merece la pena repetir sin él.
fn is_schema_error(e: &LlmError) -> bool {
    matches!(
        e,
        LlmError::InvalidRequest(_) | LlmError::Decode(_) | LlmError::Server { status: 0, .. }
    )
}

/// Esperas antes de cada reintento de una llamada que falló por la red o
/// por el proveedor. La primera, corta (un corte de red); las siguientes,
/// más largas (el equipo al despertar, el proveedor sobrecargado).
const RETRY_WAITS: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(2 * 60),
    Duration::from_secs(5 * 60),
];

/// Fallos pasajeros: la misma llamada puede ir bien más tarde. No la cuota
/// de la suscripción (tarda horas en volver) ni las credenciales.
fn is_transient(e: &LlmError) -> bool {
    match e {
        LlmError::Transport(_) | LlmError::Overloaded => true,
        LlmError::Server { status, .. } => *status >= 500,
        _ => false,
    }
}

impl Caller {
    /// [`Caller::call`], repitiendo los fallos pasajeros: una llamada que
    /// se cuelga o se queda sin red no tumba toda la extracción.
    async fn call_retrying(&mut self, req: Request) -> Result<Response, CallError> {
        let mut waits = RETRY_WAITS.iter();
        loop {
            let began = std::time::Instant::now();
            match self.call(req.clone()).await {
                Err(CallError::Llm(e)) if is_transient(&e) => {
                    let Some(wait) = waits.next() else {
                        self.shared().lost_millis += began.elapsed().as_millis() as u64;
                        return Err(CallError::Llm(e));
                    };
                    {
                        let mut sh = self.shared();
                        sh.retries += 1;
                        sh.lost_millis += (began.elapsed() + *wait).as_millis() as u64;
                    }
                    tracing::warn!(
                        extraction = %self.extraction_id,
                        error = %e,
                        wait_secs = wait.as_secs(),
                        "la llamada al modelo falló: se repite"
                    );
                    tokio::time::sleep(*wait).await;
                }
                r => return r,
            }
        }
    }
}

#[tonic::async_trait]
impl agent::Ask for Caller {
    async fn ask(
        &mut self,
        system: &str,
        prompt: String,
        schema: Option<&Value>,
    ) -> Result<String, CallError> {
        let mut req = Request::new(&self.choice.model, system);
        req.messages.push(Message::user_text(prompt));
        req.max_tokens = 32_000;
        req.effort = Some(Effort::High);
        let structured = self.shared().structured;
        req.json_schema = schema.filter(|_| structured).cloned();
        let r = match self.call_retrying(req.clone()).await {
            // La pregunta falla por el esquema: se repite sin él y la
            // respuesta se lee igual, como texto.
            // - La API lo rechaza (InvalidRequest: demasiado complejo, una
            //   palabra clave que no admite): no se vuelve a mandar.
            // - Claude Code (suscripción) no devuelve `structured_output`
            //   (Decode) o termina con error (Server): se repite sin él y, a
            //   la segunda vez, tampoco se vuelve a mandar.
            Err(CallError::Llm(e)) if req.json_schema.is_some() && is_schema_error(&e) => {
                let structured = {
                    let mut sh = self.shared();
                    sh.schema_failures += 1;
                    if matches!(e, LlmError::InvalidRequest(_)) || sh.schema_failures >= 2 {
                        sh.structured = false;
                    }
                    sh.structured
                };
                tracing::warn!(
                    extraction = %self.extraction_id,
                    error = %e,
                    structured,
                    "la pregunta con esquema de respuesta falló: se repite sin él"
                );
                req.json_schema = None;
                self.call_retrying(req).await?
            }
            r => r?,
        };
        match r.stop_reason {
            StopReason::Refusal { category } => Err(CallError::Limit(format!(
                "el modelo rechazó extraer las reglas ({})",
                category.unwrap_or_else(|| "sin categoría".into())
            ))),
            StopReason::MaxTokens => Err(CallError::TooLong),
            _ => Ok(r.text()),
        }
    }

    fn spent(&self) -> agent::Spent {
        let sh = self.shared();
        agent::Spent {
            calls: sh.calls,
            input_tokens: sh.input_tokens,
            output_tokens: sh.output_tokens,
            cost_micros_usd: sh.spent_micros,
            call_millis: sh.call_millis,
            retries: sh.retries,
            lost_millis: sh.lost_millis,
        }
    }

    fn fork(&self) -> Option<Box<dyn agent::Ask>> {
        (self.parallel > 1).then(|| Box::new(self.clone()) as Box<dyn agent::Ask>)
    }

    fn parallel(&self) -> usize {
        self.parallel
    }

    fn set_pass(&mut self, pass: &str, tier: agent::Tier) {
        self.pass = pass.to_owned();
        self.choice = match tier {
            agent::Tier::Deep => self.deep.clone(),
            agent::Tier::Light => self.light.clone(),
        };
    }

    async fn search(&mut self, query: &str) -> Result<String, String> {
        let hits = self
            .ctx
            .memory
            .graph
            .clone()
            .find_symbols(myfactory_proto::memory::v1::FindSymbolsRequest {
                project_id: self.project_id.to_string(),
                query: query.chars().take(100).collect(),
                limit: 20,
            })
            .await
            .map_err(|s| s.message().to_owned())?
            .into_inner()
            .hits;
        if hits.is_empty() {
            return Ok("(nada)\n".into());
        }
        Ok(hits
            .iter()
            .map(|h| {
                let mut l = format!("- {} {} — {}:{}", h.kind, h.name, h.path, h.line);
                if !h.imported_by.is_empty() {
                    l.push_str(&format!(" (lo importan: {})", h.imported_by.join(", ")));
                }
                l.push('\n');
                l
            })
            .collect())
    }

    async fn read_code(&mut self, file: &str, from: u32, to: u32) -> Result<String, String> {
        if self.read_prefix.is_empty() || !agent::readable(&self.read_prefix, file) {
            return Err(format!(
                "solo se puede leer dentro de {}/",
                self.read_prefix
            ));
        }
        let read = self
            .ctx
            .memory
            .workspace
            .clone()
            .read_files(ReadFilesRequest {
                project_id: self.project_id.to_string(),
                commit: String::new(),
                paths: vec![file.to_owned()],
            })
            .await
            .map_err(|s| s.message().to_owned())?
            .into_inner();
        let f = read.files.into_iter().next().ok_or("no existe")?;
        let text = String::from_utf8_lossy(&f.content);
        let out = agent::numbered(&text, from, to);
        if out.is_empty() {
            return Err(format!("el fichero no tiene la línea {from}"));
        }
        Ok(out)
    }
}
