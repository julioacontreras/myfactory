//! Data en `develop`: la base de datos de un servicio en el sandbox, la de
//! la última validación, en solo lectura.
//!
//! Cada validación arranca `<módulo>-db` y lo borra al acabar, pero sus
//! ficheros quedan en la copia (`.validation/<fase>/<módulo>-db`) hasta la
//! siguiente. Aquí se arranca Postgres sobre ellos en una red interna
//! propia (`mfv-*`, como las de las validaciones) y se lee con la sonda
//! (`myfactory-validation data <petición> <respuesta>`), que es la única que
//! entra en esa red. La base de datos sigue en marcha mientras se usa (para
//! paginar sin esperar) y se para a los [`IDLE`] sin uso o al empezar una
//! validación del proyecto.
//!
//! Migrar en develop escribe en ella: las copias con datos de las BD legacy
//! (de memory, a `.validation/dumps`), su script y los recuentos, con la
//! sonda (`dbschema::migrate`). Lo migrado se ve después en Data.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use myfactory_sandbox::WORKDIR;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::run::{self, Runner};
use crate::stack;

/// Tiempo sin uso tras el que se para la base de datos.
pub const IDLE: Duration = Duration::from_secs(300);
/// Lo que puede tardar la sonda en leer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(90);
/// Y en migrar (cargar las copias y el script).
const MIGRATE_TIMEOUT: Duration = Duration::from_secs(3600);
/// Fases cuyos ficheros sirven, por orden de preferencia si son igual de
/// recientes: `legacy` trae los datos del legacy migrados.
const PHASES: &[&str] = &["legacy", "stack"];

/// Error de una lectura: lo que no está (404), lo que no se puede ahora o
/// lo que falla.
#[derive(Debug)]
pub enum DataError {
    NotFound(String),
    Failed(String),
    /// El módulo no tiene base de datos de ninguna validación (el servicio
    /// explica por qué con la última).
    NoDatabase(String),
}

impl From<anyhow::Error> for DataError {
    fn from(e: anyhow::Error) -> Self {
        Self::Failed(format!("{e:#}"))
    }
}

/// Los ficheros de la base de datos de una fase.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub phase: String,
    /// Servicio de la base de datos (`<módulo>-db`).
    pub service: String,
    /// Cuándo la creó la validación que la dejó.
    pub when: SystemTime,
}

/// Cuándo creó la validación la base de datos de `dir` (`PG_VERSION` lo
/// escribe `initdb`; arrancarla después no lo toca); `None` si no es una
/// base de datos.
fn started(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir.join("PG_VERSION"))
        .and_then(|m| m.modified())
        .ok()
}

/// La base de datos más reciente que dejó una validación para `service`.
pub fn locate(scratch: &Path, service: &str) -> Option<Found> {
    let mut best: Option<Found> = None;
    for phase in PHASES {
        let Some(when) = started(&scratch.join(".validation").join(phase).join(service)) else {
            continue;
        };
        if best.as_ref().is_none_or(|b| when > b.when) {
            best = Some(Found {
                phase: (*phase).to_owned(),
                service: service.to_owned(),
                when,
            });
        }
    }
    best
}

/// Petición a la sonda.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Tables {
        url: String,
        connector: Value,
    },
    Rows {
        url: String,
        table: String,
        limit: i64,
        offset: i64,
    },
    /// El schema de la base de datos (solo lectura).
    Schema {
        url: String,
    },
    /// `dumps`: la copia de cada BD de `sources`, por el mismo orden.
    Migrate {
        url: String,
        sources: Vec<myfactory_dbschema::migrate::Source>,
        dumps: Vec<String>,
    },
}

/// Respuesta de la sonda.
#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    #[serde(default)]
    pub body: Option<Value>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub not_found: bool,
}

/// `data <petición.json> <respuesta.json>`, en la sonda.
pub async fn probe_main(request: &str, out: &str) -> anyhow::Result<()> {
    use myfactory_dbschema::live;
    let req: Request = serde_json::from_str(&std::fs::read_to_string(request)?)?;
    let resp = match req {
        Request::Tables { url, connector } => match live::tables(&url, connector).await {
            Ok(b) => Response {
                body: Some(b),
                error: None,
                not_found: false,
            },
            Err(e) => Response {
                body: None,
                error: Some(e),
                not_found: false,
            },
        },
        Request::Rows {
            url,
            table,
            limit,
            offset,
        } => match live::rows(&url, &table, limit, offset).await {
            Ok(b) => Response {
                body: Some(b),
                error: None,
                not_found: false,
            },
            Err(e) => Response {
                body: None,
                not_found: matches!(e, live::RowsError::NoTable(_)),
                error: Some(e.to_string()),
            },
        },
        Request::Schema { url } => match live::read_schema(&url).await {
            Ok(s) => Response {
                body: Some(serde_json::to_value(&s)?),
                error: None,
                not_found: false,
            },
            Err(e) => Response {
                body: None,
                error: Some(e),
                not_found: false,
            },
        },
        Request::Migrate {
            url,
            sources,
            dumps,
        } => {
            use myfactory_dbschema::migrate;
            let with_dumps: Vec<_> = sources
                .into_iter()
                .zip(dumps.into_iter().map(PathBuf::from))
                .collect();
            let report = migrate::migrate(&url, &with_dumps, &migrate::Restore::default()).await;
            Response {
                body: Some(serde_json::to_value(&report)?),
                error: None,
                not_found: false,
            }
        }
    };
    let tmp = format!("{out}.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&resp)?)?;
    std::fs::rename(&tmp, out)?;
    Ok(())
}

/// Una base de datos en marcha.
struct Session {
    module: String,
    found: Found,
    network: String,
    container: String,
    /// Para la sonda, dentro de la red.
    url: String,
    last_used: Instant,
}

/// Las bases de datos en marcha, una por proyecto.
#[derive(Default)]
pub struct DevData {
    sessions: tokio::sync::Mutex<HashMap<String, Session>>,
}

async fn stop(runner: &Runner, s: Session) {
    let _ = runner.docker.stop(&s.container, 10).await;
    runner.docker.remove(&s.container).await;
    runner.docker.remove_network(&s.network).await;
}

/// La hora en texto, para enseñarla.
fn when_text(t: SystemTime) -> String {
    chrono::DateTime::<chrono::Utc>::from(t)
        .format("%Y-%m-%d %H:%M UTC")
        .to_string()
}

impl DevData {
    /// Para la base de datos del proyecto, si hay (al empezar una validación,
    /// que va a usar sus ficheros).
    pub async fn stop_project(&self, runner: &Runner, project_id: &str) {
        let s = self.sessions.lock().await.remove(project_id);
        if let Some(s) = s {
            stop(runner, s).await;
        }
    }

    /// Para las que llevan [`IDLE`] sin uso.
    pub async fn reap(&self, runner: &Runner) {
        let idle: Vec<Session> = {
            let mut map = self.sessions.lock().await;
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, s)| s.last_used.elapsed() >= IDLE)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        for s in idle {
            stop(runner, s).await;
        }
    }

    /// Para todas (al apagar el servicio).
    pub async fn stop_all(&self, runner: &Runner) {
        let all: Vec<Session> = self.sessions.lock().await.drain().map(|(_, s)| s).collect();
        for s in all {
            stop(runner, s).await;
        }
    }

    /// Las tablas de la base de datos de `module`.
    pub async fn tables(
        &self,
        runner: &Runner,
        project_id: &str,
        module: &str,
    ) -> Result<Value, DataError> {
        self.read(runner, project_id, module, PROBE_TIMEOUT, |url, found| {
            Request::Tables {
                url,
                connector: serde_json::json!({
                    "name": "sandbox",
                    "url_hint": format!(
                        "{} from the last validation (phase {}, {})",
                        found.service, found.phase, when_text(found.when)
                    ),
                }),
            }
        })
        .await
    }

    /// Una página de filas de `table`.
    pub async fn rows(
        &self,
        runner: &Runner,
        project_id: &str,
        module: &str,
        table: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Value, DataError> {
        let table = table.to_owned();
        self.read(runner, project_id, module, PROBE_TIMEOUT, move |url, _| {
            Request::Rows {
                url,
                table,
                limit,
                offset,
            }
        })
        .await
    }

    /// El schema de la base de datos de `module` y de cuál es (fase y hora).
    pub async fn schema(
        &self,
        runner: &Runner,
        project_id: &str,
        module: &str,
    ) -> Result<(Value, String), DataError> {
        let mut source = String::new();
        let schema = self
            .read(runner, project_id, module, PROBE_TIMEOUT, |url, found| {
                source = format!(
                    "{} from the last validation (phase {}, {})",
                    found.service,
                    found.phase,
                    when_text(found.when)
                );
                Request::Schema { url }
            })
            .await?;
        Ok((schema, source))
    }

    /// Migra a la base de datos de `module`: baja de memory la copia con
    /// datos de cada BD de `sources` y la sonda hace el resto.
    pub async fn migrate(
        &self,
        runner: &Runner,
        memory: &crate::Memory,
        project_id: &str,
        module: &str,
        sources: Vec<myfactory_dbschema::migrate::Source>,
    ) -> Result<Value, DataError> {
        if sources.is_empty() {
            return Err(DataError::NotFound(format!(
                "{module} has no generated migration"
            )));
        }
        let scratch = runner.sandbox.root.join(project_id).join("validation");
        // Sin base de datos donde escribir, ni se bajan las copias.
        let (db_service, _) = database_of(&scratch, module)?;
        if locate(&scratch, &db_service).is_none() {
            return Err(DataError::NoDatabase(module.to_owned()));
        }
        let mut dumps = Vec::new();
        for s in &sources {
            let rel = format!("{}/{}.dump", crate::legacy::DUMPS_DIR, s.database);
            let path = scratch.join(&rel);
            // Sin copia en memory no se queda la de otra validación.
            let _ = tokio::fs::remove_file(&path).await;
            crate::worker::download_dump(memory, project_id, &s.database, &path)
                .await
                .map_err(|e| DataError::Failed(format!("{e:#}")))?;
            // Sin copia, el fichero no está y la sonda lo dice en su BD.
            dumps.push(format!("{WORKDIR}/{rel}"));
        }
        self.read(
            runner,
            project_id,
            module,
            MIGRATE_TIMEOUT,
            move |url, _| Request::Migrate {
                url,
                sources,
                dumps,
            },
        )
        .await
    }

    async fn read(
        &self,
        runner: &Runner,
        project_id: &str,
        module: &str,
        timeout: Duration,
        request: impl FnOnce(String, &Found) -> Request,
    ) -> Result<Value, DataError> {
        let scratch = runner.sandbox.root.join(project_id).join("validation");
        let subpath = run::subpath(project_id);
        // Una lectura a la vez por servicio: es el sandbox de pruebas.
        let mut map = self.sessions.lock().await;
        let (db_service, url) = database_of(&scratch, module)?;
        let found = locate(&scratch, &db_service)
            .ok_or_else(|| DataError::NoDatabase(module.to_owned()))?;
        let reuse = map
            .get(project_id)
            .is_some_and(|s| s.module == module && s.found == found);
        if !reuse {
            if let Some(old) = map.remove(project_id) {
                stop(runner, old).await;
            }
            let s = start(runner, &scratch, &subpath, module, found, url).await?;
            map.insert(project_id.to_owned(), s);
        }
        let s = map.get_mut(project_id).expect("just inserted");
        s.last_used = Instant::now();
        let req = request(s.url.clone(), &s.found);
        match ask(runner, &scratch, &subpath, &s.network, &req, timeout).await {
            Ok(r) => {
                if let Some(b) = r.body {
                    return Ok(b);
                }
                let msg = r.error.unwrap_or_else(|| "the probe did not respond".into());
                Err(if r.not_found {
                    DataError::NotFound(msg)
                } else {
                    DataError::Failed(msg)
                })
            }
            Err(e) => {
                // Puede que la base de datos se cayera: la próxima vez, de cero.
                if let Some(old) = map.remove(project_id) {
                    stop(runner, old).await;
                }
                Err(e)
            }
        }
    }
}

/// El servicio de la base de datos de `module` y su URL en la red, según su
/// compose (el que usó la validación).
fn database_of(scratch: &Path, module: &str) -> Result<(String, String), DataError> {
    let st = stack::load(scratch, &[module]).map_err(DataError::NotFound)?;
    let url = st
        .service(module)
        .and_then(|s| s.var("DATABASE_URL"))
        .filter(|u| u.starts_with("postgres"))
        .ok_or_else(|| {
            DataError::NotFound(format!(
                "{module} has no Postgres database in its compose (DATABASE_URL)"
            ))
        })?;
    let (host, _) = stack::url_host(url)
        .ok_or_else(|| DataError::Failed(format!("the DATABASE_URL of {module} cannot be parsed")))?;
    if st.service(&host).is_none() {
        return Err(DataError::NotFound(format!(
            "the database of {module} ({host}) is not in its compose"
        )));
    }
    Ok((host, url.to_owned()))
}

/// Arranca Postgres sobre los ficheros de `found` en una red nueva.
async fn start(
    runner: &Runner,
    scratch: &Path,
    subpath: &str,
    module: &str,
    found: Found,
    url: String,
) -> Result<Session, DataError> {
    let st = stack::load(scratch, &[module]).map_err(DataError::NotFound)?;
    let db = st
        .service(&found.service)
        .cloned()
        .ok_or_else(|| DataError::NotFound(format!("{} is not in the compose", found.service)))?;
    let id = Uuid::new_v4().simple().to_string();
    let network = run::network_name(&id);
    runner.docker.create_internal_network(&network).await?;
    let extra = BTreeMap::from([(
        "PGDATA",
        format!("{WORKDIR}/.validation/{}/{}", found.phase, found.service),
    )]);
    let mut spec = runner.validate_spec(
        &db.image,
        subpath,
        WORKDIR,
        &network,
        Some(&db.name),
        Vec::new(),
        stack::env_list(&db, &extra),
    );
    spec["Cmd"] = Value::Null;
    let name = format!("mfv-data-{}-{}", &id[..12], found.service).replace('_', "-");
    let container = match runner.docker.start(&name, spec).await {
        Ok(c) => c,
        Err(e) => {
            runner.docker.remove_network(&network).await;
            return Err(DataError::Failed(format!(
                "{} ({}) did not start: {e:#}",
                found.service, db.image
            )));
        }
    };
    let session = Session {
        module: module.to_owned(),
        network,
        container,
        url,
        last_used: Instant::now(),
        found,
    };
    let port = db.port.unwrap_or(5432);
    let secs = runner.sandbox.ready_timeout_secs.max(1);
    let wait = runner.validate_spec(
        &runner.sandbox.probe_image,
        subpath,
        WORKDIR,
        &session.network,
        None,
        vec![
            "wait".into(),
            secs.to_string(),
            format!("{}:{port}", session.found.service),
        ],
        vec!["HOME=/tmp".into()],
    );
    match runner
        .docker
        .run(wait, Duration::from_secs(secs + 30))
        .await
    {
        Ok((0, _)) => Ok(session),
        other => {
            let logs = runner
                .docker
                .logs(&session.container, false)
                .await
                .unwrap_or_default();
            let why = match other {
                Ok((_, o)) => o,
                Err(e) => format!("{e:#}"),
            };
            stop(runner, session).await;
            Err(DataError::Failed(format!(
                "the database did not start: {}\n{}",
                why.trim(),
                tail(&logs)
            )))
        }
    }
}

fn tail(s: &str) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(15)..].join("\n")
}

/// Pasa `req` a la sonda en la red de la base de datos.
async fn ask(
    runner: &Runner,
    scratch: &Path,
    subpath: &str,
    network: &str,
    req: &Request,
    timeout: Duration,
) -> Result<Response, DataError> {
    let dir: PathBuf = scratch.join(".validation");
    std::fs::create_dir_all(&dir).map_err(|e| DataError::Failed(e.to_string()))?;
    let id = Uuid::new_v4().simple().to_string();
    let (req_file, out_file) = (format!("data-{id}.json"), format!("data-{id}.out.json"));
    std::fs::write(
        dir.join(&req_file),
        serde_json::to_vec(req).map_err(|e| DataError::Failed(e.to_string()))?,
    )
    .map_err(|e| DataError::Failed(e.to_string()))?;
    let spec = runner.validate_spec(
        &runner.sandbox.probe_image,
        subpath,
        WORKDIR,
        network,
        None,
        vec![
            "data".into(),
            format!("{WORKDIR}/.validation/{req_file}"),
            format!("{WORKDIR}/.validation/{out_file}"),
        ],
        vec!["HOME=/tmp".into(), "RUST_LOG=warn".into()],
    );
    let ran = runner.docker.run(spec, timeout).await;
    let _ = std::fs::remove_file(dir.join(&req_file));
    let text = std::fs::read_to_string(dir.join(&out_file));
    let _ = std::fs::remove_file(dir.join(&out_file));
    let (code, output) = ran?;
    let text = text.map_err(|_| {
        DataError::Failed(format!(
            "the probe did not respond (exit {code}): {}",
            tail(&output)
        ))
    })?;
    serde_json::from_str(&text).map_err(|e| DataError::Failed(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(root: &Path, phase: &str) {
        let d = root.join(".validation").join(phase).join("auth-db");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("PG_VERSION"), "17\n").unwrap();
    }

    #[test]
    fn locate_prefers_the_newest() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(locate(t.path(), "auth-db"), None);
        db(t.path(), "stack");
        assert_eq!(locate(t.path(), "auth-db").unwrap().phase, "stack");
        std::thread::sleep(Duration::from_millis(20));
        db(t.path(), "legacy");
        assert_eq!(locate(t.path(), "auth-db").unwrap().phase, "legacy");
        // Sin PG_VERSION no es una base de datos.
        std::fs::create_dir_all(t.path().join(".validation/stack/otra-db")).unwrap();
        assert_eq!(locate(t.path(), "otra-db"), None);
    }

    #[test]
    fn requests_round_trip() {
        let r = Request::Rows {
            url: "postgres://u:p@auth-db:5432/auth".into(),
            table: "public.users".into(),
            limit: 50,
            offset: 0,
        };
        let text = serde_json::to_string(&r).unwrap();
        assert!(text.contains("\"op\":\"rows\""), "{text}");
        assert!(matches!(
            serde_json::from_str::<Request>(&text).unwrap(),
            Request::Rows { .. }
        ));
    }
}
