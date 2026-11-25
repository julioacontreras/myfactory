//! Despliegue de un módulo en el servidor del proyecto (una EC2 con Docker
//! Compose). Cada módulo se despliega por separado: su compose
//! (`<módulo>/compose.yaml`, con su Postgres si lo tiene), sus releases y su
//! vuelta atrás.
//!
//! 1. Lee los valores `DEPLOY_*` del proyecto (myfactory-memory) y descifra
//!    la clave SSH con la clave privada age. Nada de esto sale en logs.
//! 2. Empaqueta, del commit actual de main, la carpeta del módulo, los
//!    `.proto` de los módulos que usa y la pasarela (`deploy/gateway/`).
//! 3. Por SSH: comprueba Docker, sube el paquete a
//!    `<ruta>/<módulo>/releases/<release>`, crea la red común del proyecto si
//!    falta, ejecuta `docker compose up -d --build` del módulo y apunta
//!    `<ruta>/<módulo>/current` a la release nueva. Si algo falla, `current`
//!    sigue en la anterior.
//!    Antes, si la release trae `deploy/logs/`, pone al día los logs del
//!    proyecto (`<ruta>/logs`: myfactory-logs y su Postgres, con la clave
//!    creada en el servidor la primera vez).
//! 4. Pone al día la pasarela (`<ruta>/gateway`, aparte de los módulos),
//!    comprueba que los contenedores siguen en marcha y borra las releases
//!    antiguas del módulo (se conservan 5).
//!
//! Variables de entorno del módulo: las compartidas del proyecto (destino
//! `deploy`) y las suyas, que mandan. Van en `<módulo>/compose.env.yaml`
//! (0600) dentro de la release, nunca en el repositorio ni en el registro.
//! Si tiene `POSTGRES_PASSWORD`, va también a `<módulo>/.env` (0600): es la
//! clave de su base de datos. Si envía sus logs (`LOGS_GRPC_ADDR` en su
//! compose), lleva además `MYFACTORY_PROJECT_ID` y `MYFACTORY_MODULE_ID`.
//!
//! Volver atrás: repite la release de un despliegue correcto del módulo que
//! sigue en el servidor y mueve su `current`.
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
use crate::templates;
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
/// Dominio público (opcional): Caddy lo publica con HTTPS en 80/443.
pub const DOMAIN: &str = "DEPLOY_DOMAIN";
/// `usuario:contraseña` (secreto, opcional) que pide la entrada pública.
pub const BASIC_AUTH: &str = "DEPLOY_BASIC_AUTH";

/// Variables con las que un módulo firma los logs que envía.
pub const PROJECT_ID_VAR: &str = "MYFACTORY_PROJECT_ID";
pub const MODULE_ID_VAR: &str = "MYFACTORY_MODULE_ID";

/// Destino de los valores del proyecto que son variables de entorno.
pub const ENV_DESTINATION: &str = "deploy";
/// Fichero de las variables de entorno del módulo dentro de la release.
pub fn env_file(module: &str) -> String {
    format!("{module}/compose.env.yaml")
}

/// Variables que lee Compose al interpretar el fichero (la clave de su base).
pub fn dotenv_file(module: &str) -> String {
    format!("{module}/.env")
}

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

/// Variables de entorno de un módulo: las compartidas del proyecto (`shared`,
/// destino `deploy`; las antiguas `<módulo>.NOMBRE` solo a ese módulo) y las
/// suyas (`own`), que mandan. Devuelve las variables y los avisos.
pub fn env_for(
    module: &str,
    shared: &[(String, String)],
    own: &[(String, String)],
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut env = BTreeMap::new();
    let mut prefixed = BTreeMap::new();
    let mut warnings = Vec::new();
    let ok = |name: &str, var: &str, value: &str, warnings: &mut Vec<String>| {
        if !valid_env_name(var) {
            warnings.push(format!(
                "{name}: el nombre de la variable no es válido (letras, números y _); no se usa."
            ));
            return false;
        }
        if value.contains('\0') {
            warnings.push(format!(
                "{name}: el valor tiene un carácter nulo; no se usa."
            ));
            return false;
        }
        true
    };
    for (name, value) in shared {
        if name.starts_with("DEPLOY_") {
            continue;
        }
        match name.split_once('.') {
            None => {
                if ok(name, name, value, &mut warnings) {
                    env.insert(name.clone(), value.clone());
                }
            }
            Some((m, var)) if m == module => {
                if ok(name, var, value, &mut warnings) {
                    prefixed.insert(var.to_owned(), value.clone());
                }
            }
            // De otro módulo: no es de este.
            Some(_) => {}
        }
    }
    env.extend(prefixed);
    for (var, value) in own {
        if ok(var, var, value, &mut warnings) {
            env.insert(var.clone(), value.clone());
        }
    }
    (env, warnings)
}

/// Fichero de Compose que añade las variables al servicio del módulo. Los
/// valores van como cadenas de JSON (YAML válido) y con `$` escapado como
/// `$$`, así Compose no interpreta nada.
pub fn env_yaml(service: &str, vars: &BTreeMap<String, String>) -> String {
    let q = |s: &str| serde_json::to_string(s).expect("una cadena siempre se serializa");
    let mut y = format!(
        "# Variables de entorno del módulo (las compartidas del proyecto y las suyas).\n\
         # Lo escribe myfactory-ship en cada despliegue: no lo edites.\nservices:\n  {}:\n    environment:\n",
        q(service)
    );
    for (k, v) in vars {
        y.push_str(&format!("      {}: {}\n", q(k), q(&v.replace('$', "$$"))));
    }
    y
}

/// Claves de sus bases de datos: Compose las lee al interpretar su fichero.
pub const DB_PASSWORDS: &[&str] = &["POSTGRES_PASSWORD", "MYSQL_ROOT_PASSWORD"];

/// `.env` del módulo con las claves de sus bases de datos (Compose las usa al
/// interpretar su fichero). `None` si no tiene ninguna; los avisos, de las
/// que no se pueden escribir ahí.
pub fn dotenv(env: &BTreeMap<String, String>) -> Option<(String, Vec<String>)> {
    let mut text = String::new();
    let mut warnings = Vec::new();
    for name in DB_PASSWORDS {
        let Some(v) = env.get(*name) else { continue };
        if v.is_empty() || v.contains(['\'', '\n', '\r', '\0']) {
            warnings.push(format!(
                "{name} no puede estar vacía ni llevar comillas simples ni saltos de línea; \
                 su base usa la clave por defecto."
            ));
            continue;
        }
        text.push_str(&format!("{name}='{v}'\n"));
    }
    if text.is_empty() && warnings.is_empty() {
        return None;
    }
    Some((text, warnings))
}

/// Servidor y carpeta, ya validados.
#[derive(Debug)]
pub struct Config {
    pub target: Target,
    /// Carpeta del proyecto en el servidor.
    pub path: String,
    /// Entrada pública con HTTPS (`DEPLOY_DOMAIN`).
    pub edge: Option<Edge>,
    /// Avisos de la configuración (no impiden desplegar).
    pub notes: Vec<String>,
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
    let (edge, notes) = edge_config(get(DOMAIN), get(BASIC_AUTH))?;
    Ok(Config {
        target: Target {
            host: host.to_owned(),
            port,
            user: user.to_owned(),
            key: key.to_owned(),
            host_keys,
        },
        path,
        edge,
        notes,
    })
}

/// Dominio público: un nombre (no una IP) con al menos un punto, para que
/// Let's Encrypt le dé certificado.
pub fn valid_domain(d: &str) -> bool {
    remote::valid_host(d)
        && d.contains('.')
        && d.chars().any(|c| c.is_ascii_alphabetic())
        && d.split('.')
            .all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-'))
        && d.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
}

/// Entrada pública a partir de `DEPLOY_DOMAIN` y `DEPLOY_BASIC_AUTH`
/// (`usuario:contraseña`). Devuelve la entrada (si hay dominio) y los avisos.
pub fn edge_config(
    domain: Option<&str>,
    auth: Option<&str>,
) -> Result<(Option<Edge>, Vec<String>), String> {
    let mut notes = Vec::new();
    let auth = match auth {
        None => None,
        Some(a) => {
            let (user, password) = a
                .split_once(':')
                .ok_or(format!("{BASIC_AUTH} debe ser usuario:contraseña"))?;
            if user.is_empty()
                || !user
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            {
                return Err(format!(
                    "{BASIC_AUTH}: el usuario solo puede llevar letras, números, '.', '_' y '-'"
                ));
            }
            if password.chars().count() < 8 {
                return Err(format!(
                    "{BASIC_AUTH}: la contraseña debe tener al menos 8 caracteres"
                ));
            }
            Some((user.to_owned(), password.to_owned()))
        }
    };
    let Some(domain) = domain else {
        if auth.is_some() {
            notes.push(format!(
                "{BASIC_AUTH} solo se aplica con {DOMAIN}: sin dominio la aplicación queda abierta en el puerto 8080."
            ));
        }
        return Ok((None, notes));
    };
    let domain = domain.to_ascii_lowercase();
    if !valid_domain(&domain) {
        return Err(format!(
            "{DOMAIN} debe ser un nombre de dominio (como pruebas.ejemplo.com), no una IP"
        ));
    }
    if auth.is_none() {
        notes.push(format!(
            "https://{domain} queda abierta a cualquiera: añade {BASIC_AUTH} (secreto) para pedir usuario y contraseña."
        ));
    }
    Ok((Some(Edge { domain, auth }), notes))
}

/// Entrada pública: Caddy delante de la pasarela, con HTTPS (Let's Encrypt)
/// y, si se pide, usuario y contraseña.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub domain: String,
    /// Usuario y contraseña en claro: solo se guarda su hash en el servidor.
    pub auth: Option<(String, String)>,
}

/// Ficheros de la entrada pública, en la carpeta de la pasarela del servidor.
pub mod edge {
    use super::Edge;

    /// Compose que se suma al de la pasarela.
    pub const COMPOSE: &str = "compose.edge.yaml";
    /// Carpeta montada en Caddy (`/etc/caddy`); se monta la carpeta y no el
    /// fichero para que Caddy vea el nuevo al recargar.
    pub const DIR: &str = "edge";
    pub const IMAGE: &str = "caddy:2-alpine";

    pub fn compose() -> String {
        format!(
            "# Entrada pública: HTTPS con Let's Encrypt delante de la pasarela.\n\
             # Lo escribe myfactory-ship en cada despliegue (DEPLOY_DOMAIN): no lo edites.\n\
             services:\n  edge:\n    image: \"{IMAGE}\"\n    restart: unless-stopped\n    ports:\n      \
             - \"80:80\"\n      - \"443:443\"\n      - \"443:443/udp\"\n    volumes:\n      \
             - \"./{DIR}:/etc/caddy:ro\"\n      - \"edge_data:/data\"\n      - \"edge_config:/config\"\n    \
             depends_on:\n      - gateway\n    networks:\n      - project\n\n\
             volumes:\n  edge_data: {{}}\n  edge_config: {{}}\n"
        )
    }

    /// Caddyfile: el dominio, con usuario y contraseña si los hay (`hash`
    /// es el bcrypt de la contraseña), hacia la pasarela.
    pub fn caddyfile(edge: &Edge, hash: Option<&str>) -> String {
        let mut c = format!(
            "# Lo escribe myfactory-ship en cada despliegue: no lo edites.\n{} {{\n    encode zstd gzip\n",
            edge.domain
        );
        if let (Some((user, _)), Some(hash)) = (&edge.auth, hash) {
            c.push_str(&format!(
                "    basic_auth {{\n        {user} {hash}\n    }}\n"
            ));
        }
        c.push_str(
            "    reverse_proxy gateway:8080 {\n        header_up X-Forwarded-Proto https\n    }\n}\n",
        );
        c
    }

    /// Paquete .tar.gz con el compose y el Caddyfile (0600: lleva el hash).
    pub fn bundle(edge: &Edge) -> anyhow::Result<Vec<u8>> {
        let hash = match &edge.auth {
            Some((_, password)) => Some(bcrypt::hash(password, bcrypt::DEFAULT_COST)?),
            None => None,
        };
        let files = [
            (COMPOSE.to_owned(), compose().into_bytes(), 0o644),
            (
                format!("{DIR}/Caddyfile"),
                caddyfile(edge, hash.as_deref()).into_bytes(),
                0o600,
            ),
        ];
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        for (path, content, mode) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(mode);
            header.set_mtime(chrono::Utc::now().timestamp().max(0) as u64);
            header.set_cksum();
            tar.append_data(&mut header, &path, &content[..])?;
        }
        Ok(tar.into_inner()?.finish()?)
    }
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

/// Paquete .tar.gz de lo que se despliega, más `extra`: las carpetas `only`
/// (rutas desde la raíz del repositorio) o, si está vacío, todo. Devuelve los
/// bytes y los avisos.
pub fn bundle(
    root: &Path,
    only: &[String],
    extra: &[Extra],
) -> anyhow::Result<(Vec<u8>, Vec<String>)> {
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
    let mut stack: Vec<(std::path::PathBuf, String)> = if only.is_empty() {
        vec![(root.to_path_buf(), String::new())]
    } else {
        only.iter()
            .filter(|p| {
                let full = root.join(p);
                full.is_dir() && !full.is_symlink()
            })
            .map(|p| (root.join(p), p.clone()))
            .collect()
    };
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

    /// Ficheros de Compose del módulo: el generado y, si está, el de las
    /// variables de entorno.
    const FILES: &str =
        "f='-f compose.yaml'; [ -f compose.env.yaml ] && f=\"$f -f compose.env.yaml\"";

    fn module_dir(base: &str, release: &str, module: &str) -> String {
        sh_quote(&format!("{base}/releases/{release}/{module}"))
    }

    /// Comprueba que la release sigue en el servidor (volver atrás).
    pub fn exists(base: &str, release: &str, module: &str) -> String {
        format!(
            "test -f {}/compose.yaml && echo existe",
            module_dir(base, release, module)
        )
    }

    /// Crea la red común si falta, arranca el módulo y mueve su `current`.
    pub fn up(base: &str, release: &str, module: &str, project: &str, network: &str) -> String {
        format!(
            "set -eu; docker network inspect {net} >/dev/null 2>&1 || docker network create {net} >/dev/null; \
             cd {dir}; {FILES}; docker compose -p {project} $f up -d --build --remove-orphans 2>&1; \
             ln -sfn {target} {current}",
            net = sh_quote(network),
            dir = module_dir(base, release, module),
            project = sh_quote(project),
            target = sh_quote(&format!("releases/{release}")),
            current = sh_quote(&format!("{base}/current")),
        )
    }

    pub fn status(base: &str, release: &str, module: &str, project: &str) -> String {
        format!(
            "cd {dir}; {FILES}; docker compose -p {project} $f ps --all --format json",
            dir = module_dir(base, release, module),
            project = sh_quote(project),
        )
    }

    /// Pone al día la pasarela con la de la release: la copia a `<ruta>/gateway`
    /// (fuera de las releases, que se borran), la arranca si no estaba y
    /// recarga su configuración. Sin pasarela en la release, no hace nada.
    ///
    /// Con `edge`, lee de la entrada estándar el paquete de la entrada pública
    /// ([`super::edge::bundle`]: Caddy con HTTPS) y la arranca con la
    /// pasarela; sin él, la quita si estaba.
    pub fn gateway_up(
        project_base: &str,
        base: &str,
        release: &str,
        project: &str,
        edge: bool,
    ) -> String {
        use super::edge::{COMPOSE, DIR};
        let src = sh_quote(&format!("{base}/releases/{release}/deploy/gateway"));
        let dst = sh_quote(&format!("{project_base}/gateway"));
        let edge_files = if edge {
            // `cp` sobre el fichero que ya estaba: Caddy ve el nuevo al recargar.
            format!(
                "t=$(mktemp -d); tar -xzf - -C \"$t\"; umask 077; mkdir -p {DIR}; \
                 cp \"$t\"/{COMPOSE} .; cp \"$t\"/{DIR}/Caddyfile {DIR}/Caddyfile; rm -rf \"$t\"; \
                 f=\"-f compose.yaml -f {COMPOSE}\"; "
            )
        } else {
            format!("rm -f {COMPOSE}; f='-f compose.yaml'; ")
        };
        let reload_edge = if edge {
            format!(
                "docker compose -p {project} $f exec -T edge caddy reload --config /etc/caddy/Caddyfile 2>&1 || true; ",
                project = sh_quote(project),
            )
        } else {
            String::new()
        };
        format!(
            "set -eu; [ -f {src}/compose.yaml ] || {{ echo sin-pasarela; exit 0; }}; mkdir -p {dst}; \
             cp {src}/compose.yaml {src}/nginx.conf {dst}/; cd {dst}; {edge_files}\
             docker compose -p {project} $f up -d --remove-orphans 2>&1; \
             docker compose -p {project} $f exec -T gateway nginx -s reload 2>&1 || true; \
             {reload_edge}docker compose -p {project} $f ps --all --format json",
            project = sh_quote(project),
        )
    }

    /// Pone al día los logs del proyecto con los de la release: copia su
    /// compose a `<ruta>/logs` (fuera de las releases), crea la clave de su
    /// Postgres la primera vez (`.env`, 0600) y los arranca. Sin logs en la
    /// release, no hace nada.
    pub fn logs_up(project_base: &str, base: &str, release: &str, project: &str) -> String {
        let src = sh_quote(&format!("{base}/releases/{release}/deploy/logs"));
        let dst = sh_quote(&format!("{project_base}/logs"));
        format!(
            "set -eu; [ -f {src}/compose.yaml ] || {{ echo sin-logs; exit 0; }}; mkdir -p {dst}; \
             cp {src}/compose.yaml {dst}/; cd {dst}; \
             if [ ! -f .env ]; then umask 077; \
             printf 'LOGS_DB_PASSWORD=%s\\n' \"$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 32)\" > .env; fi; \
             docker compose -p {project} up -d 2>&1; \
             docker compose -p {project} ps --all --format json",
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

    /// Logs del proyecto de Compose del módulo desde `since` (RFC 3339), con
    /// la marca de tiempo de Docker en cada línea y como mucho `tail` líneas
    /// por contenedor. Sin ficheros de Compose: basta el nombre del proyecto.
    pub fn logs(project: &str, since: &str, tail: u32) -> String {
        format!(
            "docker compose -p {project} logs --timestamps --no-color --since {since} --tail {tail} 2>&1",
            project = sh_quote(project),
            since = sh_quote(since),
        )
    }

    /// Logs de un módulo: los que envió al myfactory-logs del proyecto
    /// (`export`, tal cual llegaron) si está en marcha y el módulo le ha
    /// enviado algo; si no, los de Docker ([`logs`]).
    pub fn module_logs(
        logs_project: &str,
        project_id: &str,
        module_id: &str,
        module_project: &str,
        since: &str,
        limit: u32,
    ) -> String {
        format!(
            "if docker compose -p {lp} ps --status running -q {svc} 2>/dev/null | grep -q .; then \
             e=$(mktemp); rc=0; \
             docker compose -p {lp} exec -T {svc} /usr/local/bin/app export --project-id {pid} --module-id {mid} \
             --since {since} --limit {limit} 2>\"$e\" || rc=$?; \
             if [ \"$rc\" -ne {never} ]; then cat \"$e\" >&2; rm -f \"$e\"; exit \"$rc\"; fi; rm -f \"$e\"; fi; {fallback}",
            lp = sh_quote(logs_project),
            svc = sh_quote(crate::templates::LOGS_HOST),
            pid = sh_quote(project_id),
            mid = sh_quote(module_id),
            since = sh_quote(since),
            never = NEVER_SENT,
            fallback = logs(module_project, since, limit),
        )
    }

    /// Código de salida de `export` si el módulo nunca envió logs (el de
    /// `myfactory_logs::export::NEVER_SENT`).
    pub const NEVER_SENT: i32 = 4;
}

/// Marca de tiempo válida para `--since` (solo dígitos, `-`, `:`, `.`, `T`, `Z`).
fn valid_since(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | '.' | 'T' | 'Z' | '+'))
}

/// Logs del módulo desplegado desde `since`, por SSH (para myfactory-logs).
/// Devuelve el nombre del módulo y las líneas.
pub async fn fetch_logs(
    ctx: &Ctx,
    project_id: &str,
    module_id: &str,
    since: &str,
    max_lines: u32,
) -> anyhow::Result<(String, Vec<String>)> {
    if !valid_since(since) {
        anyhow::bail!("since no es una fecha válida");
    }
    let p = ctx
        .memory
        .projects
        .clone()
        .get_project(GetProjectRequest {
            project_id: project_id.to_owned(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
        .into_inner();
    let module = ctx
        .memory
        .modules
        .clone()
        .get_module(myfactory_proto::memory::v1::GetModuleRequest {
            module_id: module_id.to_owned(),
        })
        .await
        .map_err(|s| anyhow::anyhow!("myfactory-memory: {}", s.message()))?
        .into_inner();
    if module.project_id != project_id {
        anyhow::bail!("el módulo es de otro proyecto");
    }
    let slug = worker::slug(&p.name);
    let (deploy_values, _) = values(ctx, project_id, "").await?;
    let cfg = config(&deploy_values, &slug).map_err(|e| anyhow::anyhow!(e))?;
    drop(deploy_values);
    let compose_project = format!("{slug}-{}", module.name);
    let out = ctx
        .remote
        .run(
            &cfg.target,
            &script::module_logs(
                &format!("{slug}-logs"),
                project_id,
                module_id,
                &compose_project,
                since,
                max_lines,
            ),
            None,
            Duration::from_secs(60),
        )
        .await?;
    if out.ssh_error {
        anyhow::bail!(remote::explain_ssh_error(&out.text, &cfg.target));
    }
    if !out.ok {
        anyhow::bail!("docker compose logs falló: {}", out.text.trim());
    }
    let lines = out
        .text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect();
    Ok((module.name, lines))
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

/// Valores del proyecto en claro: los `DEPLOY_*` y las variables de entorno
/// (destino `deploy`). Los secretos se descifran aquí.
pub(crate) async fn values(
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
    let module = job.module.clone();
    let Some(module_id) = job.module_id else {
        anyhow::bail!("este despliegue no es de un módulo: despliega cada módulo por separado");
    };
    let (deploy_values, shared_env) = values(ctx, &project, "").await?;
    let cfg = config(&deploy_values, &slug).map_err(|e| anyhow::anyhow!(e))?;
    drop(deploy_values);
    let target = &cfg.target;
    // El módulo, en su carpeta y con su proyecto de Compose.
    let base = format!("{}/{module}", cfg.path);
    if module.is_empty() || !remote::valid_path(&base) {
        anyhow::bail!("el nombre del módulo no sirve como carpeta en el servidor");
    }
    let compose_project = format!("{slug}-{module}");
    let gateway_project = format!("{slug}-gateway");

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
    // despliegue anterior del módulo.
    let (release, commit) = match job.rollback_of {
        Some(previous) => {
            drop(shared_env);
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
                    "Volviendo {module} a la release {} en {}@{}",
                    prev.release, target.user, target.host
                ),
            )
            .await;
            let out = run(script::exists(&base, &prev.release, &module), None, short).await?;
            log.add(
                &format!("comprobar {base}/releases/{}", prev.release),
                &out.text,
            );
            if !out.ok {
                anyhow::bail!(
                    "la release {} ya no está en el servidor (se conservan las {KEEP_RELEASES} últimas)",
                    prev.release
                );
            }
            (prev.release, prev.commit)
        }
        None => {
            let own_env = values(ctx, &project, &module_id.to_string()).await?.1;
            let release = release_name(&p.head_commit, chrono::Utc::now());
            store::set_deploy_target(&ctx.pool, job.id, &target.host, &p.head_commit, &release)
                .await?;
            let bundle = pack(
                ctx,
                job,
                &project,
                &module,
                &p.head_commit,
                &shared_env,
                &own_env,
                log,
            )
            .await?;
            drop(shared_env);
            drop(own_env);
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
                    "Subiendo la release {release} de {module} ({} KiB)",
                    bundle.len() / 1024
                ),
            )
            .await;
            let out = run(
                script::upload(&base, &release),
                Some(bundle),
                ctx.config.upload_timeout,
            )
            .await?;
            log.add(&format!("subir a {base}/releases/{release}"), &out.text);
            if !out.ok {
                anyhow::bail!("no se pudo subir la release: {}", out.text.trim());
            }
            (release, p.head_commit.clone())
        }
    };

    // Los logs del proyecto, antes del módulo: así envía desde que arranca.
    progress(ctx, job, "Poniendo al día los logs del proyecto").await;
    let out = run(
        script::logs_up(&cfg.path, &base, &release, &format!("{slug}-logs")),
        None,
        ctx.config.up_timeout,
    )
    .await?;
    log.add("logs del proyecto", &out.text);
    if !out.ok {
        log.warnings.push(format!(
            "No se pudieron poner en marcha los logs del proyecto ({}): el módulo se despliega igual, pero sus logs se leerán de Docker.",
            templates::LOGS_IMAGE
        ));
    } else if !out.text.contains("sin-logs")
        && parse_ps(&out.text)
            .get(templates::LOGS_HOST)
            .map(String::as_str)
            != Some("running")
    {
        log.warnings.push(
            "myfactory-logs no está en marcha en el servidor: revisa su registro (deploy/logs)."
                .into(),
        );
    }

    progress(ctx, job, format!("Construyendo y arrancando {module}")).await;
    let out = run(
        script::up(
            &base,
            &release,
            &module,
            &compose_project,
            &templates::network(&slug),
        ),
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

    // Los contenedores del módulo (y su base) deben seguir en marcha un rato
    // después de arrancar.
    progress(ctx, job, "Comprobando los contenedores").await;
    let mut states = BTreeMap::new();
    for attempt in 0..ctx.config.status_checks {
        tokio::time::sleep(ctx.config.status_interval).await;
        let out = run(
            script::status(&base, &release, &module, &compose_project),
            None,
            short,
        )
        .await?;
        states = parse_ps(&out.text);
        if attempt + 1 == ctx.config.status_checks {
            log.add("docker compose ps", &out.text);
        }
        if !states.is_empty() && states.values().all(|s| s == "running") {
            break;
        }
    }
    if states.is_empty() {
        anyhow::bail!("no se pudo leer el estado de los contenedores");
    }
    let down: Vec<String> = states
        .iter()
        .filter(|(_, s)| *s != "running")
        .map(|(n, s)| format!("{n} ({s})"))
        .collect();
    if !down.is_empty() {
        anyhow::bail!("contenedores que no siguen en marcha: {}", down.join(", "));
    }

    // La pasarela, aparte: se pone al día con la del commit desplegado.
    progress(ctx, job, "Poniendo al día la pasarela").await;
    log.warnings.extend(cfg.notes.iter().cloned());
    let edge_bundle = match &cfg.edge {
        Some(e) => {
            let e = e.clone();
            Some(tokio::task::spawn_blocking(move || edge::bundle(&e)).await??)
        }
        None => None,
    };
    let out = run(
        script::gateway_up(
            &cfg.path,
            &base,
            &release,
            &gateway_project,
            edge_bundle.is_some(),
        ),
        edge_bundle,
        // La primera vez descarga la imagen de Caddy.
        if cfg.edge.is_some() {
            ctx.config.up_timeout
        } else {
            short
        },
    )
    .await?;
    log.add("pasarela", &out.text);
    if !out.ok {
        log.warnings.push(
            "No se pudo poner al día la pasarela: el módulo está desplegado, pero puede que no se publique."
                .into(),
        );
    } else if !out.text.contains("sin-pasarela") {
        let gw = parse_ps(&out.text);
        if gw.get("gateway").map(String::as_str) != Some("running") {
            log.warnings
                .push("La pasarela no está en marcha: revisa su registro en el servidor.".into());
        }
        match &cfg.edge {
            Some(e) => {
                if gw.get("edge").map(String::as_str) != Some("running") {
                    log.warnings.push(
                        "La entrada pública (Caddy) no está en marcha: revisa su registro en el servidor."
                            .into(),
                    );
                }
                log.warnings.push(format!(
                    "La aplicación queda en https://{}{}. El DNS de {} debe apuntar a {} y el security group \
                     de la EC2 debe abrir 80 y 443 (Let's Encrypt pide el certificado por el 80). Cierra el 8080: \
                     por ahí se entra sin pasar por la entrada pública.",
                    e.domain,
                    if e.auth.is_some() { " (con usuario y contraseña)" } else { "" },
                    e.domain,
                    target.host
                ));
            }
            None => log.warnings.push(format!(
                "La aplicación queda en el puerto 8080 de {}: ábrelo en el security group de la EC2 \
                 (o pon {DOMAIN} para tener HTTPS).",
                target.host
            )),
        }
    }

    if job.rollback_of.is_none() {
        let out = run(script::prune(&base), None, short).await?;
        if !out.ok {
            log.warnings
                .push("No se pudieron borrar las releases antiguas del servidor.".into());
        }
    }
    Ok((target.host.clone(), commit))
}

/// Los módulos cuyos `.proto` usa un compose generado
/// (`proto-pedidos: "../pedidos/proto"`).
pub fn proto_deps(compose: &str) -> Vec<String> {
    static DEP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"proto-[a-z0-9-]+:\s*"?\.\./([a-z0-9][a-z0-9-]*)/proto"?"#)
            .expect("regex válida")
    });
    let mut deps: Vec<String> = DEP
        .captures_iter(compose)
        .map(|c| c[1].to_owned())
        .collect();
    deps.sort();
    deps.dedup();
    deps
}

/// Empaqueta, de `commit` (desde un worktree de lectura), el módulo, los
/// `.proto` que usa y la pasarela, con sus variables de entorno.
#[allow(clippy::too_many_arguments)]
async fn pack(
    ctx: &Ctx,
    job: &DeployRow,
    project: &str,
    module: &str,
    commit: &str,
    shared_env: &[(String, String)],
    own_env: &[(String, String)],
    log: &mut Log,
) -> anyhow::Result<Vec<u8>> {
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
    let compose = std::fs::read_to_string(root.join(templates::module_compose(module))).ok();
    let packed = match &compose {
        None => None,
        Some(compose) => {
            let (mut env, warnings) = env_for(module, shared_env, own_env);
            log.warnings.extend(warnings);
            // Con quién firma sus logs en myfactory-logs.
            if compose.contains(templates::LOGS_ADDR_VAR) {
                env.insert(PROJECT_ID_VAR.into(), project.to_owned());
                env.insert(
                    MODULE_ID_VAR.into(),
                    job.module_id.map(|m| m.to_string()).unwrap_or_default(),
                );
            }
            log.env = BTreeMap::from([(module.to_owned(), env.keys().cloned().collect())]);
            let mut extra = Vec::new();
            if !env.is_empty() {
                extra.push(Extra {
                    path: env_file(module),
                    content: env_yaml(module, &env).into_bytes(),
                    mode: 0o600,
                });
            }
            if let Some((text, warnings)) = dotenv(&env) {
                log.warnings.extend(warnings);
                if !text.is_empty() {
                    extra.push(Extra {
                        path: dotenv_file(module),
                        content: text.into_bytes(),
                        mode: 0o600,
                    });
                }
            }
            let mut only = vec![module.to_owned()];
            only.extend(
                proto_deps(compose)
                    .into_iter()
                    .map(|d| format!("{d}/proto")),
            );
            only.push("deploy/gateway".into());
            only.push("deploy/logs".into());
            let root = root.clone();
            Some(tokio::task::spawn_blocking(move || bundle(&root, &only, &extra)).await)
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
    if compose.is_none() {
        anyhow::bail!(
            "main no tiene {}: genera primero los ficheros de despliegue (Ship → Generar)",
            templates::module_compose(module)
        );
    }
    let (bytes, warnings) = packed
        .expect("hay compose")
        .context("la tarea de empaquetado falló")??;
    log.warnings.extend(warnings);
    Ok(bytes)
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
            path: env_file("web"),
            content: b"services: {}\n".to_vec(),
            mode: 0o600,
        }];
        let (bytes, warnings) = bundle(d.path(), &[], &extra).unwrap();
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
                "deploy/compose.yaml",
                "web/compose.env.yaml",
                "web/package.json"
            ]
        );
        assert_eq!(names[1].1, 0o600, "las variables solo las lee su dueño");
        assert!(warnings[0].contains("enlaces simbólicos"));

        // Un módulo: solo su carpeta, los .proto que usa y la pasarela.
        w("pagos/proto/pagos.proto");
        w("pagos/src/main.rs");
        w("deploy/gateway/nginx.conf");
        let only = [
            "web".to_string(),
            "pagos/proto".into(),
            "deploy/gateway".into(),
            "no-existe".into(),
        ];
        let (bytes, _) = bundle(d.path(), &only, &[]).unwrap();
        let mut paths: Vec<String> = tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..]))
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                "deploy/gateway/nginx.conf",
                "pagos/proto/pagos.proto",
                "web/package.json"
            ]
        );
    }

    #[test]
    fn protos_a_module_uses() {
        let compose = "    build:\n      context: \".\"\n      additional_contexts:\n        proto-pedidos: \"../pedidos/proto\"\n        proto-pagos-core: \"../pagos-core/proto\"\n";
        assert_eq!(proto_deps(compose), ["pagos-core", "pedidos"]);
        assert!(proto_deps("services: {}").is_empty());
    }

    #[test]
    fn scripts_quote_everything() {
        assert_eq!(
            script::upload("myfactory/tienda/api", "20261114-abc"),
            "set -eu; rm -rf 'myfactory/tienda/api/releases/20261114-abc.tmp'; mkdir -p 'myfactory/tienda/api/releases/20261114-abc.tmp'; \
             tar -xzf - -C 'myfactory/tienda/api/releases/20261114-abc.tmp'; rm -rf 'myfactory/tienda/api/releases/20261114-abc'; \
             mv 'myfactory/tienda/api/releases/20261114-abc.tmp' 'myfactory/tienda/api/releases/20261114-abc'; echo subido"
        );
        let up = script::up("/srv/t/api", "r1", "api", "tienda-api", "tienda-net");
        assert!(
            up.starts_with("set -eu; docker network inspect 'tienda-net' >/dev/null 2>&1 || docker network create 'tienda-net'"),
            "{up}"
        );
        assert!(up.contains("cd '/srv/t/api/releases/r1/api'; f='-f compose.yaml'; [ -f compose.env.yaml ] && f=\"$f -f compose.env.yaml\"; docker compose -p 'tienda-api' $f up -d --build"), "{up}");
        assert!(up.ends_with("ln -sfn 'releases/r1' '/srv/t/api/current'"));
        assert_eq!(
            script::exists("/srv/t/api", "r1", "api"),
            "test -f '/srv/t/api/releases/r1/api'/compose.yaml && echo existe"
        );
        let gw = script::gateway_up("/srv/t", "/srv/t/api", "r1", "tienda-gateway", false);
        assert!(gw.contains("[ -f '/srv/t/api/releases/r1/deploy/gateway'/compose.yaml ] || { echo sin-pasarela; exit 0; }"), "{gw}");
        assert!(gw.contains("cp '/srv/t/api/releases/r1/deploy/gateway'/compose.yaml '/srv/t/api/releases/r1/deploy/gateway'/nginx.conf '/srv/t/gateway'/"), "{gw}");
        assert!(
            gw.contains("docker compose -p 'tienda-gateway' $f exec -T gateway nginx -s reload")
        );
        assert!(script::prune("p").contains("tail -n +6"));
        let lg = script::logs_up("/srv/t", "/srv/t/api", "r1", "tienda-logs");
        assert!(lg.contains("[ -f '/srv/t/api/releases/r1/deploy/logs'/compose.yaml ] || { echo sin-logs; exit 0; }"), "{lg}");
        assert!(
            lg.contains("cd '/srv/t/logs'; if [ ! -f .env ]; then umask 077;"),
            "{lg}"
        );
        assert!(lg.contains("docker compose -p 'tienda-logs' up -d"), "{lg}");
        let ml = script::module_logs(
            "tienda-logs",
            "p1",
            "m1",
            "tienda-api",
            "2026-11-19T10:00:00Z",
            50,
        );
        assert!(
            ml.starts_with(
                "if docker compose -p 'tienda-logs' ps --status running -q 'myfactory-logs'"
            ),
            "{ml}"
        );
        assert!(ml.contains("exec -T 'myfactory-logs' /usr/local/bin/app export --project-id 'p1' --module-id 'm1' --since '2026-11-19T10:00:00Z' --limit 50"), "{ml}");
        assert!(ml.contains("if [ \"$rc\" -ne 4 ]"), "{ml}");
        assert!(
            ml.ends_with(&script::logs("tienda-api", "2026-11-19T10:00:00Z", 50)),
            "{ml}"
        );
    }

    #[test]
    fn services_of_generated_compose() {
        let compose = "# x\nname: \"t\"\n\nservices:\n  web:\n    build:\n      context: \"../web\"\n  api:\n    expose:\n      - \"3000\"\n  gateway:\n    image: x\n";
        assert_eq!(services_of(compose), ["web", "api", "gateway"]);
        assert!(services_of("name: x\n").is_empty());
    }

    #[test]
    fn env_per_module() {
        let pairs = |xs: &[(&str, &str)]| -> Vec<(String, String)> {
            xs.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let shared = pairs(&[
            ("LOG_LEVEL", "info"),
            ("api.DATABASE_URL", "postgres://u:p$x@db/app"),
            ("api.LOG_LEVEL", "debug"),
            ("otro.X", "1"),
            ("api.mal-nombre", "1"),
            ("DEPLOY_HOST", "1.2.3.4"),
        ]);
        let (web, _) = env_for("web", &shared, &[]);
        assert_eq!(
            web,
            BTreeMap::from([("LOG_LEVEL".to_string(), "info".to_string())])
        );
        let (api, warnings) = env_for("api", &shared, &[]);
        assert_eq!(
            api["LOG_LEVEL"], "debug",
            "la antigua api.X manda sobre la compartida"
        );
        assert_eq!(api["DATABASE_URL"], "postgres://u:p$x@db/app");
        assert!(!api.contains_key("X") && !api.contains_key("DEPLOY_HOST"));
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("api.mal-nombre"));
        // Las del propio módulo mandan sobre todo.
        let (api, _) = env_for(
            "api",
            &shared,
            &pairs(&[("LOG_LEVEL", "warn"), ("1MAL", "x")]),
        );
        assert_eq!(api["LOG_LEVEL"], "warn");
        assert!(!api.contains_key("1MAL"));

        let y = env_yaml("api", &api);
        let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&y).unwrap();
        assert_eq!(v["services"]["api"]["environment"]["LOG_LEVEL"], "warn");
        assert!(y.starts_with("# Variables"));

        // Las claves de sus bases, también para Compose.
        let mut db = BTreeMap::from([
            ("POSTGRES_PASSWORD".to_string(), "s3cr$t".to_string()),
            ("MYSQL_ROOT_PASSWORD".to_string(), "otra".to_string()),
        ]);
        assert_eq!(
            dotenv(&db),
            Some((
                "POSTGRES_PASSWORD='s3cr$t'\nMYSQL_ROOT_PASSWORD='otra'\n".to_string(),
                vec![]
            ))
        );
        db.insert("POSTGRES_PASSWORD".into(), "a'b".into());
        let (text, warnings) = dotenv(&db).unwrap();
        assert_eq!(text, "MYSQL_ROOT_PASSWORD='otra'\n");
        assert_eq!(warnings.len(), 1);
        assert_eq!(dotenv(&BTreeMap::new()), None);
    }

    #[test]
    fn env_yaml_survives_any_value() {
        let env = BTreeMap::from([(
            "RARO".to_string(),
            "a\"b'c\nd: e # f ${HOME} \\".to_string(),
        )]);
        let y = env_yaml("api", &env);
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

    #[test]
    fn edge_from_values() {
        let (e, notes) = edge_config(None, None).unwrap();
        assert!(e.is_none() && notes.is_empty());
        // Contraseña sin dominio: se avisa, no se usa.
        let (e, notes) = edge_config(None, Some("cliente:una-clave-larga")).unwrap();
        assert!(e.is_none());
        assert!(notes[0].contains(DOMAIN), "{notes:?}");
        // Dominio sin contraseña: abierto, con aviso.
        let (e, notes) = edge_config(Some("Pruebas.Ejemplo.com"), None).unwrap();
        assert_eq!(e.unwrap().domain, "pruebas.ejemplo.com");
        assert!(notes[0].contains(BASIC_AUTH));
        let (e, notes) =
            edge_config(Some("pruebas.ejemplo.com"), Some("cliente:p4ss:con:dos")).unwrap();
        assert!(notes.is_empty());
        assert_eq!(
            e.unwrap().auth,
            Some(("cliente".to_owned(), "p4ss:con:dos".to_owned()))
        );
        for (domain, auth, msg) in [
            ("1.2.3.4", None, DOMAIN),
            ("localhost", None, DOMAIN),
            ("-x.ejemplo.com", None, DOMAIN),
            ("ejemplo.com", Some("sin-dos-puntos"), BASIC_AUTH),
            ("ejemplo.com", Some("a b:12345678"), "usuario"),
            ("ejemplo.com", Some("cliente:corta"), "8 caracteres"),
        ] {
            let e = edge_config(Some(domain), auth).unwrap_err();
            assert!(e.contains(msg), "{domain} {auth:?}: {e}");
        }
        // Llega a la configuración completa.
        let c = config(
            &values(&[
                (HOST, "1.2.3.4"),
                (SSH_KEY, KEY),
                (HOST_KEY, "ssh-ed25519 AAAA"),
                (DOMAIN, "pruebas.ejemplo.com"),
            ]),
            "p",
        )
        .unwrap();
        assert_eq!(c.edge.unwrap().domain, "pruebas.ejemplo.com");
    }

    #[test]
    fn edge_files() {
        let e = Edge {
            domain: "pruebas.ejemplo.com".into(),
            auth: Some(("cliente".into(), "una-clave-larga".into())),
        };
        let c = edge::caddyfile(&e, Some("$2b$12$hash"));
        assert!(c.starts_with("# Lo escribe"));
        assert!(c.contains("pruebas.ejemplo.com {"));
        assert!(c.contains("basic_auth {\n        cliente $2b$12$hash\n    }"));
        assert!(c.contains("reverse_proxy gateway:8080"));
        assert!(!c.contains("una-clave-larga"));
        let open = edge::caddyfile(
            &Edge {
                auth: None,
                ..e.clone()
            },
            None,
        );
        assert!(!open.contains("basic_auth"));

        let y: serde_json::Value = serde_yaml_ng::from_str(&edge::compose()).unwrap();
        let svc = &y["services"]["edge"];
        assert_eq!(svc["ports"][1], "443:443");
        assert_eq!(svc["volumes"][0], "./edge:/etc/caddy:ro");
        assert_eq!(svc["networks"][0], "project");

        // El paquete: el compose y el Caddyfile (0600) con el hash, nunca la clave.
        let gz = edge::bundle(&e).unwrap();
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&gz[..]));
        let mut files = BTreeMap::new();
        for f in tar.entries().unwrap() {
            let mut f = f.unwrap();
            let mode = f.header().mode().unwrap();
            let mut text = String::new();
            f.read_to_string(&mut text).unwrap();
            files.insert(f.path().unwrap().display().to_string(), (mode, text));
        }
        let (mode, caddy) = &files["edge/Caddyfile"];
        assert_eq!(*mode, 0o600);
        assert!(!caddy.contains("una-clave-larga"));
        let hash = caddy
            .lines()
            .find_map(|l| l.trim().strip_prefix("cliente "))
            .unwrap();
        assert!(bcrypt::verify("una-clave-larga", hash).unwrap());
        assert!(files.contains_key(edge::COMPOSE));
    }

    #[test]
    fn gateway_script_with_and_without_edge() {
        let with = script::gateway_up("srv/p", "srv/p/web", "r1", "p-gateway", true);
        assert!(with.contains("tar -xzf -"));
        assert!(with.contains("f=\"-f compose.yaml -f compose.edge.yaml\""));
        assert!(with.contains("$f up -d --remove-orphans"));
        assert!(with.contains("caddy reload"));
        // Sin gateway en la release, sale antes de leer nada.
        assert!(with.find("sin-pasarela").unwrap() < with.find("tar -xzf").unwrap());
        let without = script::gateway_up("srv/p", "srv/p/web", "r1", "p-gateway", false);
        assert!(without.contains("rm -f compose.edge.yaml"));
        assert!(!without.contains("tar") && !without.contains("caddy"));
        assert!(without.contains("$f up -d --remove-orphans"));
    }
}
