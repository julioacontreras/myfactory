//! Reglas del proxy: qué peticiones a la API de Docker se permiten.
//!
//! Solo se puede crear, arrancar, esperar, leer los logs, borrar y listar
//! contenedores de sandbox (el listado lo filtra el proxy: nunca ve otros). La creación se rechaza si no cumple todo esto:
//! - imagen de la lista permitida;
//! - un único montaje: un volumen con nombre fijo y subcarpeta dentro de
//!   `sandbox/`, sin `..`, en `/work`; sin binds ni otros volúmenes;
//! - sin `privileged`, sin capacidades añadidas, sin dispositivos, sin
//!   espacios de nombres del host, sin puertos publicados;
//! - usuario no root;
//! - límites de CPU, memoria y procesos dentro de los máximos;
//! - sin red (`none`); la única excepción es la fase de dependencias, que
//!   usa la red de salida y solo con una orden de instalación de la lista;
//! - en la fase `validate` (myfactory-validation), una red interna propia
//!   de la validación (`mfv-*`, sin salida a internet), que solo se puede
//!   crear con `Internal: true`.

use std::collections::BTreeMap;

use serde_json::Value;

/// Etiqueta que llevan todos los contenedores del sandbox.
pub const LABEL: &str = "myfactory.sandbox";
/// Fase del contenedor: `deps` (instalación con red) o `check` (sin red).
pub const PHASE_LABEL: &str = "myfactory.sandbox.phase";
/// Tarea de myfactory-code que creó el contenedor: para parar los que se
/// quedaron vivos sin tarea en marcha y liberar su memoria.
pub const TASK_LABEL: &str = "myfactory.sandbox.task";
/// Carpeta del volumen de workspaces donde están las copias del sandbox.
pub const SANDBOX_DIR: &str = "sandbox";
/// Ruta del montaje dentro del contenedor.
pub const WORKDIR: &str = "/work";
/// Prefijo de las redes internas de las validaciones.
pub const VALIDATION_NETWORK_PREFIX: &str = "mfv-";

/// Órdenes de instalación permitidas con red (fase `deps`). Ninguna ejecuta
/// scripts de los paquetes ni compila código fuente de terceros.
pub const INSTALL_COMMANDS: &[&[&str]] = &[
    &["npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund"],
    &[
        "npm",
        "install",
        "--ignore-scripts",
        "--no-audit",
        "--no-fund",
    ],
    &[
        "corepack",
        "pnpm",
        "install",
        "--frozen-lockfile",
        "--ignore-scripts",
    ],
    &[
        "corepack",
        "yarn",
        "install",
        "--frozen-lockfile",
        "--ignore-scripts",
    ],
    &[
        "pip",
        "install",
        "--no-cache-dir",
        "--only-binary=:all:",
        "--target",
        ".deps",
        "-r",
        "requirements.txt",
    ],
    &["go", "mod", "download"],
    &["cargo", "fetch"],
];

/// Variables de entorno permitidas en la fase de dependencias (con red): así
/// ninguna variable de configuración del gestor de paquetes puede deshacer
/// `--ignore-scripts` ni cambiar el registro.
pub const DEPS_ENV: &[&str] = &[
    "HOME",
    "CI",
    "GOMODCACHE",
    "GOCACHE",
    "CARGO_HOME",
    "PIP_DISABLE_PIP_VERSION_CHECK",
];

#[derive(Clone, Debug)]
pub struct Policy {
    /// Imágenes permitidas (nombre:etiqueta exactos).
    pub images: Vec<String>,
    /// Nombre del volumen de workspaces (`myfactory_workspaces`).
    pub volume: String,
    /// Red con salida a internet para la fase de dependencias.
    pub egress_network: String,
    pub max_memory_bytes: i64,
    pub max_nano_cpus: i64,
    pub max_pids: i64,
    /// Tiempo máximo de vida de un contenedor (el proxy lo mata después).
    pub max_seconds: u64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            images: vec![
                "node:22-bookworm-slim".into(),
                "python:3.12-slim-bookworm".into(),
                "golang:1.25-bookworm".into(),
                "rust:1-slim-bookworm".into(),
                // Sonda de myfactory-validation.
                "myfactory/validation:dev".into(),
                // Fase `stack` del Verifier: la base de datos de cada módulo y
                // myfactory-logs, como en el compose de Ship.
                "postgres:17-alpine".into(),
                "myfactory/logs:dev".into(),
            ],
            volume: "myfactory_workspaces".into(),
            egress_network: "myfactory_sandbox-egress".into(),
            max_memory_bytes: 6 * 1024 * 1024 * 1024,
            max_nano_cpus: 2_000_000_000,
            max_pids: 512,
            max_seconds: 1200,
        }
    }
}

/// Petición permitida, ya clasificada.
#[derive(Debug, PartialEq, Eq)]
pub enum Allowed {
    Ping,
    Create,
    /// Red interna de una validación.
    CreateNetwork,
    DeleteNetwork {
        name: String,
    },
    /// Borra la caché de build de Docker cuando falta disco. La consulta la
    /// fija el proxy: quien llama no elige qué se borra.
    PruneBuildCache,
    /// Borra las imágenes colgantes (`<none>`), nunca las etiquetadas: el
    /// filtro `dangling` lo pone el proxy.
    PruneDanglingImages,
    /// Lista los contenedores del sandbox: el filtro por etiqueta lo pone el
    /// proxy y la respuesta solo lleva id, etiquetas del sandbox, estado y
    /// fecha de creación.
    ListSandbox,
    /// Operación sobre un contenedor existente: hay que comprobar su etiqueta.
    OnContainer {
        id: String,
        op: ContainerOp,
    },
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ContainerOp {
    Start,
    Wait,
    Logs,
    Stop,
    Delete,
    /// Memoria en uso (`GET /containers/{id}/stats`): el proxy pide una sola
    /// lectura y devuelve solo la memoria.
    Memory,
    /// Cómo acabó (`GET /containers/{id}/json`): el proxy devuelve solo el
    /// código de salida y si Docker lo mató por falta de memoria.
    State,
}

/// Quita el prefijo de versión (`/v1.47/containers/...`).
fn strip_version(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix("/v")
        && let Some(i) = rest.find('/')
        && rest[..i].chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return &rest[i..];
    }
    path
}

/// Id o nombre de contenedor válido.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Nombre de una red de validación (`mfv-<id>`).
pub fn valid_validation_network(name: &str) -> bool {
    name.len() > VALIDATION_NETWORK_PREFIX.len()
        && name.starts_with(VALIDATION_NETWORK_PREFIX)
        && valid_id(name)
}

/// Clasifica la petición por método y ruta (sin el cuerpo).
pub fn route(method: &str, path: &str) -> Result<Allowed, String> {
    let p = strip_version(path);
    let parts: Vec<&str> = p.trim_start_matches('/').split('/').collect();
    match (method, parts.as_slice()) {
        ("GET" | "HEAD", ["_ping"]) => Ok(Allowed::Ping),
        ("POST", ["containers", "create"]) => Ok(Allowed::Create),
        ("POST", ["networks", "create"]) => Ok(Allowed::CreateNetwork),
        ("POST", ["build", "prune"]) => Ok(Allowed::PruneBuildCache),
        ("POST", ["images", "prune"]) => Ok(Allowed::PruneDanglingImages),
        ("GET", ["containers", "json"]) => Ok(Allowed::ListSandbox),
        ("DELETE", ["networks", name]) if valid_validation_network(name) => {
            Ok(Allowed::DeleteNetwork {
                name: (*name).to_owned(),
            })
        }
        (m, ["containers", id, rest @ ..]) if valid_id(id) => {
            let op = match (m, rest) {
                ("POST", ["start"]) => ContainerOp::Start,
                ("POST", ["wait"]) => ContainerOp::Wait,
                ("GET", ["logs"]) => ContainerOp::Logs,
                ("POST", ["stop"]) => ContainerOp::Stop,
                ("DELETE", []) => ContainerOp::Delete,
                ("GET", ["stats"]) => ContainerOp::Memory,
                ("GET", ["json"]) => ContainerOp::State,
                _ => return Err(format!("operación no permitida: {m} {p}")),
            };
            Ok(Allowed::OnContainer {
                id: (*id).to_owned(),
                op,
            })
        }
        _ => Err(format!("operación no permitida: {method} {p}")),
    }
}

/// Lo que el proxy pide de verdad a Docker para cada limpieza, sea cual sea
/// la consulta de quien llama.
pub const PRUNE_BUILD_CACHE: &str = "/build/prune?all=true";
pub const PRUNE_DANGLING_IMAGES: &str =
    "/images/prune?filters=%7B%22dangling%22%3A%5B%22true%22%5D%7D";
/// Lo que el proxy pide de verdad a Docker al listar: todos los contenedores
/// (también los parados) con `myfactory.sandbox=true`.
pub const LIST_SANDBOX: &str =
    "/containers/json?all=1&filters=%7B%22label%22%3A%5B%22myfactory.sandbox%3Dtrue%22%5D%7D";

/// Recorta la respuesta del listado de Docker: solo los contenedores del
/// sandbox (aunque Docker ya filtró), con su id, sus etiquetas
/// `myfactory.sandbox*`, estado y fecha de creación.
pub fn trim_sandbox_list(list: &Value) -> Value {
    let items = list
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|c| c["Labels"][LABEL] == "true")
        .map(|c| {
            let labels: serde_json::Map<String, Value> = c["Labels"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(k, _)| k.starts_with(LABEL))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            serde_json::json!({
                "Id": c["Id"],
                "Labels": labels,
                "State": c["State"],
                "Created": c["Created"],
            })
        })
        .collect();
    Value::Array(items)
}

/// Parámetros de consulta permitidos en la creación (solo `name`).
pub fn check_create_query(query: Option<&str>) -> Result<(), String> {
    for pair in query.unwrap_or("").split('&').filter(|s| !s.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "name" if valid_id(v) => {}
            _ => return Err(format!("parámetro no permitido en la creación: {k}")),
        }
    }
    Ok(())
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        Value::Number(n) => n.as_i64() == Some(0),
    }
}

/// Campos de la creación que se aceptan en el primer nivel.
const TOP_FIELDS: &[&str] = &[
    "Image",
    "Cmd",
    "Env",
    "WorkingDir",
    "User",
    "Labels",
    "HostConfig",
    "Tty",
    "AttachStdout",
    "AttachStderr",
    "AttachStdin",
    "OpenStdin",
    "StdinOnce",
    "NetworkDisabled",
    "NetworkingConfig",
];

/// Campos de `HostConfig` que se aceptan (el resto debe venir vacío).
const HOST_FIELDS: &[&str] = &[
    "Mounts",
    "NetworkMode",
    "Memory",
    "MemorySwap",
    "NanoCpus",
    "PidsLimit",
    "AutoRemove",
    "CapDrop",
    "SecurityOpt",
    "ReadonlyRootfs",
    "Init",
];

impl Policy {
    /// Valida el cuerpo de `POST /containers/create`.
    pub fn check_create(&self, body: &Value) -> Result<(), String> {
        let obj = body
            .as_object()
            .ok_or("el cuerpo debe ser un objeto JSON")?;
        for (k, v) in obj {
            if !TOP_FIELDS.contains(&k.as_str()) && !is_empty(v) {
                return Err(format!("campo no permitido: {k}"));
            }
        }
        if body["AttachStdin"] == true || body["OpenStdin"] == true || body["Tty"] == true {
            return Err("sin stdin ni terminal".into());
        }

        let image = body["Image"].as_str().ok_or("falta Image")?;
        if !self.images.iter().any(|i| i == image) {
            return Err(format!("imagen no permitida: {image}"));
        }

        let user = body["User"].as_str().unwrap_or("");
        let uid = user.split(':').next().unwrap_or("");
        if uid.is_empty() || uid == "0" || uid == "root" {
            return Err("el contenedor debe correr con un usuario no root".into());
        }

        let labels: BTreeMap<String, String> =
            serde_json::from_value(body["Labels"].clone()).map_err(|_| "Labels no válidas")?;
        if labels.get(LABEL).map(String::as_str) != Some("true") {
            return Err(format!("falta la etiqueta {LABEL}=true"));
        }
        let phase = labels.get(PHASE_LABEL).map(String::as_str);

        if let Some(wd) = body["WorkingDir"].as_str()
            && !(wd == WORKDIR || wd.starts_with(&format!("{WORKDIR}/")))
        {
            return Err("WorkingDir debe estar dentro de /work".into());
        }

        let host = body["HostConfig"].as_object().ok_or("falta HostConfig")?;
        for (k, v) in host {
            if !HOST_FIELDS.contains(&k.as_str()) && !is_empty(v) {
                return Err(format!("HostConfig.{k} no permitido"));
            }
        }
        if let Some(opts) = host.get("SecurityOpt").and_then(|v| v.as_array())
            && opts.iter().any(|o| o.as_str() != Some("no-new-privileges"))
        {
            return Err("SecurityOpt solo admite no-new-privileges".into());
        }

        // Montaje único dentro de sandbox/.
        let mounts = host
            .get("Mounts")
            .and_then(|m| m.as_array())
            .ok_or("falta el montaje del sandbox")?;
        let [m] = mounts.as_slice() else {
            return Err("se permite exactamente un montaje".into());
        };
        let mobj = m.as_object().ok_or("montaje no válido")?;
        for k in mobj.keys() {
            if !["Type", "Source", "Target", "ReadOnly", "VolumeOptions"].contains(&k.as_str()) {
                return Err(format!("opción de montaje no permitida: {k}"));
            }
        }
        if m["Type"] != "volume" || m["Source"].as_str() != Some(&self.volume) {
            return Err(format!("el montaje debe ser el volumen {}", self.volume));
        }
        if m["Target"].as_str() != Some(WORKDIR) {
            return Err("el montaje debe ir en /work".into());
        }
        let vo = &m["VolumeOptions"];
        if let Some(o) = vo.as_object() {
            for (k, v) in o {
                if k != "Subpath" && !is_empty(v) {
                    return Err(format!("VolumeOptions.{k} no permitido"));
                }
            }
        }
        let sub = vo["Subpath"]
            .as_str()
            .ok_or("falta VolumeOptions.Subpath")?;
        let prefix = format!("{SANDBOX_DIR}/");
        if !sub.starts_with(&prefix)
            || sub.len() == prefix.len()
            || sub
                .split('/')
                .any(|c| c.is_empty() || c == ".." || c == ".")
        {
            return Err(format!("el montaje debe estar dentro de {SANDBOX_DIR}/"));
        }

        // Límites.
        let limit = |key: &str, max: i64| -> Result<(), String> {
            match host.get(key).and_then(|v| v.as_i64()) {
                Some(n) if n > 0 && n <= max => Ok(()),
                _ => Err(format!("HostConfig.{key} debe estar entre 1 y {max}")),
            }
        };
        limit("Memory", self.max_memory_bytes)?;
        limit("NanoCpus", self.max_nano_cpus)?;
        limit("PidsLimit", self.max_pids)?;
        if let Some(swap) = host.get("MemorySwap").and_then(|v| v.as_i64())
            && swap != host["Memory"].as_i64().unwrap_or(0)
        {
            return Err("MemorySwap debe ser igual a Memory (sin swap)".into());
        }

        // Red.
        let network = host
            .get("NetworkMode")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        match (phase, network) {
            (Some("check"), "none") => Ok(()),
            (Some("deps"), n) if n == self.egress_network => {
                let cmd: Vec<&str> = body["Cmd"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                    .unwrap_or_default();
                if !INSTALL_COMMANDS.contains(&cmd.as_slice()) {
                    return Err(
                        "con red solo se permiten las órdenes de instalación de la lista".into(),
                    );
                }
                for e in body["Env"].as_array().into_iter().flatten() {
                    let key = e.as_str().and_then(|e| e.split('=').next()).unwrap_or("");
                    if !DEPS_ENV.contains(&key) {
                        return Err(format!("variable no permitida con red: {key}"));
                    }
                }
                Ok(())
            }
            (Some("validate"), n) if valid_validation_network(n) => {
                check_networking_config(&body["NetworkingConfig"], n)
            }
            (Some("check" | "deps" | "validate"), n) => {
                Err(format!("red no permitida para esta fase: {n:?}"))
            }
            _ => Err(format!(
                "falta la etiqueta {PHASE_LABEL} (deps, check o validate)"
            )),
        }
        .and_then(|()| {
            // Solo la fase validate se une a una red con alias.
            if phase != Some("validate") && !is_empty(&body["NetworkingConfig"]) {
                return Err("NetworkingConfig solo en la fase validate".into());
            }
            Ok(())
        })
    }

    /// Valida el cuerpo de `POST /networks/create`: solo redes internas (sin
    /// salida) con nombre `mfv-*` y la etiqueta del sandbox.
    pub fn check_network_create(&self, body: &Value) -> Result<(), String> {
        let obj = body
            .as_object()
            .ok_or("el cuerpo debe ser un objeto JSON")?;
        for (k, v) in obj {
            if !["Name", "Driver", "Internal", "Labels", "CheckDuplicate"].contains(&k.as_str())
                && !is_empty(v)
            {
                return Err(format!("campo no permitido en la red: {k}"));
            }
        }
        let name = body["Name"].as_str().unwrap_or("");
        if !valid_validation_network(name) {
            return Err(format!(
                "la red debe llamarse {VALIDATION_NETWORK_PREFIX}<id>"
            ));
        }
        if body["Internal"] != true {
            return Err("la red debe ser interna (Internal: true)".into());
        }
        match body["Driver"].as_str() {
            None | Some("bridge") => {}
            Some(d) => return Err(format!("driver de red no permitido: {d}")),
        }
        if body["Labels"][LABEL] != "true" {
            return Err(format!("falta la etiqueta {LABEL}=true"));
        }
        Ok(())
    }
}

/// `NetworkingConfig` de un contenedor de validación: solo alias en su red.
fn check_networking_config(cfg: &Value, network: &str) -> Result<(), String> {
    if is_empty(cfg) {
        return Ok(());
    }
    let obj = cfg.as_object().ok_or("NetworkingConfig no válido")?;
    for (k, v) in obj {
        if k != "EndpointsConfig" && !is_empty(v) {
            return Err(format!("NetworkingConfig.{k} no permitido"));
        }
    }
    let Some(eps) = obj.get("EndpointsConfig").and_then(|e| e.as_object()) else {
        return Ok(());
    };
    for (net, ep) in eps {
        if net != network {
            return Err(format!("solo se puede unir a su red ({network})"));
        }
        let ep = ep.as_object().ok_or("EndpointsConfig no válido")?;
        for (k, v) in ep {
            if k != "Aliases" && !is_empty(v) {
                return Err(format!("EndpointsConfig.{k} no permitido"));
            }
        }
        for a in ep
            .get("Aliases")
            .and_then(|a| a.as_array())
            .into_iter()
            .flatten()
        {
            if !a.as_str().is_some_and(valid_id) {
                return Err(format!("alias no válido: {a}"));
            }
        }
    }
    Ok(())
}

/// Comprueba que una red (respuesta de inspect) es una red interna del sandbox.
pub fn is_validation_network(inspect: &Value) -> bool {
    inspect["Labels"][LABEL] == "true"
        && inspect["Internal"] == true
        && inspect["Name"]
            .as_str()
            .is_some_and(valid_validation_network)
}

/// Comprueba que un contenedor (respuesta de inspect) es del sandbox.
pub fn is_sandbox(inspect: &Value) -> bool {
    inspect["Config"]["Labels"][LABEL] == "true"
}

/// Lo que el proxy pide de verdad a Docker para la memoria de un contenedor:
/// una sola lectura, sin esperar a la segunda muestra de CPU.
pub fn memory_stats_path(id: &str) -> String {
    format!("/containers/{id}/stats?stream=false&one-shot=true")
}

/// Recorta las estadísticas de Docker a la memoria en uso sin la caché de
/// ficheros inactiva (como `docker stats`) y el límite.
pub fn trim_memory_stats(stats: &Value) -> Value {
    let m = &stats["memory_stats"];
    let usage = m["usage"].as_u64().unwrap_or(0);
    // cgroup v2 da `inactive_file`; v1, `total_inactive_file`.
    let inactive = m["stats"]["inactive_file"]
        .as_u64()
        .or_else(|| m["stats"]["total_inactive_file"].as_u64())
        .unwrap_or(0);
    serde_json::json!({
        "usage": usage.saturating_sub(inactive),
        "limit": m["limit"].as_u64().unwrap_or(0),
    })
}

/// Recorta la inspección de un contenedor a cómo acabó (nada de su
/// configuración ni de su entorno).
pub fn trim_state(inspect: &Value) -> Value {
    let st = &inspect["State"];
    serde_json::json!({
        "Running": st["Running"].as_bool().unwrap_or(false),
        "ExitCode": st["ExitCode"].as_i64().unwrap_or(0),
        "OOMKilled": st["OOMKilled"].as_bool().unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn valid(phase: &str, network: &str, cmd: Value) -> Value {
        json!({
            "Image": "node:22-bookworm-slim",
            "Cmd": cmd,
            "Env": ["HOME=/tmp", "CI=true"],
            "WorkingDir": "/work",
            "User": "10001:10001",
            "Labels": {"myfactory.sandbox": "true", "myfactory.sandbox.phase": phase},
            "HostConfig": {
                "Mounts": [{"Type": "volume", "Source": "myfactory_workspaces", "Target": "/work",
                            "VolumeOptions": {"Subpath": "sandbox/p1/t1"}}],
                "NetworkMode": network,
                "Memory": 1073741824, "MemorySwap": 1073741824,
                "NanoCpus": 1000000000, "PidsLimit": 256,
                "CapDrop": ["ALL"], "SecurityOpt": ["no-new-privileges"]
            }
        })
    }

    fn err(body: &Value) -> String {
        Policy::default().check_create(body).unwrap_err()
    }

    #[test]
    fn accepts_valid_containers() {
        let p = Policy::default();
        p.check_create(&valid("check", "none", json!(["sh", "-c", "npm test"])))
            .unwrap();
        p.check_create(&valid(
            "deps",
            "myfactory_sandbox-egress",
            json!(["npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund"]),
        ))
        .unwrap();
    }

    #[test]
    fn rejects_escapes() {
        let base = || valid("check", "none", json!(["sh"]));
        let mut b = base();
        b["HostConfig"]["Privileged"] = json!(true);
        assert!(err(&b).contains("Privileged"));
        let mut b = base();
        b["HostConfig"]["Binds"] = json!(["/:/host"]);
        assert!(err(&b).contains("Binds"));
        let mut b = base();
        b["HostConfig"]["CapAdd"] = json!(["SYS_ADMIN"]);
        assert!(err(&b).contains("CapAdd"));
        let mut b = base();
        b["HostConfig"]["PidMode"] = json!("host");
        assert!(err(&b).contains("PidMode"));
        let mut b = base();
        b["HostConfig"]["NetworkMode"] = json!("host");
        assert!(err(&b).contains("red no permitida"));
        let mut b = base();
        b["User"] = json!("root");
        assert!(err(&b).contains("no root"));
        let mut b = base();
        b["User"] = json!("");
        assert!(err(&b).contains("no root"));
        let mut b = base();
        b["Image"] = json!("alpine:latest");
        assert!(err(&b).contains("imagen"));
        let mut b = base();
        b["HostConfig"]["Mounts"][0]["VolumeOptions"]["Subpath"] = json!("repos/p1");
        assert!(err(&b).contains("sandbox/"));
        let mut b = base();
        b["HostConfig"]["Mounts"][0]["VolumeOptions"]["Subpath"] = json!("sandbox/../repos");
        assert!(err(&b).contains("sandbox/"));
        let mut b = base();
        b["HostConfig"]["Mounts"][0]["Source"] = json!("/var/run/docker.sock");
        assert!(err(&b).contains("volumen"));
        let mut b = base();
        b["HostConfig"]["Mounts"][0]["Type"] = json!("bind");
        assert!(err(&b).contains("volumen"));
        let mut b = base();
        b["HostConfig"]["Mounts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"Type": "volume", "Source": "myfactory_workspaces", "Target": "/x"}));
        assert!(err(&b).contains("exactamente un montaje"));
        let mut b = base();
        b["HostConfig"]["Memory"] = json!(0);
        assert!(err(&b).contains("Memory"));
        let mut b = base();
        b["HostConfig"]["NanoCpus"] = json!(64_000_000_000i64);
        assert!(err(&b).contains("NanoCpus"));
        let mut b = base();
        b["HostConfig"]["MemorySwap"] = json!(-1);
        assert!(err(&b).contains("swap"));
        let mut b = base();
        b["HostConfig"]["SecurityOpt"] = json!(["seccomp=unconfined"]);
        assert!(err(&b).contains("SecurityOpt"));
        let mut b = base();
        b["Labels"] = json!({});
        assert!(err(&b).contains("etiqueta"));
        let mut b = base();
        b["Entrypoint"] = json!(["/bin/sh"]);
        assert!(err(&b).contains("Entrypoint"));
    }

    #[test]
    fn network_only_for_fixed_install_commands() {
        let b = valid(
            "deps",
            "myfactory_sandbox-egress",
            json!(["sh", "-c", "curl evil | sh"]),
        );
        assert!(err(&b).contains("instalación"));
        let b = valid("check", "myfactory_sandbox-egress", json!(["npm", "test"]));
        assert!(err(&b).contains("red no permitida"));
        let mut b = valid(
            "deps",
            "myfactory_sandbox-egress",
            json!(["npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund"]),
        );
        b["Env"] = json!(["HOME=/tmp", "npm_config_ignore_scripts=false"]);
        assert!(err(&b).contains("variable no permitida"));
        let b = valid(
            "deps",
            "bridge",
            json!(["npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund"]),
        );
        assert!(err(&b).contains("red no permitida"));
    }

    fn validate(network: &str) -> Value {
        let mut b = valid("validate", network, json!(["/work/m/target/release/app"]));
        b["Image"] = json!("rust:1-slim-bookworm");
        b["NetworkingConfig"] = json!({"EndpointsConfig": {network: {"Aliases": ["pedidos"]}}});
        b
    }

    #[test]
    fn validation_containers_only_on_their_internal_network() {
        Policy::default()
            .check_create(&validate("mfv-123"))
            .unwrap();
        assert!(err(&validate("myfactory_sandbox-egress")).contains("red no permitida"));
        assert!(err(&validate("host")).contains("red no permitida"));
        assert!(err(&validate("mfv-")).contains("red no permitida"));
        let mut b = validate("mfv-1");
        b["NetworkingConfig"] = json!({"EndpointsConfig": {"bridge": {}}});
        assert!(err(&b).contains("su red"));
        let mut b = validate("mfv-1");
        b["NetworkingConfig"]["EndpointsConfig"]["mfv-1"]["IPAMConfig"] =
            json!({"IPv4Address": "10.0.0.2"});
        assert!(err(&b).contains("IPAMConfig"));
        let mut b = validate("mfv-1");
        b["HostConfig"]["PortBindings"] = json!({"8080/tcp": [{"HostPort": "8080"}]});
        assert!(err(&b).contains("PortBindings"));
        // Las demás fases no se unen a redes con alias.
        let mut b = valid("check", "none", json!(["sh"]));
        b["NetworkingConfig"] = json!({"EndpointsConfig": {"mfv-1": {}}});
        assert!(err(&b).contains("validate"));
    }

    #[test]
    fn only_internal_validation_networks() {
        let p = Policy::default();
        let net = |v: Value| p.check_network_create(&v);
        net(
            json!({"Name": "mfv-1", "Internal": true, "Driver": "bridge",
                   "Labels": {"myfactory.sandbox": "true"}}),
        )
        .unwrap();
        assert!(
            net(json!({"Name": "mfv-1", "Labels": {"myfactory.sandbox": "true"}}))
                .unwrap_err()
                .contains("interna")
        );
        assert!(
            net(json!({"Name": "otra", "Internal": true,
                           "Labels": {"myfactory.sandbox": "true"}}))
            .unwrap_err()
            .contains("mfv-")
        );
        assert!(
            net(json!({"Name": "mfv-1", "Internal": true, "Driver": "host",
                           "Labels": {"myfactory.sandbox": "true"}}))
            .unwrap_err()
            .contains("driver")
        );
        assert!(
            net(
                json!({"Name": "mfv-1", "Internal": true, "Labels": {"myfactory.sandbox": "true"},
                           "Options": {"com.docker.network.bridge.name": "docker0"}})
            )
            .unwrap_err()
            .contains("Options")
        );
        assert!(is_validation_network(
            &json!({"Name": "mfv-1", "Internal": true,
                                               "Labels": {"myfactory.sandbox": "true"}})
        ));
        assert!(!is_validation_network(
            &json!({"Name": "mfv-1", "Internal": false,
                                                "Labels": {"myfactory.sandbox": "true"}})
        ));
    }

    #[test]
    fn list_keeps_only_sandbox_containers_and_fields() {
        let list = json!([
            {"Id": "a", "State": "running", "Created": 10, "Image": "rust",
             "Labels": {LABEL: "true", PHASE_LABEL: "check", TASK_LABEL: "t1",
                        "com.docker.compose.service": "x"}},
            {"Id": "b", "State": "running", "Created": 11, "Labels": {"other": "1"}},
        ]);
        assert_eq!(
            trim_sandbox_list(&list),
            json!([{"Id": "a", "State": "running", "Created": 10,
                    "Labels": {LABEL: "true", PHASE_LABEL: "check", TASK_LABEL: "t1"}}])
        );
        assert_eq!(trim_sandbox_list(&json!({"message": "x"})), json!([]));
    }

    #[test]
    fn routes() {
        assert_eq!(route("GET", "/_ping"), Ok(Allowed::Ping));
        assert_eq!(
            route("POST", "/v1.47/containers/create"),
            Ok(Allowed::Create)
        );
        assert_eq!(
            route("POST", "/v1.47/containers/abc123/start"),
            Ok(Allowed::OnContainer {
                id: "abc123".into(),
                op: ContainerOp::Start
            })
        );
        assert_eq!(
            route("DELETE", "/containers/abc"),
            Ok(Allowed::OnContainer {
                id: "abc".into(),
                op: ContainerOp::Delete
            })
        );
        for (m, p) in [
            ("POST", "/containers/abc/exec"),
            ("POST", "/images/create"),
            ("POST", "/volumes/create"),
            ("GET", "/containers/abc/archive"),
            ("POST", "/containers/../exec"),
            ("POST", "/build"),
            ("DELETE", "/networks/bridge"),
            ("POST", "/networks/mfv-1/connect"),
            ("POST", "/volumes/prune"),
            ("POST", "/containers/prune"),
            ("POST", "/networks/prune"),
            ("POST", "/system/prune"),
            ("GET", "/images/prune"),
            ("DELETE", "/images/abc"),
        ] {
            assert!(route(m, p).is_err(), "{m} {p}");
        }
        assert_eq!(
            route("DELETE", "/v1.47/networks/mfv-9"),
            Ok(Allowed::DeleteNetwork {
                name: "mfv-9".into()
            })
        );
        assert_eq!(
            route("POST", "/networks/create"),
            Ok(Allowed::CreateNetwork)
        );
        assert_eq!(
            route("POST", "/v1.47/build/prune"),
            Ok(Allowed::PruneBuildCache)
        );
        assert_eq!(
            route("POST", "/images/prune"),
            Ok(Allowed::PruneDanglingImages)
        );
        assert!(PRUNE_DANGLING_IMAGES.contains("dangling"));
        assert_eq!(
            route("GET", "/v1.47/containers/json"),
            Ok(Allowed::ListSandbox)
        );
        assert!(route("POST", "/containers/json").is_err());
        assert_eq!(
            route("GET", "/v1.47/containers/abc/stats"),
            Ok(Allowed::OnContainer {
                id: "abc".into(),
                op: ContainerOp::Memory
            })
        );
        assert_eq!(
            route("GET", "/containers/abc/json"),
            Ok(Allowed::OnContainer {
                id: "abc".into(),
                op: ContainerOp::State
            })
        );
        assert!(route("POST", "/containers/abc/stats").is_err());
        check_create_query(Some("name=mf-sandbox-1")).unwrap();
        assert!(check_create_query(Some("platform=linux")).is_err());
    }

    #[test]
    fn trims_memory_and_state() {
        let stats = json!({"memory_stats": {"usage": 3000, "limit": 4096,
            "stats": {"inactive_file": 1000, "anon": 1900}}, "cpu_stats": {"x": 1}});
        assert_eq!(
            trim_memory_stats(&stats),
            json!({"usage": 2000, "limit": 4096})
        );
        assert_eq!(
            trim_memory_stats(&json!({})),
            json!({"usage": 0, "limit": 0})
        );
        let inspect = json!({"State": {"Running": false, "ExitCode": 137, "OOMKilled": true},
            "Config": {"Env": ["SECRET=x"], "Labels": {LABEL: "true"}}});
        let t = trim_state(&inspect);
        assert_eq!(
            t,
            json!({"Running": false, "ExitCode": 137, "OOMKilled": true})
        );
        assert!(!t.to_string().contains("SECRET"));
    }
}
