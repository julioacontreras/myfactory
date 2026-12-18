//! Repositorios git de un proyecto (tabla `git_repos`): de dónde se trae el
//! código legacy sin pasar por un zip.
//!
//! - Solo HTTPS. El token (opcional, para repositorios privados) va cifrado
//!   con la clave de conectores, que solo tiene myfactory-memory. No sale
//!   nunca: ni en las respuestas, ni en los registros, ni en los errores; se
//!   enseña `token_hint`.
//! - El token llega a git como cabecera HTTP por variables de entorno
//!   (`GIT_CONFIG_*`): no aparece en los argumentos (`ps`) ni se guarda en el
//!   `.git/config` del clon.
//! - Traer un repositorio es un clon superficial (`--depth 1`) de su rama: el
//!   contenido, sin historial ni `.git`, se filtra con las reglas de los zips
//!   y sustituye `legacy/<nombre>/`, como una importación.

use std::path::Path;

use chrono::{DateTime, Utc};
use myfactory_proto::memory::v1::{
    GitRepo, GitRepoRequest, ImportZipResponse, ListGitReposRequest, ListGitReposResponse,
    SaveGitRepoRequest,
};
use myfactory_proto::tracking::v1::StepStatus;
use sqlx::Row;
use uuid::Uuid;

use crate::connectors;
use crate::error::{Error, Result, invalid, not_found, parse_uuid};
use crate::projects::{load, timestamp};
use crate::workspace::{Committed, LEGACY_DIR, SLUG, Workspace};
use crate::{git, tracker, zipimport};

const COLUMNS: &str = "project_id, name, url, branch, username, token_enc IS NOT NULL AS has_token, \
     token_hint, last_commit, import_commit, last_ok_at, last_error, updated_at";

/// Usuario de la cabecera cuando no se da uno (GitHub acepta cualquiera con un token).
const DEFAULT_USER: &str = "x-access-token";

fn to_proto(r: &sqlx::postgres::PgRow) -> sqlx::Result<GitRepo> {
    let project_id: Uuid = r.try_get("project_id")?;
    let last_ok_at: Option<DateTime<Utc>> = r.try_get("last_ok_at")?;
    let updated_at: DateTime<Utc> = r.try_get("updated_at")?;
    Ok(GitRepo {
        project_id: project_id.to_string(),
        name: r.try_get("name")?,
        url: r.try_get("url")?,
        branch: r.try_get("branch")?,
        username: r.try_get("username")?,
        has_token: r.try_get("has_token")?,
        token_hint: r.try_get("token_hint")?,
        last_commit: r.try_get("last_commit")?,
        import_commit: r.try_get("import_commit")?,
        last_ok_at: last_ok_at.map(timestamp),
        last_error: r.try_get("last_error")?,
        updated_at: Some(timestamp(updated_at)),
    })
}

fn validate_name(name: &str) -> Result<String> {
    let name = name.trim();
    if !SLUG.is_match(name) {
        return Err(invalid(format!(
            "the name '{name}' is not valid: use lowercase letters, digits and hyphens and start with a letter"
        )));
    }
    Ok(name.to_owned())
}

/// La URL del remoto, normalizada: `https://host/ruta`, sin credenciales,
/// espacios ni caracteres de control.
pub fn validate_url(url: &str, allow_file: bool) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    let bad =
        || invalid("the URL must be HTTPS, without user or password: https://github.com/org/repo");
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad());
    }
    if allow_file && url.starts_with("file:///") {
        return Ok(url.to_owned());
    }
    let rest = url.strip_prefix("https://").ok_or_else(bad)?;
    let (host, path) = rest.split_once('/').ok_or_else(bad)?;
    if host.is_empty() || path.is_empty() || host.contains('@') || host.starts_with('-') {
        return Err(bad());
    }
    Ok(url.to_owned())
}

fn validate_branch(branch: &str) -> Result<String> {
    let branch = branch.trim();
    let ok = branch.is_empty()
        || (!branch.starts_with('-')
            && !branch.contains("..")
            && branch.len() <= 200
            && branch
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/')));
    if !ok {
        return Err(invalid(format!("branch '{branch}' is not valid")));
    }
    Ok(branch.to_owned())
}

fn validate_username(username: &str) -> Result<String> {
    let username = username.trim();
    if username.len() > 100 || username.chars().any(|c| c == ':' || c.is_control()) {
        return Err(invalid("the user is not valid"));
    }
    Ok(username.to_owned())
}

/// Lo que se enseña del token: el principio y el final.
pub fn token_hint(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    if chars.len() < 12 {
        return "…".to_owned();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

fn base64(input: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ABC[(n >> 18) as usize & 63] as char);
        out.push(ABC[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ABC[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ABC[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Credenciales de un remoto, ya descifradas. No implementa `Debug` para que
/// no acaben en un registro.
struct Auth {
    username: String,
    token: String,
}

impl Auth {
    fn basic(&self) -> String {
        let user = if self.username.is_empty() {
            DEFAULT_USER
        } else {
            &self.username
        };
        base64(format!("{user}:{}", self.token).as_bytes())
    }

    /// Quita del texto el token y la cabecera que lo lleva.
    fn scrub(&self, text: &str) -> String {
        let mut out = text.replace(&self.basic(), "***");
        if !self.token.is_empty() {
            out = out.replace(&self.token, "***");
        }
        out
    }
}

/// Configuración de git para hablar con el remoto, por entorno.
fn remote_env(auth: Option<&Auth>, allow_file: bool) -> Vec<(String, String)> {
    let mut config: Vec<(&str, String)> = vec![
        ("protocol.allow", "never".into()),
        ("protocol.https.allow", "always".into()),
        ("credential.helper", String::new()),
        // Un remoto que deja de enviar datos se corta en vez de colgarse.
        ("http.lowSpeedLimit", "1000".into()),
        ("http.lowSpeedTime", "60".into()),
    ];
    if allow_file {
        config.push(("protocol.file.allow", "always".into()));
    }
    if let Some(auth) = auth {
        config.push((
            "http.extraHeader",
            format!("Authorization: Basic {}", auth.basic()),
        ));
    }
    let mut env = vec![("GIT_CONFIG_COUNT".to_owned(), config.len().to_string())];
    for (i, (k, v)) in config.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{i}"), k.to_owned()));
        env.push((format!("GIT_CONFIG_VALUE_{i}"), v));
    }
    env
}

/// Un repositorio guardado, con su token descifrado si tiene.
struct Loaded {
    url: String,
    branch: String,
    auth: Option<Auth>,
}

impl Workspace {
    fn git_identity(&self) -> Result<age::x25519::Identity> {
        connectors::identity(self.ctx.config.connectors_key_file.as_deref())
    }

    async fn git_repo_row(&self, project_id: Uuid, name: &str) -> Result<Loaded> {
        let row = sqlx::query(
            "SELECT url, branch, username, token_enc FROM git_repos \
             WHERE project_id = $1 AND name = $2",
        )
        .bind(project_id)
        .bind(name)
        .fetch_optional(&self.ctx.pool)
        .await?
        .ok_or_else(|| not_found(format!("repository {name} does not exist")))?;
        let sealed: Option<Vec<u8>> = row.try_get("token_enc")?;
        let auth = match sealed {
            Some(sealed) => {
                let token = connectors::decrypt(&self.git_identity()?, &sealed).map_err(|_| {
                    Error::FailedPrecondition(
                        "could not decrypt the token (did the connectors key change?): save it again"
                            .into(),
                    )
                })?;
                Some(Auth {
                    username: row.try_get("username")?,
                    token,
                })
            }
            None => None,
        };
        Ok(Loaded {
            url: row.try_get("url")?,
            branch: row.try_get("branch")?,
            auth,
        })
    }

    /// Apunta el resultado de usar el repositorio.
    async fn git_repo_result(
        &self,
        project_id: Uuid,
        name: &str,
        outcome: std::result::Result<(&str, &str), &str>,
    ) -> Result<GitRepo> {
        let (ok, error, last_commit, import_commit) = match outcome {
            Ok((remote, import)) => (true, String::new(), remote, import),
            Err(e) => (false, e.to_owned(), "", ""),
        };
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE git_repos SET \
               last_ok_at = CASE WHEN $3 THEN now() ELSE last_ok_at END, \
               last_error = $4, \
               last_commit = CASE WHEN $5 = '' THEN last_commit ELSE $5 END, \
               import_commit = CASE WHEN $6 = '' THEN import_commit ELSE $6 END \
             WHERE project_id = $1 AND name = $2 RETURNING {COLUMNS}"
        )))
        .bind(project_id)
        .bind(name)
        .bind(ok)
        .bind(error)
        .bind(last_commit)
        .bind(import_commit)
        .fetch_one(&self.ctx.pool)
        .await?;
        Ok(to_proto(&row)?)
    }

    /// Ejecuta git contra el remoto con su configuración y su tiempo máximo.
    /// El error que devuelve ya no lleva el token.
    async fn git_remote(
        &self,
        dir: &Path,
        args: &[&str],
        auth: Option<&Auth>,
    ) -> std::result::Result<git::Output, String> {
        let env = remote_env(auth, self.ctx.config.git_allow_file_urls);
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let timeout = self.ctx.config.git_remote_timeout;
        let scrub = |s: &str| auth.map_or_else(|| s.to_owned(), |a| a.scrub(s));
        let out = tokio::time::timeout(timeout, git::run_raw_env(dir, args, None, &env))
            .await
            .map_err(|_| format!("the remote did not respond in {} s", timeout.as_secs()))?
            .map_err(|e| scrub(&format!("{e:#}")))?;
        if out.status != 0 {
            let msg = scrub(&out.stderr);
            let msg = if msg.contains("Authentication failed")
                || msg.contains("could not read Username")
                || msg.contains("403")
            {
                format!("the remote rejected the credentials: {msg}")
            } else {
                msg
            };
            return Err(if msg.is_empty() {
                format!("git exited with code {}", out.status)
            } else {
                msg
            });
        }
        Ok(out)
    }

    pub async fn list_git_repos(&self, req: ListGitReposRequest) -> Result<ListGitReposResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        load(&self.ctx.pool, project_id).await?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM git_repos WHERE project_id = $1 ORDER BY name"
        )))
        .bind(project_id)
        .fetch_all(&self.ctx.pool)
        .await?;
        Ok(ListGitReposResponse {
            repos: rows.iter().map(to_proto).collect::<sqlx::Result<_>>()?,
        })
    }

    pub async fn save_git_repo(&self, req: SaveGitRepoRequest) -> Result<GitRepo> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        load(&self.ctx.pool, project_id).await?;
        let name = validate_name(&req.name)?;
        let url = validate_url(&req.url, self.ctx.config.git_allow_file_urls)?;
        let branch = validate_branch(&req.branch)?;
        let username = validate_username(&req.username)?;
        let token = req.token.trim();
        if token.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(invalid("the token is not valid"));
        }
        // token: Some(nuevo) | None con clear_token = quitarlo | None = conservarlo.
        let sealed = if token.is_empty() {
            None
        } else {
            Some((
                connectors::encrypt(&self.git_identity()?, token)?,
                token_hint(token),
            ))
        };
        let (enc, hint) = match &sealed {
            Some((e, h)) => (Some(e.as_slice()), h.as_str()),
            None => (None, ""),
        };
        // $7: cambia el token (nuevo o quitado).
        let replace_token = sealed.is_some() || req.clear_token;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO git_repos (project_id, name, url, branch, username, token_enc, token_hint) \
             VALUES ($1, $2, $3, $4, $5, $6, $8) \
             ON CONFLICT (project_id, name) DO UPDATE SET url = $3, branch = $4, username = $5, \
               token_enc = CASE WHEN $7 THEN $6 ELSE git_repos.token_enc END, \
               token_hint = CASE WHEN $7 THEN $8 ELSE git_repos.token_hint END, \
               last_error = '', updated_at = now() \
             RETURNING {COLUMNS}"
        )))
        .bind(project_id)
        .bind(&name)
        .bind(&url)
        .bind(&branch)
        .bind(&username)
        .bind(enc)
        .bind(replace_token)
        .bind(hint)
        .fetch_one(&self.ctx.pool)
        .await?;
        Ok(to_proto(&row)?)
    }

    pub async fn delete_git_repo(&self, req: GitRepoRequest) -> Result<()> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let done = sqlx::query("DELETE FROM git_repos WHERE project_id = $1 AND name = $2")
            .bind(project_id)
            .bind(req.name.trim())
            .execute(&self.ctx.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(not_found(format!("repository {} does not exist", req.name)));
        }
        Ok(())
    }

    /// `git ls-remote` de la rama (o de HEAD): llega al remoto, las
    /// credenciales valen y la rama existe.
    pub async fn test_git_repo(&self, req: GitRepoRequest) -> Result<GitRepo> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = req.name.trim().to_owned();
        let repo = self.git_repo_row(project_id, &name).await?;
        let refname = if repo.branch.is_empty() {
            "HEAD".to_owned()
        } else {
            format!("refs/heads/{}", repo.branch)
        };
        let dir = self.ctx.config.worktrees_dir.clone();
        let result = self
            .git_remote(
                &dir,
                &["ls-remote", "--exit-code", "--", &repo.url, &refname],
                repo.auth.as_ref(),
            )
            .await
            .and_then(|out| {
                let text = out.stdout_str();
                let sha = text
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                if sha.is_empty() {
                    Err(format!("the remote has no {refname}"))
                } else {
                    Ok(sha)
                }
            })
            .map_err(|e| {
                if e.starts_with("git exited with code 2") {
                    if repo.branch.is_empty() {
                        "the remote has no default branch (HEAD)".to_owned()
                    } else {
                        format!("branch {} does not exist on the remote", repo.branch)
                    }
                } else {
                    e
                }
            });
        match result {
            // Probar no cambia last_commit: ese es el de lo traído.
            Ok(_) => self.git_repo_result(project_id, &name, Ok(("", ""))).await,
            Err(e) => self.git_repo_result(project_id, &name, Err(&e)).await,
        }
    }

    /// Trae la rama del repositorio a `legacy/<nombre>/` y hace el commit.
    pub async fn sync_git_repo(&self, req: GitRepoRequest) -> Result<ImportZipResponse> {
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let name = req.name.trim().to_owned();
        let repo = self.git_repo_row(project_id, &name).await?;
        match self.sync_inner(project_id, &name, &repo).await {
            Ok((response, remote)) => {
                self.git_repo_result(project_id, &name, Ok((&remote, &response.commit)))
                    .await?;
                Ok(response)
            }
            Err(e) => {
                let msg = match &e {
                    Error::Internal(err) => {
                        let text = format!("{err:#}");
                        repo.auth.as_ref().map_or(text.clone(), |a| a.scrub(&text))
                    }
                    other => other.to_string(),
                };
                let _ = self.git_repo_result(project_id, &name, Err(&msg)).await;
                Err(match e {
                    Error::Internal(_) => {
                        Error::FailedPrecondition(format!("could not fetch {name}: {msg}"))
                    }
                    other => other,
                })
            }
        }
    }

    async fn sync_inner(
        &self,
        project_id: Uuid,
        name: &str,
        repo: &Loaded,
    ) -> Result<(ImportZipResponse, String)> {
        let staging = tempfile::Builder::new()
            .prefix(".git-import-")
            .tempdir_in(&self.ctx.config.worktrees_dir)
            .map_err(|e| Error::Internal(e.into()))?;
        let mut args = vec![
            "clone",
            "--depth",
            "1",
            "--single-branch",
            "--no-tags",
            "--quiet",
        ];
        if !repo.branch.is_empty() {
            args.extend(["--branch", repo.branch.as_str()]);
        }
        args.extend(["--", repo.url.as_str(), "src"]);
        self.git_remote(staging.path(), &args, repo.auth.as_ref())
            .await
            .map_err(Error::FailedPrecondition)?;
        let src = staging.path().join("src");
        let remote = git::run(&src, ["rev-parse", "HEAD"]).await?.stdout_str();

        let content = staging.path().join("content");
        std::fs::create_dir(&content).map_err(|e| Error::Internal(e.into()))?;
        let limits = self.ctx.config.zip;
        let (s, c) = (src.clone(), content.clone());
        let collected = tokio::task::spawn_blocking(move || zipimport::collect_dir(&s, &c, limits))
            .await
            .map_err(|e| Error::Internal(e.into()))??;

        let import_dir = format!("{LEGACY_DIR}/{name}");
        let short = &remote[..remote.len().min(12)];
        let Committed {
            project,
            main,
            commit,
            changed,
            ..
        } = self
            .commit_content(
                project_id,
                &content,
                staging.path(),
                &import_dir,
                None,
                &format!("Fetched {} @ {short} into {import_dir}", repo.url),
            )
            .await?;

        let mut step = tracker::step(
            &project_id.to_string(),
            "workspace.import",
            StepStatus::Succeeded,
            format!(
                "Fetched {} @ {short} into {import_dir} ({} files{})",
                repo.url,
                collected.file_count,
                if collected.skipped_files > 0 {
                    format!(
                        "; discarded {} from dependencies, builds and temporary files",
                        collected.skipped_files
                    )
                } else {
                    String::new()
                }
            ),
        );
        step.commit = commit.clone();
        step.details = myfactory_rpc::json::json_to_struct(&serde_json::json!({
            "source": "git",
            "url": repo.url,
            "branch": repo.branch,
            "remote_commit": remote,
            "import_name": name,
            "path": import_dir,
            "file_count": collected.file_count,
            "total_bytes": collected.total_bytes,
            "skipped_files": collected.skipped_files,
            "skipped_dirs": collected.skipped_dirs.iter().take(100).collect::<Vec<_>>(),
        }));
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        self.sync_graph(&project, &main, &commit, &changed).await;

        Ok((
            ImportZipResponse {
                commit,
                file_count: collected.file_count as i32,
                import_name: name.to_owned(),
                path: import_dir,
                module: None,
            },
            remote,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(
            validate_url(" https://github.com/org/repo/ ", false).unwrap(),
            "https://github.com/org/repo"
        );
        for bad in [
            "http://github.com/org/repo",
            "https://user:pass@github.com/org/repo",
            "https://github.com",
            "file:///tmp/repo",
            "ext::sh -c evil",
            "-uhttps://x/y",
            "https://github.com/org/re po",
        ] {
            assert!(validate_url(bad, false).is_err(), "{bad}");
        }
        assert!(validate_url("file:///tmp/repo", true).is_ok());
    }

    #[test]
    fn branches() {
        assert!(validate_branch("").is_ok());
        assert!(validate_branch("feature/x-1.2").is_ok());
        assert!(validate_branch("-x").is_err());
        assert!(validate_branch("a..b").is_err());
        assert!(validate_branch("a b").is_err());
    }

    #[test]
    fn hint_and_base64() {
        assert_eq!(token_hint("ghp_1234567890abcd"), "ghp_…abcd");
        assert_eq!(token_hint("short"), "…");
        assert_eq!(base64(b"x-access-token:abc"), "eC1hY2Nlc3MtdG9rZW46YWJj");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[test]
    fn scrub_hides_token_and_header() {
        let auth = Auth {
            username: String::new(),
            token: "ghp_secret_token_123".into(),
        };
        let header = auth.basic();
        let text = format!("fatal: ghp_secret_token_123 and {header}");
        let out = auth.scrub(&text);
        assert!(!out.contains("ghp_secret_token_123"));
        assert!(!out.contains(&header));
    }
}
