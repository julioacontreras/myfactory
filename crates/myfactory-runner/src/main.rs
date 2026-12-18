//! myfactory-runner: resuelve en el host las tasks «external» del tablero de
//! Jira (Ticket → Tasks) con Claude Code, de una en una.
//!
//! Los servicios de MyFactory corren en Docker y no ven las carpetas del
//! host; este programa sí. Cada `--every` segundos pide a la API la
//! siguiente task (que pasa a «Doing») y, si hay una:
//!
//! 1. Comprueba que la carpeta está dentro de `--allow`. Vale un repositorio
//!    git o una carpeta con varios dentro. Trae `--base` (develop) de cada
//!    remoto.
//! 2. Lanza `claude -p` en una carpeta vacía de `--work`, con herramientas
//!    para leer, editar y ejecutar órdenes, con la suscripción (sin
//!    `ANTHROPIC_API_KEY`). Claude Code abre ahí, como worktree en la rama
//!    `jira/<CLAVE>` desde `origin/<base>`, cada repositorio que necesita:
//!    las carpetas originales, con su rama y su trabajo a medias, no se tocan.
//! 3. Hace commit en cada worktree con cambios (si se bloquea, como WIP, para
//!    no perderlos).
//! 4. Con `--push`, si terminó bien: pone los commits al día con
//!    `origin/<base>` y los sube a esa rama. Con un conflicto no sube ninguno.
//! 5. Con `--deploy` (incluye `--push`): si el repositorio tiene el workflow
//!    `deploy-<base>.yml`, lo lanza con `gh` (o espera al que sale solo con
//!    el push) hasta que termina.
//! 6. Cuenta a la API cómo terminó: done, o blocked con el motivo (también si
//!    falla el push o el despliegue). La API avisa por Telegram.
//!
//! «Send to production» (Ticket → Tasks) llega como una task de tipo
//! `release`: con `--deploy`, pasa `origin/<base>` a `origin/<prod-branch>`
//! (avance rápido o, si `main` tiene commits propios, un merge; con un
//! conflicto no sube ninguno) y lanza `--prod-workflow` en cada repositorio
//! que lo tenga, esperando a que termine.
//!
//! Mientras trabaja, avisa a la API cada minuto.
//!
//! Uso:
//!
//! ```text
//! myfactory-runner [--api http://localhost:8080] [--allow /ruta]... [--every 10]
//!                  [--base develop] [--prod-branch main]
//!                  [--prod-workflow deploy-production.yml] [--push] [--deploy] [--deploy-timeout-min 30]
//!                  [--work ~/.myfactory-runner/work] [--timeout-min 90]
//!                  [--max-turns 200] [--github-https] [--once]
//! ```
//!
//! GitHub: si el proyecto tiene el valor `GITHUB_TOKEN` (Ticket → Settings →
//! GitHub), el push y los workflows van con ese token. Si no, con lo que
//! tenga este equipo.
//!
//! `--github-https`: sin token del proyecto, los remotos `git@github.com:` se leen y se suben por
//! HTTPS con la cuenta de `gh` (`gh auth setup-git`), sin clave SSH. Hace
//! falta cuando el runner corre como servicio y no ve el agente de SSH.
//!
//! `CLAUDE_CODE_BIN` y `GH_BIN` cambian los binarios de Claude Code y de `gh`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Clone)]
struct Args {
    api: String,
    allow: Vec<PathBuf>,
    every: Duration,
    timeout: Duration,
    max_turns: u32,
    once: bool,
    claude: PathBuf,
    gh: PathBuf,
    /// Rama de la que salen los cambios y a la que se suben.
    base: String,
    /// «Send to production»: rama de producción y workflow que la despliega.
    prod_branch: String,
    prod_workflow: String,
    push: bool,
    deploy: bool,
    deploy_timeout: Duration,
    deploy_poll: Duration,
    /// Carpeta de los worktrees de la task en curso.
    work: PathBuf,
    /// Los remotos `git@github.com:` van por HTTPS, con la cuenta de `gh`.
    github_https: bool,
}

/// Token de GitHub de la task en curso, para `git()` y `gh()`.
static GITHUB_TOKEN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn github_token() -> Option<String> {
    GITHUB_TOKEN.lock().ok().and_then(|t| t.clone())
}

/// `--github-https`, para `git()`.
static GITHUB_HTTPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn env_bin(var: &str, default: &str) -> PathBuf {
    std::env::var(var)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.into())
        .into()
}

fn parse_args(raw: &[String], home: Option<PathBuf>) -> anyhow::Result<Args> {
    let mut a = Args {
        api: "http://localhost:8080".into(),
        allow: Vec::new(),
        every: Duration::from_secs(10),
        timeout: Duration::from_secs(90 * 60),
        max_turns: 200,
        once: false,
        claude: env_bin("CLAUDE_CODE_BIN", "claude"),
        gh: env_bin("GH_BIN", "gh"),
        base: "develop".into(),
        prod_branch: "main".into(),
        prod_workflow: "deploy-production.yml".into(),
        push: false,
        deploy: false,
        deploy_timeout: Duration::from_secs(30 * 60),
        deploy_poll: Duration::from_secs(15),
        work: PathBuf::new(),
        github_https: false,
    };
    let mut work = None;
    let mut it = raw.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .with_context(|| format!("missing value for {flag}"))
        };
        match flag.as_str() {
            "--api" => a.api = value()?.trim_end_matches('/').to_owned(),
            "--allow" => a.allow.push(PathBuf::from(value()?)),
            "--every" => a.every = Duration::from_secs(value()?.parse().context("--every")?),
            "--timeout-min" => {
                a.timeout =
                    Duration::from_secs(60 * value()?.parse::<u64>().context("--timeout-min")?)
            }
            "--max-turns" => a.max_turns = value()?.parse().context("--max-turns")?,
            "--once" => a.once = true,
            "--base" => a.base = value()?,
            "--prod-branch" => a.prod_branch = value()?,
            "--prod-workflow" => a.prod_workflow = value()?,
            "--push" => a.push = true,
            "--deploy" => {
                a.push = true;
                a.deploy = true;
            }
            "--deploy-timeout-min" => {
                a.deploy_timeout = Duration::from_secs(
                    60 * value()?.parse::<u64>().context("--deploy-timeout-min")?,
                )
            }
            "--work" => work = Some(PathBuf::from(value()?)),
            "--github-https" => a.github_https = true,
            "-h" | "--help" => {
                println!(
                    "myfactory-runner [--api URL] [--allow PATH]... [--every SECS] [--base BRANCH] [--prod-branch BRANCH] [--prod-workflow FILE] [--push] [--deploy] [--deploy-timeout-min MIN] [--work PATH] [--github-https] [--timeout-min MIN] [--max-turns N] [--once]"
                );
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    a.work = match (work, &home) {
        (Some(w), _) => w,
        (None, Some(h)) => h.join(".myfactory-runner/work"),
        (None, None) => bail!("no $HOME: set the work folder with --work"),
    };
    if a.allow.is_empty() {
        a.allow
            .push(home.context("no $HOME: set the allowed folders with --allow")?);
    }
    Ok(a)
}

/// Task del tablero, tal como la da la API.
#[derive(Debug, Clone, Deserialize)]
struct Task {
    id: String,
    issue_key: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    description: String,
    external_path: String,
    /// De un intento anterior: rama con el trabajo ya hecho.
    #[serde(default)]
    branch: String,
    /// Solo falta subir (y desplegar) lo que hay en `branch`.
    #[serde(default)]
    ship_pending: bool,
    /// `task` o `release` («Send to production»).
    #[serde(default)]
    kind: String,
    /// De una release: las tasks que lleva (`labels`) y su resumen.
    #[serde(default)]
    labels: Vec<String>,
    /// Instrucciones por repositorio (pestaña Repo), que llegan con el claim.
    #[serde(default, skip)]
    repo_instructions: Vec<RepoInstruction>,
}

#[derive(Deserialize)]
struct Claim {
    task: Option<Task>,
    /// Token de GitHub del proyecto (Ticket → Settings → GitHub).
    #[serde(default)]
    github_token: Option<String>,
    /// Instrucciones por repositorio (pestaña Repo del proyecto).
    #[serde(default)]
    repo_instructions: Vec<RepoInstruction>,
}

#[derive(Debug, Clone, Deserialize)]
struct RepoInstruction {
    repo: String,
    instructions: String,
}

/// Cómo terminó una task.
#[derive(Debug, Default, PartialEq)]
struct Finish {
    status: &'static str,
    result: String,
    branch: String,
    commit: String,
    /// Bloqueada, pero el trabajo está hecho y en `branch`: solo falló la
    /// subida. «Reintentar» no vuelve a lanzar Claude Code.
    ship_pending: bool,
}

impl Finish {
    fn blocked(reason: impl Into<String>) -> Self {
        Self {
            status: "blocked",
            result: reason.into(),
            ..Default::default()
        }
    }
}

struct Api {
    base: String,
    http: reqwest::Client,
}

impl Api {
    async fn post(&self, path: &str, body: Value) -> anyhow::Result<Value> {
        let r = self
            .http
            .post(format!("{}{path}", self.base))
            .json(&body)
            .send()
            .await
            .with_context(|| format!("could not connect to {}", self.base))?;
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("the API answered {status}: {text}");
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn claim(&self) -> anyhow::Result<Option<Claim>> {
        let runner = format!(
            "myfactory-runner@{}",
            std::env::var("HOST")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_default()
        );
        let v = self
            .post("/api/board/claim", json!({ "runner": runner }))
            .await?;
        let claim = serde_json::from_value::<Claim>(v)?;
        Ok(claim.task.is_some().then_some(claim))
    }

    async fn heartbeat(&self, id: &str) -> anyhow::Result<()> {
        self.post(&format!("/api/board/tasks/{id}/heartbeat"), json!({}))
            .await
            .map(|_| ())
    }

    async fn log(&self, id: &str, lines: &[String]) -> anyhow::Result<()> {
        self.post(
            &format!("/api/board/tasks/{id}/log"),
            json!({ "lines": lines }),
        )
        .await
        .map(|_| ())
    }

    async fn finish(&self, id: &str, f: &Finish) -> anyhow::Result<()> {
        self.post(
            &format!("/api/board/tasks/{id}/finish"),
            json!({
                "status": f.status,
                "result": f.result,
                "branch": f.branch,
                "commit": f.commit,
                "ship_pending": f.ship_pending,
            }),
        )
        .await
        .map(|_| ())
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_args(&raw, std::env::var_os("HOME").map(PathBuf::from))?;
    GITHUB_HTTPS.store(args.github_https, std::sync::atomic::Ordering::Relaxed);
    let api = Api {
        base: args.api.clone(),
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()?,
    };
    tracing::info!(api = %args.api, allow = ?args.allow, base = %args.base, push = args.push, deploy = args.deploy, "myfactory-runner waiting for tasks");
    loop {
        match api.claim().await {
            Ok(Some(claim)) => {
                let Some(mut task) = claim.task else { continue };
                task.repo_instructions = claim.repo_instructions;
                if let Ok(mut t) = GITHUB_TOKEN.lock() {
                    *t = claim.github_token.filter(|t| !t.trim().is_empty());
                }
                tracing::info!(issue = %task.issue_key, path = %task.external_path, "task claimed");
                let f = resolve(&api, &args, &task).await;
                tracing::info!(issue = %task.issue_key, status = f.status, "task finished");
                // Si la API no responde, se reintenta: la task sigue en curso.
                for attempt in 1..=10 {
                    match api.finish(&task.id, &f).await {
                        Ok(()) => break,
                        Err(e) => {
                            tracing::warn!(error = %e, attempt, "could not notify the API");
                            tokio::time::sleep(Duration::from_secs(15)).await;
                        }
                    }
                }
                continue;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "could not request a task"),
        }
        if args.once {
            return Ok(());
        }
        tokio::time::sleep(args.every).await;
    }
}

/// Lo que va pasando con la task: sale en el log del runner y, por la API,
/// en el botón «Logs» de su tarjeta.
#[derive(Clone)]
struct Log(tokio::sync::mpsc::UnboundedSender<String>);

impl Log {
    fn line(&self, text: impl Into<String>) {
        let text = text.into();
        tracing::info!("{text}");
        let _ = self.0.send(text);
    }
}

/// Resuelve la task y dice cómo terminó. Nunca falla: un error es un bloqueo.
/// Mientras trabaja (también en el push y el despliegue), avisa a la API cada
/// minuto y le manda el log cada segundo.
async fn resolve(api: &Api, args: &Args, task: &Task) -> Finish {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let log = Log(tx);
    let work = work(args, task, &log);
    tokio::pin!(work);
    let mut beat = tokio::time::interval(Duration::from_secs(60));
    beat.tick().await;
    let mut flush = tokio::time::interval(Duration::from_secs(1));
    let mut pending: Vec<String> = Vec::new();
    let finish = loop {
        tokio::select! {
            f = &mut work => break f,
            Some(l) = rx.recv() => pending.push(l),
            _ = flush.tick() => send_log(api, &task.id, &mut pending).await,
            _ = beat.tick() => {
                if let Err(e) = api.heartbeat(&task.id).await {
                    tracing::warn!(error = %e, "could not report that it is still in progress");
                }
            }
        }
    };
    while let Ok(l) = rx.try_recv() {
        pending.push(l);
    }
    send_log(api, &task.id, &mut pending).await;
    finish
}

/// Manda a la API las líneas pendientes. Si falla, se quedan para la próxima
/// (hasta un tope: el log no debe parar la task).
async fn send_log(api: &Api, id: &str, pending: &mut Vec<String>) {
    while !pending.is_empty() {
        let n = pending.len().min(200);
        if let Err(e) = api.log(id, &pending[..n]).await {
            tracing::debug!(error = %e, "could not send the log");
            if pending.len() > 5000 {
                pending.drain(..pending.len() - 5000);
            }
            return;
        }
        pending.drain(..n);
    }
}

async fn work(args: &Args, task: &Task, log: &Log) -> Finish {
    if task.kind == "release" {
        return release(args, task, log).await;
    }
    let root = match check_root(&task.external_path, &args.allow) {
        Ok(r) => r,
        Err(e) => return Finish::blocked(format!("{e:#}")),
    };
    let repos = find_repos(&root, &args.base).await;
    if repos.is_empty() {
        return Finish::blocked(format!(
            "there is no git repository with branch {} in {}",
            args.base,
            root.display()
        ));
    }
    // Sin acceso al remoto no se podrá subir: mejor saberlo antes de trabajar.
    if args.push
        && let Err(e) = check_remote(&repos, &args.base).await
    {
        return Finish::blocked(format!(
            "No access to the remote to push the changes, so the task is not started: {e:#}. \
             Check the token in Ticket → Settings → GitHub (\"Test connection\") and move it back to To do"
        ));
    }
    let token_line = if github_token().is_some() {
        "GitHub: with the project token (Ticket → Settings)"
    } else if args.github_https {
        "GitHub: with this machine's gh account"
    } else {
        "GitHub: with this machine's git configuration"
    };
    log.line(token_line);

    // Si un intento anterior terminó bien y solo falló la subida, se retoma
    // su rama: Claude Code no vuelve a trabajar.
    let mut resumed = Vec::new();
    let mut dir = PathBuf::new();
    if task.ship_pending && !task.branch.is_empty() && args.push {
        dir = args.work.join(task.branch.replace('/', "-"));
        let _ = std::fs::remove_dir_all(&dir);
        resumed = resume(&repos, &dir, &task.branch, log).await;
    }
    let (mut status, summary, mut changes) = if !resumed.is_empty() {
        (
            "done",
            format!(
                "Resuming branch {} from a previous attempt: the work was already done and only the push was missing.",
                task.branch
            ),
            resumed,
        )
    } else {
        let branch = match free_branch(&repos, &task.issue_key).await {
            Ok(b) => b,
            Err(e) => return Finish::blocked(format!("{e:#}")),
        };
        dir = args.work.join(branch.replace('/', "-"));
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return Finish::blocked(format!("could not create {}: {e}", dir.display()));
        }
        log.line(format!(
            "Claude Code starts in {} (branch {branch}, {} repositories available)",
            dir.display(),
            repos.len()
        ));
        let (status, summary) =
            match run_claude(args, &root, &dir, &prompt(task, &repos, &dir, &branch), log).await {
                Ok(r) => r,
                Err(e) => ("blocked", format!("Claude Code failed: {e:#}")),
            };
        log.line(format!(
            "Claude Code finished: {status}\n{}",
            summary.trim()
        ));
        match collect(&repos, &dir, task, status, &summary, log).await {
            Ok(c) => (status, summary, c),
            Err(e) => {
                return Finish::blocked(format!(
                    "{summary}\n\nCould not commit: {e:#}. The changes are still in {}",
                    dir.display()
                ));
            }
        }
    };
    // Claude Code terminó bien: si algo falla desde aquí, es la subida.
    let finished = status == "done";

    let mut lines = Vec::new();
    if changes.is_empty() {
        if status == "done" {
            lines.push("(no code changes)".to_owned());
        }
    } else if status == "done" && args.push {
        if !ship(args, task, &mut changes, log).await {
            status = "blocked";
        }
        lines.extend(changes.iter().map(|c| c.note.clone()));
    } else {
        lines.extend(changes.iter().map(|c| {
            format!(
                "{}: commit {} on branch {} (not pushed)",
                c.name,
                short(&c.sha),
                c.branch
            )
        }));
    }

    for l in &lines {
        log.line(l.clone());
    }
    // Los worktrees se quitan; la rama solo si ya está en el remoto.
    for c in &changes {
        let wt = c.wt.to_string_lossy();
        if let Err(e) = git(&c.repo, &["worktree", "remove", "--force", &wt]).await {
            tracing::warn!(repo = %c.name, error = %e, "could not remove the worktree");
        }
        if c.pushed || c.pr_url.is_some() {
            let _ = git(&c.repo, &["branch", "-D", &c.branch]).await;
        }
    }
    let _ = std::fs::remove_dir_all(&dir);

    let pushed = changes.iter().any(|c| c.pushed);
    Finish {
        ship_pending: finished && status == "blocked" && changes.iter().any(|c| !c.pushed),
        status,
        result: [summary.trim(), lines.join("\n").trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        branch: match changes.first() {
            None => String::new(),
            Some(_) if pushed => args.base.clone(),
            Some(c) => c.branch.clone(),
        },
        commit: match changes.as_slice() {
            [c] => c.sha.clone(),
            _ => String::new(),
        },
    }
}

/// Repositorio de una release: su worktree en `<prod>` con `<base>` dentro.
struct Rel {
    name: String,
    wt: PathBuf,
    sha: String,
    /// Ya estaba al día: no hay nada que subir.
    same: bool,
    pushed: bool,
    deploy: Option<Deploy>,
    note: String,
}

/// «Send to production»: lo que hay en `<base>` pasa a `<prod>` y se despliega
/// con `<prod-workflow>`. Todo o nada hasta el push: con un conflicto no se
/// sube ningún repositorio.
async fn release(args: &Args, task: &Task, log: &Log) -> Finish {
    let (base, prod) = (&args.base, &args.prod_branch);
    if !(args.push && args.deploy) {
        return Finish::blocked(
            "The runner was started without --deploy, so it cannot send to production. \
             Reinstall it with scripts/install-runner.sh ... --deploy",
        );
    }
    let root = match check_root(&task.external_path, &args.allow) {
        Ok(r) => r,
        Err(e) => return Finish::blocked(format!("{e:#}")),
    };
    let repos = find_repos(&root, base).await;
    if repos.is_empty() {
        return Finish::blocked(format!(
            "there is no git repository with branch {base} in {}",
            root.display()
        ));
    }
    if !task.labels.is_empty() {
        log.line(format!("Tasks in this release: {}", task.labels.join(", ")));
    }
    let dir = args
        .work
        .join(format!("release-{}", task.issue_key.to_lowercase()));
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return Finish::blocked(format!("could not create {}: {e}", dir.display()));
    }

    let mut rels: Vec<Rel> = Vec::new();
    let mut problems = Vec::new();
    for repo in repos.iter().filter(|r| r.start.starts_with("origin/")) {
        match prepare_release(args, repo, &dir, log).await {
            Ok(Some(r)) => rels.push(r),
            Ok(None) => log.line(format!(
                "{}: no branch {prod} on the remote, skipped",
                repo.name
            )),
            Err(e) => {
                problems.push(format!("{}: {e:#}", repo.name));
                let wt = dir.join(&repo.name);
                let _ = git(
                    &repo.path,
                    &["worktree", "remove", "--force", &wt.to_string_lossy()],
                )
                .await;
            }
        }
    }
    if !problems.is_empty() {
        cleanup_release(&repos, &rels, &dir).await;
        return Finish::blocked(format!(
            "Nothing was pushed to {prod}.\n{}",
            problems.join("\n")
        ));
    }

    let mut ok = true;
    let target = format!("HEAD:refs/heads/{prod}");
    for r in rels.iter_mut() {
        if r.same {
            continue;
        }
        if !ok {
            r.note = format!("{}: not pushed (another repository failed)", r.name);
            continue;
        }
        log.line(format!("{}: push to {prod}", r.name));
        match git(&r.wt, &["push", "-q", "origin", &target]).await {
            Ok(_) => {
                r.pushed = true;
                r.note = format!("{}: {} on {prod}", r.name, short(&r.sha));
            }
            Err(e) => {
                ok = false;
                r.note = format!("{}: could not push to {prod}: {e:#}", r.name);
            }
        }
    }

    if ok {
        for r in rels.iter_mut() {
            let Some(dep) = r.deploy.as_mut() else {
                if r.same {
                    r.note = format!(
                        "{}: {prod} already up to date · no deployment workflow",
                        r.name
                    );
                } else {
                    r.note.push_str(" · no deployment workflow");
                }
                continue;
            };
            // Al día y con su último despliegue bien: no se vuelve a desplegar.
            if r.same && deployed_ok(args, dep, &r.sha).await {
                r.note = format!("{}: {prod} already up to date and deployed", r.name);
                r.deploy = None;
                continue;
            }
            log.line(format!(
                "{}: launching the production deployment ({})",
                r.name, dep.workflow
            ));
            if let Err(e) = dep.launch(args).await {
                ok = false;
                r.note = format!("{} · could not launch the deployment: {e:#}", r.note);
                r.deploy = None;
            }
        }
    }
    if ok || rels.iter().any(|r| r.pushed) {
        let deadline = tokio::time::Instant::now() + args.deploy_timeout;
        for r in rels.iter_mut() {
            let Some(dep) = r.deploy.as_ref() else {
                continue;
            };
            log.line(format!(
                "{}: waiting for the deployment to production…",
                r.name
            ));
            let state = match dep.wait(args, &r.sha, deadline).await {
                Ok(run) if run.conclusion == "success" => " · deployed to production".to_owned(),
                Ok(run) => {
                    ok = false;
                    if run.conclusion.is_empty() {
                        format!(
                            " · the deployment did not finish in {} minutes",
                            args.deploy_timeout.as_secs() / 60
                        )
                    } else {
                        format!(" · the deployment failed ({}) {}", run.conclusion, run.url)
                    }
                }
                Err(e) => {
                    ok = false;
                    format!(" · could not follow the deployment: {e:#}")
                }
            };
            if r.note.is_empty() {
                r.note = format!("{}: {prod} already up to date", r.name);
            }
            r.note.push_str(&state);
        }
    }

    let lines: Vec<String> = rels
        .iter()
        .map(|r| r.note.clone())
        .filter(|n| !n.is_empty())
        .collect();
    for l in &lines {
        log.line(l.clone());
    }
    cleanup_release(&repos, &rels, &dir).await;
    Finish {
        status: if ok { "done" } else { "blocked" },
        result: if lines.is_empty() {
            format!("Nothing to send: {prod} has no repositories with {base} and {prod}")
        } else {
            lines.join("\n")
        },
        ..Default::default()
    }
}

/// Worktree en `origin/<prod>` con `origin/<base>` dentro. `None` si el
/// repositorio no tiene la rama de producción.
async fn prepare_release(
    args: &Args,
    repo: &Repo,
    dir: &Path,
    log: &Log,
) -> anyhow::Result<Option<Rel>> {
    let (base, prod) = (&args.base, &args.prod_branch);
    git(&repo.path, &["fetch", "-q", "origin", base, prod])
        .await
        .ok();
    let prod_ref = format!("refs/remotes/origin/{prod}");
    if git(&repo.path, &["rev-parse", "--verify", "--quiet", &prod_ref])
        .await
        .is_err()
    {
        return Ok(None);
    }
    let wt = dir.join(&repo.name);
    let wts = wt.to_string_lossy().into_owned();
    git(
        &repo.path,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &wts,
            &format!("origin/{prod}"),
        ],
    )
    .await?;
    let origin_base = format!("origin/{base}");
    let same = git(&wt, &["merge-base", "--is-ancestor", &origin_base, "HEAD"])
        .await
        .is_ok();
    if same {
        log.line(format!(
            "{}: {prod} already has everything in {base}",
            repo.name
        ));
    } else if git(&wt, &["merge", "-q", "--ff-only", &origin_base])
        .await
        .is_ok()
    {
        log.line(format!("{}: {prod} moves forward to {base}", repo.name));
    } else {
        log.line(format!(
            "{}: {prod} has its own commits: merging {base}",
            repo.name
        ));
        let msg = format!("Merge {base} into {prod}");
        if let Err(e) = git(&wt, &["merge", "-q", "--no-ff", "-m", &msg, &origin_base]).await {
            let _ = git(&wt, &["merge", "--abort"]).await;
            bail!("conflict merging {base} into {prod}: {e:#}");
        }
    }
    let sha = git(&wt, &["rev-parse", "HEAD"]).await?;
    let deploy = Deploy::plan(args, &wt, prod, args.prod_workflow.clone()).await;
    Ok(Some(Rel {
        name: repo.name.clone(),
        wt,
        sha,
        same,
        pushed: false,
        deploy,
        note: String::new(),
    }))
}

/// El workflow de producción ya terminó bien para este commit.
async fn deployed_ok(args: &Args, dep: &Deploy, sha: &str) -> bool {
    dep.runs(args, 20)
        .await
        .map(|runs| {
            runs.iter()
                .any(|r| r.head_sha == sha && r.conclusion == "success")
        })
        .unwrap_or(false)
}

async fn cleanup_release(repos: &[Repo], rels: &[Rel], dir: &Path) {
    for r in rels {
        if let Some(repo) = repos.iter().find(|x| x.name == r.name) {
            let wt = r.wt.to_string_lossy();
            if let Err(e) = git(&repo.path, &["worktree", "remove", "--force", &wt]).await {
                tracing::warn!(repo = %r.name, error = %e, "could not remove the worktree");
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

/// La carpeta existe y está dentro de las permitidas.
fn check_root(path: &str, allow: &[PathBuf]) -> anyhow::Result<PathBuf> {
    let p = Path::new(path);
    if !p.is_absolute() {
        bail!("{path} is not an absolute path");
    }
    let real = p
        .canonicalize()
        .with_context(|| format!("the folder {path} does not exist on this machine"))?;
    if !allowed(&real, allow) {
        bail!(
            "{} is outside the runner's allowed folders ({}); start it with --allow",
            real.display(),
            allow
                .iter()
                .map(|a| a.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(real)
}

fn allowed(real: &Path, allow: &[PathBuf]) -> bool {
    allow.iter().any(|a| {
        let a = a.canonicalize().unwrap_or_else(|_| a.clone());
        real.starts_with(a)
    })
}

/// Repositorio en el que la task puede trabajar.
#[derive(Debug, Clone)]
struct Repo {
    name: String,
    path: PathBuf,
    /// De dónde sale su worktree: `origin/<base>` o, sin remoto, `<base>`.
    start: String,
}

/// La carpeta, si es un repositorio, o los repositorios que tiene dentro.
/// Trae `<base>` del remoto de cada uno; los que no tienen esa rama no cuentan.
async fn find_repos(root: &Path, base: &str) -> Vec<Repo> {
    let mut paths = Vec::new();
    if root.join(".git").exists() {
        paths.push(root.to_owned());
    } else if let Ok(rd) = std::fs::read_dir(root) {
        // `.git` como carpeta: los worktrees de otras tasks no cuentan.
        paths.extend(
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.join(".git").is_dir()),
        );
    }
    let mut set = tokio::task::JoinSet::new();
    for path in paths {
        let base = base.to_owned();
        set.spawn(async move {
            if let Err(e) = git(&path, &["fetch", "-q", "origin", &base]).await {
                tracing::debug!(repo = %path.display(), error = %e, "no fetch");
            }
            let has = |r: String| {
                let path = path.clone();
                async move {
                    git(&path, &["rev-parse", "--verify", "--quiet", &r])
                        .await
                        .is_ok()
                }
            };
            let start = if has(format!("refs/remotes/origin/{base}")).await {
                format!("origin/{base}")
            } else if has(format!("refs/heads/{base}")).await {
                base.clone()
            } else {
                return None;
            };
            Some(Repo {
                name: path.file_name()?.to_string_lossy().into_owned(),
                path,
                start,
            })
        });
    }
    let mut repos = Vec::new();
    while let Some(r) = set.join_next().await {
        repos.extend(r.ok().flatten());
    }
    repos.sort_by(|a, b| a.name.cmp(&b.name));
    repos
}

/// Se puede leer `<base>` del remoto de alguno de los repositorios (se
/// prueban unos pocos: comparten credenciales). Devuelve el último fallo.
async fn check_remote(repos: &[Repo], base: &str) -> anyhow::Result<()> {
    let mut last = None;
    for repo in repos
        .iter()
        .filter(|r| r.start.starts_with("origin/"))
        .take(3)
    {
        match git(&repo.path, &["ls-remote", "--heads", "origin", base]).await {
            Ok(_) => return Ok(()),
            Err(e) => last = Some(e.context(repo.name.clone())),
        }
    }
    last.map_or(Ok(()), Err)
}

/// Nombre de rama válido para git a partir de la clave del issue.
fn branch_name(key: &str) -> String {
    let k: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    format!("jira/{k}")
}

/// `jira/<CLAVE>` (con sufijo si algún repositorio ya la tiene).
async fn free_branch(repos: &[Repo], key: &str) -> anyhow::Result<String> {
    let base = branch_name(key);
    'names: for n in 0..50 {
        let name = if n == 0 {
            base.clone()
        } else {
            format!("{base}-{}", n + 1)
        };
        let r = format!("refs/heads/{name}");
        for repo in repos {
            if git(&repo.path, &["rev-parse", "--verify", "--quiet", &r])
                .await
                .is_ok()
            {
                continue 'names;
            }
        }
        return Ok(name);
    }
    bail!("there are already too many {base}-N branches")
}

/// Cambios de la task en un repositorio, ya en un commit de su worktree.
#[derive(Debug)]
struct Change {
    name: String,
    repo: PathBuf,
    wt: PathBuf,
    branch: String,
    sha: String,
    pushed: bool,
    /// La base no admite push directo: la rama está subida y este PR la lleva.
    pr_url: Option<String>,
    /// Qué pasó con el push y el despliegue, para el resultado.
    note: String,
}

/// Recorre los worktrees que abrió Claude Code: hace commit de lo que quede
/// sin guardar (si se bloqueó, como WIP, para no perderlo) y quita los que no
/// cambiaron nada.
async fn collect(
    repos: &[Repo],
    dir: &Path,
    task: &Task,
    status: &str,
    summary: &str,
    log: &Log,
) -> anyhow::Result<Vec<Change>> {
    let mut changes = Vec::new();
    for repo in repos {
        let wt = dir.join(&repo.name);
        if !wt.join(".git").exists() {
            continue;
        }
        let branch = git(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
        if branch == "HEAD" {
            bail!("{}: the worktree is not on a branch", repo.name);
        }
        if !git(&wt, &["status", "--porcelain"]).await?.is_empty() {
            git(&wt, &["add", "-A"]).await?;
            let title: String = task.summary.chars().take(70).collect();
            let prefix = if status == "done" { "" } else { "WIP " };
            let msg = format!(
                "{prefix}{}: {title}\n\n{}\n\n{}",
                task.issue_key,
                summary.trim(),
                task.url
            );
            git(&wt, &["commit", "-q", "-m", msg.trim()]).await?;
        }
        let ahead = git(
            &wt,
            &["rev-list", "--count", &format!("{}..HEAD", repo.start)],
        )
        .await?;
        if ahead == "0" {
            git(
                &repo.path,
                &["worktree", "remove", "--force", &wt.to_string_lossy()],
            )
            .await?;
            let _ = git(&repo.path, &["branch", "-D", &branch]).await;
            continue;
        }
        log.line(format!("{}: commit on branch {branch}", repo.name));
        changes.push(Change {
            name: repo.name.clone(),
            repo: repo.path.clone(),
            sha: git(&wt, &["rev-parse", "HEAD"]).await?,
            wt,
            branch,
            pushed: false,
            pr_url: None,
            note: String::new(),
        });
    }
    Ok(changes)
}

/// Abre como worktree la rama que dejó un intento anterior en cada
/// repositorio que la tenga con commits por subir.
async fn resume(repos: &[Repo], dir: &Path, branch: &str, log: &Log) -> Vec<Change> {
    let mut changes = Vec::new();
    for repo in repos {
        let ahead = git(
            &repo.path,
            &["rev-list", "--count", &format!("{}..{branch}", repo.start)],
        )
        .await;
        if !matches!(ahead.as_deref(), Ok(n) if n != "0") {
            continue;
        }
        let wt = dir.join(&repo.name);
        if let Err(e) = git(
            &repo.path,
            &["worktree", "add", &wt.to_string_lossy(), branch],
        )
        .await
        {
            log.line(format!(
                "{}: cannot resume branch {branch}: {e:#}",
                repo.name
            ));
            continue;
        }
        let Ok(sha) = git(&wt, &["rev-parse", "HEAD"]).await else {
            continue;
        };
        log.line(format!(
            "{}: resuming commit {} of branch {branch}",
            repo.name,
            short(&sha)
        ));
        changes.push(Change {
            name: repo.name.clone(),
            repo: repo.path.clone(),
            wt,
            branch: branch.to_owned(),
            sha,
            pushed: false,
            pr_url: None,
            note: String::new(),
        });
    }
    changes
}

/// Pone los commits al día con `origin/<base>`.
async fn rebase(c: &mut Change, base: &str) -> anyhow::Result<()> {
    git(&c.wt, &["fetch", "-q", "origin", base]).await?;
    if let Err(e) = git(&c.wt, &["rebase", &format!("origin/{base}")]).await {
        let _ = git(&c.wt, &["rebase", "--abort"]).await;
        bail!("conflict with {base}: {e:#}");
    }
    c.sha = git(&c.wt, &["rev-parse", "HEAD"]).await?;
    Ok(())
}

/// El remoto rechazó el push por una regla de la rama (PR obligatorio).
fn needs_pr(err: &str) -> bool {
    let e = err.to_lowercase();
    e.contains("gh013")
        || e.contains("must be made through a pull request")
        || e.contains("protected branch")
}

/// Sube la rama de trabajo y abre el PR hacia `base` (o devuelve el que ya hay).
async fn open_pr(args: &Args, task: &Task, c: &Change, base: &str) -> anyhow::Result<String> {
    git(
        &c.wt,
        &[
            "push",
            "-q",
            "-u",
            "origin",
            &format!("{0}:refs/heads/{0}", c.branch),
        ],
    )
    .await?;
    let slug = github_slug(&git(&c.wt, &["config", "--get", "remote.origin.url"]).await?)
        .context("the remote is not a GitHub repository")?;
    let existing = gh(
        args,
        &[
            "pr", "list", "-R", &slug, "--head", &c.branch, "--base", base, "--json", "url",
            "--jq", ".[0].url",
        ],
    )
    .await?;
    if !existing.is_empty() {
        return Ok(existing);
    }
    let title = git(&c.wt, &["log", "-1", "--format=%s"]).await?;
    let body = if task.url.is_empty() {
        task.issue_key.clone()
    } else {
        format!("{}: {}", task.issue_key, task.url)
    };
    let out = gh(
        args,
        &[
            "pr", "create", "-R", &slug, "--base", base, "--head", &c.branch, "--title", &title,
            "--body", &body,
        ],
    )
    .await?;
    out.lines()
        .rev()
        .find(|l| l.starts_with("http"))
        .map(str::to_owned)
        .context("gh did not return the PR URL")
}

/// Push a `<base>` de todos los cambios y, con `--deploy`, su despliegue.
/// Devuelve si todo salió bien; cada cambio se queda con su nota.
async fn ship(args: &Args, task: &Task, changes: &mut [Change], log: &Log) -> bool {
    let base = &args.base;
    // Primero se ponen todos al día: con un conflicto no se sube ninguno.
    let mut conflict = false;
    for c in changes.iter_mut() {
        log.line(format!("{}: updating from origin/{base}", c.name));
        if let Err(e) = rebase(c, base).await {
            c.note = format!("{}: {e:#}", c.name);
            conflict = true;
        }
    }
    if conflict {
        for c in changes.iter_mut().filter(|c| c.note.is_empty()) {
            c.note = format!(
                "{}: not pushed (another repository could not be pushed)",
                c.name
            );
        }
        for c in changes.iter_mut() {
            c.note
                .push_str(&format!(". The commit stays on branch {}", c.branch));
        }
        return false;
    }

    // Antes del push, para reconocer después la ejecución que le toca.
    let mut deploys = Vec::new();
    for c in changes.iter() {
        deploys.push(if args.deploy {
            Deploy::plan(args, &c.wt, &args.base, format!("deploy-{}.yml", args.base)).await
        } else {
            None
        });
    }

    let mut ok = true;
    let target = format!("HEAD:refs/heads/{base}");
    for c in changes.iter_mut() {
        if !ok {
            c.note = format!(
                "{}: not pushed (another repository failed). The commit stays on branch {}",
                c.name, c.branch
            );
            continue;
        }
        log.line(format!("{}: push to {base}", c.name));
        let mut last = None;
        for _ in 0..3 {
            match git(&c.wt, &["push", "-q", "origin", &target]).await {
                Ok(_) => {
                    c.pushed = true;
                    break;
                }
                // Alguien subió antes: al día otra vez y se reintenta.
                Err(e) => {
                    let pr = needs_pr(&format!("{e:#}"));
                    last = Some(e);
                    if pr {
                        break;
                    }
                    if let Err(e) = rebase(c, base).await {
                        last = Some(e);
                        break;
                    }
                }
            }
        }
        if !c.pushed && last.as_ref().is_some_and(|e| needs_pr(&format!("{e:#}"))) {
            // La base exige PR: se sube la rama de trabajo y se abre.
            log.line(format!(
                "{}: {base} only accepts pull requests, opening one",
                c.name
            ));
            match open_pr(args, task, c, base).await {
                Ok(url) => {
                    c.note = format!("{}: PR created on {base}: {url}", c.name);
                    c.pr_url = Some(url);
                    continue;
                }
                Err(e) => last = Some(e.context("could not open the pull request")),
            }
        }
        if c.pushed {
            c.note = format!("{}: {} on {base}", c.name, short(&c.sha));
        } else {
            ok = false;
            c.note = format!(
                "{}: could not push to {base}: {:#}. The commit stays on branch {}",
                c.name,
                last.unwrap_or_else(|| anyhow::anyhow!("no detail")),
                c.branch
            );
        }
    }
    if !args.deploy {
        return ok;
    }

    for (c, d) in changes.iter_mut().zip(deploys.iter_mut()) {
        if !c.pushed {
            continue;
        }
        let Some(dep) = d else {
            c.note.push_str(" · no deployment workflow");
            continue;
        };
        log.line(if dep.auto {
            format!("{}: the deployment starts by itself with the push", c.name)
        } else {
            format!("{}: launching the deployment ({})", c.name, dep.workflow)
        });
        if let Err(e) = dep.launch(args).await {
            c.note
                .push_str(&format!(" · could not launch the deployment: {e:#}"));
            ok = false;
            *d = None;
        }
    }
    let deadline = tokio::time::Instant::now() + args.deploy_timeout;
    for (c, d) in changes.iter_mut().zip(&deploys) {
        let Some(dep) = d.as_ref().filter(|_| c.pushed) else {
            continue;
        };
        log.line(format!("{}: waiting for the deployment to dev…", c.name));
        match dep.wait(args, &c.sha, deadline).await {
            Ok(run) if run.conclusion == "success" => c.note.push_str(" · deployed to dev"),
            Ok(run) => {
                ok = false;
                let what = if run.conclusion.is_empty() {
                    format!(
                        "the deployment did not finish in {} minutes",
                        args.deploy_timeout.as_secs() / 60
                    )
                } else {
                    format!("the deployment failed ({})", run.conclusion)
                };
                c.note.push_str(&format!(" · {what} {}", run.url));
            }
            Err(e) => {
                ok = false;
                c.note
                    .push_str(&format!(" · could not follow the deployment: {e:#}"));
            }
        }
    }
    ok
}

/// `Dueño/repo` de GitHub a partir de la URL del remoto.
fn github_slug(url: &str) -> Option<String> {
    let rest = url.trim().split("github.com").nth(1)?;
    let slug = rest
        .trim_start_matches([':', '/'])
        .trim_end_matches('/')
        .trim_end_matches(".git");
    (slug.split('/').filter(|p| !p.is_empty()).count() == 2).then(|| slug.to_owned())
}

/// El workflow se lanza solo con un push a la rama (si no, es de botón).
fn runs_on_push(workflow: &str) -> bool {
    workflow.lines().any(|l| {
        let l = l.split('#').next().unwrap_or("").trim();
        l == "push:" || l == "on: push" || l.starts_with("on: [push")
    })
}

/// Ejecución de un workflow en GitHub Actions.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    database_id: u64,
    #[serde(default)]
    status: String,
    #[serde(default)]
    conclusion: String,
    #[serde(default)]
    head_sha: String,
    #[serde(default)]
    event: String,
    #[serde(default)]
    url: String,
}

/// La ejecución del despliegue de este push: posterior a `after` y, si el
/// workflow se lanza con el push, de ese commit; si es de botón, la primera
/// que se lanzó a mano.
fn pick_run<'a>(runs: &'a [Run], after: u64, sha: &str, auto: bool) -> Option<&'a Run> {
    let mut new = runs.iter().filter(|r| r.database_id > after);
    if auto {
        new.find(|r| r.head_sha == sha)
    } else {
        new.filter(|r| r.event == "workflow_dispatch")
            .min_by_key(|r| r.database_id)
    }
}

/// Despliegue de un repositorio con su workflow `deploy-<base>.yml`.
struct Deploy {
    slug: String,
    /// Rama en la que se lanza.
    branch: String,
    workflow: String,
    auto: bool,
    /// Última ejecución que había antes del push.
    after: u64,
}

impl Deploy {
    /// `None` si el repositorio no tiene el workflow o no está en GitHub.
    async fn plan(args: &Args, wt: &Path, branch: &str, workflow: String) -> Option<Self> {
        let text = std::fs::read_to_string(wt.join(".github/workflows").join(&workflow)).ok()?;
        let slug = github_slug(
            &git(wt, &["config", "--get", "remote.origin.url"])
                .await
                .ok()?,
        )?;
        let mut d = Self {
            slug,
            branch: branch.to_owned(),
            workflow,
            auto: runs_on_push(&text),
            after: 0,
        };
        d.after = d
            .runs(args, 1)
            .await
            .ok()
            .and_then(|r| r.first().map(|r| r.database_id))
            .unwrap_or(0);
        Some(d)
    }

    async fn runs(&self, args: &Args, limit: u32) -> anyhow::Result<Vec<Run>> {
        let out = gh(
            args,
            &[
                "run",
                "list",
                "-R",
                &self.slug,
                "--workflow",
                &self.workflow,
                "--limit",
                &limit.to_string(),
                "--json",
                "databaseId,status,conclusion,headSha,event,url",
            ],
        )
        .await?;
        Ok(serde_json::from_str(&out)?)
    }

    /// Los workflows de botón se lanzan aquí; los otros ya salieron con el push.
    async fn launch(&self, args: &Args) -> anyhow::Result<()> {
        if self.auto {
            return Ok(());
        }
        gh(
            args,
            &[
                "workflow",
                "run",
                &self.workflow,
                "-R",
                &self.slug,
                "--ref",
                &self.branch,
            ],
        )
        .await
        .map(|_| ())
    }

    /// Espera a que termine. Si se acaba el plazo, devuelve la ejecución sin
    /// `conclusion`.
    async fn wait(
        &self,
        args: &Args,
        sha: &str,
        deadline: tokio::time::Instant,
    ) -> anyhow::Result<Run> {
        let mut seen = Run::default();
        let mut errors = 0;
        loop {
            match self.runs(args, 20).await {
                Ok(runs) => {
                    errors = 0;
                    if let Some(r) = pick_run(&runs, self.after, sha, self.auto) {
                        if r.status == "completed" {
                            return Ok(r.clone());
                        }
                        seen = Run {
                            conclusion: String::new(),
                            ..r.clone()
                        };
                    }
                }
                Err(e) => {
                    errors += 1;
                    if errors >= 5 {
                        return Err(e);
                    }
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(seen);
            }
            tokio::time::sleep(args.deploy_poll).await;
        }
    }
}

async fn gh(args: &Args, a: &[&str]) -> anyhow::Result<String> {
    let mut cmd = tokio::process::Command::new(&args.gh);
    if let Some(token) = github_token() {
        cmd.env("GH_TOKEN", token);
    }
    let out = cmd
        .args(a)
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .output()
        .await
        .with_context(|| format!("could not run {}", args.gh.display()))?;
    if !out.status.success() {
        bail!(
            "gh {} failed: {}",
            a.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

async fn git(repo: &Path, args: &[&str]) -> anyhow::Result<String> {
    let mut cmd = tokio::process::Command::new("git");
    let token = github_token();
    if token.is_some() || GITHUB_HTTPS.load(std::sync::atomic::Ordering::Relaxed) {
        // Los remotos de GitHub por SSH van por HTTPS.
        let mut config = vec![
            ("url.https://github.com/.insteadOf", "git@github.com:"),
            ("url.https://github.com/.insteadOf", "ssh://git@github.com/"),
        ];
        if let Some(token) = &token {
            // Solo vale el token del proyecto: ni el llavero ni `gh`.
            config.push(("credential.helper", ""));
            config.push((
                "credential.helper",
                "!f() { echo username=x-access-token; echo \"password=$MF_GITHUB_TOKEN\"; }; f",
            ));
            cmd.env("MF_GITHUB_TOKEN", token);
        }
        cmd.env("GIT_CONFIG_COUNT", config.len().to_string());
        for (i, (k, v)) in config.iter().enumerate() {
            cmd.env(format!("GIT_CONFIG_KEY_{i}"), k)
                .env(format!("GIT_CONFIG_VALUE_{i}"), v);
        }
    }
    let out = cmd
        .arg("-C")
        .arg(repo)
        .args(args)
        // Sin credenciales, falla en vez de quedarse preguntando.
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .await
        .context("could not run git")?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Respuesta final que se pide a Claude Code.
fn result_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "status": {"type": "string", "enum": ["done", "blocked"]},
            "summary": {"type": "string"}
        },
        "required": ["status", "summary"],
        "additionalProperties": false
    })
}

fn prompt(task: &Task, repos: &[Repo], dir: &Path, branch: &str) -> String {
    let mut p = format!(
        "Resuelve esta task de Jira.\n\n# {}: {}\n",
        task.issue_key,
        task.summary.trim()
    );
    if !task.description.trim().is_empty() {
        p.push_str(&format!("\n{}\n", task.description.trim()));
    }
    p.push_str(&format!(
        "\n# Dónde trabajar\n\
         Estás en {dir}, una carpeta vacía para esta task. Cada repositorio que tengas que \
         leer o cambiar se abre aquí como worktree de git, en la rama `{branch}`, con su orden:\n\n",
        dir = dir.display()
    ));
    for r in repos {
        p.push_str(&format!(
            "- {}: `git -C \"{}\" worktree add -b {branch} \"{}\" {}`\n",
            r.name,
            r.path.display(),
            dir.join(&r.name).display(),
            r.start
        ));
    }
    p.push_str(
        "\nAbre solo los que necesites y trabaja solo dentro de esos worktrees. Las carpetas \
         originales de los repositorios pueden estar en otra rama y con trabajo a medias de \
         otra persona: no las modifiques ni te fíes de su contenido.\n",
    );
    let notes: Vec<_> = repos
        .iter()
        .filter_map(|r| {
            task.repo_instructions
                .iter()
                .find(|i| i.repo == r.name && !i.instructions.trim().is_empty())
                .map(|i| (r, i))
        })
        .collect();
    if !notes.is_empty() {
        p.push_str("\n# Instrucciones por repositorio\nSon obligatorias cuando trabajes en ese repositorio:\n");
        for (r, i) in notes {
            p.push_str(&format!("\n## {}\n{}\n", r.name, i.instructions.trim()));
        }
    }
    p.push_str(
        "\n# Cómo trabajar\n\
         - Lee el código antes de cambiarlo y sigue las convenciones de cada repositorio (CLAUDE.md, README).\n\
         - Haz el cambio completo, con sus tests si el repositorio los tiene, y ejecútalos (instala las dependencias en el worktree si hace falta). Comprueba también que compila.\n\
         - No hagas commit ni push, ni cambies de rama: de eso se encarga quien te lanza. Con status \"done\", tus cambios se suben y se despliegan sin que nadie los revise antes.\n\
         - Si falta información para hacerlo bien, algo te lo impide o los tests no pasan, no adivines: termina con status \"blocked\" y explica qué falta.\n\
         - Al terminar, status \"done\" y un resumen breve de lo que cambiaste y cómo lo comprobaste.\n",
    );
    p
}

/// Lanza Claude Code en la carpeta de la task y va apuntando en el log lo
/// que hace. Devuelve (done|blocked, resumen).
async fn run_claude(
    args: &Args,
    root: &Path,
    dir: &Path,
    prompt: &str,
    log: &Log,
) -> anyhow::Result<(&'static str, String)> {
    let mut cmd = tokio::process::Command::new(&args.claude);
    cmd.current_dir(dir)
        .args(["-p", "--output-format", "stream-json", "--verbose"])
        .args(["--max-turns", &args.max_turns.to_string()])
        .args(["--allowedTools", "Read,Edit,Write,Glob,Grep,Bash"])
        .args(["--permission-mode", "acceptEdits"])
        .args(["--no-session-persistence"])
        .arg("--add-dir")
        .arg(root)
        .arg("--json-schema")
        .arg(result_schema().to_string())
        // Con una clave de API en el entorno, `claude -p` cobraría por tokens.
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().with_context(|| {
        format!(
            "could not run {} (is Claude Code installed?)",
            args.claude.display()
        )
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(prompt.as_bytes()).await?;
    }
    let stdout = child.stdout.take().context("no output from Claude Code")?;
    let mut stderr = child.stderr.take().context("no output from Claude Code")?;
    let errors = tokio::spawn(async move {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s).await;
        s
    });
    let prefix = format!("{}/", dir.display());
    let read = async {
        // Un evento JSON por línea; el último es el resultado.
        let mut lines = BufReader::new(stdout).lines();
        let (mut result, mut other) = (None, String::new());
        while let Some(l) = lines.next_line().await? {
            match serde_json::from_str::<Value>(&l) {
                Ok(v) if v["type"] == "result" || v.get("is_error").is_some() => result = Some(l),
                Ok(v) => {
                    for d in describe(&v, &prefix) {
                        log.line(d);
                    }
                }
                Err(_) if other.len() < 4000 => {
                    other.push_str(&l);
                    other.push('\n');
                }
                Err(_) => {}
            }
        }
        child.wait().await?;
        anyhow::Ok(result.unwrap_or(other))
    };
    let out = tokio::time::timeout(args.timeout, read)
        .await
        .map_err(|_| {
            anyhow::anyhow!("did not finish in {} minutes", args.timeout.as_secs() / 60)
        })??;
    parse_output(&out, &errors.await.unwrap_or_default())
}

/// Lo que cuenta en el log un evento de `claude -p --output-format
/// stream-json`: lo que dice Claude Code, las herramientas que usa y las que
/// le fallan. `prefix` (la carpeta de la task) se quita de las rutas.
fn describe(event: &Value, prefix: &str) -> Vec<String> {
    let clip = |s: &str, n: usize| {
        let s = s.trim().replace(prefix, "");
        if s.chars().count() > n {
            s.chars().take(n).collect::<String>() + "…"
        } else {
            s
        }
    };
    let content = event["message"]["content"].as_array();
    let mut out = Vec::new();
    for c in content.into_iter().flatten() {
        match (event["type"].as_str(), c["type"].as_str()) {
            (Some("assistant"), Some("text")) => {
                out.push(clip(c["text"].as_str().unwrap_or(""), 1500))
            }
            (Some("assistant"), Some("tool_use")) => {
                let name = c["name"].as_str().unwrap_or("");
                let input = |k: &str| c["input"][k].as_str().unwrap_or("");
                out.push(match name {
                    "StructuredOutput" | "" => continue,
                    "Bash" => format!("$ {}", clip(input("command"), 500)),
                    "Read" | "Edit" | "Write" | "NotebookEdit" => {
                        format!("{name} {}", clip(input("file_path"), 300))
                    }
                    "Glob" | "Grep" => format!("{name} {}", clip(input("pattern"), 300)),
                    _ => name.to_owned(),
                });
            }
            (Some("user"), Some("tool_result")) if c["is_error"] == true => {
                let text = match &c["content"] {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a
                        .iter()
                        .filter_map(|p| p["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => String::new(),
                };
                out.push(format!("✗ {}", clip(&text, 500)));
            }
            _ => {}
        }
    }
    out.retain(|l| !l.trim().is_empty());
    out
}

/// Lee la salida JSON de `claude -p`.
fn parse_output(stdout: &str, stderr: &str) -> anyhow::Result<(&'static str, String)> {
    let v: Value = stdout
        .find('{')
        .and_then(|i| serde_json::from_str(&stdout[i..]).ok())
        .with_context(|| {
            let tail: String = format!("{stderr}{stdout}").chars().take(500).collect();
            format!("unexpected output: {tail}")
        })?;
    if v["is_error"] == true {
        bail!(
            "{}",
            v["result"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{} {stderr}", v["subtype"]))
        );
    }
    let s = &v["structured_output"];
    let status = match s["status"].as_str() {
        Some("done") => "done",
        Some("blocked") => "blocked",
        _ => bail!("Claude Code did not say how it finished"),
    };
    let summary = s["summary"]
        .as_str()
        .or_else(|| v["result"].as_str())
        .unwrap_or("")
        .trim()
        .to_owned();
    Ok((status, summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn args() {
        let a = parse_args(&[], Some("/home/yo".into())).unwrap();
        assert_eq!(a.api, "http://localhost:8080");
        assert_eq!(a.every, Duration::from_secs(10), "como el tablero internal");
        assert_eq!(a.allow, [PathBuf::from("/home/yo")]);
        assert_eq!(a.work, PathBuf::from("/home/yo/.myfactory-runner/work"));
        assert_eq!(a.base, "develop");
        assert!(!a.push && !a.deploy, "sin pedirlo, nada sale del equipo");
        let a = parse_args(
            &s(&[
                "--api",
                "http://x:1/",
                "--allow",
                "/a",
                "--allow",
                "/b",
                "--work",
                "/w",
                "--base",
                "main",
                "--deploy",
                "--once",
            ]),
            None,
        )
        .unwrap();
        assert_eq!(a.api, "http://x:1");
        assert_eq!(a.allow.len(), 2);
        assert_eq!(a.base, "main");
        assert!(a.push && a.deploy, "--deploy incluye el push");
        assert!(a.once);
        assert!(parse_args(&s(&["--nada"]), None).is_err());
        assert!(parse_args(&[], None).is_err());
    }

    #[test]
    fn prompt_with_repo_instructions() {
        let repo = |n: &str| Repo {
            name: n.into(),
            path: PathBuf::from(format!("/r/{n}")),
            start: "origin/develop".into(),
        };
        let mut task = Task {
            id: "t".into(),
            issue_key: "K-1".into(),
            url: String::new(),
            summary: "s".into(),
            description: String::new(),
            external_path: "/r".into(),
            branch: String::new(),
            ship_pending: false,
            kind: String::new(),
            labels: Vec::new(),
            repo_instructions: vec![
                RepoInstruction {
                    repo: "app".into(),
                    instructions: " Open a PR ".into(),
                },
                RepoInstruction {
                    repo: "other".into(),
                    instructions: "No".into(),
                },
            ],
        };
        let repos = [repo("app"), repo("api")];
        let p = prompt(&task, &repos, Path::new("/w"), "jira/K-1");
        assert!(p.contains("## app\nOpen a PR\n"));
        assert!(!p.contains("## other") && !p.contains("## api"));
        task.repo_instructions.clear();
        assert!(
            !prompt(&task, &repos, Path::new("/w"), "jira/K-1")
                .contains("Instrucciones por repositorio")
        );
    }

    #[test]
    fn branches() {
        assert_eq!(branch_name("TIENDA-12"), "jira/TIENDA-12");
        assert_eq!(branch_name("TI ENDA/../12"), "jira/TIENDA12");
    }

    #[test]
    fn output() {
        let ok = r#"aviso
{"type":"result","is_error":false,"result":"texto","structured_output":{"status":"done","summary":"Cambié X"}}"#;
        assert_eq!(parse_output(ok, "").unwrap(), ("done", "Cambié X".into()));
        let blocked = r#"{"is_error":false,"structured_output":{"status":"blocked","summary":"Falta el diseño"}}"#;
        assert_eq!(parse_output(blocked, "").unwrap().0, "blocked");
        assert!(parse_output(r#"{"is_error":true,"result":"límite"}"#, "").is_err());
        assert!(parse_output("nada", "boom").is_err());
        assert!(parse_output(r#"{"is_error":false,"result":"x"}"#, "").is_err());
    }

    #[test]
    fn deploys() {
        assert_eq!(
            github_slug("git@github.com:Org/app.git").as_deref(),
            Some("Org/app")
        );
        assert_eq!(
            github_slug("https://github.com/Org/app").as_deref(),
            Some("Org/app")
        );
        assert_eq!(github_slug("/tmp/origin.git"), None);
        assert!(runs_on_push(
            "on:\n  push:\n    branches: [develop]\n  workflow_dispatch:\n"
        ));
        assert!(!runs_on_push(
            "# antes: push: a develop\non:\n  workflow_dispatch:\n"
        ));

        let run = |id, sha: &str, event: &str| Run {
            database_id: id,
            head_sha: sha.into(),
            event: event.into(),
            ..Default::default()
        };
        let runs = [
            run(9, "otro", "workflow_dispatch"),
            run(8, "mio", "push"),
            run(7, "mio", "workflow_dispatch"),
            run(5, "mio", "push"),
        ];
        // Con push: la de mi commit, y solo si es posterior.
        assert_eq!(pick_run(&runs, 5, "mio", true).unwrap().database_id, 8);
        assert!(pick_run(&runs, 8, "mio", true).is_none());
        // De botón: la primera lanzada a mano después.
        assert_eq!(pick_run(&runs, 5, "mio", false).unwrap().database_id, 7);
        assert!(pick_run(&runs, 9, "mio", false).is_none());
        let parsed: Vec<Run> = serde_json::from_str(
            r#"[{"conclusion":"success","databaseId":50128657200,"event":"push","headSha":"407e","status":"completed","url":"https://x/runs/1"}]"#,
        )
        .unwrap();
        assert_eq!(parsed[0].database_id, 50128657200);
        assert_eq!(parsed[0].conclusion, "success");
    }

    /// Log que no escucha nadie.
    fn nolog() -> Log {
        Log(tokio::sync::mpsc::unbounded_channel().0)
    }

    #[test]
    fn events() {
        let d = |j: &str| describe(&serde_json::from_str(j).unwrap(), "/w/jira-X/");
        assert_eq!(
            d(
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":" Miro el código. "},{"type":"tool_use","name":"Bash","input":{"command":"cd /w/jira-X/app && bun test"}},{"type":"tool_use","name":"Edit","input":{"file_path":"/w/jira-X/app/src/a.ts"}},{"type":"tool_use","name":"Grep","input":{"pattern":"cita"}},{"type":"tool_use","name":"StructuredOutput","input":{}}]}}"#
            ),
            [
                "Miro el código.",
                "$ cd app && bun test",
                "Edit app/src/a.ts",
                "Grep cita"
            ]
        );
        // De los resultados, solo los que fallan.
        assert!(d(r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok","is_error":false}]}}"#).is_empty());
        assert_eq!(
            d(
                r#"{"type":"user","message":{"content":[{"type":"tool_result","content":[{"type":"text","text":"exit 1"}],"is_error":true}]}}"#
            ),
            ["✗ exit 1"]
        );
        assert!(d(r#"{"type":"system","subtype":"init"}"#).is_empty());
    }

    async fn sh(dir: &Path, args: &[&str]) -> String {
        git(dir, args).await.unwrap()
    }

    /// Una carpeta con dos repositorios (`app` y `web`) clonados de remotos
    /// locales, en `develop`, y un Claude Code falso que abre el worktree de
    /// `app` con la orden del prompt y cambia un archivo.
    struct World {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        args: Args,
        task: Task,
    }

    impl World {
        async fn new(status: &str) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let top = tmp.path().canonicalize().unwrap();
            let root = top.join("repos");
            for name in ["app", "web"] {
                let origin = top.join(format!("{name}.git"));
                std::fs::create_dir_all(&origin).unwrap();
                sh(&origin, &["init", "-q", "--bare", "-b", "develop"]).await;
                let repo = root.join(name);
                std::fs::create_dir_all(&repo).unwrap();
                sh(&repo, &["init", "-q", "-b", "develop"]).await;
                sh(&repo, &["config", "user.email", "t@t"]).await;
                sh(&repo, &["config", "user.name", "t"]).await;
                sh(
                    &repo,
                    &["remote", "add", "origin", origin.to_str().unwrap()],
                )
                .await;
                std::fs::write(repo.join("a.txt"), "1\n").unwrap();
                std::fs::write(repo.join("b.txt"), "1\n").unwrap();
                sh(&repo, &["add", "-A"]).await;
                sh(&repo, &["commit", "-q", "-m", "init"]).await;
                sh(&repo, &["push", "-q", "origin", "develop"]).await;
            }
            // Trabajo a medias de otra persona, en otra rama: no se toca.
            let app = root.join("app");
            sh(&app, &["switch", "-q", "-c", "otra"]).await;
            std::fs::write(app.join("a.txt"), "a medias\n").unwrap();

            let claude = top.join("claude.sh");
            std::fs::write(
                &claude,
                format!(
                    "#!/bin/sh\nset -e\ncat > prompt.txt\n\
                     cmd=$(grep -- '- app: ' prompt.txt | sed 's/^[^`]*`//; s/`$//')\n\
                     eval \"$cmd\" >/dev/null 2>&1\n\
                     echo task > app/a.txt\nrm prompt.txt\n\
                     echo '{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"Cambio a.txt\"}}]}}}}'\n\
                     echo '{{\"is_error\":false,\"structured_output\":{{\"status\":\"{status}\",\"summary\":\"Cambié a\"}}}}'\n"
                ),
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let mut args = parse_args(
                &s(&[
                    "--allow",
                    root.to_str().unwrap(),
                    "--work",
                    top.join("work").to_str().unwrap(),
                ]),
                None,
            )
            .unwrap();
            args.claude = claude;
            let task = Task {
                id: "t".into(),
                issue_key: "TIENDA-7".into(),
                url: "https://x/browse/TIENDA-7".into(),
                summary: "Cambiar a".into(),
                description: String::new(),
                external_path: root.to_str().unwrap().into(),
                branch: String::new(),
                ship_pending: false,
                kind: String::new(),
                labels: Vec::new(),
                repo_instructions: Vec::new(),
            };
            Self {
                _tmp: tmp,
                root,
                args,
                task,
            }
        }

        fn app(&self) -> PathBuf {
            self.root.join("app")
        }

        /// La carpeta original sigue en su rama y con su trabajo a medias.
        async fn untouched(&self) {
            assert_eq!(
                sh(&self.app(), &["rev-parse", "--abbrev-ref", "HEAD"]).await,
                "otra"
            );
            assert_eq!(
                std::fs::read_to_string(self.app().join("a.txt")).unwrap(),
                "a medias\n"
            );
            assert_eq!(
                sh(&self.app(), &["worktree", "list"]).await.lines().count(),
                1,
                "no queda ningún worktree"
            );
            assert!(
                std::fs::read_dir(&self.args.work)
                    .map(|d| d.count() == 0)
                    .unwrap_or(true),
                "no queda nada en la carpeta de trabajo"
            );
        }
    }

    /// Sube a `main` de los dos remotos lo que hay en `develop` y devuelve un
    /// clon de `app` para añadir commits.
    async fn with_main(w: &World) -> PathBuf {
        let top = w.root.parent().unwrap();
        for name in ["app", "web"] {
            let repo = w.root.join(name);
            sh(&repo, &["push", "-q", "origin", "develop:main"]).await;
        }
        let clone = top.join("clone");
        sh(
            top,
            &[
                "clone",
                "-q",
                top.join("app.git").to_str().unwrap(),
                "clone",
            ],
        )
        .await;
        sh(&clone, &["config", "user.email", "t@t"]).await;
        sh(&clone, &["config", "user.name", "t"]).await;
        clone
    }

    #[tokio::test]
    async fn release_needs_deploy() {
        let mut w = World::new("done").await;
        w.task.kind = "release".into();
        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.status, "blocked");
        assert!(f.result.contains("--deploy"), "{}", f.result);
    }

    #[tokio::test]
    async fn release_moves_develop_to_main() {
        let mut w = World::new("done").await;
        w.args.deploy = true;
        w.args.push = true;
        w.task.kind = "release".into();
        let clone = with_main(&w).await;
        std::fs::write(clone.join("a.txt"), "nuevo\n").unwrap();
        sh(&clone, &["commit", "-q", "-am", "feature"]).await;
        sh(&clone, &["push", "-q", "origin", "develop"]).await;
        let origin = w.root.parent().unwrap().join("app.git");
        let develop = sh(&origin, &["rev-parse", "develop"]).await;

        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.status, "done", "{}", f.result);
        assert_eq!(
            sh(&origin, &["rev-parse", "main"]).await,
            develop,
            "avance rápido"
        );
        assert!(f.result.contains("app:"), "{}", f.result);
        assert!(
            f.result.contains("web: main already up to date"),
            "{}",
            f.result
        );
        // Sin nada que enviar, otra release no cambia nada.
        let again = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(again.status, "done", "{}", again.result);
        assert_eq!(sh(&origin, &["rev-parse", "main"]).await, develop);
        assert_eq!(
            sh(&w.app(), &["worktree", "list"]).await.lines().count(),
            1,
            "no queda ningún worktree"
        );
    }

    #[tokio::test]
    async fn release_merges_when_main_has_its_own_commits() {
        let mut w = World::new("done").await;
        w.args.deploy = true;
        w.args.push = true;
        w.task.kind = "release".into();
        let clone = with_main(&w).await;
        let origin = w.root.parent().unwrap().join("app.git");
        std::fs::write(clone.join("a.txt"), "develop\n").unwrap();
        sh(&clone, &["commit", "-q", "-am", "feature"]).await;
        sh(&clone, &["push", "-q", "origin", "develop"]).await;
        sh(&clone, &["switch", "-q", "-c", "m", "origin/main"]).await;
        std::fs::write(clone.join("b.txt"), "hotfix\n").unwrap();
        sh(&clone, &["commit", "-q", "-am", "hotfix"]).await;
        sh(&clone, &["push", "-q", "origin", "m:main"]).await;

        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.status, "done", "{}", f.result);
        assert_eq!(sh(&origin, &["show", "main:a.txt"]).await, "develop");
        assert_eq!(sh(&origin, &["show", "main:b.txt"]).await, "hotfix");
    }

    #[tokio::test]
    async fn release_conflict_pushes_nothing() {
        let mut w = World::new("done").await;
        w.args.deploy = true;
        w.args.push = true;
        w.task.kind = "release".into();
        let clone = with_main(&w).await;
        let origin = w.root.parent().unwrap().join("app.git");
        std::fs::write(clone.join("a.txt"), "develop\n").unwrap();
        sh(&clone, &["commit", "-q", "-am", "feature"]).await;
        sh(&clone, &["push", "-q", "origin", "develop"]).await;
        sh(&clone, &["switch", "-q", "-c", "m", "origin/main"]).await;
        std::fs::write(clone.join("a.txt"), "main\n").unwrap();
        sh(&clone, &["commit", "-q", "-am", "hotfix"]).await;
        sh(&clone, &["push", "-q", "origin", "m:main"]).await;
        let main = sh(&origin, &["rev-parse", "main"]).await;

        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.status, "blocked", "{}", f.result);
        assert!(f.result.contains("conflict"), "{}", f.result);
        assert_eq!(sh(&origin, &["rev-parse", "main"]).await, main);
        assert_eq!(
            sh(&w.app(), &["worktree", "list"]).await.lines().count(),
            1,
            "no queda ningún worktree"
        );
    }

    #[test]
    fn roots() {
        assert!(check_root("relativa", &[PathBuf::from("/")]).is_err());
        assert!(check_root("/no/existe/de/verdad", &[PathBuf::from("/")]).is_err());
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().to_str().unwrap();
        assert!(check_root(p, &[PathBuf::from("/nada")]).is_err());
        assert!(check_root(p, &[tmp.path().to_owned()]).is_ok());
    }

    #[tokio::test]
    async fn commit_stays_local_without_push() {
        let w = World::new("done").await;
        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.status, "done", "{}", f.result);
        assert_eq!(f.branch, "jira/TIENDA-7");
        assert!(f.result.contains("app: commit"), "{}", f.result);
        assert!(f.result.contains("(not pushed)"), "{}", f.result);
        assert_eq!(
            sh(&w.app(), &["rev-parse", "jira/TIENDA-7"]).await,
            f.commit
        );
        let msg = sh(&w.app(), &["log", "-1", "--format=%B", "jira/TIENDA-7"]).await;
        assert!(msg.starts_with("TIENDA-7: Cambiar a"), "{msg}");
        // El remoto no cambia.
        sh(&w.app(), &["fetch", "-q", "origin"]).await;
        assert_eq!(
            sh(&w.app(), &["rev-list", "--count", "origin/develop"]).await,
            "1"
        );
        // `web` no se abrió: ni rama ni cambios.
        assert!(
            git(&w.root.join("web"), &["rev-parse", "jira/TIENDA-7"])
                .await
                .is_err()
        );
        w.untouched().await;
        // La rama ya existe: la siguiente vez lleva sufijo.
        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.branch, "jira/TIENDA-7-2");
    }

    #[tokio::test]
    async fn push_rebases_onto_base() {
        let mut w = World::new("done").await;
        w.args.push = true;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        // Mientras tanto, alguien sube otro cambio a develop (otro archivo).
        let other = w.root.parent().unwrap().join("otro");
        let origin = w.root.parent().unwrap().join("app.git");
        sh(
            w.root.parent().unwrap(),
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        )
        .await;
        sh(&other, &["config", "user.email", "o@o"]).await;
        sh(&other, &["config", "user.name", "o"]).await;
        std::fs::write(other.join("b.txt"), "2\n").unwrap();
        sh(&other, &["commit", "-q", "-am", "otro"]).await;
        // El runner ya había leído develop antes de este push.
        let repos = find_repos(&w.root, "develop").await;
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].start, "origin/develop");
        sh(&other, &["push", "-q", "origin", "develop"]).await;

        let f = work(&w.args, &w.task, &Log(tx)).await;
        assert_eq!(f.status, "done", "{}", f.result);
        // El log cuenta lo que dijo Claude Code y lo que hizo el runner.
        let mut log = Vec::new();
        while let Ok(l) = rx.try_recv() {
            log.push(l);
        }
        let has = |what: &str| log.iter().any(|l| l.contains(what));
        assert!(has("Claude Code starts"), "{log:?}");
        assert!(has("Cambio a.txt"), "{log:?}");
        assert!(has("Claude Code finished: done"), "{log:?}");
        assert!(has("app: push to develop"), "{log:?}");
        assert_eq!(f.branch, "develop");
        assert!(f.result.contains("on develop"), "{}", f.result);
        assert_eq!(sh(&origin, &["rev-parse", "develop"]).await, f.commit);
        assert_eq!(sh(&origin, &["rev-list", "--count", "develop"]).await, "3");
        assert_eq!(sh(&origin, &["show", "develop:a.txt"]).await, "task");
        assert_eq!(sh(&origin, &["show", "develop:b.txt"]).await, "2");
        // Ya está en el remoto: la rama local no hace falta.
        assert!(
            git(&w.app(), &["rev-parse", "jira/TIENDA-7"])
                .await
                .is_err()
        );
        w.untouched().await;
    }

    #[tokio::test]
    async fn conflict_blocks_without_push() {
        let mut w = World::new("done").await;
        w.args.push = true;
        let origin = w.root.parent().unwrap().join("app.git");
        let other = w.root.parent().unwrap().join("otro");
        sh(
            w.root.parent().unwrap(),
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        )
        .await;
        sh(&other, &["config", "user.email", "o@o"]).await;
        sh(&other, &["config", "user.name", "o"]).await;
        std::fs::write(other.join("a.txt"), "choca\n").unwrap();
        sh(&other, &["commit", "-q", "-am", "otro"]).await;
        // Sube justo después de que Claude Code abra su worktree.
        let script = std::fs::read_to_string(&w.args.claude).unwrap().replace(
            "echo task > app/a.txt",
            &format!(
                "echo task > app/a.txt\ngit -C \"{}\" push -q origin develop",
                other.display()
            ),
        );
        std::fs::write(&w.args.claude, script).unwrap();

        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.status, "blocked", "{}", f.result);
        assert!(f.result.contains("conflict with develop"), "{}", f.result);
        assert_eq!(f.branch, "jira/TIENDA-7");
        assert_eq!(sh(&origin, &["show", "develop:a.txt"]).await, "choca");
        assert_eq!(sh(&w.app(), &["show", "jira/TIENDA-7:a.txt"]).await, "task");
        w.untouched().await;
    }

    #[tokio::test]
    async fn no_remote_access_blocks_before_working() {
        let mut w = World::new("done").await;
        w.args.push = true;
        for name in ["app", "web"] {
            sh(
                &w.root.join(name),
                &["remote", "set-url", "origin", "/no/existe.git"],
            )
            .await;
        }
        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.status, "blocked");
        assert!(f.result.contains("is not started"), "{}", f.result);
        // Claude Code no llegó a trabajar: ni rama ni worktree.
        assert!(
            git(&w.app(), &["rev-parse", "jira/TIENDA-7"])
                .await
                .is_err()
        );
        w.untouched().await;
    }

    /// El push falla (remoto de solo lectura): la task queda con la subida
    /// pendiente y el reintento sube el mismo commit sin lanzar Claude Code.
    #[tokio::test]
    async fn retry_only_ships_what_was_done() {
        let mut w = World::new("done").await;
        w.args.push = true;
        let origin = w.root.parent().unwrap().join("app.git");
        let hook = origin.join("hooks/pre-receive");
        std::fs::write(&hook, "#!/bin/sh\necho cerrado >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.status, "blocked", "{}", f.result);
        assert!(f.ship_pending, "Claude Code terminó: solo falta subir");
        assert_eq!(f.branch, "jira/TIENDA-7");
        assert!(f.result.contains("could not push"), "{}", f.result);
        w.untouched().await;

        // Reintento: Claude Code no puede ni arrancar, y aun así se sube.
        std::fs::remove_file(&hook).unwrap();
        w.args.claude = "/no/existe/claude".into();
        w.task.branch = f.branch.clone();
        w.task.ship_pending = true;
        let again = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(again.status, "done", "{}", again.result);
        assert!(!again.ship_pending);
        assert!(
            again.result.contains("Resuming branch jira/TIENDA-7"),
            "{}",
            again.result
        );
        assert_eq!(again.commit, f.commit, "el mismo commit");
        assert_eq!(sh(&origin, &["rev-parse", "develop"]).await, f.commit);
        assert!(
            git(&w.app(), &["rev-parse", "jira/TIENDA-7"])
                .await
                .is_err()
        );
        w.untouched().await;
    }

    #[test]
    fn detects_pull_request_rules() {
        assert!(needs_pr(
            "remote: error: GH013: Repository rule violations found\nremote: - Changes must be made through a pull request."
        ));
        assert!(needs_pr(
            "remote: error: GH006: Protected branch update failed"
        ));
        assert!(!needs_pr("remote: cerrado"));
        assert!(!needs_pr("non-fast-forward"));
    }

    #[tokio::test]
    async fn opens_a_pr_when_base_requires_it() {
        let mut w = World::new("done").await;
        w.args.push = true;
        let origin = w.root.parent().unwrap().join("app.git");
        let hook = origin.join("hooks/pre-receive");
        std::fs::write(
            &hook,
            "#!/bin/sh\nwhile read o n ref; do [ \"$ref\" = refs/heads/develop ] && { echo 'GH013: Changes must be made through a pull request.' >&2; exit 1; }; done\nexit 0\n",
        )
        .unwrap();
        let top = w.root.parent().unwrap().to_path_buf();
        let gh = top.join("gh-pr.sh");
        std::fs::write(&gh, "#!/bin/sh\nif [ \"$2\" = list ]; then exit 0; fi\necho https://github.com/Org/app/pull/9\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        w.args.gh = gh;
        sh(
            &w.app(),
            &["remote", "set-url", "origin", "git@github.com:Org/app.git"],
        )
        .await;
        sh(
            &w.app(),
            &[
                "config",
                &format!("url.{}.insteadOf", origin.display()),
                "git@github.com:Org/app.git",
            ],
        )
        .await;
        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.status, "done", "{}", f.result);
        assert!(!f.ship_pending);
        assert!(f.result.contains("pull/9"), "{}", f.result);
        assert_eq!(f.branch, "jira/TIENDA-7");
    }

    #[tokio::test]
    async fn blocked_keeps_a_wip_commit() {
        let mut w = World::new("blocked").await;
        w.args.push = true;
        let f = work(&w.args, &w.task, &nolog()).await;
        assert_eq!(f.status, "blocked");
        assert!(f.result.contains("(not pushed)"), "{}", f.result);
        let msg = sh(&w.app(), &["log", "-1", "--format=%B", "jira/TIENDA-7"]).await;
        assert!(msg.starts_with("WIP TIENDA-7"), "{msg}");
        sh(&w.app(), &["fetch", "-q", "origin"]).await;
        assert_eq!(
            sh(&w.app(), &["rev-list", "--count", "origin/develop"]).await,
            "1"
        );
        w.untouched().await;
    }

    /// Con `--deploy`: el workflow de botón se lanza con `gh` y se espera.
    #[tokio::test]
    async fn deploy_runs_the_workflow() {
        for (conclusion, status) in [("success", "done"), ("failure", "blocked")] {
            let mut w = World::new("done").await;
            w.args.push = true;
            w.args.deploy = true;
            w.args.deploy_poll = Duration::from_millis(10);
            let top = w.root.parent().unwrap().to_owned();
            // `app` está en GitHub (para `gh`), pero git va a su remoto local.
            let origin = top.join("app.git");
            sh(
                &w.app(),
                &["remote", "set-url", "origin", "git@github.com:Org/app.git"],
            )
            .await;
            sh(
                &w.app(),
                &[
                    "config",
                    &format!("url.{}.insteadOf", origin.display()),
                    "git@github.com:Org/app.git",
                ],
            )
            .await;
            // El workflow llega con el cambio de la task.
            let script = std::fs::read_to_string(&w.args.claude).unwrap().replace(
                "echo task > app/a.txt",
                "echo task > app/a.txt\nmkdir -p app/.github/workflows\n\
                 printf 'on:\\n  workflow_dispatch:\\n' > app/.github/workflows/deploy-develop.yml",
            );
            std::fs::write(&w.args.claude, script).unwrap();
            let gh = top.join("gh.sh");
            std::fs::write(
                &gh,
                format!(
                    "#!/bin/sh\necho \"$@\" >> \"{log}\"\n\
                     if [ \"$1\" = workflow ]; then touch \"{flag}\"; exit 0; fi\n\
                     if [ -f \"{flag}\" ]; then\n\
                     echo '[{{\"databaseId\":12,\"status\":\"completed\",\"conclusion\":\"{conclusion}\",\"event\":\"workflow_dispatch\",\"headSha\":\"x\",\"url\":\"https://gh/runs/12\"}},{{\"databaseId\":11,\"status\":\"completed\",\"conclusion\":\"success\",\"event\":\"workflow_dispatch\"}}]'\n\
                     else echo '[{{\"databaseId\":11,\"status\":\"completed\",\"conclusion\":\"success\",\"event\":\"workflow_dispatch\"}}]'; fi\n",
                    log = top.join("gh.log").display(),
                    flag = top.join("launched").display(),
                ),
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            w.args.gh = gh;

            let f = work(&w.args, &w.task, &nolog()).await;
            assert_eq!(f.status, status, "{}", f.result);
            assert_eq!(sh(&origin, &["show", "develop:a.txt"]).await, "task");
            let log = std::fs::read_to_string(top.join("gh.log")).unwrap();
            assert!(
                log.contains("workflow run deploy-develop.yml -R Org/app --ref develop"),
                "{log}"
            );
            if conclusion == "success" {
                assert!(f.result.contains("deployed to dev"), "{}", f.result);
            } else {
                assert!(
                    f.result
                        .contains("the deployment failed (failure) https://gh/runs/12"),
                    "{}",
                    f.result
                );
            }
            w.untouched().await;
        }
    }
}
