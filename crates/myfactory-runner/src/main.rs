//! myfactory-runner: resuelve en el host las tasks «external» del tablero de
//! Jira (Ticket → Tasks) con Claude Code, de una en una.
//!
//! Los servicios de MyFactory corren en Docker y no ven las carpetas del
//! host; este programa sí. Cada `--every` segundos pide a la API la
//! siguiente task y, si hay una:
//!
//! 1. Comprueba que la carpeta está dentro de `--allow`, es un repositorio
//!    git y no tiene cambios sin guardar.
//! 2. Crea la rama `jira/<CLAVE>` desde la rama actual.
//! 3. Lanza `claude -p` en la carpeta, con herramientas para leer, editar y
//!    ejecutar órdenes, con la suscripción (sin `ANTHROPIC_API_KEY`).
//!    Mientras trabaja, avisa a la API cada minuto.
//! 4. Hace commit de los cambios en la rama (si se bloquea, como WIP, para no
//!    perderlos) y vuelve a la rama de partida. Nunca hace push.
//! 5. Cuenta a la API cómo terminó: done o blocked.
//!
//! Uso:
//!
//! ```text
//! myfactory-runner [--api http://localhost:8080] [--allow /ruta]... [--every 10]
//!                  [--timeout-min 45] [--max-turns 80] [--once]
//! ```
//!
//! `CLAUDE_CODE_BIN` cambia el binario de Claude Code.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone)]
struct Args {
    api: String,
    allow: Vec<PathBuf>,
    every: Duration,
    timeout: Duration,
    max_turns: u32,
    once: bool,
    claude: PathBuf,
}

fn parse_args(raw: &[String], home: Option<PathBuf>) -> anyhow::Result<Args> {
    let mut a = Args {
        api: "http://localhost:8080".into(),
        allow: Vec::new(),
        every: Duration::from_secs(10),
        timeout: Duration::from_secs(45 * 60),
        max_turns: 80,
        once: false,
        claude: std::env::var("CLAUDE_CODE_BIN")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "claude".into())
            .into(),
    };
    let mut it = raw.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .with_context(|| format!("falta el valor de {flag}"))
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
            "-h" | "--help" => {
                println!(
                    "myfactory-runner [--api URL] [--allow RUTA]... [--every SEG] [--timeout-min MIN] [--max-turns N] [--once]"
                );
                std::process::exit(0);
            }
            other => bail!("argumento desconocido: {other}"),
        }
    }
    if a.allow.is_empty() {
        a.allow
            .push(home.context("sin $HOME: indica las carpetas permitidas con --allow")?);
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
}

#[derive(Deserialize)]
struct Claim {
    task: Option<Task>,
}

/// Cómo terminó una task.
#[derive(Debug, Default, PartialEq)]
struct Finish {
    status: &'static str,
    result: String,
    branch: String,
    commit: String,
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
            .with_context(|| format!("no se pudo conectar con {}", self.base))?;
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("la API respondió {status}: {text}");
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn claim(&self) -> anyhow::Result<Option<Task>> {
        let runner = format!(
            "myfactory-runner@{}",
            std::env::var("HOST")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_default()
        );
        let v = self
            .post("/api/board/claim", json!({ "runner": runner }))
            .await?;
        Ok(serde_json::from_value::<Claim>(v)?.task)
    }

    async fn heartbeat(&self, id: &str) -> anyhow::Result<()> {
        self.post(&format!("/api/board/tasks/{id}/heartbeat"), json!({}))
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
    let api = Api {
        base: args.api.clone(),
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()?,
    };
    tracing::info!(api = %args.api, allow = ?args.allow, "myfactory-runner esperando tasks");
    loop {
        match api.claim().await {
            Ok(Some(task)) => {
                tracing::info!(issue = %task.issue_key, path = %task.external_path, "task tomada");
                let f = resolve(&api, &args, &task).await;
                tracing::info!(issue = %task.issue_key, status = f.status, "task terminada");
                // Si la API no responde, se reintenta: la task sigue en curso.
                for attempt in 1..=10 {
                    match api.finish(&task.id, &f).await {
                        Ok(()) => break,
                        Err(e) => {
                            tracing::warn!(error = %e, attempt, "no se pudo avisar a la API");
                            tokio::time::sleep(Duration::from_secs(15)).await;
                        }
                    }
                }
                continue;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "no se pudo pedir una task"),
        }
        if args.once {
            return Ok(());
        }
        tokio::time::sleep(args.every).await;
    }
}

/// Resuelve la task y dice cómo terminó. Nunca falla: un error es un bloqueo.
async fn resolve(api: &Api, args: &Args, task: &Task) -> Finish {
    let repo = match check_repo(&task.external_path, &args.allow).await {
        Ok(r) => r,
        Err(e) => return Finish::blocked(format!("{e:#}")),
    };
    let base = match git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]).await {
        Ok(b) if b != "HEAD" => b,
        Ok(_) => return Finish::blocked("el repositorio no está en una rama (HEAD separado)"),
        Err(e) => return Finish::blocked(format!("{e:#}")),
    };
    let branch = match new_branch(&repo, &task.issue_key).await {
        Ok(b) => b,
        Err(e) => return Finish::blocked(format!("{e:#}")),
    };

    let work = run_claude(args, &repo, task);
    tokio::pin!(work);
    let mut beat = tokio::time::interval(Duration::from_secs(60));
    beat.tick().await;
    let outcome = loop {
        tokio::select! {
            o = &mut work => break o,
            _ = beat.tick() => {
                if let Err(e) = api.heartbeat(&task.id).await {
                    tracing::warn!(error = %e, "no se pudo avisar de que sigue en curso");
                }
            }
        }
    };
    let (status, summary) = match outcome {
        Ok((s, text)) => (s, text),
        Err(e) => ("blocked", format!("Claude Code falló: {e:#}")),
    };

    let mut f = Finish {
        status,
        result: summary.clone(),
        branch: branch.clone(),
        commit: String::new(),
    };
    match commit_and_return(&repo, &base, &branch, task, status, &summary).await {
        Ok(Some(sha)) => f.commit = sha,
        Ok(None) => {
            f.branch.clear();
            if status == "done" {
                f.result = format!("{summary}\n\n(sin cambios en el código)");
            }
        }
        Err(e) => {
            f.status = "blocked";
            f.result = format!("{summary}\n\nNo se pudo hacer el commit: {e:#}");
        }
    }
    f
}

/// La carpeta existe, está dentro de las permitidas, es un repositorio git
/// y no tiene cambios sin guardar. Devuelve la raíz del repositorio.
async fn check_repo(path: &str, allow: &[PathBuf]) -> anyhow::Result<PathBuf> {
    let p = Path::new(path);
    if !p.is_absolute() {
        bail!("{path} no es una ruta absoluta");
    }
    let real = p
        .canonicalize()
        .with_context(|| format!("la carpeta {path} no existe en este equipo"))?;
    if !allowed(&real, allow) {
        bail!(
            "{} está fuera de las carpetas permitidas del runner ({}); arráncalo con --allow",
            real.display(),
            allow
                .iter()
                .map(|a| a.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let top = git(&real, &["rev-parse", "--show-toplevel"])
        .await
        .with_context(|| format!("{} no es un repositorio git", real.display()))?;
    let dirty = git(&real, &["status", "--porcelain"]).await?;
    if !dirty.is_empty() {
        bail!(
            "{top} tiene cambios sin guardar: haz commit o guárdalos (git stash) y vuelve a ponerla en To do"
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

/// Nombre de rama válido para git a partir de la clave del issue.
fn branch_name(key: &str) -> String {
    let k: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    format!("jira/{k}")
}

/// Crea y cambia a `jira/<CLAVE>` (con sufijo si ya existe).
async fn new_branch(repo: &Path, key: &str) -> anyhow::Result<String> {
    let base = branch_name(key);
    for n in 0..50 {
        let name = if n == 0 {
            base.clone()
        } else {
            format!("{base}-{}", n + 1)
        };
        let exists = git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{name}"),
            ],
        )
        .await
        .is_ok();
        if !exists {
            git(repo, &["switch", "-c", &name]).await?;
            return Ok(name);
        }
    }
    bail!("ya hay demasiadas ramas {base}-N")
}

/// Commit de los cambios en la rama y vuelta a la de partida. Sin cambios,
/// borra la rama y devuelve `None`.
async fn commit_and_return(
    repo: &Path,
    base: &str,
    branch: &str,
    task: &Task,
    status: &str,
    summary: &str,
) -> anyhow::Result<Option<String>> {
    let dirty = git(repo, &["status", "--porcelain"]).await?;
    // Commits que haya hecho el propio Claude Code.
    let ahead = git(repo, &["rev-list", "--count", &format!("{base}..HEAD")])
        .await?
        .parse::<u32>()
        .unwrap_or(0);
    if !dirty.is_empty() {
        git(repo, &["add", "-A"]).await?;
        let title: String = task.summary.chars().take(70).collect();
        let prefix = if status == "done" { "" } else { "WIP " };
        let msg = format!(
            "{prefix}{}: {title}\n\n{}\n\n{}",
            task.issue_key,
            summary.trim(),
            task.url
        );
        git(repo, &["commit", "-q", "-m", msg.trim()]).await?;
    }
    let sha = if !dirty.is_empty() || ahead > 0 {
        Some(git(repo, &["rev-parse", "HEAD"]).await?)
    } else {
        None
    };
    git(repo, &["switch", base]).await?;
    if sha.is_none() {
        git(repo, &["branch", "-D", branch]).await?;
    }
    Ok(sha)
}

async fn git(repo: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = tokio::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .context("no se pudo ejecutar git")?;
    if !out.status.success() {
        bail!(
            "git {} falló: {}",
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

fn prompt(task: &Task) -> String {
    let mut p = format!(
        "Resuelve esta task de Jira en este repositorio.\n\n# {}: {}\n",
        task.issue_key,
        task.summary.trim()
    );
    if !task.description.trim().is_empty() {
        p.push_str(&format!("\n{}\n", task.description.trim()));
    }
    p.push_str(
        "\n# Cómo trabajar\n\
         - Lee el código antes de cambiarlo y sigue las convenciones del repositorio (CLAUDE.md, README).\n\
         - Haz el cambio completo, con sus tests si el repositorio los tiene, y ejecútalos.\n\
         - No hagas commit ni push, ni cambies de rama: de eso se encarga quien te lanza.\n\
         - Si falta información para hacerlo bien, o algo te lo impide, no adivines: termina con status \"blocked\" y explica qué falta.\n\
         - Al terminar, status \"done\" y un resumen breve de lo que cambiaste y cómo lo comprobaste.\n",
    );
    p
}

/// Lanza Claude Code en el repositorio. Devuelve (done|blocked, resumen).
async fn run_claude(
    args: &Args,
    repo: &Path,
    task: &Task,
) -> anyhow::Result<(&'static str, String)> {
    let mut cmd = tokio::process::Command::new(&args.claude);
    cmd.current_dir(repo)
        .args(["-p", "--output-format", "json"])
        .args(["--max-turns", &args.max_turns.to_string()])
        .args(["--allowedTools", "Read,Edit,Write,Glob,Grep,Bash"])
        .args(["--permission-mode", "acceptEdits"])
        .args(["--no-session-persistence"])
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
            "no se pudo ejecutar {} (¿está instalado Claude Code?)",
            args.claude.display()
        )
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(prompt(task).as_bytes()).await?;
    }
    let out = tokio::time::timeout(args.timeout, child.wait_with_output())
        .await
        .map_err(|_| anyhow::anyhow!("no terminó en {} minutos", args.timeout.as_secs() / 60))??;
    parse_output(
        &String::from_utf8_lossy(&out.stdout),
        &String::from_utf8_lossy(&out.stderr),
    )
}

/// Lee la salida JSON de `claude -p`.
fn parse_output(stdout: &str, stderr: &str) -> anyhow::Result<(&'static str, String)> {
    let v: Value = stdout
        .find('{')
        .and_then(|i| serde_json::from_str(&stdout[i..]).ok())
        .with_context(|| {
            let tail: String = format!("{stderr}{stdout}").chars().take(500).collect();
            format!("salida inesperada: {tail}")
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
        _ => bail!("Claude Code no dijo cómo terminó"),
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
        let a = parse_args(
            &s(&[
                "--api",
                "http://x:1/",
                "--allow",
                "/a",
                "--allow",
                "/b",
                "--once",
            ]),
            None,
        )
        .unwrap();
        assert_eq!(a.api, "http://x:1");
        assert_eq!(a.allow.len(), 2);
        assert!(a.once);
        assert!(parse_args(&s(&["--nada"]), None).is_err());
        assert!(parse_args(&[], None).is_err());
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

    async fn sh(dir: &Path, args: &[&str]) {
        git(dir, args).await.unwrap();
    }

    #[tokio::test]
    async fn repo_checks_and_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().canonicalize().unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]).await;
        sh(&repo, &["config", "user.email", "t@t"]).await;
        sh(&repo, &["config", "user.name", "t"]).await;
        std::fs::write(repo.join("a.txt"), "1").unwrap();
        sh(&repo, &["add", "-A"]).await;
        sh(&repo, &["commit", "-q", "-m", "init"]).await;
        let path = repo.to_str().unwrap();

        // Fuera de las permitidas, no.
        assert!(check_repo(path, &[PathBuf::from("/nada")]).await.is_err());
        assert!(check_repo("relativa", std::slice::from_ref(&repo)).await.is_err());
        let allow = [repo.clone()];
        assert_eq!(check_repo(path, &allow).await.unwrap(), repo);
        // Con cambios sin guardar, no.
        std::fs::write(repo.join("a.txt"), "2").unwrap();
        assert!(
            check_repo(path, &allow)
                .await
                .unwrap_err()
                .to_string()
                .contains("sin guardar")
        );
        sh(&repo, &["checkout", "--", "a.txt"]).await;

        let task = Task {
            id: "t".into(),
            issue_key: "TIENDA-7".into(),
            url: "https://x/browse/TIENDA-7".into(),
            summary: "Cambiar a".into(),
            description: String::new(),
            external_path: path.into(),
        };
        // Sin cambios: se borra la rama.
        let b = new_branch(&repo, "TIENDA-7").await.unwrap();
        assert_eq!(b, "jira/TIENDA-7");
        assert_eq!(
            commit_and_return(&repo, "main", &b, &task, "done", "nada")
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"])
                .await
                .unwrap(),
            "main"
        );
        // Con cambios: commit en la rama y vuelta a main, que no cambia.
        let b = new_branch(&repo, "TIENDA-7").await.unwrap();
        std::fs::write(repo.join("a.txt"), "3").unwrap();
        let sha = commit_and_return(&repo, "main", &b, &task, "done", "Cambié a")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"])
                .await
                .unwrap(),
            "main"
        );
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "1");
        assert_eq!(
            git(&repo, &["rev-parse", "jira/TIENDA-7"]).await.unwrap(),
            sha
        );
        let msg = git(&repo, &["log", "-1", "--format=%B", "jira/TIENDA-7"])
            .await
            .unwrap();
        assert!(msg.starts_with("TIENDA-7: Cambiar a"), "{msg}");
        // La rama ya existe: la siguiente lleva sufijo.
        assert_eq!(
            new_branch(&repo, "TIENDA-7").await.unwrap(),
            "jira/TIENDA-7-2"
        );
    }
}
