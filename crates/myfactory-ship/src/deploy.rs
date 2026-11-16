//! Despliegue del proyecto en su servidor (una EC2 con Docker Compose).
//!
//! 1. Lee los valores `DEPLOY_*` del proyecto (myfactory-memory) y descifra
//!    la clave SSH con la clave privada age. Nada de esto sale en logs.
//! 2. Empaqueta el commit actual de main: las carpetas de los módulos y
//!    `deploy/`, sin `legacy/` ni `.git`.
//! 3. Por SSH: comprueba Docker, sube el paquete a `<ruta>/releases/<release>`,
//!    ejecuta `docker compose up -d --build` y apunta `<ruta>/current` a la
//!    release nueva. Si algo falla, `current` sigue en la anterior.
//! 4. Comprueba que los contenedores siguen en marcha y que la pasarela
//!    responde, y borra las releases antiguas (se conservan 5).
//!
//! Variables de entorno de los módulos: los valores del proyecto con destino
//! `deploy`. `NOMBRE` va a todos los módulos y `<módulo>.NOMBRE` solo a ese
//! (y manda sobre la global). Van en `deploy/compose.env.yaml` (0600) dentro
//! de la release, nunca en el repositorio ni en el registro.
//!
//! Volver atrás: repite la release de un despliegue correcto que sigue en el
//! servidor (`docker compose up -d --build` en su carpeta) y mueve `current`.
//!
//! Los despliegues se registran en myfactory-tracking con su id como job_id.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, GetProjectRequest, GetSecretRequest, ListValuesRequest,
    ReleaseWorktreeRequest, WorktreeMode,
};
use myfactory_proto::tracking::v1::StepStatus;

use crate::remote::{self, Target, sh_quote};
use crate::store::{self, DeployRow};
use crate::{Ctx, tracker, worker};

/// Releases que se conservan en el servidor (para volver atrás a mano).
pub const KEEP_RELEASES: usize = 5;
/// Tamaño máximo del paquete sin comprimir.
pub const MAX_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
/// Carpetas de la raíz del repositorio que no se suben.
const SKIP_TOP: &[&str] = &[".git", "legacy"];
/// Carpetas que no se suben en ningún nivel (dependencias y builds).
const SKIP_ANY: &[&str] = &["node_modules", "target", ".venv", "__pycache__", ".next"];

/// Nombres de los valores del proyecto que usa el despliegue.
pub const HOST: &str = "DEPLOY_HOST";
pub const SSH_KEY: &str = "DEPLOY_SSH_KEY";
pub const HOST_KEY: &str = "DEPLOY_HOST_KEY";
pub const USER: &str = "DEPLOY_USER";
pub const PORT: &str = "DEPLOY_PORT";
pub const PATH: &str = "DEPLOY_PATH";

/// Destino de los valores del proyecto que son variables de entorno.
pub const ENV_DESTINATION: &str = "deploy";
/// Fichero de las variables de entorno dentro de la release.
pub const ENV_FILE: &str = "deploy/compose.env.yaml";

/// Servicios de un docker compose generado (claves de `services:` con dos
/// espacios de sangría).
pub fn services_of(compose: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in compose.lines() {
        if line.starts_with("services:") {
            inside = true;
            continue;
        }
        if inside && !line.is_empty() && !line.starts_with(' ') && !line.starts_with('#') {
            inside = false;
        }
        if inside
            && let Some(name) = line.strip_prefix("  ").and_then(|l| l.strip_suffix(':'))
            && !name.starts_with(' ')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            out.push(name.to_owned());
        }
    }
    out
}

fn valid_env_name(n: &str) -> bool {
    let mut chars = n.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Variables de entorno de cada servicio. `values` son (nombre, valor) de los
/// valores con destino `deploy`. Devuelve las variables y los avisos.
pub fn module_env(
    values: &[(String, String)],
    own: &BTreeMap<String, Vec<(String, String)>>,
    services: &[String],
) -> (BTreeMap<String, BTreeMap<String, String>>, Vec<String>) {
    let mut global = BTreeMap::new();
    let mut per_module: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut warnings = Vec::new();
    for (name, value) in values {
        if name.starts_with("DEPLOY_") {
            continue;
        }
        let (module, var) = match name.split_once('.') {
            Some((m, v)) => (Some(m), v),
            None => (None, name.as_str()),
        };
        if !valid_env_name(var) {
            warnings.push(format!(
                "{name}: el nombre de la variable no es válido (letras, números y _); no se usa."
            ));
            continue;
        }
        if value.contains('\0') {
            warnings.push(format!(
                "{name}: el valor tiene un carácter nulo; no se usa."
            ));
            continue;
        }
        match module {
            None => {
                global.insert(var.to_owned(), value.clone());
            }
            Some(m) if services.iter().any(|s| s == m) => {
                per_module
                    .entry(m.to_owned())
                    .or_default()
                    .insert(var.to_owned(), value.clone());
            }
            Some(m) => warnings.push(format!(
                "{name}: no hay un módulo desplegado que se llame {m}; no se usa."
            )),
        }
    }
    // Las variables del propio módulo mandan sobre todo lo demás.
    for (m, vars) in own {
        for (var, value) in vars {
            if !valid_env_name(var) || value.contains('\0') {
                warnings.push(format!("{m}: la variable {var} no es válida; no se usa."));
                continue;
            }
            per_module
                .entry(m.clone())
                .or_default()
                .insert(var.clone(), value.clone());
        }
    }
    let mut out = BTreeMap::new();
    for s in services.iter().filter(|s| *s != "gateway") {
        let mut env = global.clone();
        env.extend(per_module.remove(s).unwrap_or_default());
        if !env.is_empty() {
            out.insert(s.clone(), env);
        }
    }
    (out, warnings)
}

/// Fichero de Compose que añade las variables a cada servicio. Los valores
/// van como cadenas de JSON (YAML válido) y con `$` escapado como `$$`, así
/// Compose no interpreta nada.
pub fn env_yaml(env: &BTreeMap<String, BTreeMap<String, String>>) -> String {
    let q = |s: &str| serde_json::to_string(s).expect("una cadena siempre se serializa");
    let mut y = String::from(
        "# Variables de entorno de los módulos (valores del proyecto con destino deploy).\n\
         # Lo escribe myfactory-ship en cada despliegue: no lo edites.\nservices:\n",
    );
    for (service, vars) in env {
        y.push_str(&format!("  {}:\n    environment:\n", q(service)));
        for (k, v) in vars {
            y.push_str(&format!("      {}: {}\n", q(k), q(&v.replace('$', "$$"))));
        }
    }
    y
}

/// Servidor y carpeta, ya validados.
#[derive(Debug)]
pub struct Config {
    pub target: Target,
    /// Carpeta del proyecto en el servidor.
    pub path: String,
}

/// Valida los valores del proyecto. `values` tiene los valores en claro.
pub fn config(values: &BTreeMap<String, String>, project_slug: &str) -> Result<Config, String> {
    let get = |k: &str| values.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
    let host = get(HOST).ok_or(format!("falta el valor {HOST} (dirección del servidor)"))?;
    if !remote::valid_host(host) {
        return Err(format!(
            "{HOST} no es un nombre de servidor ni una IP válidos"
        ));
    }
    let key = get(SSH_KEY).ok_or(format!("falta el secreto {SSH_KEY} (clave privada de SSH)"))?;
    if !remote::valid_private_key(key) {
        return Err(format!("{SSH_KEY} no es una clave privada de SSH"));
    }
    let host_keys = remote::parse_host_keys(get(HOST_KEY).ok_or(format!(
        "falta el valor {HOST_KEY}: es la salida de ssh-keyscan {host}, para verificar el servidor"
    ))?)?;
    let user = get(USER).unwrap_or("ubuntu");
    if !remote::valid_user(user) {
        return Err(format!("{USER} no es un nombre de usuario válido"));
    }
    let port = match get(PORT) {
        None => 22,
        Some(p) => p
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or(format!("{PORT} no es un puerto válido"))?,
    };
    let path = get(PATH)
        .map(|p| p.trim_end_matches('/').to_owned())
        .unwrap_or_else(|| format!("myfactory/{project_slug}"));
    if !remote::valid_path(&path) {
        return Err(format!(
            "{PATH} no es una carpeta válida (letras, números, '.', '_', '-' y '/'; sin '..')"
        ));
    }
    Ok(Config {
        target: Target {
            host: host.to_owned(),
            port,
            user: user.to_owned(),
            key: key.to_owned(),
            host_keys,
        },
        path,
    })
}

/// Descifra un valor cifrado con age (binario o en texto ASCII).
pub fn decrypt(identity: &age::x25519::Identity, sealed: &[u8]) -> anyhow::Result<String> {
    let decryptor = age::Decryptor::new(age::armor::ArmoredReader::new(sealed))
        .context("el secreto no tiene formato age")?;
    let mut reader = decryptor
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .context("no se pudo descifrar el secreto con la clave privada de MyFactory")?;
    let mut out = Vec::new();
    reader.read_to_end(&mut out)?;
    String::from_utf8(out).context("el secreto no es texto")
}

/// Fichero que se añade al paquete sin estar en el repositorio.
pub struct Extra {
    pub path: String,
    pub content: Vec<u8>,
    pub mode: u32,
}

/// Paquete .tar.gz de lo que se despliega, más `extra`. Devuelve los bytes y
/// los avisos.
pub fn bundle(root: &Path, extra: &[Extra]) -> anyhow::Result<(Vec<u8>, Vec<String>)> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    tar.follow_symlinks(false);
    for e in extra {
        let mut header = tar::Header::new_gnu();
        header.set_size(e.content.len() as u64);
        header.set_mode(e.mode);
        header.set_mtime(chrono::Utc::now().timestamp().max(0) as u64);
        header.set_cksum();
        tar.append_data(&mut header, &e.path, &e.content[..])?;
    }
    let mut size = 0u64;
    let mut skipped_links = 0usize;
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&dir)?.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let ft = e.file_type()?;
            let path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if (rel.is_empty() && SKIP_TOP.contains(&name.as_str()))
                || SKIP_ANY.contains(&name.as_str())
                || extra.iter().any(|x| x.path == path)
            {
                continue;
            }
            if ft.is_symlink() {
                skipped_links += 1;
            } else if ft.is_dir() {
                stack.push((e.path(), path));
            } else if ft.is_file() {
                size += e.metadata()?.len();
                if size > MAX_BUNDLE_BYTES {
                    anyhow::bail!(
                        "lo que se despliega supera {} MiB",
                        MAX_BUNDLE_BYTES / 1024 / 1024
                    );
                }
                tar.append_path_with_name(e.path(), &path)
                    .with_context(|| format!("no se pudo empaquetar {path}"))?;
            }
        }
    }
    let mut warnings = Vec::new();
    if skipped_links > 0 {
        warnings.push(format!(
            "No se suben los enlaces simbólicos del repositorio ({skipped_links})."
        ));
    }
    Ok((tar.into_inner()?.finish()?, warnings))
}

/// Órdenes remotas. Las rutas y los nombres ya están validados; además van
/// entre comillas simples.
pub mod script {
    use super::{KEEP_RELEASES, sh_quote};

    pub fn check() -> String {
        "set -eu; command -v docker >/dev/null 2>&1 || { echo 'Docker no está instalado' >&2; exit 3; }; \
         docker compose version"
            .into()
    }

    pub fn upload(base: &str, release: &str) -> String {
        let dir = format!("{base}/releases/{release}");
        format!(
            "set -eu; rm -rf {tmp}; mkdir -p {tmp}; tar -xzf - -C {tmp}; rm -rf {dir}; mv {tmp} {dir}; echo subido",
            tmp = sh_quote(&format!("{dir}.tmp")),
            dir = sh_quote(&dir),
        )
    }

    /// Ficheros de Compose de la release: el generado y, si está, el de las
    /// variables de entorno.
    const FILES: &str = "f='-f deploy/compose.yaml'; [ -f deploy/compose.env.yaml ] && f=\"$f -f deploy/compose.env.yaml\"";

    /// Comprueba que la release sigue en el servidor (volver atrás).
    pub fn exists(base: &str, release: &str) -> String {
        format!(
            "test -f {}/deploy/compose.yaml && echo existe",
            sh_quote(&format!("{base}/releases/{release}"))
        )
    }

    pub fn up(base: &str, release: &str, project: &str) -> String {
        format!(
            "set -eu; cd {dir}; {FILES}; docker compose -p {project} $f up -d --build --remove-orphans 2>&1; \
             ln -sfn {target} {current}",
            dir = sh_quote(&format!("{base}/releases/{release}")),
            project = sh_quote(project),
            target = sh_quote(&format!("releases/{release}")),
            current = sh_quote(&format!("{base}/current")),
        )
    }

    pub fn status(base: &str, release: &str, project: &str) -> String {
        format!(
            "cd {dir}; {FILES}; docker compose -p {project} $f ps --all --format json",
            dir = sh_quote(&format!("{base}/releases/{release}")),
            project = sh_quote(project),
        )
    }

    /// Código HTTP de la pasarela, con curl o con wget.
    pub fn gateway() -> String {
        "if command -v curl >/dev/null 2>&1; then curl -s -o /dev/null -w '%{http_code}' --max-time 10 http://127.0.0.1:8080/; \
         else wget -S -q -O /dev/null -T 10 http://127.0.0.1:8080/ 2>&1 | awk '/HTTP\\//{c=$2} END{print c}'; fi"
            .into()
    }

    pub fn prune(base: &str) -> String {
        format!(
            "cd {releases} && ls -1t | grep -v '\\.tmp$' | tail -n +{keep} | while read -r r; do rm -rf -- \"$r\"; done; echo ok",
            releases = sh_quote(&format!("{base}/releases")),
            keep = KEEP_RELEASES + 1,
        )
    }
}

/// Estado de cada servicio según `docker compose ps --format json` (un
/// array o un objeto por línea, según la versión).
pub fn parse_ps(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut push = |v: &serde_json::Value| {
        if let (Some(s), Some(st)) = (v["Service"].as_str(), v["State"].as_str()) {
            out.insert(s.to_owned(), st.to_owned());
        }
    };
    let trimmed = text.trim();
    if let Ok(serde_json::Value::Array(items)) = serde_json::from_str(trimmed) {
        items.iter().for_each(&mut push);
    } else {
        for line in trimmed.lines() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
                push(&v);
            }
        }
    }
    out
}

/// Nombre de la release: ordenable y con el commit.
pub fn release_name(commit: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    format!(
        "{}-{}",
        now.format("%Y%m%d%H%M%S"),
        &commit[..commit.len().min(12)]
    )
}

// --- Trabajador ------------------------------------------------------------------

pub async fn run(ctx: Arc<Ctx>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    loop {
        match store::claim_deploy(&ctx.pool).await {
            Ok(Some(job)) => {
                process(&ctx, job).await;
                continue;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "no se pudo leer la cola de despliegues"),
        }
        tokio::select! {
            _ = ctx.wake_deploy.notified() => {}
            _ = tokio::time::sleep(ctx.config.poll_interval) => {}
            _ = shutdown.changed() => return,
        }
    }
}

/// Lo que va pasando, para el registro del despliegue.
#[derive(Default)]
struct Log {
    text: String,
    warnings: Vec<String>,
    /// Nombres de las variables de entorno por módulo.
    env: BTreeMap<String, Vec<String>>,
}

impl Log {
    fn add(&mut self, label: &str, out: &str) {
        self.text
            .push_str(&format!("$ {label}\n{}\n", out.trim_end()));
    }
}

async fn process(ctx: &Arc<Ctx>, job: DeployRow) {
    let (project, id) = (job.project_id.to_string(), job.id.to_string());
    tracker::record_best_effort(
        &ctx.tracker,
        tracker::step(
            &project,
            &id,
            "deploy.start",
            StepStatus::Started,
            "Despliegue empezado",
        ),
    )
    .await;
    let mut log = Log::default();
    let result = execute(ctx, &job, &mut log).await;
    let (ok, error, message, commit) = match &result {
        Ok((host, commit)) => (
            true,
            String::new(),
            format!(
                "Desplegado en {host} (commit {})",
                &commit[..commit.len().min(8)]
            ),
            commit.clone(),
        ),
        Err(e) => {
            let e = format!("{e:#}");
            (
                false,
                e.clone(),
                format!("Despliegue fallido: {e}"),
                String::new(),
            )
        }
    };
    if let Err(e) = store::finish_deploy(
        &ctx.pool,
        job.id,
        ok,
        &error,
        &log.text,
        &log.warnings,
        &log.env,
    )
    .await
    {
        tracing::error!(error = %e, "no se pudo guardar el despliegue");
    }
    let mut step = tracker::step(
        &project,
        &id,
        "deploy.finish",
        if ok {
            StepStatus::Succeeded
        } else {
            StepStatus::Failed
        },
        message,
    );
    step.commit = commit;
    tracker::record_best_effort(&ctx.tracker, step).await;
}

async fn progress(ctx: &Ctx, job: &DeployRow, message: impl Into<String>) {
    tracker::record_best_effort(
        &ctx.tracker,
        tracker::step(
            &job.project_id.to_string(),
            &job.id.to_string(),
            "deploy.progress",
            StepStatus::Progress,
            message,
        ),
    )
    .await;
}

/// Las variables de cada módulo, por su nombre, en claro.
async fn module_values(
    ctx: &Ctx,
    project: &str,
) -> anyhow::Result<BTreeMap<String, Vec<(String, String)>>> {
    let modules = ctx
        .memory
        .modules
        .clone()
        .list_modules(myfactory_proto::memory::v1::ListModulesRequest {
            project_id: project.to_owned(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
        .into_inner()
        .modules;
    let mut out = BTreeMap::new();
    for m in modules {
        let (_, env) = values(ctx, project, &m.id).await?;
        if !env.is_empty() {
            out.insert(m.name, env);
        }
    }
    Ok(out)
}

/// Valores del proyecto en claro: los `DEPLOY_*` y las variables de entorno
/// (destino `deploy`). Los secretos se descifran aquí.
async fn values(
    ctx: &Ctx,
    project: &str,
    module_id: &str,
) -> anyhow::Result<(BTreeMap<String, String>, Vec<(String, String)>)> {
    let list = ctx
        .memory
        .values
        .clone()
        .list_values(ListValuesRequest {
            project_id: project.to_owned(),
            module_id: module_id.to_owned(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
        .into_inner()
        .values;
    let mut deploy = BTreeMap::new();
    let mut env = Vec::new();
    for v in list {
        // Los DEPLOY_* son del proyecto; las variables de un módulo van todas
        // a su entorno.
        let is_deploy = module_id.is_empty() && v.name.starts_with("DEPLOY_");
        if !is_deploy && module_id.is_empty() && v.destination.trim() != ENV_DESTINATION {
            continue;
        }
        if v.name == SSH_KEY && !v.is_secret {
            anyhow::bail!("{SSH_KEY} debe guardarse como secreto (Settings → Valores)");
        }
        let value = if v.is_secret {
            let identity = ctx.identity.as_ref().context(
                "myfactory-ship no tiene la clave privada age (AGE_PRIVATE_KEY_FILE): no puede descifrar los secretos",
            )?;
            let sealed = ctx
                .memory
                .values
                .clone()
                .get_secret(GetSecretRequest {
                    module_id: module_id.to_owned(),
                    project_id: project.to_owned(),
                    name: v.name.clone(),
                    requested_by: tracker::SERVICE.to_owned(),
                })
                .await
                .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
                .into_inner()
                .ciphertext;
            decrypt(identity, &sealed).with_context(|| format!("secreto {}", v.name))?
        } else {
            v.plain_value.unwrap_or_default()
        };
        if is_deploy {
            deploy.insert(v.name, value);
        } else {
            env.push((v.name, value));
        }
    }
    Ok((deploy, env))
}

/// Despliega (o vuelve a una release anterior). Devuelve el servidor y el commit.
async fn execute(
    ctx: &Arc<Ctx>,
    job: &DeployRow,
    log: &mut Log,
) -> anyhow::Result<(String, String)> {
    let project = job.project_id.to_string();
    let p = ctx
        .memory
        .projects
        .clone()
        .get_project(GetProjectRequest {
            project_id: project.clone(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
        .into_inner();
    let slug = worker::slug(&p.name);
    let (deploy_values, env_values) = values(ctx, &project, "").await?;
    let module_values = module_values(ctx, &project).await?;
    let cfg = config(&deploy_values, &slug).map_err(|e| anyhow::anyhow!(e))?;
    drop(deploy_values);
    let target = &cfg.target;

    let remote = &ctx.remote;
    let short = Duration::from_secs(60);
    // Toda orden remota: un fallo de la conexión se explica aparte.
    let run = |script: String, stdin: Option<Vec<u8>>, timeout: Duration| async move {
        let out = remote.run(target, &script, stdin, timeout).await?;
        if out.ssh_error {
            anyhow::bail!(remote::explain_ssh_error(&out.text, target));
        }
        Ok::<_, anyhow::Error>(out)
    };

    // Release que se arranca: una nueva con el commit actual, o la de un
    // despliegue anterior.
    let (release, commit, has_gateway) = match job.rollback_of {
        Some(previous) => {
            drop(env_values);
            let prev = store::get_deploy(&ctx.pool, previous)
                .await?
                .context("el despliegue al que volver ya no existe")?;
            log.env = prev.env.clone();
            store::set_deploy_target(&ctx.pool, job.id, &target.host, &prev.commit, &prev.release)
                .await?;
            progress(
                ctx,
                job,
                format!(
                    "Volviendo a la release {} en {}@{}",
                    prev.release, target.user, target.host
                ),
            )
            .await;
            let out = run(script::exists(&cfg.path, &prev.release), None, short).await?;
            log.add(
                &format!("comprobar {}/releases/{}", cfg.path, prev.release),
                &out.text,
            );
            if !out.ok {
                anyhow::bail!(
                    "la release {} ya no está en el servidor (se conservan las {KEEP_RELEASES} últimas)",
                    prev.release
                );
            }
            // La pasarela: el compose de esa release es el que manda; se mira
            // con el estado de los contenedores.
            (prev.release, prev.commit, None)
        }
        None => {
            let release = release_name(&p.head_commit, chrono::Utc::now());
            store::set_deploy_target(&ctx.pool, job.id, &target.host, &p.head_commit, &release)
                .await?;
            let (bundle, has_gateway) = pack(
                ctx,
                job,
                &project,
                &p.head_commit,
                &env_values,
                &module_values,
                log,
            )
            .await?;
            drop(env_values);
            progress(
                ctx,
                job,
                format!("Conectando con {}@{}", target.user, target.host),
            )
            .await;
            let out = run(script::check(), None, short).await?;
            log.add("docker compose version", &out.text);
            if !out.ok {
                anyhow::bail!(
                    "el servidor no tiene Docker con el plugin compose, o {} no puede usarlo: {}",
                    target.user,
                    out.text.trim()
                );
            }
            progress(
                ctx,
                job,
                format!(
                    "Subiendo la release {release} ({} KiB)",
                    bundle.len() / 1024
                ),
            )
            .await;
            let out = run(
                script::upload(&cfg.path, &release),
                Some(bundle),
                ctx.config.upload_timeout,
            )
            .await?;
            log.add(
                &format!("subir a {}/releases/{release}", cfg.path),
                &out.text,
            );
            if !out.ok {
                anyhow::bail!("no se pudo subir la release: {}", out.text.trim());
            }
            (release, p.head_commit.clone(), Some(has_gateway))
        }
    };

    progress(ctx, job, "Construyendo y arrancando los contenedores").await;
    let out = run(
        script::up(&cfg.path, &release, &slug),
        None,
        ctx.config.up_timeout,
    )
    .await?;
    log.add("docker compose up -d --build", &out.text);
    if !out.ok {
        anyhow::bail!(
            "docker compose up falló; la release anterior sigue activa. Revisa el registro del despliegue"
        );
    }

    // Los contenedores deben seguir en marcha un rato después de arrancar.
    progress(ctx, job, "Comprobando los contenedores").await;
    let mut states = BTreeMap::new();
    for attempt in 0..ctx.config.status_checks {
        tokio::time::sleep(ctx.config.status_interval).await;
        let out = run(script::status(&cfg.path, &release, &slug), None, short).await?;
        states = parse_ps(&out.text);
        if attempt + 1 == ctx.config.status_checks {
            log.add("docker compose ps", &out.text);
        }
        if !states.is_empty() && states.values().all(|s| s == "running") {
            break;
        }
    }
    let down: Vec<String> = states
        .iter()
        .filter(|(_, s)| *s != "running")
        .map(|(n, s)| format!("{n} ({s})"))
        .collect();
    if states.is_empty() {
        anyhow::bail!("no se pudo leer el estado de los contenedores");
    }
    if !down.is_empty() {
        anyhow::bail!("contenedores que no siguen en marcha: {}", down.join(", "));
    }

    if has_gateway.unwrap_or_else(|| states.contains_key("gateway")) {
        let out = run(script::gateway(), None, short).await?;
        let code: u16 = out.text.trim().parse().unwrap_or(0);
        log.add("pasarela http://127.0.0.1:8080/", &out.text);
        if code == 0 || code >= 500 {
            log.warnings.push(format!(
                "La pasarela no responde bien en el servidor (HTTP {}). Revisa los módulos que publica.",
                if code == 0 {
                    "sin respuesta".to_owned()
                } else {
                    code.to_string()
                }
            ));
        }
        log.warnings.push(format!(
            "La aplicación queda en el puerto 8080 de {}: ábrelo en el security group de la EC2.",
            target.host
        ));
    }

    if job.rollback_of.is_none() {
        let out = run(script::prune(&cfg.path), None, short).await?;
        if !out.ok {
            log.warnings
                .push("No se pudieron borrar las releases antiguas del servidor.".into());
        }
    }
    Ok((target.host.clone(), commit))
}

/// Empaqueta `commit` (desde un worktree de lectura) con el fichero de las
/// variables de entorno. Devuelve el paquete y si hay pasarela.
async fn pack(
    ctx: &Ctx,
    job: &DeployRow,
    project: &str,
    commit: &str,
    env_values: &[(String, String)],
    module_values: &BTreeMap<String, Vec<(String, String)>>,
    log: &mut Log,
) -> anyhow::Result<(Vec<u8>, bool)> {
    let wt = ctx
        .memory
        .workspace
        .clone()
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: project.to_owned(),
            mode: WorktreeMode::Read as i32,
            base_commit: commit.to_owned(),
            holder: tracker::SERVICE.to_owned(),
            job_id: job.id.to_string(),
            ttl_seconds: 600,
        })
        .await
        .map_err(|s| anyhow::anyhow!("no se pudo pedir el worktree: {}", s.message()))?
        .into_inner();
    let root = std::path::PathBuf::from(&wt.path);
    let compose = std::fs::read_to_string(root.join("deploy/compose.yaml")).ok();
    let packed = match &compose {
        None => None,
        Some(compose) => {
            let (env, warnings) = module_env(env_values, module_values, &services_of(compose));
            log.warnings.extend(warnings);
            log.env = env
                .iter()
                .map(|(m, vars)| (m.clone(), vars.keys().cloned().collect()))
                .collect();
            let extra: Vec<Extra> = if env.is_empty() {
                Vec::new()
            } else {
                vec![Extra {
                    path: ENV_FILE.into(),
                    content: env_yaml(&env).into_bytes(),
                    mode: 0o600,
                }]
            };
            let root = root.clone();
            Some(tokio::task::spawn_blocking(move || bundle(&root, &extra)).await)
        }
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
    let compose = compose.context(
        "main no tiene deploy/compose.yaml: genera primero los ficheros de despliegue (Ship → Generar)",
    )?;
    let (bytes, warnings) = packed
        .expect("hay compose")
        .context("la tarea de empaquetado falló")??;
    log.warnings.extend(warnings);
    Ok((bytes, compose.lines().any(|l| l == "  gateway:")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----";

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn config_from_values() {
        let c = config(
            &values(&[
                (HOST, "1.2.3.4"),
                (SSH_KEY, KEY),
                (HOST_KEY, "1.2.3.4 ssh-ed25519 AAAAC3Nz"),
            ]),
            "tienda",
        )
        .unwrap();
        assert_eq!(
            (c.target.user.as_str(), c.target.port, c.path.as_str()),
            ("ubuntu", 22, "myfactory/tienda")
        );
        let c = config(
            &values(&[
                (HOST, "app.example.com"),
                (SSH_KEY, KEY),
                (HOST_KEY, "ssh-ed25519 AAAAC3Nz"),
                (USER, "ec2-user"),
                (PORT, "2222"),
                (PATH, "/srv/tienda/"),
            ]),
            "tienda",
        )
        .unwrap();
        assert_eq!((c.target.port, c.path.as_str()), (2222, "/srv/tienda"));

        let base = [
            (HOST, "1.2.3.4"),
            (SSH_KEY, KEY),
            (HOST_KEY, "ssh-ed25519 AAAA"),
        ];
        for (k, bad, msg) in [
            (HOST, "-oProxyCommand=x", "DEPLOY_HOST"),
            (SSH_KEY, "no", "DEPLOY_SSH_KEY"),
            (HOST_KEY, "basura", "DEPLOY_HOST_KEY"),
            (USER, "root;id", "DEPLOY_USER"),
            (PORT, "0", "DEPLOY_PORT"),
            (PATH, "../etc", "DEPLOY_PATH"),
        ] {
            let mut v = values(&base);
            v.insert(k.into(), bad.into());
            let e = config(&v, "p").unwrap_err();
            assert!(e.contains(msg), "{k}: {e}");
        }
        let e = config(&values(&[(HOST, "1.2.3.4")]), "p").unwrap_err();
        assert!(e.contains("DEPLOY_SSH_KEY"), "{e}");
        let e = config(&values(&[(HOST, "1.2.3.4"), (SSH_KEY, KEY)]), "p").unwrap_err();
        assert!(e.contains("ssh-keyscan 1.2.3.4"), "{e}");
    }

    #[test]
    fn decrypts_binary_and_armored() {
        use std::io::Write;
        let id = age::x25519::Identity::generate();
        let sealed = age::encrypt(&id.to_public(), b"clave").unwrap();
        assert_eq!(decrypt(&id, &sealed).unwrap(), "clave");

        let mut armored = Vec::new();
        {
            let w = age::armor::ArmoredWriter::wrap_output(
                &mut armored,
                age::armor::Format::AsciiArmor,
            )
            .unwrap();
            let enc = age::Encryptor::with_recipients(std::iter::once(
                &id.to_public() as &dyn age::Recipient
            ))
            .unwrap();
            let mut s = enc.wrap_output(w).unwrap();
            s.write_all(b"armada").unwrap();
            s.finish().unwrap().finish().unwrap();
        }
        assert_eq!(decrypt(&id, &armored).unwrap(), "armada");
        assert!(decrypt(&age::x25519::Identity::generate(), &sealed).is_err());
    }

    #[test]
    fn bundle_skips_legacy_git_and_dependencies() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        };
        w("web/package.json");
        w("web/node_modules/a/index.js");
        w("legacy/tienda/a.js");
        w("deploy/compose.yaml");
        w(".git");
        std::os::unix::fs::symlink("/etc/passwd", d.path().join("web/enlace")).unwrap();
        let extra = [Extra {
            path: ENV_FILE.into(),
            content: b"services: {}\n".to_vec(),
            mode: 0o600,
        }];
        let (bytes, warnings) = bundle(d.path(), &extra).unwrap();
        let mut names: Vec<(String, u32)> =
            tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..]))
                .entries()
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    (
                        e.path().unwrap().to_string_lossy().into_owned(),
                        e.header().mode().unwrap() & 0o777,
                    )
                })
                .collect();
        names.sort();
        let paths: Vec<&str> = names.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                "deploy/compose.env.yaml",
                "deploy/compose.yaml",
                "web/package.json"
            ]
        );
        assert_eq!(names[0].1, 0o600, "las variables solo las lee su dueño");
        assert!(warnings[0].contains("enlaces simbólicos"));
    }

    #[test]
    fn scripts_quote_everything() {
        assert_eq!(
            script::upload("myfactory/tienda", "20261114-abc"),
            "set -eu; rm -rf 'myfactory/tienda/releases/20261114-abc.tmp'; mkdir -p 'myfactory/tienda/releases/20261114-abc.tmp'; \
             tar -xzf - -C 'myfactory/tienda/releases/20261114-abc.tmp'; rm -rf 'myfactory/tienda/releases/20261114-abc'; \
             mv 'myfactory/tienda/releases/20261114-abc.tmp' 'myfactory/tienda/releases/20261114-abc'; echo subido"
        );
        let up = script::up("/srv/t", "r1", "tienda");
        assert!(up.contains("cd '/srv/t/releases/r1'; f='-f deploy/compose.yaml'; [ -f deploy/compose.env.yaml ] && f=\"$f -f deploy/compose.env.yaml\"; docker compose -p 'tienda' $f up -d --build"), "{up}");
        assert!(up.ends_with("ln -sfn 'releases/r1' '/srv/t/current'"));
        assert!(script::prune("p").contains("tail -n +6"));
    }

    #[test]
    fn services_of_generated_compose() {
        let compose = "# x\nname: \"t\"\n\nservices:\n  web:\n    build:\n      context: \"../web\"\n  api:\n    expose:\n      - \"3000\"\n  gateway:\n    image: x\n";
        assert_eq!(services_of(compose), ["web", "api", "gateway"]);
        assert!(services_of("name: x\n").is_empty());
    }

    #[test]
    fn env_per_module() {
        let services: Vec<String> = ["web", "api", "gateway"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let values: Vec<(String, String)> = [
            ("LOG_LEVEL", "info"),
            ("api.DATABASE_URL", "postgres://u:p$x@db/app"),
            ("api.LOG_LEVEL", "debug"),
            ("otro.X", "1"),
            ("api.mal-nombre", "1"),
            ("DEPLOY_HOST", "1.2.3.4"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let (env, warnings) = module_env(&values, &BTreeMap::new(), &services);
        assert_eq!(
            env.keys().collect::<Vec<_>>(),
            ["api", "web"],
            "la pasarela no recibe variables"
        );
        assert_eq!(env["web"]["LOG_LEVEL"], "info");
        assert_eq!(env["api"]["LOG_LEVEL"], "debug", "la del módulo manda");
        assert_eq!(env["api"]["DATABASE_URL"], "postgres://u:p$x@db/app");
        // Las variables del propio módulo mandan sobre las compartidas.
        let own = BTreeMap::from([(
            "web".to_string(),
            vec![("LOG_LEVEL".to_string(), "warn".to_string())],
        )]);
        let (env2, _) = module_env(&values, &own, &services);
        assert_eq!(env2["web"]["LOG_LEVEL"], "warn");
        assert_eq!(env2["api"]["LOG_LEVEL"], "debug");
        assert!(!env["api"].contains_key("DEPLOY_HOST"));
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("otro")));

        let y = env_yaml(&env);
        assert!(
            y.contains("      \"DATABASE_URL\": \"postgres://u:p$$x@db/app\"\n"),
            "{y}"
        );
        assert!(y.starts_with("# Variables"));
    }

    #[test]
    fn env_yaml_survives_any_value() {
        let mut env = BTreeMap::new();
        env.insert(
            "api".to_string(),
            BTreeMap::from([(
                "RARO".to_string(),
                "a\"b'c\nd: e # f ${HOME} \\".to_string(),
            )]),
        );
        let y = env_yaml(&env);
        let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&y).unwrap();
        // Compose convierte $$ en $: el valor llega tal cual.
        assert_eq!(
            v["services"]["api"]["environment"]["RARO"]
                .as_str()
                .unwrap()
                .replace("$$", "$"),
            "a\"b'c\nd: e # f ${HOME} \\"
        );
    }

    #[test]
    fn compose_ps_formats() {
        let ndjson = "{\"Service\":\"web\",\"State\":\"running\"}\n{\"Service\":\"api\",\"State\":\"restarting\"}\n";
        let s = parse_ps(ndjson);
        assert_eq!(s["web"], "running");
        assert_eq!(s["api"], "restarting");
        let array = "[{\"Service\":\"web\",\"State\":\"running\"}]";
        assert_eq!(parse_ps(array).len(), 1);
        assert!(parse_ps("error").is_empty());
    }

    #[test]
    fn releases_sort_by_name() {
        let t = chrono::DateTime::parse_from_rfc3339("2026-11-14T10:20:30Z")
            .unwrap()
            .to_utc();
        assert_eq!(
            release_name("0123456789abcdef", t),
            "20261114102030-0123456789ab"
        );
    }
}
