//! Vista previa de los módulos frontend.
//!
//! 1. Copia la carpeta del módulo del commit actual de main en
//!    `sandbox/<proyecto>/preview/<módulo>/` (se conservan las dependencias).
//! 2. Instala las dependencias con la red de salida (solo si cambiaron sus
//!    manifiestos) y ejecuta `npm run build` sin red, en el sandbox.
//! 3. Copia `dist/` en `previews/<proyecto>/<módulo>/`, que sirve el NGINX de
//!    la fábrica en `http://<módulo>.<proyecto>.localhost` (en la raíz, así el
//!    enrutado del frontend funciona sin tocarlo). Solo ficheros estáticos:
//!    no hay backend detrás.
//!
//! El estado de cada módulo se guarda en `previews/.state/<módulo_id>.json`
//! (NGINX no sirve carpetas que empiezan por punto).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use myfactory_proto::memory::v1::{
    AcquireWorktreeRequest, GetModuleRequest, GetProjectRequest, ModuleKind,
    ReleaseWorktreeRequest, WorktreeMode,
};
use myfactory_proto::tracking::v1::StepStatus;
use myfactory_proto::validation::v1::{Preview, PreviewStatus};
use myfactory_sandbox::{Ecosystem, SANDBOX_DIR, WORKDIR};
use serde::{Deserialize, Serialize};
use tonic::Status;

use crate::{Context, tracker};

/// Carpeta de estado dentro de `previews/`.
const STATE_DIR: &str = ".state";

/// Vistas previas: carpeta servida y las que se están compilando.
pub struct Previews {
    /// `previews/` del volumen de workspaces.
    pub root: PathBuf,
    building: Mutex<HashSet<String>>,
}

impl Previews {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            building: Mutex::new(HashSet::new()),
        }
    }

    fn state_path(&self, module_id: &str) -> PathBuf {
        self.root.join(STATE_DIR).join(format!("{module_id}.json"))
    }

    pub fn load(&self, module_id: &str) -> Option<State> {
        let data = std::fs::read(self.state_path(module_id)).ok()?;
        serde_json::from_slice(&data).ok()
    }

    fn save(&self, s: &State) {
        let path = self.state_path(&s.module_id);
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(path.parent().unwrap_or(&self.root))?;
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
            std::fs::rename(tmp, &path)
        };
        if let Err(e) = write() {
            tracing::warn!(error = %e, module = %s.module_id, "no se pudo guardar el estado de la vista previa");
        }
    }

    /// Al arrancar: las que se estaban compilando quedan con error.
    pub fn fail_interrupted(&self) {
        let Ok(entries) = std::fs::read_dir(self.root.join(STATE_DIR)) else {
            return;
        };
        for e in entries.flatten() {
            let Ok(data) = std::fs::read(e.path()) else {
                continue;
            };
            let Ok(mut s) = serde_json::from_slice::<State>(&data) else {
                continue;
            };
            if s.status == "building" {
                s.status = "failed".into();
                s.error = "Se interrumpió al reiniciarse myfactory-validation".into();
                s.finished_at = now();
                self.save(&s);
            }
        }
    }
}

/// Estado guardado de la vista previa de un módulo.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub module_id: String,
    /// building, ready o failed.
    pub status: String,
    pub host: String,
    pub commit: String,
    pub error: String,
    pub output: String,
    /// Milisegundos desde 1970.
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

fn now() -> Option<i64> {
    Some(Utc::now().timestamp_millis())
}

fn ts(ms: Option<i64>) -> Option<prost_types::Timestamp> {
    ms.map(|ms| prost_types::Timestamp {
        seconds: ms.div_euclid(1000),
        nanos: (ms.rem_euclid(1000) * 1_000_000) as i32,
    })
}

impl State {
    pub fn to_proto(&self) -> Preview {
        let status = match self.status.as_str() {
            "building" => PreviewStatus::Building,
            "ready" => PreviewStatus::Ready,
            "failed" => PreviewStatus::Failed,
            _ => PreviewStatus::None,
        };
        Preview {
            module_id: self.module_id.clone(),
            status: status as i32,
            host: self.host.clone(),
            commit: self.commit.clone(),
            error: self.error.clone(),
            output: self.output.clone(),
            started_at: ts(self.started_at),
            finished_at: ts(self.finished_at),
        }
    }
}

/// Nombre del proyecto en minúsculas, con guiones (igual que Ship): la
/// segunda parte del host.
pub fn slug(name: &str) -> String {
    let s = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let s: String = s.chars().take(40).collect();
    let s = s.trim_matches('-');
    if s.is_empty() {
        "proyecto".into()
    } else {
        s.to_owned()
    }
}

/// Un nombre que sirve de etiqueta de DNS (y de carpeta): `[a-z0-9-]`, sin
/// guion al principio ni al final.
pub fn valid_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Lo que se compila: el módulo y dónde va.
struct Target {
    project_id: String,
    module_id: String,
    name: String,
    slug: String,
}

fn memory_err(s: Status) -> Status {
    match s.code() {
        tonic::Code::NotFound | tonic::Code::InvalidArgument => s,
        _ => Status::unavailable("myfactory-memory no responde"),
    }
}

async fn target(ctx: &Context, module_id: &str) -> Result<Target, Status> {
    let m = ctx
        .memory
        .modules
        .clone()
        .get_module(GetModuleRequest {
            module_id: module_id.to_owned(),
        })
        .await
        .map_err(memory_err)?
        .into_inner();
    if ModuleKind::try_from(m.kind) != Ok(ModuleKind::Frontend) {
        return Err(Status::failed_precondition(
            "solo los módulos frontend tienen vista previa",
        ));
    }
    if !valid_label(&m.name) {
        return Err(Status::failed_precondition(format!(
            "el nombre del módulo ({}) no sirve como nombre de host: solo minúsculas, números y guiones",
            m.name
        )));
    }
    let p = ctx
        .memory
        .projects
        .clone()
        .get_project(GetProjectRequest {
            project_id: m.project_id.clone(),
        })
        .await
        .map_err(memory_err)?
        .into_inner();
    Ok(Target {
        project_id: m.project_id,
        module_id: m.id,
        name: m.name,
        slug: slug(&p.name),
    })
}

fn host(t: &Target) -> String {
    format!("{}.{}", t.name, t.slug)
}

/// La vista previa de un módulo (sin compilar: `NONE`).
pub async fn get(ctx: &Context, module_id: &str) -> Result<Preview, Status> {
    let t = target(ctx, module_id).await?;
    let mut s = ctx.previews.load(&t.module_id).unwrap_or_else(|| State {
        module_id: t.module_id.clone(),
        ..Default::default()
    });
    // El host de ahora (el proyecto o el módulo pueden haber cambiado de nombre).
    s.host = host(&t);
    Ok(s.to_proto())
}

/// Empieza a compilarla, o devuelve la que se está compilando.
pub async fn start(ctx: &Arc<Context>, module_id: &str) -> Result<Preview, Status> {
    let t = target(ctx, module_id).await?;
    let started = ctx
        .previews
        .building
        .lock()
        .expect("mutex sano")
        .insert(t.module_id.clone());
    if !started {
        return get(ctx, module_id).await;
    }
    let state = State {
        module_id: t.module_id.clone(),
        status: "building".into(),
        host: host(&t),
        started_at: now(),
        ..Default::default()
    };
    ctx.previews.save(&state);
    ctx.tracker
        .step(
            &t.project_id,
            &t.module_id,
            &t.module_id,
            "preview.start",
            StepStatus::Started,
            format!("Vista previa de {}: compilando", t.name),
        )
        .await;
    let proto = state.to_proto();
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let mut state = state;
        match build(&ctx, &t).await {
            Ok(commit) => {
                state.status = "ready".into();
                state.commit = commit;
            }
            Err((error, output)) => {
                state.status = "failed".into();
                state.error = error;
                state.output = output;
            }
        }
        state.finished_at = now();
        ctx.previews.save(&state);
        ctx.previews
            .building
            .lock()
            .expect("mutex sano")
            .remove(&t.module_id);
        let (status, message) = if state.status == "ready" {
            (
                StepStatus::Succeeded,
                format!("Vista previa de {} lista", t.name),
            )
        } else {
            (
                StepStatus::Failed,
                format!("Vista previa de {}: {}", t.name, state.error),
            )
        };
        ctx.tracker
            .step(
                &t.project_id,
                &t.module_id,
                &t.module_id,
                "preview.done",
                status,
                message,
            )
            .await;
    });
    Ok(proto)
}

type Failure = (String, String);

fn fail(msg: impl Into<String>) -> Failure {
    (msg.into(), String::new())
}

/// Compila y publica. Devuelve el commit compilado.
async fn build(ctx: &Context, t: &Target) -> Result<String, Failure> {
    // 1. La carpeta del módulo en el commit actual de main.
    let wt = ctx
        .memory
        .workspace
        .clone()
        .acquire_worktree(AcquireWorktreeRequest {
            project_id: t.project_id.clone(),
            mode: WorktreeMode::Read as i32,
            base_commit: String::new(),
            holder: tracker::SERVICE.to_owned(),
            job_id: t.module_id.clone(),
            ttl_seconds: 600,
        })
        .await
        .map_err(|s| fail(format!("myfactory-memory: {}", s.message())))?
        .into_inner();
    let src = PathBuf::from(&wt.path).join(&t.name);
    let scratch = ctx.sandbox.root.join(&t.project_id).join("preview");
    let dst = scratch.join(&t.name);
    let copied = {
        let (src, dst) = (src.clone(), dst.clone());
        tokio::task::spawn_blocking(move || {
            if !src.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "la carpeta del módulo no está en main",
                ));
            }
            myfactory_sandbox::mirror(&src, &dst)
        })
        .await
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
    match copied {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(fail(format!("no se pudo copiar el módulo: {e}"))),
        Err(e) => return Err(fail(format!("no se pudo copiar el módulo: {e}"))),
    }
    if myfactory_sandbox::manifest_of(&dst) != Some(Ecosystem::Node) {
        return Err(fail(
            "no tiene package.json: solo hay vista previa de frontends de Node",
        ));
    }

    // 2. Dependencias (con red) y build (sin red).
    let eco = Ecosystem::Node;
    let subpath = format!("{SANDBOX_DIR}/{}/preview", t.project_id);
    let workdir = format!("{WORKDIR}/{}", t.name);
    let runner = &ctx.runner;
    let timeout = ctx.sandbox.build_timeout;
    if let Some((cmd, inputs)) = myfactory_sandbox::install_command(&eco, &dst) {
        let hash = myfactory_sandbox::hash_inputs(&dst, &inputs);
        let marker = dst.join(myfactory_sandbox::DEPS_MARKER);
        if std::fs::read_to_string(&marker).ok().as_deref() != Some(hash.as_str()) {
            let spec = runner.base_spec(
                myfactory_sandbox::image(&eco),
                &subpath,
                &workdir,
                "deps",
                &ctx.sandbox.egress_network,
                cmd.iter().map(|s| s.to_string()).collect(),
                myfactory_sandbox::env(&eco, &t.name, true),
            );
            match runner.docker.run(spec, timeout).await {
                Ok((0, _)) => {
                    let _ = std::fs::write(&marker, &hash);
                }
                Ok((_, o)) => {
                    return Err((
                        "La instalación de las dependencias falló".into(),
                        myfactory_sandbox::tail(&o),
                    ));
                }
                Err(e) => return Err(fail(format!("sandbox: {e:#}"))),
            }
        }
    }
    let spec = runner.base_spec(
        myfactory_sandbox::image(&eco),
        &subpath,
        &workdir,
        "check",
        "none",
        vec!["sh".into(), "-c".into(), "npm run build".into()],
        myfactory_sandbox::env(&eco, &t.name, false),
    );
    match runner.docker.run(spec, timeout).await {
        Ok((0, _)) => {}
        Ok((_, o)) => {
            return Err(("npm run build falló".into(), myfactory_sandbox::tail(&o)));
        }
        Err(e) => return Err(fail(format!("sandbox: {e:#}"))),
    }

    // 3. Publicar dist/.
    let dist = dst.join("dist");
    let out = ctx.previews.root.join(&t.slug).join(&t.name);
    tokio::task::spawn_blocking(move || publish(&dist, &out))
        .await
        .map_err(|e| fail(format!("no se pudo publicar: {e}")))?
        .map_err(|e| fail(format!("no se pudo publicar: {e}")))?;
    Ok(wt.base_commit)
}

/// Sustituye `out` por una copia de `dist` (sin enlaces simbólicos).
pub fn publish(dist: &Path, out: &Path) -> std::io::Result<()> {
    if !dist.join("index.html").is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "el build no dejó dist/index.html",
        ));
    }
    let parent = out.parent().unwrap_or(out);
    std::fs::create_dir_all(parent)?;
    let name = out
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let new = parent.join(format!(".{name}.new"));
    let old = parent.join(format!(".{name}.old"));
    let _ = std::fs::remove_dir_all(&new);
    let _ = std::fs::remove_dir_all(&old);
    copy_dir(dist, &new)?;
    if out.exists() {
        std::fs::rename(out, &old)?;
    }
    std::fs::rename(&new, out)?;
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else if ft.is_file() {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_matches_ship() {
        for name in [
            "Maia",
            "Mi Proyecto 2",
            "  --Á ñ--  ",
            "",
            "x".repeat(60).as_str(),
        ] {
            assert_eq!(slug(name), myfactory_ship::worker::slug(name), "{name:?}");
        }
    }

    #[test]
    fn labels() {
        assert!(valid_label("frontend-login"));
        assert!(valid_label("web2"));
        for bad in ["", "-a", "a-", "A", "a_b", "a.b", ".state", &"a".repeat(64)] {
            assert!(!valid_label(bad), "{bad:?}");
        }
    }

    #[test]
    fn publish_replaces_the_served_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dist = tmp.path().join("dist");
        std::fs::create_dir_all(dist.join("assets")).unwrap();
        std::fs::write(dist.join("index.html"), "v1").unwrap();
        std::fs::write(dist.join("assets/a.js"), "a").unwrap();
        let out = tmp.path().join("previews/maia/web");
        publish(&dist, &out).unwrap();
        assert_eq!(
            std::fs::read_to_string(out.join("index.html")).unwrap(),
            "v1"
        );

        std::fs::remove_file(dist.join("assets/a.js")).unwrap();
        std::fs::write(dist.join("index.html"), "v2").unwrap();
        publish(&dist, &out).unwrap();
        assert_eq!(
            std::fs::read_to_string(out.join("index.html")).unwrap(),
            "v2"
        );
        assert!(!out.join("assets/a.js").exists());
        // Solo queda la carpeta servida.
        let names: Vec<_> = std::fs::read_dir(tmp.path().join("previews/maia"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec!["web"]);

        std::fs::remove_file(dist.join("index.html")).unwrap();
        assert!(publish(&dist, &out).is_err());
        assert!(
            out.join("index.html").exists(),
            "si falla, se queda la anterior"
        );
    }

    #[test]
    fn interrupted_builds_fail_on_start() {
        let tmp = tempfile::tempdir().unwrap();
        let p = Previews::new(tmp.path());
        p.save(&State {
            module_id: "m1".into(),
            status: "building".into(),
            ..Default::default()
        });
        p.save(&State {
            module_id: "m2".into(),
            status: "ready".into(),
            ..Default::default()
        });
        p.fail_interrupted();
        assert_eq!(p.load("m1").unwrap().status, "failed");
        assert_eq!(p.load("m2").unwrap().status, "ready");
        assert_eq!(
            p.load("m1").unwrap().to_proto().status,
            PreviewStatus::Failed as i32
        );
        assert!(p.load("m3").is_none());
    }
}
