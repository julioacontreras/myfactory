//! La fase `stack`: el proyecto como lo despliega Ship.
//!
//! Lee los ficheros que genera myfactory-ship (`<módulo>/compose.yaml` y
//! `deploy/logs/compose.yaml`) y los convierte en contenedores del sandbox.
//! No ejecuta `docker compose`: el proxy no deja hacer builds ni pulls.
//!
//! - Un servicio con `build:` es un módulo: arranca su binario ya compilado.
//! - Un servicio con `image:` es de apoyo (`<módulo>-db` con Postgres...):
//!   arranca esa imagen con sus datos en la copia (`.validation/stack/`).
//! - `myfactory-logs` arranca la imagen local de myfactory-logs (la del
//!   compose es la publicada en el registro).
//! - `${VAR:-defecto}` vale su defecto: es una validación desechable.
//! - Todos van en la red interna de la validación, con el nombre del
//!   servicio como alias (como en la red del compose).

use std::collections::BTreeMap;
use std::path::Path;

use regex::Regex;
use serde_yaml_ng::Value as Yaml;

use crate::cases::{Case, Expect, PlanStep, Request, StepAction, Transport};

/// Lo mismo que en myfactory-ship (`templates.rs`).
pub const SHIP_MARK: &str = "# Generado por myfactory-ship.";
pub const LOGS_COMPOSE: &str = "deploy/logs/compose.yaml";
pub const LOGS_HOST: &str = "myfactory-logs";

pub fn module_compose(module: &str) -> String {
    format!("{module}/compose.yaml")
}

/// Qué es un servicio del compose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    /// Un módulo del proyecto (su servicio tiene `build:`).
    Module,
    /// myfactory-logs del proyecto.
    Logs,
    /// Base de datos, caché...: su imagen.
    Backing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    pub role: Role,
    /// Imagen del compose (vacía en un módulo).
    pub image: String,
    pub env: Vec<(String, String)>,
    /// Puerto en el que escucha (el de `PORT`, `expose` o el de su imagen).
    pub port: Option<u16>,
    /// Fichero del que sale.
    pub file: String,
}

impl Service {
    pub fn var(&self, name: &str) -> Option<&str> {
        self.env
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stack {
    pub services: Vec<Service>,
}

impl Stack {
    pub fn service(&self, name: &str) -> Option<&Service> {
        self.services.iter().find(|s| s.name == name)
    }

    pub fn by_role(&self, role: Role) -> impl Iterator<Item = &Service> {
        self.services.iter().filter(move |s| s.role == role)
    }

    pub fn logs(&self) -> Option<&Service> {
        self.by_role(Role::Logs).next()
    }
}

/// `${VAR:-defecto}` → `defecto`; `${VAR}` y `${VAR:?msg}` → vacío.
pub fn interpolate(s: &str) -> String {
    let re = Regex::new(r"\$\{[A-Za-z_][A-Za-z0-9_]*(?::?-([^}]*)|:?\?[^}]*)?\}").expect("regex");
    let out = re.replace_all(s, |c: &regex::Captures| {
        c.get(1).map(|m| m.as_str().to_owned()).unwrap_or_default()
    });
    out.replace("$$", "$")
}

/// Puerto de las imágenes de apoyo conocidas.
fn image_port(image: &str) -> Option<u16> {
    let base = image.rsplit('/').next().unwrap_or(image);
    let name = base.split(':').next().unwrap_or(base);
    match name {
        "postgres" => Some(5432),
        "mysql" | "mariadb" => Some(3306),
        "redis" => Some(6379),
        "mongo" => Some(27017),
        _ => None,
    }
}

fn scalar(v: &Yaml) -> Option<String> {
    match v {
        Yaml::String(s) => Some(s.clone()),
        Yaml::Number(n) => Some(n.to_string()),
        Yaml::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// `environment:` como mapa o como lista `K=V`.
fn environment(v: &Yaml) -> Vec<(String, String)> {
    match v {
        Yaml::Mapping(m) => m
            .iter()
            .filter_map(|(k, v)| {
                Some((
                    scalar(k)?,
                    scalar(v).map(|s| interpolate(&s)).unwrap_or_default(),
                ))
            })
            .collect(),
        Yaml::Sequence(items) => items
            .iter()
            .filter_map(scalar)
            .filter_map(|s| {
                let (k, v) = s.split_once('=')?;
                Some((k.to_owned(), interpolate(v)))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Los servicios de un fichero de compose.
pub fn parse(file: &str, text: &str) -> Result<Vec<Service>, String> {
    let doc: Yaml =
        serde_yaml_ng::from_str(text).map_err(|e| format!("{file} no es YAML válido: {e}"))?;
    let Some(services) = doc.get("services").and_then(Yaml::as_mapping) else {
        return Err(format!("{file} no tiene services"));
    };
    let mut out = Vec::new();
    for (name, svc) in services {
        let Some(name) = scalar(name) else { continue };
        let env = svc.get("environment").map(environment).unwrap_or_default();
        let image = svc
            .get("image")
            .and_then(scalar)
            .map(|s| interpolate(&s))
            .unwrap_or_default();
        let role = if svc.get("build").is_some() {
            Role::Module
        } else if name == LOGS_HOST {
            Role::Logs
        } else if !image.is_empty() {
            Role::Backing
        } else {
            return Err(format!("{file}: {name} no tiene ni build ni image"));
        };
        let expose = svc
            .get("expose")
            .and_then(Yaml::as_sequence)
            .and_then(|s| s.first())
            .and_then(scalar)
            .and_then(|p| p.split('/').next().and_then(|p| p.parse().ok()));
        let from_env = env
            .iter()
            .find(|(k, _)| k == "PORT")
            .and_then(|(_, v)| v.parse().ok());
        let listen = env
            .iter()
            .find(|(k, _)| k == "GRPC_LISTEN")
            .and_then(|(_, v)| v.rsplit(':').next().and_then(|p| p.parse().ok()));
        let port = from_env
            .or(listen)
            .or(expose)
            .or_else(|| image_port(&image));
        out.push(Service {
            name,
            role,
            image,
            env,
            port,
            file: file.to_owned(),
        });
    }
    Ok(out)
}

/// El stack de `modules` desde los ficheros de Ship en la copia. Falla si a
/// un módulo le falta su compose o si su compose no tiene su servicio.
pub fn load(scratch: &Path, modules: &[&str]) -> Result<Stack, String> {
    let mut stack = Stack::default();
    let mut files: Vec<String> = modules.iter().map(|m| module_compose(m)).collect();
    if scratch.join(LOGS_COMPOSE).is_file() {
        files.push(LOGS_COMPOSE.to_owned());
    }
    for file in files {
        let text = std::fs::read_to_string(scratch.join(&file)).map_err(|_| {
            format!("falta {file}: genera los ficheros de despliegue en Ship y vuelve a validar")
        })?;
        for s in parse(&file, &text)? {
            if stack.service(&s.name).is_some() {
                return Err(format!("{file}: el servicio {} está repetido", s.name));
            }
            stack.services.push(s);
        }
    }
    for m in modules {
        match stack.service(m) {
            Some(s) if s.role == Role::Module => {}
            _ => {
                return Err(format!(
                    "{} no tiene el servicio {m}: vuelve a generar los ficheros en Ship",
                    module_compose(m)
                ));
            }
        }
    }
    Ok(stack)
}

/// ¿Lo generó Ship (y nadie le quitó la marca)?
pub fn generated_by_ship(scratch: &Path, module: &str) -> bool {
    std::fs::read_to_string(scratch.join(module_compose(module)))
        .is_ok_and(|t| t.starts_with(SHIP_MARK))
}

/// `postgres://u:p@host:5432/db` → host y puerto.
pub fn url_host(url: &str) -> Option<(String, u16)> {
    let rest = url.split_once("://")?.1;
    let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
    let hostport = rest.split(['/', '?']).next()?;
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (hostport, 5432),
    };
    Some((host.to_owned(), port))
}

/// Las tablas de un `schema.sql` generado (`"auth"."user"` → `user`).
pub fn schema_tables(schema_sql: &str) -> Vec<String> {
    let re =
        Regex::new(r#"(?i)CREATE TABLE IF NOT EXISTS\s+(?:"[^"]+"\.)?"([^"]+)""#).expect("regex");
    re.captures_iter(schema_sql)
        .map(|c| c[1].to_owned())
        .collect()
}

/// Tablas que cita una sentencia SQL (`FROM`, `UPDATE`, `INTO`, `JOIN`), sin
/// esquema ni comillas.
pub fn query_tables(query: &str) -> Vec<String> {
    let re =
        Regex::new(r#"(?i)\b(?:from|update|into|join)\s+((?:"[^"]+"|\w+)(?:\.(?:"[^"]+"|\w+))?)"#)
            .expect("regex");
    re.captures_iter(query)
        .map(|c| {
            let full = &c[1];
            let last = full.rsplit('.').next().unwrap_or(full);
            last.trim_matches('"').to_owned()
        })
        .collect()
}

/// ¿`path` (con valores, quizá `{{x}}`) es de la ruta `template`
/// (`/users/{id}`)?
pub fn route_matches(template: &str, path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    let t: Vec<&str> = template.trim_end_matches('/').split('/').collect();
    let p: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    t.len() == p.len()
        && t.iter()
            .zip(&p)
            .all(|(a, b)| (a.starts_with('{') && a.ends_with('}') && !b.is_empty()) || a == b)
}

/// Los escenarios de un módulo `api` como casos de la fase `stack`. Lo que no
/// se puede resolver (una operación que no existe, un módulo sin base de
/// datos, una tabla que no está en su `schema.sql`) va en `problem`: el caso
/// falla y dice por qué sin llegar a ejecutarse.
pub fn scenario_cases(
    module: &str,
    ir: &myfactory_ir::Ir,
    scenarios: &myfactory_rules::Scenarios,
    stack: &Stack,
    scratch: &Path,
) -> Vec<Case> {
    let mut out = Vec::new();
    for sc in &scenarios.scenarios {
        let mut problems = Vec::new();
        let mut steps = Vec::new();
        for (j, st) in sc.steps.iter().enumerate() {
            let n = j + 1;
            if let Some(call) = &st.call {
                let (method, path) = match call.split_once(' ') {
                    Some((m, p)) => {
                        let ok = ir.operations.iter().any(|o| {
                            o.http
                                .as_ref()
                                .is_some_and(|(om, op)| om == m && route_matches(op, p))
                        });
                        if !ok {
                            problems.push(format!(
                                "paso {n}: ninguna operación de {module} responde a {call}"
                            ));
                        }
                        (m.to_owned(), p.to_owned())
                    }
                    None => match ir.operations.iter().find(|o| o.id == *call) {
                        Some(o) => match &o.http {
                            Some((m, p)) => {
                                // Los parámetros de la ruta, del cuerpo.
                                let mut path = p.clone();
                                if let Some(serde_json::Value::Object(b)) = &st.body {
                                    for (k, v) in b {
                                        let val = match v {
                                            serde_json::Value::String(s) => s.clone(),
                                            other => other.to_string(),
                                        };
                                        path = path.replace(&format!("{{{k}}}"), &val);
                                    }
                                }
                                (m.clone(), path)
                            }
                            None => {
                                problems.push(format!(
                                    "paso {n}: {call} no es una operación pública de {module}"
                                ));
                                (String::new(), String::new())
                            }
                        },
                        None => {
                            problems
                                .push(format!("paso {n}: {module} no tiene la operación {call}"));
                            (String::new(), String::new())
                        }
                    },
                };
                steps.push(PlanStep {
                    label: format!("{method} {path}"),
                    action: StepAction::Call {
                        method,
                        path,
                        headers: st.headers.clone(),
                        body: st.body.clone(),
                        expect: st.expect.clone().unwrap_or_default(),
                    },
                    capture: st.capture.clone(),
                });
            } else if let Some(sql) = &st.sql {
                let url = stack
                    .service(&sql.module)
                    .filter(|s| s.role == Role::Module)
                    .and_then(|s| s.var("DATABASE_URL"))
                    .unwrap_or_default()
                    .to_owned();
                if url.is_empty() {
                    problems.push(format!(
                        "paso {n}: {} no tiene base de datos en su compose (DATABASE_URL)",
                        sql.module
                    ));
                }
                if let Ok(schema) = std::fs::read_to_string(
                    scratch.join(&sql.module).join("src/generated/schema.sql"),
                ) {
                    let tables = schema_tables(&schema);
                    for t in query_tables(&sql.query) {
                        if !tables.contains(&t) {
                            problems.push(format!(
                                "paso {n}: la tabla {t} no está en el schema.sql de {} (tiene: {})",
                                sql.module,
                                tables.join(", ")
                            ));
                        }
                    }
                }
                steps.push(PlanStep {
                    label: format!("SQL {}", sql.module),
                    action: StepAction::Sql {
                        url,
                        query: sql.query.clone(),
                        args: sql.args.clone(),
                    },
                    capture: st.capture.clone(),
                });
            }
        }
        out.push(Case {
            id: format!("{module}-{}", sc.id),
            module: module.to_owned(),
            transport: Transport::Http,
            operation: sc.id.clone(),
            kind: "scenario".into(),
            description: sc.description.clone(),
            request: Request::Scenario {
                scenario: sc.id.clone(),
                steps,
                problem: problems.join("; "),
            },
            expect: Expect::Steps,
        });
    }
    out
}

/// El servicio con `defaults` en las variables que su compose no da o deja
/// vacías (`${AUTH_JWT_SECRET:?...}` se queda vacío en el sandbox).
pub fn with_defaults(s: &Service, defaults: &BTreeMap<String, String>) -> Service {
    let mut env: BTreeMap<String, String> = defaults.clone();
    for (k, v) in &s.env {
        if !v.is_empty() || !env.contains_key(k) {
            env.insert(k.clone(), v.clone());
        }
    }
    Service {
        env: env.into_iter().collect(),
        ..s.clone()
    }
}

/// Variables de un servicio con las que se arranca en el sandbox.
pub fn env_list(s: &Service, extra: &BTreeMap<&str, String>) -> Vec<String> {
    let mut env: BTreeMap<String, String> = s.env.iter().cloned().collect();
    for (k, v) in extra {
        env.insert((*k).to_owned(), v.clone());
    }
    env.into_iter().map(|(k, v)| format!("{k}={v}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_fill_missing_and_empty_variables() {
        let s = Service {
            name: "auth".into(),
            role: Role::Module,
            image: String::new(),
            env: vec![
                ("AUTH_JWT_SECRET".into(), String::new()),
                ("MFA_ENCRYPTION_KEY".into(), "de-compose".into()),
                ("PORT".into(), "8080".into()),
            ],
            port: Some(8080),
            file: "auth/compose.yaml".into(),
        };
        let defaults = BTreeMap::from([
            ("AUTH_JWT_SECRET".to_owned(), "a".to_owned()),
            ("MFA_ENCRYPTION_KEY".to_owned(), "b".to_owned()),
            ("OTHER_SECRET".to_owned(), "c".to_owned()),
        ]);
        let env = env_list(&with_defaults(&s, &defaults), &BTreeMap::new());
        assert_eq!(
            env,
            [
                "AUTH_JWT_SECRET=a",
                "MFA_ENCRYPTION_KEY=de-compose",
                "OTHER_SECRET=c",
                "PORT=8080"
            ]
        );
    }

    const AUTH: &str = r#"# Generado por myfactory-ship. Si lo editas, borra esta línea para que no se vuelva a generar.
name: "maia4-auth"
services:
  auth:
    build:
      context: "."
    image: "maia4/auth:latest"
    environment:
      PORT: "50051"
      DATABASE_URL: "postgres://postgres:${POSTGRES_PASSWORD:-cambia-esta-clave}@auth-db:5432/auth"
      LOGS_GRPC_ADDR: "http://myfactory-logs:50051"
    expose:
      - "50051"
  auth-db:
    image: "postgres:17-alpine"
    environment:
      POSTGRES_PASSWORD: "${POSTGRES_PASSWORD:-cambia-esta-clave}"
      POSTGRES_DB: "auth"
"#;

    #[test]
    fn reads_a_module_compose() {
        let s = parse("auth/compose.yaml", AUTH).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].role, Role::Module);
        assert_eq!(s[0].port, Some(50051));
        assert_eq!(
            s[0].var("DATABASE_URL"),
            Some("postgres://postgres:cambia-esta-clave@auth-db:5432/auth")
        );
        assert_eq!(s[1].role, Role::Backing);
        assert_eq!(s[1].port, Some(5432));
        assert_eq!(s[1].var("POSTGRES_PASSWORD"), Some("cambia-esta-clave"));
    }

    #[test]
    fn interpolates_like_compose() {
        assert_eq!(interpolate("${A:-x}/${B-y}/${C}/${D:?falta}"), "x/y//");
        assert_eq!(interpolate("a$$b"), "a$b");
    }

    #[test]
    fn hosts_and_tables() {
        assert_eq!(
            url_host("postgres://postgres:p@auth-db:5432/auth"),
            Some(("auth-db".into(), 5432))
        );
        let schema = r#"CREATE TABLE IF NOT EXISTS "auth"."user" ("_key" text PRIMARY KEY);
CREATE TABLE IF NOT EXISTS "auth"."session" ("_key" text PRIMARY KEY);"#;
        assert_eq!(schema_tables(schema), ["user", "session"]);
        assert_eq!(
            query_tables(r#"UPDATE auth."user" SET is_active = true WHERE email = $1"#),
            ["user"]
        );
        assert_eq!(
            query_tables("select * from session s join auth.user u on u._key = s.user_key"),
            ["session", "user"]
        );
    }

    #[test]
    fn missing_compose_says_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        let e = load(dir.path(), &["auth"]).unwrap_err();
        assert!(e.contains("Ship"), "{e}");
        std::fs::create_dir_all(dir.path().join("auth")).unwrap();
        std::fs::write(dir.path().join("auth/compose.yaml"), AUTH).unwrap();
        let st = load(dir.path(), &["auth"]).unwrap();
        assert!(st.logs().is_none());
        assert!(generated_by_ship(dir.path(), "auth"));
    }
}
