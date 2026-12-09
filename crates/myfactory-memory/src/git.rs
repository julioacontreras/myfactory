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
    run_raw_env(dir, args, stdin, &[]).await
}

/// Como [`run_raw`], con variables de entorno extra (por ejemplo, la
/// configuración de git por `GIT_CONFIG_*`, que no se ve en `ps`).
pub async fn run_raw_env<I, S>(
    dir: &Path,
    args: I,
    stdin: Option<&[u8]>,
    env: &[(&str, &str)],
) -> anyhow::Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new("git");
    cmd.envs(env.iter().copied());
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
/// `<hash>^` es su primer padre: en una integración, `main` justo antes.
/// Devuelve `None` si no existe.
pub async fn resolve_commit(repo: &Path, commit: &str) -> anyhow::Result<Option<String>> {
    let rev = if commit.is_empty() {
        MAIN_REF.to_owned()
    } else {
        let (hash, parent) = match commit.strip_suffix('^') {
            Some(h) => (h, "^1"),
            None => (commit, ""),
        };
        // Solo hashes: evita que se pasen opciones o expresiones de git.
        if !hash.chars().all(|c| c.is_ascii_hexdigit()) || hash.len() < 4 {
            return Ok(None);
        }
        format!("{hash}{parent}")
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

/// Crea un worktree. Lectura: detached sobre `commit`. Escritura: rama nueva.
/// `no_checkout`: sin ficheros ni índice (lo usa la importación de zips).
pub async fn worktree_add(
    repo: &Path,
    path: &Path,
    commit: &str,
    branch: Option<&str>,
    no_checkout: bool,
) -> anyhow::Result<()> {
    let mut args: Vec<std::ffi::OsString> = vec!["worktree".into(), "add".into(), "--quiet".into()];
    if no_checkout {
        args.push("--no-checkout".into());
    }
    match branch {
        Some(b) => {
            args.push("-b".into());
            args.push(b.into());
        }
        None => args.push("--detach".into()),
    }
    args.push(path.into());
    args.push(commit.into());
    run(repo, args).await?;
    Ok(())
}

/// Borra un worktree y, si se indica, su rama. Tolera que la carpeta ya no exista.
pub async fn worktree_remove(repo: &Path, path: &Path, branch: Option<&str>) -> anyhow::Result<()> {
    let out = run_raw(
        repo,
        [
            std::ffi::OsStr::new("worktree"),
            "remove".as_ref(),
            "--force".as_ref(),
            "--force".as_ref(),
            path.as_os_str(),
        ],
        None,
    )
    .await?;
    if out.status != 0 {
        // La carpeta pudo borrarse a mano: se limpia el registro de git.
        let _ = tokio::fs::remove_dir_all(path).await;
        run(repo, ["worktree", "prune"]).await?;
    }
    if let Some(b) = branch {
        let _ = run_raw(repo, ["branch", "-D", b], None).await?;
    }
    Ok(())
}

/// Confirma en el worktree todos los cambios que haya. Devuelve el commit actual
/// del worktree (el nuevo, o el mismo si no había cambios).
/// Confirma en `worktree` (creado con `--no-checkout` sobre HEAD) el árbol de
/// HEAD con la carpeta `dir` sustituida por lo que haya en disco en `dir`.
/// Lo demás del árbol queda igual. Devuelve el commit (HEAD si no cambia nada).
pub async fn commit_replacing_dir(
    worktree: &Path,
    dir: &str,
    message: &str,
) -> anyhow::Result<String> {
    run(worktree, ["read-tree", "HEAD"]).await?;
    run(
        worktree,
        ["rm", "-r", "-q", "--cached", "--ignore-unmatch", "--", dir],
    )
    .await?;
    if worktree.join(dir).exists() {
        run(worktree, ["add", "-A", "--", dir]).await?;
    }
    let staged = run_raw(worktree, ["diff", "--cached", "--quiet"], None).await?;
    match staged.status {
        0 => {}
        1 => {
            run(
                worktree,
                ["commit", "--quiet", "--no-verify", "-m", message],
            )
            .await?;
        }
        _ => bail!("git diff --cached falló: {}", staged.stderr),
    }
    Ok(run(worktree, ["rev-parse", "HEAD"]).await?.stdout_str())
}

/// Cambio de árbol que se hace solo en el índice, sin ficheros en disco.
pub enum TreeOp {
    /// Copia la carpeta `from` de HEAD en `to` (que no debe existir).
    CopyTree { from: String, to: String },
    /// Crea la carpeta `path` con un `.gitkeep` (git no guarda carpetas vacías).
    EmptyDir { path: String },
    /// Quita la carpeta `path`.
    Remove { path: String },
    /// Escribe el fichero `path` con `content` (lo crea o lo sustituye).
    WriteFile { path: String, content: Vec<u8> },
}

/// Confirma en `worktree` (creado con `--no-checkout` sobre HEAD) el árbol de
/// HEAD con los cambios de `ops`. Devuelve el commit (HEAD si no cambia nada).
pub async fn commit_tree_ops(
    worktree: &Path,
    ops: &[TreeOp],
    message: &str,
) -> anyhow::Result<String> {
    run(worktree, ["read-tree", "HEAD"]).await?;
    for op in ops {
        match op {
            TreeOp::CopyTree { from, to } => {
                run(
                    worktree,
                    [
                        "read-tree".to_owned(),
                        format!("--prefix={to}/"),
                        format!("HEAD:{from}"),
                    ],
                )
                .await?;
            }
            TreeOp::EmptyDir { path } => {
                let blob = run_raw(worktree, ["hash-object", "-w", "--stdin"], Some(b"")).await?;
                if blob.status != 0 {
                    bail!("git hash-object falló: {}", blob.stderr);
                }
                run(
                    worktree,
                    [
                        "update-index".to_owned(),
                        "--add".to_owned(),
                        "--cacheinfo".to_owned(),
                        format!("100644,{},{path}/.gitkeep", blob.stdout_str()),
                    ],
                )
                .await?;
            }
            TreeOp::Remove { path } => {
                run(
                    worktree,
                    ["rm", "-r", "-q", "--cached", "--ignore-unmatch", "--", path],
                )
                .await?;
            }
            TreeOp::WriteFile { path, content } => {
                let blob =
                    run_raw(worktree, ["hash-object", "-w", "--stdin"], Some(content)).await?;
                if blob.status != 0 {
                    bail!("git hash-object falló: {}", blob.stderr);
                }
                run(
                    worktree,
                    [
                        "update-index".to_owned(),
                        "--add".to_owned(),
                        "--cacheinfo".to_owned(),
                        format!("100644,{},{path}", blob.stdout_str()),
                    ],
                )
                .await?;
            }
        }
    }
    let staged = run_raw(worktree, ["diff", "--cached", "--quiet"], None).await?;
    match staged.status {
        0 => {}
        1 => {
            run(
                worktree,
                ["commit", "--quiet", "--no-verify", "-m", message],
            )
            .await?;
        }
        _ => bail!("git diff --cached falló: {}", staged.stderr),
    }
    Ok(run(worktree, ["rev-parse", "HEAD"]).await?.stdout_str())
}

pub async fn commit_all(worktree: &Path, message: &str) -> anyhow::Result<String> {
    run(worktree, ["add", "-A"]).await?;
    let staged = run_raw(worktree, ["diff", "--cached", "--quiet"], None).await?;
    match staged.status {
        0 => {}
        1 => {
            run(
                worktree,
                ["commit", "--quiet", "--no-verify", "-m", message],
            )
            .await?;
        }
        _ => bail!("git diff --cached falló: {}", staged.stderr),
    }
    Ok(run(worktree, ["rev-parse", "HEAD"]).await?.stdout_str())
}

/// Resultado de mezclar dos commits sin directorio de trabajo.
pub enum Merge {
    Clean { tree: String },
    Conflict { paths: Vec<String> },
}

/// Mezcla `theirs` sobre `ours` con `git merge-tree --write-tree` (git >= 2.38).
pub async fn merge_tree(repo: &Path, ours: &str, theirs: &str) -> anyhow::Result<Merge> {
    let out = run_raw(
        repo,
        [
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            ours,
            theirs,
        ],
        None,
    )
    .await?;
    let mut parts = split_nul(&out.stdout).into_iter();
    match out.status {
        0 => Ok(Merge::Clean {
            tree: parts.next().unwrap_or_default(),
        }),
        1 => {
            let _tree = parts.next();
            let mut paths: Vec<String> = parts.collect();
            paths.dedup();
            Ok(Merge::Conflict { paths })
        }
        _ => bail!("git merge-tree falló: {}", out.stderr),
    }
}

/// Crea un commit de mezcla con dos padres.
pub async fn commit_merge(
    repo: &Path,
    tree: &str,
    parent1: &str,
    parent2: &str,
    message: &str,
) -> anyhow::Result<String> {
    Ok(run(
        repo,
        [
            "commit-tree",
            tree,
            "-p",
            parent1,
            "-p",
            parent2,
            "-m",
            message,
        ],
    )
    .await?
    .stdout_str())
}

/// Entrada de `git ls-tree -l`.
pub struct TreeEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: i64,
}

/// Lista una carpeta (`prefix`, vacía = raíz) de un commit.
/// Devuelve `None` si la carpeta no existe en ese commit.
pub async fn ls_tree(
    repo: &Path,
    commit: &str,
    prefix: &str,
    recursive: bool,
) -> anyhow::Result<Option<Vec<TreeEntry>>> {
    let object = if prefix.is_empty() {
        format!("{commit}^{{tree}}")
    } else {
        format!("{commit}:{prefix}")
    };
    let kind = run_raw(repo, ["cat-file", "-t", &object], None).await?;
    if kind.status != 0 || kind.stdout_str() != "tree" {
        return Ok(None);
    }
    let mut args = vec!["ls-tree", "-l", "-z"];
    if recursive {
        args.push("-r");
    }
    args.push(&object);
    let out = run(repo, args).await?;
    let mut entries = Vec::new();
    for record in split_nul(&out.stdout) {
        // "<modo> <tipo> <objeto> <tamaño>\t<ruta>"
        let Some((meta, name)) = record.split_once('\t') else {
            continue;
        };
        let mut fields = meta.split_whitespace();
        let _mode = fields.next();
        let kind = fields.next().unwrap_or_default();
        let _object = fields.next();
        let size = fields.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        if kind == "commit" {
            continue; // submódulos
        }
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{}/{name}", prefix.trim_end_matches('/'))
        };
        entries.push(TreeEntry {
            path,
            is_dir: kind == "tree",
            size,
        });
    }
    Ok(Some(entries))
}

/// Lee un fichero de un commit, como mucho `max` bytes.
/// Devuelve `None` si no existe o no es un fichero.
pub async fn read_blob(
    repo: &Path,
    commit: &str,
    path: &str,
    max: u64,
) -> anyhow::Result<Option<(Vec<u8>, bool)>> {
    let object = format!("{commit}:{path}");
    let kind = run_raw(repo, ["cat-file", "-t", &object], None).await?;
    if kind.status != 0 || kind.stdout_str() != "blob" {
        return Ok(None);
    }
    let size: u64 = run(repo, ["cat-file", "-s", &object])
        .await?
        .stdout_str()
        .parse()
        .unwrap_or(0);
    if size <= max {
        let out = run(repo, ["cat-file", "blob", &object]).await?;
        return Ok(Some((out.stdout, false)));
    }
    // Fichero grande: se leen solo los primeros `max` bytes.
    use tokio::io::AsyncReadExt;
    let mut child = Command::new("git")
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["cat-file", "blob", &object])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("no se pudo ejecutar git")?;
    let mut buf = Vec::with_capacity(max as usize);
    child
        .stdout
        .take()
        .expect("stdout configurado")
        .take(max)
        .read_to_end(&mut buf)
        .await?;
    let _ = child.kill().await;
    Ok(Some((buf, true)))
}

/// Zip de la carpeta `prefix` en `commit` (`git archive`). Las rutas del zip
/// empiezan por `prefix/`.
pub async fn archive_zip(repo: &Path, commit: &str, prefix: &str) -> anyhow::Result<Vec<u8>> {
    let out = run_raw(
        repo,
        ["archive", "--format=zip", commit, "--", prefix],
        None,
    )
    .await?;
    if out.status != 0 {
        bail!("git archive falló: {}", out.stderr);
    }
    Ok(out.stdout)
}
