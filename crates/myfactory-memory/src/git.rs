//! Llamadas al `git` del sistema.
//!
//! Cada proyecto es un repositorio bare (`<repos>/<id>.git`) con la rama `main`.
//! Se ignora la configuración global y de sistema del host (firmas, hooks...),
//! para que el comportamiento sea el mismo en local y en Docker.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, bail};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub const MAIN: &str = "main";
pub const MAIN_REF: &str = "refs/heads/main";
/// Hash del árbol vacío de git (SHA-1).
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Resultado de un comando git.
pub struct Output {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Output {
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_owned()
    }
}

/// Ejecuta git en `dir` y devuelve la salida aunque falle.
pub async fn run_raw<I, S>(dir: &Path, args: I, stdin: Option<&[u8]>) -> anyhow::Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .args([
            "-c",
            "user.name=myfactory-memory",
            "-c",
            "user.email=memory@myfactory.local",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.quotePath=false",
        ])
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().context("no se pudo ejecutar git")?;
    if let Some(input) = stdin {
        let mut pipe = child.stdin.take().expect("stdin configurado");
        pipe.write_all(input).await?;
        drop(pipe);
    }
    let out = child.wait_with_output().await?;
    Ok(Output {
        status: out.status.code().unwrap_or(-1),
        stdout: out.stdout,
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
    })
}

/// Ejecuta git y falla si el código de salida no es 0.
pub async fn run<I, S>(dir: &Path, args: I) -> anyhow::Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<_> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    let out = run_raw(dir, &args, None).await?;
    if out.status != 0 {
        bail!(
            "git {} falló ({}): {}",
            args.iter()
                .map(|a| a.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" "),
            out.status,
            out.stderr
        );
    }
    Ok(out)
}

/// Crea el repositorio bare con un primer commit vacío en `main`.
pub async fn init_repo(repo: &Path, message: &str) -> anyhow::Result<String> {
    tokio::fs::create_dir_all(repo).await?;
    run(
        repo,
        ["init", "--bare", "--quiet", "--initial-branch", MAIN],
    )
    .await?;
    let commit = run(repo, ["commit-tree", EMPTY_TREE, "-m", message])
        .await?
        .stdout_str();
    update_ref(repo, &commit, None).await?;
    Ok(commit)
}

/// Commit actual de `main`.
pub async fn head(repo: &Path) -> anyhow::Result<String> {
    Ok(run(repo, ["rev-parse", "--verify", MAIN_REF])
        .await?
        .stdout_str())
}

/// Resuelve un commit (hash corto, largo o vacío = `main`) a su hash completo.
/// Devuelve `None` si no existe.
pub async fn resolve_commit(repo: &Path, commit: &str) -> anyhow::Result<Option<String>> {
    let rev = if commit.is_empty() {
        MAIN_REF.to_owned()
    } else {
        // Solo hashes: evita que se pasen opciones o expresiones de git.
        if !commit.chars().all(|c| c.is_ascii_hexdigit()) || commit.len() < 4 {
            return Ok(None);
        }
        commit.to_owned()
    };
    let out = run_raw(
        repo,
        [
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
        None,
    )
    .await?;
    Ok((out.status == 0).then(|| out.stdout_str()))
}

/// Mueve `main` a `new`, comprobando que sigue en `old` (si se indica).
pub async fn update_ref(repo: &Path, new: &str, old: Option<&str>) -> anyhow::Result<()> {
    match old {
        Some(old) => run(repo, ["update-ref", MAIN_REF, new, old]).await?,
        None => run(repo, ["update-ref", MAIN_REF, new]).await?,
    };
    Ok(())
}

/// ¿Es `ancestor` antecesor (o igual) de `commit`?
pub async fn is_ancestor(repo: &Path, ancestor: &str, commit: &str) -> anyhow::Result<bool> {
    let out = run_raw(
        repo,
        ["merge-base", "--is-ancestor", ancestor, commit],
        None,
    )
    .await?;
    match out.status {
        0 => Ok(true),
        1 => Ok(false),
        _ => bail!("git merge-base falló: {}", out.stderr),
    }
}

/// Ficheros que cambian entre dos commits.
pub async fn changed_paths(repo: &Path, from: &str, to: &str) -> anyhow::Result<Vec<String>> {
    let out = run(
        repo,
        ["diff", "--name-only", "-z", "--no-renames", from, to],
    )
    .await?;
    Ok(split_nul(&out.stdout))
}

pub fn split_nul(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}
