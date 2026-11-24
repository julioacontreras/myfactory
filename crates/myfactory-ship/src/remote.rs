//! Órdenes en el servidor del proyecto por SSH.
//!
//! El servidor se verifica siempre con su clave pública (`DEPLOY_HOST_KEY`):
//! nunca se acepta una clave desconocida. La clave privada de SSH solo existe
//! en un fichero temporal (0600) mientras dura la conexión.
//!
//! Todo lo que llega de los valores del proyecto se valida aquí antes de
//! usarse en los argumentos de `ssh` o en las órdenes remotas.

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

static HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?\.)*[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$|^[0-9A-Fa-f:]{2,39}$")
        .expect("regex válida")
});
static USER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z_][a-z0-9_-]{0,31}$").expect("regex válida"));
static PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/?[A-Za-z0-9_][A-Za-z0-9._/-]{0,199}$").expect("regex válida"));
static HOST_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:\S+\s+)?((?:ssh-ed25519|ssh-rsa|ecdsa-sha2-nistp(?:256|384|521)|sk-ssh-ed25519@openssh\.com|sk-ecdsa-sha2-nistp256@openssh\.com))\s+([A-Za-z0-9+/]+={0,3})(?:\s.*)?$",
    )
    .expect("regex válida")
});

/// Servidor y credenciales, ya validados.
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Clave privada de SSH (texto OpenSSH o PEM). Nunca se registra.
    pub key: String,
    /// Claves públicas del servidor: (tipo, base64).
    pub host_keys: Vec<(String, String)>,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("key", &"[oculta]")
            .finish()
    }
}

impl Target {
    /// Línea de known_hosts para este servidor.
    pub fn known_hosts(&self) -> String {
        let pattern = if self.port == 22 {
            self.host.clone()
        } else {
            format!("[{}]:{}", self.host, self.port)
        };
        self.host_keys
            .iter()
            .map(|(t, k)| format!("{pattern} {t} {k}\n"))
            .collect()
    }
}

pub fn valid_host(h: &str) -> bool {
    h.len() <= 253 && HOST.is_match(h)
}

pub fn valid_user(u: &str) -> bool {
    USER.is_match(u)
}

/// Carpeta del servidor: absoluta o relativa a la carpeta de la persona, sin
/// `..`, sin comillas ni espacios.
pub fn valid_path(p: &str) -> bool {
    PATH.is_match(p)
        && p != "/"
        && p.split('/').all(|part| part != ".." && part != ".")
        && !p.contains("//")
}

/// Claves del servidor a partir de la salida de `ssh-keyscan` (se ignoran
/// los comentarios). Error si no hay ninguna válida.
pub fn parse_host_keys(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut keys = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let c = HOST_KEY.captures(line).ok_or_else(|| {
            "DEPLOY_HOST_KEY no es una clave de servidor válida: copia la salida de \
             ssh-keyscan <servidor>"
                .to_owned()
        })?;
        keys.push((c[1].to_owned(), c[2].to_owned()));
    }
    if keys.is_empty() {
        return Err("DEPLOY_HOST_KEY está vacía: copia la salida de ssh-keyscan <servidor>".into());
    }
    Ok(keys)
}

pub fn valid_private_key(k: &str) -> bool {
    let k = k.trim();
    k.starts_with("-----BEGIN ") && k.contains("PRIVATE KEY-----") && k.ends_with("-----")
}

/// Texto entre comillas simples para la shell remota. Los valores ya están
/// validados y no tienen comillas; esto es una segunda defensa.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Resultado de una orden remota.
#[derive(Clone, Debug, Default)]
pub struct Output {
    pub ok: bool,
    /// stdout y stderr juntos, cortados.
    pub text: String,
    /// Falló la conexión SSH, no la orden (ssh sale con 255).
    pub ssh_error: bool,
}

/// Explica un fallo de la conexión SSH.
pub fn explain_ssh_error(text: &str, target: &Target) -> String {
    let t = text.to_lowercase();
    if t.contains("host key verification failed") || t.contains("host key for") {
        format!(
            "la clave del servidor {} no coincide con DEPLOY_HOST_KEY: si el servidor es nuevo, \
             vuelve a copiar la salida de ssh-keyscan; si no, alguien podría estar suplantándolo",
            target.host
        )
    } else if t.contains("permission denied") {
        format!(
            "el servidor rechazó la clave DEPLOY_SSH_KEY para el usuario {}",
            target.user
        )
    } else if t.contains("connection refused")
        || t.contains("timed out")
        || t.contains("no route to host")
        || t.contains("could not resolve")
    {
        format!(
            "no se pudo conectar con {}:{} ({}). Revisa DEPLOY_HOST, DEPLOY_PORT y el security group",
            target.host,
            target.port,
            text.trim()
        )
    } else {
        format!("falló la conexión SSH con {}: {}", target.host, text.trim())
    }
}

/// Ejecuta órdenes en el servidor. Las pruebas usan uno falso.
#[tonic::async_trait]
pub trait Remote: Send + Sync + 'static {
    async fn run(
        &self,
        target: &Target,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
    ) -> anyhow::Result<Output>;

    /// Un túnel a `host:port` visto desde el servidor: escucha en
    /// `127.0.0.1:<puerto>` de aquí mientras viva el [`Tunnel`].
    async fn forward(&self, _target: &Target, _host: &str, _port: u16) -> anyhow::Result<Tunnel> {
        anyhow::bail!("este servidor no admite túneles")
    }
}

/// Un túnel SSH abierto: se cierra al soltarlo.
pub struct Tunnel {
    /// Puerto local (en 127.0.0.1).
    pub port: u16,
    _child: Option<tokio::process::Child>,
    _dir: Option<tempfile::TempDir>,
}

impl Tunnel {
    /// Un túnel que no es de SSH (pruebas): solo el puerto.
    pub fn local(port: u16) -> Self {
        Self {
            port,
            _child: None,
            _dir: None,
        }
    }
}

/// Salida máxima que se guarda de una orden.
const MAX_OUTPUT: usize = 64 * 1024;

fn tail(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    if s.len() <= MAX_OUTPUT {
        return s.into_owned();
    }
    let mut start = s.len() - MAX_OUTPUT;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("[…]\n{}", &s[start..])
}

/// Usa el cliente `ssh` de OpenSSH.
pub struct Ssh {
    pub bin: String,
}

impl Default for Ssh {
    fn default() -> Self {
        Self { bin: "ssh".into() }
    }
}

fn spawn_error(e: std::io::Error) -> anyhow::Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        anyhow::anyhow!("no está instalado el cliente ssh")
    } else {
        anyhow::anyhow!("no se pudo ejecutar ssh: {e}")
    }
}

impl Ssh {
    /// `ssh` con la clave y el known_hosts del servidor en ficheros
    /// temporales (viven lo que la carpeta devuelta), sin el destino.
    fn command(
        &self,
        target: &Target,
    ) -> anyhow::Result<(tokio::process::Command, tempfile::TempDir)> {
        use std::io::Write;

        let dir = tempfile::Builder::new().prefix("ssh-").tempdir()?;
        let key_path = dir.path().join("key");
        {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut f = options.open(&key_path)?;
            f.write_all(target.key.trim().as_bytes())?;
            f.write_all(b"\n")?;
        }
        let known = dir.path().join("known_hosts");
        std::fs::write(&known, target.known_hosts())?;

        let mut cmd = tokio::process::Command::new(&self.bin);
        cmd.arg("-F")
            .arg("/dev/null")
            .arg("-i")
            .arg(&key_path)
            .args(["-o", "IdentitiesOnly=yes"])
            .args(["-o", "BatchMode=yes"])
            .args(["-o", "StrictHostKeyChecking=yes"])
            .arg("-o")
            .arg(format!("UserKnownHostsFile={}", known.display()))
            .args(["-o", "GlobalKnownHostsFile=/dev/null"])
            .args(["-o", "ConnectTimeout=20"])
            .args(["-o", "ServerAliveInterval=15"])
            .args(["-o", "ServerAliveCountMax=4"])
            .args(["-o", "LogLevel=ERROR"])
            .arg("-p")
            .arg(target.port.to_string())
            .arg("-l")
            .arg(&target.user);
        Ok((cmd, dir))
    }
}

/// Cuánto se espera a que el túnel acepte conexiones.
const TUNNEL_WAIT: Duration = Duration::from_secs(25);

#[tonic::async_trait]
impl Remote for Ssh {
    async fn run(
        &self,
        target: &Target,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
    ) -> anyhow::Result<Output> {
        use tokio::io::AsyncWriteExt;

        let (mut cmd, _dir) = self.command(target)?;
        cmd.arg("--")
            .arg(&target.host)
            .arg(script)
            .stdin(if stdin.is_some() {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::null()
            })
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(spawn_error)?;
        if let Some(data) = stdin {
            let mut pipe = child.stdin.take().expect("stdin configurado");
            tokio::spawn(async move {
                let _ = pipe.write_all(&data).await;
                let _ = pipe.shutdown().await;
            });
        }
        let out = match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Ok(r) => r?,
            Err(_) => anyhow::bail!("la orden remota tardó más de {} s", timeout.as_secs()),
        };
        let mut all = out.stdout;
        all.extend_from_slice(&out.stderr);
        Ok(Output {
            ok: out.status.success(),
            text: tail(&all),
            ssh_error: out.status.code() == Some(255),
        })
    }

    async fn forward(&self, target: &Target, host: &str, port: u16) -> anyhow::Result<Tunnel> {
        use tokio::io::AsyncReadExt;

        if !valid_host(host) {
            anyhow::bail!("{host} no es un destino válido para el túnel");
        }
        // Un puerto libre de aquí para el extremo local.
        let local = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        let (mut cmd, dir) = self.command(target)?;
        cmd.args(["-o", "ExitOnForwardFailure=yes"])
            .arg("-N")
            .arg("-L")
            .arg(format!("127.0.0.1:{local}:{host}:{port}"))
            .arg("--")
            .arg(&target.host)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(spawn_error)?;
        let deadline = tokio::time::Instant::now() + TUNNEL_WAIT;
        loop {
            if let Some(status) = child.try_wait()? {
                let mut err = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ = e.read_to_string(&mut err).await;
                }
                if status.code() == Some(255) {
                    anyhow::bail!(explain_ssh_error(&err, target));
                }
                anyhow::bail!("no se pudo abrir el túnel SSH: {}", err.trim());
            }
            if tokio::net::TcpStream::connect(("127.0.0.1", local))
                .await
                .is_ok()
            {
                return Ok(Tunnel {
                    port: local,
                    _child: Some(child),
                    _dir: Some(dir),
                });
            }
            if tokio::time::Instant::now() >= deadline {
                anyhow::bail!(
                    "el túnel SSH con {} no respondió en {} s",
                    target.host,
                    TUNNEL_WAIT.as_secs()
                );
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_users_paths() {
        for ok in [
            "ec2-3-1-2-3.eu-west-1.compute.amazonaws.com",
            "10.0.0.5",
            "app",
            "fe80::1",
        ] {
            assert!(valid_host(ok), "{ok}");
        }
        for bad in [
            "",
            "-oProxyCommand=x",
            "a b",
            "a;b",
            "host:22",
            "a..b",
            "x$(id)",
        ] {
            assert!(!valid_host(bad), "{bad}");
        }
        assert!(valid_user("ubuntu") && valid_user("ec2-user"));
        assert!(!valid_user("-o") && !valid_user("Root") && !valid_user("a b"));
        for ok in ["myfactory/tienda", "/srv/apps/tienda", "apps"] {
            assert!(valid_path(ok), "{ok}");
        }
        for bad in [
            "/", "", "../x", "a/../b", "a b", "a'b", "a;b", "~/x", "a//b", "./x", "-rf",
        ] {
            assert!(!valid_path(bad), "{bad}");
        }
    }

    #[test]
    fn host_keys_from_keyscan() {
        let scan = "# 1.2.3.4:22 SSH-2.0-OpenSSH_9.6\n1.2.3.4 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMq\n\
                    1.2.3.4 ecdsa-sha2-nistp256 AAAAE2VjZHNh=\n";
        let keys = parse_host_keys(scan).unwrap();
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].0, "ssh-ed25519");
        // También sin el nombre del servidor delante.
        assert_eq!(parse_host_keys("ssh-ed25519 AAAAC3Nz").unwrap().len(), 1);
        assert!(parse_host_keys("# solo comentarios\n").is_err());
        assert!(parse_host_keys("1.2.3.4 ssh-dss AAAA").is_err());
        assert!(parse_host_keys("ssh-ed25519 AAAA$(id)").is_err());

        let t = Target {
            host: "1.2.3.4".into(),
            port: 2222,
            user: "ubuntu".into(),
            key: "-----BEGIN OPENSSH PRIVATE KEY-----\nx\n-----END OPENSSH PRIVATE KEY-----".into(),
            host_keys: keys,
        };
        assert!(
            t.known_hosts()
                .starts_with("[1.2.3.4]:2222 ssh-ed25519 AAAAC3")
        );
        assert!(
            !format!("{t:?}").contains("BEGIN"),
            "la clave no se muestra"
        );
    }

    #[test]
    fn private_keys_and_quoting() {
        assert!(valid_private_key(
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n"
        ));
        assert!(!valid_private_key("ssh-ed25519 AAAA"));
        assert_eq!(sh_quote("a'b"), r"'a'\''b'");
    }
}
