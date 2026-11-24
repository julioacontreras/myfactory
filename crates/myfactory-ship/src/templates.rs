//! Plantillas de los ficheros de despliegue.
//!
//! Cada fichero empieza con [`MARK`]. Al volver a generar solo se reescriben
//! los que siguen teniendo esa marca en la primera línea: si una persona edita
//! un fichero y la borra, queda como suyo y no se toca más.
//!
//! Los valores que llegan de fuera (órdenes, carpetas, nombres) ya están
//! validados ([`crate::fill::valid_command`], nombres de módulo) y se escriben
//! con comillas de JSON donde el formato lo admite.

use crate::detect::{Backing, Ecosystem, Serve, Spec};

/// Primera línea de todo fichero generado.
pub const MARK: &str = "# Generado por myfactory-ship. Si lo editas, borra esta línea para que no se vuelva a generar.";

/// Imágenes base, con la versión fijada.
pub const NODE_IMAGE: &str = "node:22-bookworm-slim";
pub const PYTHON_IMAGE: &str = "python:3.12-slim-bookworm";
pub const GO_IMAGE: &str = "golang:1.25-bookworm";
pub const GO_RUNTIME: &str = "gcr.io/distroless/static-debian12:nonroot";
pub const RUST_IMAGE: &str = "rust:1-slim-bookworm";
pub const DEBIAN_RUNTIME: &str = "debian:bookworm-slim";
/// NGINX sin root, escuchando en 8080.
pub const NGINX_IMAGE: &str = "nginxinc/nginx-unprivileged:1.27-alpine";

/// Fichero que se va a escribir: ruta relativa a la raíz del repositorio.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub path: String,
    pub content: String,
}

/// Lo que se sabe de un módulo para generar sus ficheros y los del proyecto.
#[derive(Clone, Debug)]
pub struct ModuleInfo {
    pub name: String,
    pub kind: String,
    pub spec: Spec,
}

impl ModuleInfo {
    /// Tiene plantilla (si no, no entra en el Compose ni en el workflow).
    pub fn deployable(&self) -> bool {
        self.spec.ecosystem.is_some() || self.spec.serve == Serve::Static
    }
}

/// Texto en JSON: sirve de cadena entre comillas en Dockerfile (forma exec)
/// y en YAML.
fn q(s: &str) -> String {
    serde_json::to_string(s).expect("una cadena siempre se serializa")
}

/// CMD que avisa de que falta un dato, para que la imagen no arranque en
/// silencio con algo inventado.
fn missing(what: &str) -> String {
    format!(
        "CMD [\"sh\", \"-c\", {}]\n",
        q(&format!(
            "echo 'Falta {what}: edita este Dockerfile' >&2; exit 1"
        ))
    )
}

fn cmd_sh(command: &str) -> String {
    format!("CMD [\"sh\", \"-c\", {}]\n", q(&format!("exec {command}")))
}

/// Ficheros de un módulo: Dockerfile, .dockerignore y, si es un frontend
/// estático, su configuración de NGINX.
pub fn module_files(m: &ModuleInfo) -> Vec<File> {
    if !m.deployable() {
        return Vec::new();
    }
    let s = &m.spec;
    let mut files = vec![
        File {
            path: format!("{}/Dockerfile", m.name),
            content: dockerfile(&m.name, s),
        },
        File {
            path: format!("{}/.dockerignore", m.name),
            content: dockerignore(s.ecosystem),
        },
    ];
    if s.serve == Serve::Static {
        files.push(File {
            path: format!("{}/nginx.spa.conf", m.name),
            content: spa_conf(),
        });
    }
    files
}

fn dockerfile(name: &str, s: &Spec) -> String {
    let mut d = format!("{MARK}\n");
    match (s.ecosystem, s.serve) {
        (_, Serve::Static) => static_site(&mut d, s),
        (Some(Ecosystem::Node), _) => node_server(&mut d, s),
        (Some(Ecosystem::Python), _) => python(&mut d, s),
        (Some(Ecosystem::Go), _) => go(&mut d, s),
        (Some(Ecosystem::Rust), _) => rust(&mut d, name, s),
        (None, Serve::Server) => unreachable!("sin plantilla: se filtra antes"),
    }
    d
}

fn node_install(d: &mut String, s: &Spec) {
    let pm = s
        .package_manager
        .expect("Node siempre tiene gestor de paquetes");
    if pm.needs_corepack() {
        d.push_str("RUN corepack enable\n");
    }
    d.push_str(&format!(
        "COPY {} ./\nRUN {}\nCOPY . .\n",
        pm.manifests(),
        pm.install()
    ));
}

/// Frontend estático: se compila (si hace falta) y lo sirve NGINX en 8080.
fn static_site(d: &mut String, s: &Spec) {
    let needs_build = s.ecosystem == Some(Ecosystem::Node) && !s.build_command.is_empty();
    if needs_build {
        d.push_str(&format!("\nFROM {NODE_IMAGE} AS build\nWORKDIR /app\n"));
        node_install(d, s);
        d.push_str(&format!("RUN {}\n", s.build_command));
    }
    d.push_str(&format!(
        "\nFROM {NGINX_IMAGE}\nCOPY nginx.spa.conf /etc/nginx/conf.d/default.conf\n"
    ));
    if s.output_dir.is_empty() {
        d.push_str(&format!(
            "# Falta la carpeta de salida de la build: cópiala a /usr/share/nginx/html.\n{}",
            missing("la carpeta de salida de la build")
        ));
        return;
    }
    let out = s.output_dir.trim_matches('/');
    let src = if out == "." || out.is_empty() {
        String::from(".")
    } else {
        out.to_owned()
    };
    if needs_build {
        d.push_str(&format!(
            "COPY --from=build /app/{src}/ /usr/share/nginx/html/\n"
        ));
    } else {
        d.push_str(&format!("COPY {src}/ /usr/share/nginx/html/\n"));
    }
    d.push_str("EXPOSE 8080\n");
}

fn node_server(d: &mut String, s: &Spec) {
    d.push_str(&format!("\nFROM {NODE_IMAGE}\nWORKDIR /app\n"));
    node_install(d, s);
    if !s.build_command.is_empty() {
        d.push_str(&format!("RUN {}\n", s.build_command));
    }
    d.push_str(&format!(
        "ENV NODE_ENV=production PORT={port}\nUSER node\nEXPOSE {port}\n",
        port = s.port
    ));
    if s.start_command.is_empty() {
        d.push_str(&missing("la orden que arranca el servidor"));
    } else {
        d.push_str(&cmd_sh(&s.start_command));
    }
}

fn python(d: &mut String, s: &Spec) {
    d.push_str(&format!(
        "\nFROM {PYTHON_IMAGE}\nWORKDIR /app\nENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1\n"
    ));
    if s.python_requirements {
        d.push_str(
            "COPY requirements.txt ./\nRUN pip install --no-cache-dir -r requirements.txt\nCOPY . .\n",
        );
    } else {
        d.push_str("COPY . .\nRUN pip install --no-cache-dir .\n");
    }
    d.push_str(&format!(
        "RUN useradd --system --uid 10001 app\nUSER app\nENV PORT={port}\nEXPOSE {port}\n",
        port = s.port
    ));
    if s.start_command.is_empty() {
        d.push_str(&missing("la orden que arranca el servidor"));
    } else {
        d.push_str(&cmd_sh(&s.start_command));
    }
}

fn go(d: &mut String, s: &Spec) {
    let main = if s.go_main.is_empty() {
        "."
    } else {
        &s.go_main
    };
    d.push_str(&format!(
        "\nFROM {GO_IMAGE} AS build\nWORKDIR /src\nCOPY go.mod go.sum* ./\nRUN go mod download\nCOPY . .\n\
         RUN CGO_ENABLED=0 go build -trimpath -ldflags=\"-s -w\" -o /out/app {main}\n\
         \nFROM {GO_RUNTIME}\nCOPY --from=build /out/app /app\nENV PORT={port}\nEXPOSE {port}\nENTRYPOINT [\"/app\"]\n",
        port = s.port
    ));
}

fn rust(d: &mut String, name: &str, s: &Spec) {
    if s.rust_bin.is_empty() {
        d.push_str(&format!(
            "\nFROM {RUST_IMAGE}\n# Falta el binario que se despliega (cargo build --release --bin <nombre>).\n{}",
            missing("el binario que hay que compilar")
        ));
        return;
    }
    let locked = if s.rust_locked { " --locked" } else { "" };
    // Con contratos de otros módulos, se compila en /work/<módulo> y cada
    // .proto va a /work/<otro>/proto: así `../<otro>/proto` de build.rs
    // apunta al mismo sitio que en el repositorio.
    let (workdir, protos) = if s.proto_deps.is_empty() {
        ("/src".to_owned(), String::new())
    } else {
        let copies: String = s
            .proto_deps
            .iter()
            .map(|dep| format!("COPY --from=proto-{dep} . /work/{dep}/proto\n"))
            .collect();
        (format!("/work/{name}"), copies)
    };
    d.push_str(&format!(
        "\nFROM {RUST_IMAGE} AS build\nWORKDIR {workdir}\nCOPY . .\n{protos}\
         RUN cargo build --release{locked} --bin {bin} && cp target/release/{bin} /out-app\n\
         \nFROM {DEBIAN_RUNTIME}\nRUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \\\n \
         && rm -rf /var/lib/apt/lists/* && useradd --system --uid 10001 app\n\
         COPY --from=build /out-app /usr/local/bin/app\nUSER app\nENV PORT={port}\nEXPOSE {port}\n\
         ENTRYPOINT [\"/usr/local/bin/app\"]\n",
        bin = s.rust_bin,
        port = s.port
    ));
}

fn dockerignore(eco: Option<Ecosystem>) -> String {
    let mut lines = vec![
        MARK,
        ".git",
        ".env",
        ".env.*",
        "*.log",
        "Dockerfile",
        ".dockerignore",
    ];
    match eco {
        Some(Ecosystem::Node) => {
            lines.extend(["node_modules", "dist", "build", ".next", "coverage"])
        }
        Some(Ecosystem::Python) => {
            lines.extend(["__pycache__", "*.pyc", ".venv", "venv", ".pytest_cache"])
        }
        Some(Ecosystem::Go) => lines.extend(["vendor", "bin"]),
        Some(Ecosystem::Rust) => lines.push("target"),
        None => {}
    }
    lines.join("\n") + "\n"
}

fn spa_conf() -> String {
    format!(
        "{MARK}\n# Frontend de una sola página: las rutas que no son ficheros van a index.html.\n\
         server {{\n    listen 8080;\n    root /usr/share/nginx/html;\n    index index.html;\n\n    \
         location / {{\n        try_files $uri $uri/ /index.html;\n    }}\n}}\n"
    )
}

/// Ruta pública de cada módulo en la pasarela. El primer frontend va en `/`,
/// los demás en `/<nombre>/` y cada API en `/api/<nombre>/`. Los servicios
/// internos no se publican ('').
pub fn routes(modules: &[ModuleInfo]) -> Vec<(String, String)> {
    let mut root_taken = false;
    modules
        .iter()
        .filter(|m| m.deployable())
        .map(|m| {
            let route = match m.kind.as_str() {
                "frontend" if !root_taken => {
                    root_taken = true;
                    "/".to_owned()
                }
                "frontend" => format!("/{}/", m.name),
                "api" => format!("/api/{}/", m.name),
                _ => String::new(),
            };
            (m.name.clone(), route)
        })
        .collect()
}

/// Ficheros del proyecto: Compose, la pasarela de NGINX y el workflow que
/// construye las imágenes.
pub fn project_files(project_slug: &str, modules: &[ModuleInfo]) -> Vec<File> {
    let deployable: Vec<&ModuleInfo> = modules.iter().filter(|m| m.deployable()).collect();
    if deployable.is_empty() {
        return Vec::new();
    }
    let routes = routes(modules);
    let route_of = |name: &str| {
        routes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, r)| r.as_str())
            .unwrap_or("")
    };
    let routed: Vec<&&ModuleInfo> = deployable
        .iter()
        .filter(|m| !route_of(&m.name).is_empty())
        .collect();

    let net = network(project_slug);
    let mut files = Vec::new();

    // --- Compose de cada módulo: independiente, con su base de datos ---
    for m in &deployable {
        let mut c = format!(
            "{MARK}\n# Módulo {name}, independiente: se despliega solo, con su base de datos si la tiene.\n\
             # La red común del proyecto se crea una vez: docker network create {net}\n\
             # Desde la raíz del repositorio: docker compose -f {name}/compose.yaml up --build\n\
             name: {project}\n\nservices:\n  {name}:\n    build:\n      context: \".\"\n",
            name = m.name,
            project = q(&format!("{project_slug}-{}", m.name)),
        );
        if !m.spec.proto_deps.is_empty() {
            c.push_str("      additional_contexts:\n");
            for dep in &m.spec.proto_deps {
                c.push_str(&format!(
                    "        proto-{dep}: {}\n",
                    q(&format!("../{dep}/proto"))
                ));
            }
        }
        c.push_str(&format!(
            "    image: {}\n    restart: unless-stopped\n",
            q(&format!("{project_slug}/{}:latest", m.name)),
        ));
        if m.spec.serve == Serve::Server {
            c.push_str(&format!(
                "    environment:\n      PORT: {}\n",
                q(&m.spec.port.to_string())
            ));
            // Sus servicios de apoyo, solo suyos: cómo los encuentra.
            for (var, url) in backing_env(&m.name, &m.spec.backing) {
                c.push_str(&format!("      {var}: {}\n", q(&url)));
            }
            // Dónde envía sus logs (myfactory-logs del proyecto).
            if sends_logs(m) {
                c.push_str(&format!(
                    "      {LOGS_ADDR_VAR}: {}\n",
                    q(&format!("http://{LOGS_HOST}:{LOGS_GRPC_PORT}"))
                ));
            }
            // Dónde está cada servicio gRPC cuyo contrato usa:
            // <SERVICIO>_GRPC_ADDR, en la red común del proyecto.
            for dep in &m.spec.proto_deps {
                if let Some(d) = deployable.iter().find(|d| d.name == *dep) {
                    c.push_str(&format!(
                        "      {}: {}\n",
                        grpc_addr_var(dep),
                        q(&format!("http://{dep}:{}", d.spec.port))
                    ));
                }
            }
        }
        c.push_str(&format!(
            "    expose:\n      - {}\n    networks:\n      default: {{}}\n      project:\n        aliases:\n          - {}\n",
            q(&m.spec.port.to_string()),
            q(&m.name)
        ));
        if !m.spec.backing.is_empty() {
            c.push_str("    depends_on:\n");
            for b in &m.spec.backing {
                c.push_str(&format!(
                    "      {}:\n        condition: service_healthy\n",
                    backing_service(&m.name, *b)
                ));
            }
            for b in &m.spec.backing {
                c.push_str(&backing_block(&m.name, *b));
            }
        }
        c.push_str(&format!(
            "\nnetworks:\n  project:\n    name: {}\n    external: true\n",
            q(&net)
        ));
        if !m.spec.backing.is_empty() {
            c.push_str("\nvolumes:\n");
            for b in &m.spec.backing {
                c.push_str(&format!("  {}: {{}}\n", backing_service(&m.name, *b)));
            }
        }
        files.push(File {
            path: module_compose(&m.name),
            content: c,
        });
    }

    // --- Pasarela: aparte, en la red común; publica los frontends y las APIs ---
    if !routed.is_empty() {
        files.push(File {
            path: GATEWAY_COMPOSE.into(),
            content: format!(
                "{MARK}\n# Pasarela del proyecto: publica los frontends y las APIs (puerto 8080).\n\
                 # Va aparte de los módulos: cada uno se despliega solo y la pasarela los\n\
                 # encuentra por su nombre en la red común (si uno no está, esa ruta da 502).\n\
                 name: {}\n\nservices:\n  gateway:\n    image: {}\n    restart: unless-stopped\n    ports:\n      - \"8080:8080\"\n    \
                 volumes:\n      - \"./nginx.conf:/etc/nginx/conf.d/default.conf:ro\"\n    networks:\n      - project\n\n\
                 networks:\n  project:\n    name: {}\n    external: true\n",
                q(&format!("{project_slug}-gateway")),
                q(NGINX_IMAGE),
                q(&net),
            ),
        });
        let mut n = format!(
            "{MARK}\n# Pasarela: publica los frontends y las APIs. Los servicios internos no se publican.\n\
             # Resuelve cada módulo al recibir la petición (DNS de Docker): arranca aunque\n\
             # alguno no esté desplegado todavía.\n\
             server {{\n    listen 8080;\n    client_max_body_size 20m;\n    resolver 127.0.0.11 valid=10s ipv6=off;\n"
        );
        let mut ordered: Vec<_> = routed.iter().collect();
        ordered.sort_by_key(|m| std::cmp::Reverse(route_of(&m.name).len()));
        for m in ordered {
            let route = route_of(&m.name);
            let var = format!("$up_{}", m.name.replace('-', "_"));
            // Con una variable, proxy_pass no quita el prefijo: lo quita rewrite.
            let strip = if route == "/" {
                String::new()
            } else {
                format!(
                    "        rewrite ^{}(.*)$ /$1 break;\n",
                    route.trim_end_matches('/').to_owned() + "/"
                )
            };
            n.push_str(&format!(
                "\n    location {route} {{\n        set {var} http://{}:{};\n{strip}        proxy_pass {var};\n        \
                 proxy_set_header Host $host;\n        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;\n        \
                 proxy_set_header X-Forwarded-Proto $scheme;\n    }}\n",
                m.name, m.spec.port
            ));
        }
        n.push_str("}\n");
        files.push(File {
            path: GATEWAY_NGINX.into(),
            content: n,
        });
    }

    // --- Logs: myfactory-logs con su Postgres, aparte, en la red común ---
    let with_logs = deployable.iter().any(|m| sends_logs(m));
    if with_logs {
        files.push(File {
            path: LOGS_COMPOSE.into(),
            content: logs_compose(project_slug),
        });
    }

    // --- Todo junto, en local ---
    let mut all = format!(
        "{MARK}\n# Todo el proyecto en local: cada módulo con su base de datos y la pasarela.\n\
         # La red común se crea una vez: docker network create {net}\n\
         # Desde la raíz del repositorio: docker compose -f deploy/compose.yaml up --build\n\
         # En el servidor, cada módulo se despliega por separado (Ship).\n\
         name: {}\n\ninclude:\n",
        q(project_slug)
    );
    for m in &deployable {
        all.push_str(&format!(
            "  - {}\n",
            q(&format!("../{}", module_compose(&m.name)))
        ));
    }
    if !routed.is_empty() {
        all.push_str("  - \"gateway/compose.yaml\"\n");
    }
    if with_logs {
        all.push_str("  - \"logs/compose.yaml\"\n");
    }
    files.insert(
        0,
        File {
            path: "deploy/compose.yaml".into(),
            content: all,
        },
    );

    // --- GitHub Actions ---
    // Cada módulo con sus contextos de build extra (los .proto de otros
    // módulos), en el formato de build-contexts: `nombre=ruta` por línea.
    let matrix: String = deployable
        .iter()
        .map(|m| {
            let contexts: Vec<String> = m
                .spec
                .proto_deps
                .iter()
                .map(|dep| format!("proto-{dep}={dep}/proto"))
                .collect();
            format!(
                "          - module: {}\n            contexts: {}\n",
                q(&m.name),
                q(&contexts.join("\n"))
            )
        })
        .collect();
    files.push(File {
        path: ".github/workflows/images.yml".into(),
        content: format!(
            r#"{MARK}
# Construye la imagen de cada módulo. En main, además, la publica en GitHub
# Container Registry (ghcr.io/<repositorio>/<módulo>). No despliega.
name: Imágenes

on:
  push:
    branches: [main]
  pull_request:
  workflow_dispatch:

permissions:
  contents: read
  packages: write

jobs:
  build:
    runs-on: ubuntu-latest
    strategy:
      fail-fast: false
      matrix:
        include:
{matrix}
    steps:
      - uses: actions/checkout@v4
      - uses: docker/setup-buildx-action@v3
      # El registro solo admite minúsculas.
      - id: repo
        run: echo "name=${{GITHUB_REPOSITORY,,}}" >> "$GITHUB_OUTPUT"
      - if: github.event_name != 'pull_request'
        uses: docker/login-action@v3
        with:
          registry: ghcr.io
          username: ${{{{ github.actor }}}}
          password: ${{{{ secrets.GITHUB_TOKEN }}}}
      - uses: docker/build-push-action@v6
        with:
          context: ${{{{ matrix.module }}}}
          build-contexts: ${{{{ matrix.contexts }}}}
          push: ${{{{ github.event_name != 'pull_request' }}}}
          tags: |
            ghcr.io/${{{{ steps.repo.outputs.name }}}}/${{{{ matrix.module }}}}:${{{{ github.sha }}}}
            ghcr.io/${{{{ steps.repo.outputs.name }}}}/${{{{ matrix.module }}}}:latest
"#
        ),
    });
    files
}

/// Variable con la dirección gRPC de un módulo: `pedidos-core` →
/// `PEDIDOS_CORE_GRPC_ADDR`.
/// Postgres de los servicios generados: uno por módulo, con su volumen.
pub const POSTGRES_IMAGE: &str = "postgres:17-alpine";
/// La clave sale de `POSTGRES_PASSWORD` (variable del módulo) al desplegar.
pub const POSTGRES_PASSWORD: &str = "${POSTGRES_PASSWORD:-cambia-esta-clave}";
/// La clave de su base de datos si el módulo no tiene `POSTGRES_PASSWORD`.
pub const POSTGRES_DEFAULT_PASSWORD: &str = "cambia-esta-clave";

/// Compose de un módulo.
pub fn module_compose(module: &str) -> String {
    format!("{module}/compose.yaml")
}
pub const GATEWAY_COMPOSE: &str = "deploy/gateway/compose.yaml";
pub const LOGS_COMPOSE: &str = "deploy/logs/compose.yaml";

/// Imagen de myfactory-logs que se despliega con el proyecto: la de esta
/// versión de MyFactory, publicada por `.github/workflows/logs-image.yml`.
pub const LOGS_IMAGE: &str = concat!(
    "ghcr.io/julioacontreras/myfactory-logs:",
    env!("CARGO_PKG_VERSION")
);
/// Nombre de myfactory-logs en la red común y su puerto gRPC.
pub const LOGS_HOST: &str = "myfactory-logs";
pub const LOGS_GRPC_PORT: u16 = 50051;
/// Variable con la que un módulo sabe dónde enviar sus logs.
pub const LOGS_ADDR_VAR: &str = "LOGS_GRPC_ADDR";
/// Clave del Postgres de los logs. En el servidor la crea Ship la primera
/// vez (`<ruta>/logs/.env`, 0600); en local, la de por defecto.
pub const LOGS_DB_PASSWORD: &str = "${LOGS_DB_PASSWORD:-cambia-esta-clave}";

/// Envía sus logs a myfactory-logs: las api y los services con servidor (el
/// código generado lo hace si tiene `LOGS_GRPC_ADDR`).
pub fn sends_logs(m: &ModuleInfo) -> bool {
    m.spec.serve == Serve::Server && matches!(m.kind.as_str(), "api" | "service")
}

/// Compose de los logs del proyecto: myfactory-logs y su Postgres. Solo
/// myfactory-logs está en la red común (los módulos le envían por gRPC); su
/// Postgres queda en la red de este compose. Nada se publica.
pub fn logs_compose(project_slug: &str) -> String {
    let db = "myfactory-logs-db";
    format!(
        "{MARK}\n# Logs del proyecto: las api y los services envían los suyos a myfactory-logs\n\
         # ({LOGS_ADDR_VAR}), que los guarda en su Postgres con el trackingId de cada petición.\n\
         # MyFactory se los lleva por SSH. Va aparte de los módulos, como la pasarela.\n\
         # La clave del Postgres va en .env (LOGS_DB_PASSWORD); Ship la crea en el servidor.\n\
         name: {name}\n\nservices:\n  {LOGS_HOST}:\n    image: {image}\n    restart: unless-stopped\n    \
         environment:\n      DATABASE_URL: {url}\n      GRPC_LISTEN: {listen}\n      \
         LOGS_RETENTION_DAYS: \"${{LOGS_RETENTION_DAYS:-7}}\"\n    expose:\n      - {port}\n    \
         depends_on:\n      {db}:\n        condition: service_healthy\n    \
         healthcheck:\n      test: [\"CMD\", \"/usr/local/bin/app\", \"healthcheck\"]\n      interval: 5s\n      retries: 20\n    \
         networks:\n      default: {{}}\n      project:\n        aliases:\n          - {LOGS_HOST}\n  \
         {db}:\n    image: {pg}\n    restart: unless-stopped\n    environment:\n      \
         POSTGRES_USER: \"myfactory_logs\"\n      POSTGRES_PASSWORD: {pass}\n      POSTGRES_DB: \"myfactory_logs\"\n    \
         volumes:\n      - {vol}\n    healthcheck:\n      test: [\"CMD-SHELL\", \"pg_isready -U myfactory_logs -d myfactory_logs\"]\n      \
         interval: 5s\n      retries: 20\n\n\
         networks:\n  project:\n    name: {net}\n    external: true\n\nvolumes:\n  {db}: {{}}\n",
        name = q(&format!("{project_slug}-logs")),
        image = q(LOGS_IMAGE),
        url = q(&format!(
            "postgres://myfactory_logs:{LOGS_DB_PASSWORD}@{db}:5432/myfactory_logs"
        )),
        listen = q(&format!("0.0.0.0:{LOGS_GRPC_PORT}")),
        port = q(&LOGS_GRPC_PORT.to_string()),
        pg = q(POSTGRES_IMAGE),
        pass = q(LOGS_DB_PASSWORD),
        vol = q(&format!("{db}:/var/lib/postgresql/data")),
        net = q(&network(project_slug)),
    )
}
pub const GATEWAY_NGINX: &str = "deploy/gateway/nginx.conf";

/// Red común del proyecto: la usan los módulos para verse y la pasarela.
pub fn network(project_slug: &str) -> String {
    format!("{project_slug}-net")
}

pub const MYSQL_IMAGE: &str = "mysql:8.4";
pub const MYSQL_PASSWORD: &str = "${MYSQL_ROOT_PASSWORD:-cambia-esta-clave}";
pub const REDIS_IMAGE: &str = "redis:7-alpine";
pub const MONGO_IMAGE: &str = "mongo:7";

/// Su base de datos (servicio y volumen): única aunque todo se junte en local.
pub fn db_service(module: &str) -> String {
    backing_service(module, Backing::Postgres)
}

/// Un servicio de apoyo del módulo (y su volumen): `<módulo>-db`,
/// `<módulo>-mysql`, `<módulo>-redis`, `<módulo>-mongo`.
pub fn backing_service(module: &str, b: Backing) -> String {
    let suffix = match b {
        Backing::Postgres => "db",
        Backing::Mysql => "mysql",
        Backing::Redis => "redis",
        Backing::Mongo => "mongo",
    };
    format!("{module}-{suffix}")
}

/// El nombre de su base de datos: el del módulo (`pagos-api` → `pagos_api`,
/// sin guiones, que en SQL obligarían a citarlo).
pub fn db_name(module: &str) -> String {
    module.replace('-', "_")
}

/// La URL de su base de datos, dentro de su compose.
pub fn database_url(module: &str) -> String {
    format!(
        "postgres://postgres:{POSTGRES_PASSWORD}@{}:5432/{}",
        db_service(module),
        db_name(module)
    )
}

/// Las variables con las que el módulo encuentra sus servicios de apoyo.
pub fn backing_env(module: &str, backing: &[Backing]) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for b in backing {
        let host = backing_service(module, *b);
        match b {
            Backing::Postgres => out.push(("DATABASE_URL", database_url(module))),
            Backing::Mysql => {
                let url = format!(
                    "mysql://root:{MYSQL_PASSWORD}@{host}:3306/{}",
                    db_name(module)
                );
                // Con Postgres, DATABASE_URL ya es la suya.
                let var = if backing.contains(&Backing::Postgres) {
                    "MYSQL_URL"
                } else {
                    "DATABASE_URL"
                };
                out.push((var, url));
            }
            Backing::Redis => out.push(("REDIS_URL", format!("redis://{host}:6379"))),
            Backing::Mongo => out.push((
                "MONGODB_URI",
                format!("mongodb://{host}:27017/{}", db_name(module)),
            )),
        }
    }
    out
}

/// El servicio de apoyo en el compose del módulo: imagen, clave, volumen y
/// comprobación de salud. Solo en la red del módulo (no en la común).
fn backing_block(module: &str, b: Backing) -> String {
    let name = backing_service(module, b);
    let db = db_name(module);
    let pg_check = format!("pg_isready -U postgres -d {db}");
    let (image, env, data, check) = match b {
        Backing::Postgres => (
            POSTGRES_IMAGE,
            format!(
                "      POSTGRES_PASSWORD: {}\n      POSTGRES_DB: {}\n",
                q(POSTGRES_PASSWORD),
                q(&db)
            ),
            "/var/lib/postgresql/data",
            pg_check.as_str(),
        ),
        Backing::Mysql => (
            MYSQL_IMAGE,
            format!(
                "      MYSQL_ROOT_PASSWORD: {}\n      MYSQL_DATABASE: {}\n",
                q(MYSQL_PASSWORD),
                q(&db)
            ),
            "/var/lib/mysql",
            "mysqladmin ping -h 127.0.0.1 -uroot -p$$MYSQL_ROOT_PASSWORD --silent",
        ),
        Backing::Redis => (REDIS_IMAGE, String::new(), "/data", "redis-cli ping"),
        Backing::Mongo => (
            MONGO_IMAGE,
            String::new(),
            "/data/db",
            "mongosh --quiet --eval 'db.adminCommand(\"ping\")'",
        ),
    };
    let env = if env.is_empty() {
        String::new()
    } else {
        format!("    environment:\n{env}")
    };
    format!(
        "  {name}:\n    image: {}\n    restart: unless-stopped\n{env}    volumes:\n      - {}\n    \
         healthcheck:\n      test: [\"CMD-SHELL\", {}]\n      interval: 5s\n      retries: 20\n",
        q(image),
        q(&format!("{name}:{data}")),
        q(check),
    )
}

pub fn grpc_addr_var(module: &str) -> String {
    format!(
        "{}_GRPC_ADDR",
        module.to_ascii_uppercase().replace('-', "_")
    )
}

/// El fichero lo generó myfactory-ship y nadie le quitó la marca.
pub fn is_generated(content: &str) -> bool {
    content.lines().next().is_some_and(|l| l.trim() == MARK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::{PackageManager, detect};

    fn module(name: &str, kind: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, ModuleInfo) {
        let d = tempfile::tempdir().unwrap();
        for (p, c) in files {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        }
        let spec = detect(d.path(), kind);
        (
            d,
            ModuleInfo {
                name: name.into(),
                kind: kind.into(),
                spec,
            },
        )
    }

    fn web() -> (tempfile::TempDir, ModuleInfo) {
        module(
            "web",
            "frontend",
            &[
                (
                    "package.json",
                    r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"5"}}"#,
                ),
                ("package-lock.json", "{}"),
            ],
        )
    }

    fn api() -> (tempfile::TempDir, ModuleInfo) {
        module(
            "pagos",
            "api",
            &[
                (
                    "package.json",
                    r#"{"scripts":{"start":"node server.js"},"dependencies":{"express":"4"}}"#,
                ),
                ("server.js", "app.listen(4000)"),
            ],
        )
    }

    #[test]
    fn static_frontend_dockerfile() {
        let (_d, m) = web();
        let files = module_files(&m);
        let names: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            names,
            ["web/Dockerfile", "web/.dockerignore", "web/nginx.spa.conf"]
        );
        let d = &files[0].content;
        assert!(is_generated(d));
        assert!(d.contains("FROM node:22-bookworm-slim AS build"), "{d}");
        assert!(d.contains("COPY package*.json ./\nRUN npm ci\nCOPY . .\nRUN npm run build\n"));
        assert!(d.contains("COPY --from=build /app/dist/ /usr/share/nginx/html/"));
        assert!(d.contains("FROM nginxinc/nginx-unprivileged:1.27-alpine"));
        assert!(files[1].content.contains("node_modules"));
        assert!(
            files[2]
                .content
                .contains("try_files $uri $uri/ /index.html")
        );
    }

    #[test]
    fn server_dockerfiles() {
        let (_d, m) = api();
        let d = &module_files(&m)[0].content;
        assert!(
            d.contains("ENV NODE_ENV=production PORT=4000\nUSER node\nEXPOSE 4000\n"),
            "{d}"
        );
        assert!(
            d.contains(r#"CMD ["sh", "-c", "exec npm run start"]"#),
            "{d}"
        );

        // Sin orden de arranque: la imagen falla con un mensaje, no inventa.
        let (_d, m) = module(
            "w",
            "service",
            &[("package.json", r#"{"dependencies":{"koa":"2"}}"#)],
        );
        let d = &module_files(&m)[0].content;
        assert!(d.contains("Falta la orden que arranca el servidor"), "{d}");

        let (_d, m) = module(
            "py",
            "api",
            &[
                ("requirements.txt", "fastapi\nuvicorn\n"),
                ("main.py", "app = FastAPI()\n"),
            ],
        );
        let d = &module_files(&m)[0].content;
        assert!(d.contains("RUN pip install --no-cache-dir -r requirements.txt"));
        assert!(d.contains("exec uvicorn main:app --host 0.0.0.0 --port 8000"));
        assert!(d.contains("USER app"));

        let (_d, m) = module(
            "gosvc",
            "service",
            &[("go.mod", "module x\n"), ("main.go", "package main\n")],
        );
        let d = &module_files(&m)[0].content;
        assert!(d.contains("-o /out/app .\n"), "{d}");
        assert!(d.contains("FROM gcr.io/distroless/static-debian12:nonroot"));

        let (_d, m) = module(
            "rs",
            "api",
            &[
                ("Cargo.toml", "[package]\nname = \"rs\"\n"),
                ("src/main.rs", "fn main() {}"),
            ],
        );
        let d = &module_files(&m)[0].content;
        assert!(d.contains("cargo build --release --bin rs"), "{d}");
        assert!(!d.contains("--locked"));
    }

    #[test]
    fn pnpm_uses_corepack() {
        let mut s = web().1;
        s.spec.package_manager = Some(PackageManager::Pnpm);
        let d = &module_files(&s)[0].content;
        assert!(d.contains("RUN corepack enable\nCOPY package.json pnpm-lock.yaml ./\nRUN pnpm install --frozen-lockfile"));
    }

    #[test]
    fn unknown_ecosystem_has_no_files() {
        let (_d, m) = module("x", "api", &[("main.c", "")]);
        assert!(module_files(&m).is_empty());
        assert!(project_files("p", &[m]).is_empty());
    }

    #[test]
    fn routes_by_kind() {
        let (_a, web) = web();
        let (_b, pagos) = api();
        let (_c, admin) = module("admin", "frontend", &[("index.html", "")]);
        let (_d, worker) = module(
            "worker",
            "service",
            &[("go.mod", ""), ("main.go", "package main")],
        );
        let r = routes(&[web, pagos, admin, worker]);
        assert_eq!(
            r,
            [
                ("web".to_owned(), "/".to_owned()),
                ("pagos".to_owned(), "/api/pagos/".to_owned()),
                ("admin".to_owned(), "/admin/".to_owned()),
                ("worker".to_owned(), String::new()),
            ]
        );
    }

    fn yaml(files: &[File], path: &str) -> serde_yaml_ng::Value {
        let f = files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("falta {path}"));
        serde_yaml_ng::from_str(&f.content).unwrap()
    }

    #[test]
    fn project_files_parse_and_route() {
        let (_a, web) = web();
        let (_b, pagos) = api();
        let (_d, worker) = module(
            "worker",
            "service",
            &[("go.mod", ""), ("main.go", "package main")],
        );
        let (_e, unknown) = module("raro", "api", &[("main.c", "")]);
        let files = project_files("tienda", &[web, pagos, worker, unknown]);
        let names: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            names,
            [
                "deploy/compose.yaml",
                "web/compose.yaml",
                "pagos/compose.yaml",
                "worker/compose.yaml",
                "deploy/gateway/compose.yaml",
                "deploy/gateway/nginx.conf",
                "deploy/logs/compose.yaml",
                ".github/workflows/images.yml"
            ]
        );

        // En local, todo junto: cada módulo, la pasarela y los logs.
        let all = yaml(&files, "deploy/compose.yaml");
        let include: Vec<_> = all["include"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|i| i.as_str().unwrap())
            .collect();
        assert_eq!(
            include,
            [
                "../web/compose.yaml",
                "../pagos/compose.yaml",
                "../worker/compose.yaml",
                "gateway/compose.yaml",
                "logs/compose.yaml"
            ]
        );

        // Cada módulo, independiente: su proyecto de Compose, en la red común.
        let pagos = yaml(&files, "pagos/compose.yaml");
        assert_eq!(pagos["name"], "tienda-pagos");
        assert_eq!(pagos["services"]["pagos"]["build"]["context"], ".");
        assert_eq!(pagos["services"]["pagos"]["environment"]["PORT"], "4000");
        assert_eq!(
            pagos["services"]["pagos"]["networks"]["project"]["aliases"][0],
            "pagos"
        );
        assert_eq!(pagos["networks"]["project"]["name"], "tienda-net");
        assert_eq!(pagos["networks"]["project"]["external"], true);
        // Envía sus logs al myfactory-logs del proyecto; el frontend no.
        assert_eq!(
            pagos["services"]["pagos"]["environment"]["LOGS_GRPC_ADDR"],
            "http://myfactory-logs:50051"
        );
        let web_c = yaml(&files, "web/compose.yaml");
        assert!(web_c["services"]["web"]["environment"]["LOGS_GRPC_ADDR"].is_null());

        // Los logs, aparte: myfactory-logs en la red común; su Postgres, no.
        let lg = yaml(&files, LOGS_COMPOSE);
        assert_eq!(lg["name"], "tienda-logs");
        let svc = &lg["services"]["myfactory-logs"];
        assert_eq!(svc["image"], LOGS_IMAGE);
        assert_eq!(svc["environment"]["GRPC_LISTEN"], "0.0.0.0:50051");
        assert_eq!(
            svc["environment"]["DATABASE_URL"],
            "postgres://myfactory_logs:${LOGS_DB_PASSWORD:-cambia-esta-clave}@myfactory-logs-db:5432/myfactory_logs"
        );
        assert_eq!(svc["networks"]["project"]["aliases"][0], "myfactory-logs");
        assert!(svc["ports"].is_null(), "no se publica");
        let db = &lg["services"]["myfactory-logs-db"];
        assert!(
            db["networks"].is_null(),
            "su Postgres no está en la red común"
        );
        assert!(db["ports"].is_null());
        assert_eq!(lg["networks"]["project"]["name"], "tienda-net");

        // La pasarela, aparte, en la misma red.
        let gw = yaml(&files, GATEWAY_COMPOSE);
        assert_eq!(gw["name"], "tienda-gateway");
        assert_eq!(gw["services"]["gateway"]["ports"][0], "8080:8080");
        assert_eq!(gw["networks"]["project"]["name"], "tienda-net");
        let nginx = &files
            .iter()
            .find(|f| f.path == GATEWAY_NGINX)
            .unwrap()
            .content;
        assert!(nginx.contains("resolver 127.0.0.11"), "{nginx}");
        assert!(
            nginx.contains(
                "location /api/pagos/ {\n        set $up_pagos http://pagos:4000;\n        rewrite ^/api/pagos/(.*)$ /$1 break;\n        proxy_pass $up_pagos;"
            ),
            "{nginx}"
        );
        assert!(nginx.contains(
            "location / {\n        set $up_web http://web:8080;\n        proxy_pass $up_web;"
        ));
        assert!(
            !nginx.contains("worker"),
            "el servicio interno no se publica"
        );

        let wf = yaml(&files, ".github/workflows/images.yml");
        let matrix: Vec<_> = wf["jobs"]["build"]["strategy"]["matrix"]["include"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|m| m["module"].as_str().unwrap())
            .collect();
        assert_eq!(matrix, ["web", "pagos", "worker"]);
        let steps = wf["jobs"]["build"]["steps"].as_sequence().unwrap();
        assert_eq!(
            steps[2]["run"],
            "echo \"name=${GITHUB_REPOSITORY,,}\" >> \"$GITHUB_OUTPUT\""
        );
        assert_eq!(steps[4]["with"]["context"], "${{ matrix.module }}");
        assert!(files.iter().all(|f| is_generated(&f.content)));
    }

    /// Un `api` en Rust que compila el .proto de un `service` hermano: el
    /// contrato entra en la build como contexto, en Compose y en Actions. El
    /// servicio guarda en su propio Postgres.
    #[test]
    fn rust_module_gets_the_protos_it_uses() {
        let root = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = root.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w("pedidos/proto/pedidos.proto", "syntax = \"proto3\";");
        w(
            "pedidos/Cargo.toml",
            "[package]\nname = \"pedidos\"\n[dependencies]\ntonic = \"0.14\"\n",
        );
        w("pedidos/src/main.rs", "fn main() {}");
        // Servicio generado con sus tablas: necesita Postgres.
        w(
            "pedidos/src/generated/schema.sql",
            "CREATE SCHEMA IF NOT EXISTS \"pedidos\";",
        );
        w(
            "pedidos/build.rs",
            "fn main() { compile(\"proto/pedidos.proto\"); }",
        );
        w(
            "tienda-api/Cargo.toml",
            "[package]\nname = \"tienda-api\"\n[dependencies]\naxum = \"0.8\"\n",
        );
        w("tienda-api/src/main.rs", "fn main() {}");
        // Cita un .proto que existe y otro de un módulo que no existe.
        w(
            "tienda-api/build.rs",
            "fn main() { compile(\"../pedidos/proto/pedidos.proto\"); compile(\"../nada/proto/x.proto\"); }",
        );
        let info = |name: &str, kind: &str| ModuleInfo {
            name: name.into(),
            kind: kind.into(),
            spec: detect(&root.path().join(name), kind),
        };
        let (svc, api) = (info("pedidos", "service"), info("tienda-api", "api"));
        assert!(svc.spec.proto_deps.is_empty());
        assert_eq!(svc.spec.framework, "tonic");
        assert_eq!(svc.spec.backing, [crate::detect::Backing::Postgres]);
        assert!(api.spec.backing.is_empty());
        assert_eq!(api.spec.proto_deps, ["pedidos"]);

        let docker = &module_files(&api)[0].content;
        assert!(docker.contains("WORKDIR /work/tienda-api\nCOPY . .\nCOPY --from=proto-pedidos . /work/pedidos/proto\n"), "{docker}");
        let plain = &module_files(&svc)[0].content;
        assert!(
            plain.contains("WORKDIR /src\nCOPY . .\nRUN cargo build"),
            "{plain}"
        );

        let files = project_files("tienda", &[svc, api]);
        let api_c = yaml(&files, "tienda-api/compose.yaml");
        let build = &api_c["services"]["tienda-api"]["build"];
        assert_eq!(build["context"], ".");
        assert_eq!(
            build["additional_contexts"]["proto-pedidos"],
            "../pedidos/proto"
        );
        let svc_c = yaml(&files, "pedidos/compose.yaml");
        assert!(svc_c["services"]["pedidos"]["build"]["additional_contexts"].is_null());
        // El api sabe dónde está el servicio en la red común.
        let port = svc_c["services"]["pedidos"]["expose"][0]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            api_c["services"]["tienda-api"]["environment"]["PEDIDOS_GRPC_ADDR"],
            format!("http://pedidos:{port}").as_str()
        );
        assert_eq!(grpc_addr_var("pedidos-core"), "PEDIDOS_CORE_GRPC_ADDR");
        // El servicio guarda en su propio Postgres; el api, no tiene.
        let svc_env = &svc_c["services"]["pedidos"]["environment"];
        assert_eq!(svc_env["DATABASE_URL"], database_url("pedidos").as_str());
        assert!(database_url("pedidos").contains("@pedidos-db:5432/pedidos"));
        assert_eq!(db_name("tienda-api"), "tienda_api");
        assert_eq!(
            svc_c["services"]["pedidos-db"]["environment"]["POSTGRES_DB"],
            "pedidos"
        );
        assert_eq!(
            svc_c["services"]["pedidos"]["depends_on"]["pedidos-db"]["condition"],
            "service_healthy"
        );
        assert_eq!(svc_c["services"]["pedidos-db"]["image"], POSTGRES_IMAGE);
        assert!(
            svc_c["services"]["pedidos-db"]["networks"].is_null(),
            "su base no está en la red común"
        );
        assert!(svc_c["volumes"]["pedidos-db"].is_mapping());
        assert!(api_c["services"]["tienda-api"]["environment"]["DATABASE_URL"].is_null());
        assert!(api_c["services"]["tienda-api-db"].is_null());
        assert_eq!(
            api_c["services"]["tienda-api"]["image"],
            "tienda/tienda-api:latest"
        );

        let wf = yaml(&files, ".github/workflows/images.yml");
        let include = wf["jobs"]["build"]["strategy"]["matrix"]["include"]
            .as_sequence()
            .unwrap();
        let api_row = include
            .iter()
            .find(|r| r["module"] == "tienda-api")
            .unwrap();
        assert_eq!(api_row["contexts"], "proto-pedidos=pedidos/proto");
        let svc_row = include.iter().find(|r| r["module"] == "pedidos").unwrap();
        assert_eq!(svc_row["contexts"], "");
        let steps = wf["jobs"]["build"]["steps"].as_sequence().unwrap();
        assert_eq!(steps[4]["with"]["build-contexts"], "${{ matrix.contexts }}");
    }

    /// Un api de Node con Postgres y Redis: los dos van en su compose, solo
    /// suyos, con su volumen, su salud y las variables para encontrarlos.
    #[test]
    fn backing_services_go_with_their_module() {
        let (_a, api) = module(
            "pagos",
            "api",
            &[
                (
                    "package.json",
                    r#"{"scripts":{"start":"node server.js"},"dependencies":{"express":"4","pg":"8","redis":"4"}}"#,
                ),
                ("server.js", "app.listen(4000)"),
            ],
        );
        assert_eq!(
            api.spec.backing,
            [
                crate::detect::Backing::Postgres,
                crate::detect::Backing::Redis
            ]
        );
        let files = project_files("tienda", &[api]);
        let c = yaml(&files, "pagos/compose.yaml");
        let env = &c["services"]["pagos"]["environment"];
        assert_eq!(env["DATABASE_URL"], database_url("pagos").as_str());
        assert_eq!(env["REDIS_URL"], "redis://pagos-redis:6379");
        let deps: Vec<_> = c["services"]["pagos"]["depends_on"]
            .as_mapping()
            .unwrap()
            .keys()
            .map(|k| k.as_str().unwrap())
            .collect();
        assert_eq!(deps, ["pagos-db", "pagos-redis"]);
        assert_eq!(c["services"]["pagos-redis"]["image"], REDIS_IMAGE);
        assert_eq!(
            c["services"]["pagos-redis"]["volumes"][0],
            "pagos-redis:/data"
        );
        assert!(
            c["services"]["pagos-redis"]["healthcheck"]["test"][1]
                .as_str()
                .unwrap()
                .contains("redis-cli ping")
        );
        assert!(c["volumes"]["pagos-db"].is_mapping() && c["volumes"]["pagos-redis"].is_mapping());
        // MySQL junto a Postgres: no le quita DATABASE_URL.
        let both = backing_env(
            "x",
            &[
                crate::detect::Backing::Postgres,
                crate::detect::Backing::Mysql,
            ],
        );
        assert_eq!(both[1].0, "MYSQL_URL");
        let mysql = backing_env("x", &[crate::detect::Backing::Mysql]);
        assert_eq!(
            mysql[0],
            (
                "DATABASE_URL",
                format!("mysql://root:{MYSQL_PASSWORD}@x-mysql:3306/x")
            )
        );
    }

    #[test]
    fn only_services_means_no_gateway() {
        let (_d, worker) = module(
            "worker",
            "service",
            &[("go.mod", ""), ("main.go", "package main")],
        );
        let files = project_files("p", &[worker]);
        let names: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            names,
            [
                "deploy/compose.yaml",
                "worker/compose.yaml",
                "deploy/logs/compose.yaml",
                ".github/workflows/images.yml"
            ]
        );
        assert!(!files[0].content.contains("gateway"));
    }

    #[test]
    fn marker() {
        assert!(is_generated(&format!("{MARK}\nFROM x")));
        assert!(!is_generated("FROM x\n"));
        assert!(!is_generated(""));
    }
}
