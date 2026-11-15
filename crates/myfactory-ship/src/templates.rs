//! Plantillas de los ficheros de despliegue.
//!
//! Cada fichero empieza con [`MARK`]. Al volver a generar solo se reescriben
//! los que siguen teniendo esa marca en la primera línea: si una persona edita
//! un fichero y la borra, queda como suyo y no se toca más.
//!
//! Los valores que llegan de fuera (órdenes, carpetas, nombres) ya están
//! validados ([`crate::fill::valid_command`], nombres de módulo) y se escriben
//! con comillas de JSON donde el formato lo admite.

use crate::detect::{Ecosystem, Serve, Spec};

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

    // --- Compose ---
    let mut c = format!(
        "{MARK}\n# Todos los módulos del proyecto. Desde la raíz del repositorio:\n\
         #   docker compose -f deploy/compose.yaml up --build\n\
         # Solo se publica la pasarela (puerto 8080); los módulos quedan en la red interna.\n\
         name: {}\n\nservices:\n",
        q(project_slug)
    );
    for m in &deployable {
        c.push_str(&format!(
            "  {name}:\n    build:\n      context: {ctx}\n    image: {image}\n    restart: unless-stopped\n",
            name = m.name,
            ctx = q(&format!("../{}", m.name)),
            image = q(&format!("{project_slug}/{}:latest", m.name)),
        ));
        if !m.spec.proto_deps.is_empty() {
            // El tag de imagen va detrás de build: se inserta antes de él.
            let at = c.rfind("    image: ").expect("recién escrito");
            let mut extra = String::from("      additional_contexts:\n");
            for dep in &m.spec.proto_deps {
                extra.push_str(&format!(
                    "        proto-{dep}: {}\n",
                    q(&format!("../{dep}/proto"))
                ));
            }
            c.insert_str(at, &extra);
        }
        if m.spec.serve == Serve::Server {
            c.push_str(&format!(
                "    environment:\n      PORT: {}\n",
                q(&m.spec.port.to_string())
            ));
            // Sus datos, en el Postgres del proyecto (cada servicio en su
            // esquema).
            if m.spec.postgres {
                c.push_str(&format!("      DATABASE_URL: {}\n", q(DATABASE_URL)));
            }
            // Dónde está cada servicio gRPC cuyo contrato usa:
            // <SERVICIO>_GRPC_ADDR, dentro de la red interna.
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
            "    expose:\n      - {}\n",
            q(&m.spec.port.to_string())
        ));
        if m.spec.postgres {
            c.push_str("    depends_on:\n      postgres:\n        condition: service_healthy\n");
        }
    }
    // Un Postgres para los servicios que guardan datos.
    let postgres = deployable.iter().any(|m| m.spec.postgres);
    if postgres {
        c.push_str(&format!(
            "  postgres:\n    image: {}\n    restart: unless-stopped\n    environment:\n      \
             POSTGRES_PASSWORD: {}\n      POSTGRES_DB: \"app\"\n    volumes:\n      - \"pgdata:/var/lib/postgresql/data\"\n    \
             healthcheck:\n      test: [\"CMD-SHELL\", \"pg_isready -U postgres -d app\"]\n      interval: 5s\n      retries: 20\n",
            q(POSTGRES_IMAGE),
            q(POSTGRES_PASSWORD)
        ));
    }
    if !routed.is_empty() {
        c.push_str(&format!(
            "  gateway:\n    image: {}\n    restart: unless-stopped\n    ports:\n      - \"8080:8080\"\n    \
             volumes:\n      - \"./nginx/nginx.conf:/etc/nginx/conf.d/default.conf:ro\"\n    depends_on:\n",
            q(NGINX_IMAGE)
        ));
        for m in &routed {
            c.push_str(&format!("      - {}\n", m.name));
        }
    }

    if postgres {
        c.push_str("\nvolumes:\n  pgdata:\n");
    }
    let mut files = vec![File {
        path: "deploy/compose.yaml".into(),
        content: c,
    }];

    // --- Pasarela ---
    if !routed.is_empty() {
        let mut n = format!(
            "{MARK}\n# Pasarela: publica los frontends y las APIs. Los servicios internos no se publican.\n\
             server {{\n    listen 8080;\n    client_max_body_size 20m;\n"
        );
        // Las rutas más largas primero no hacen falta en NGINX (gana el prefijo
        // más largo), pero así se lee mejor.
        let mut ordered: Vec<_> = routed.iter().collect();
        ordered.sort_by_key(|m| std::cmp::Reverse(route_of(&m.name).len()));
        for m in ordered {
            let route = route_of(&m.name);
            // La barra final de proxy_pass quita el prefijo de la ruta.
            let target = if route == "/" {
                format!("http://{}:{}", m.name, m.spec.port)
            } else {
                format!("http://{}:{}/", m.name, m.spec.port)
            };
            n.push_str(&format!(
                "\n    location {route} {{\n        proxy_pass {target};\n        \
                 proxy_set_header Host $host;\n        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;\n        \
                 proxy_set_header X-Forwarded-Proto $scheme;\n    }}\n"
            ));
        }
        n.push_str("}\n");
        files.push(File {
            path: "deploy/nginx/nginx.conf".into(),
            content: n,
        });
    }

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
/// Postgres de los servicios generados (uno por proyecto; cada servicio en
/// su esquema).
pub const POSTGRES_IMAGE: &str = "postgres:17-alpine";
/// La clave sale de `POSTGRES_PASSWORD` del entorno al desplegar.
pub const POSTGRES_PASSWORD: &str = "${POSTGRES_PASSWORD:-cambia-esta-clave}";
pub const DATABASE_URL: &str =
    "postgres://postgres:${POSTGRES_PASSWORD:-cambia-esta-clave}@postgres:5432/app";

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
                "deploy/nginx/nginx.conf",
                ".github/workflows/images.yml"
            ]
        );

        let compose: serde_yaml_ng::Value = serde_yaml_ng::from_str(&files[0].content).unwrap();
        let services = compose["services"].as_mapping().unwrap();
        let names: Vec<_> = services.keys().map(|k| k.as_str().unwrap()).collect();
        assert_eq!(names, ["web", "pagos", "worker", "gateway"]);
        assert_eq!(compose["services"]["pagos"]["build"]["context"], "../pagos");
        assert_eq!(compose["services"]["pagos"]["environment"]["PORT"], "4000");
        assert_eq!(compose["services"]["gateway"]["ports"][0], "8080:8080");
        let deps: Vec<_> = compose["services"]["gateway"]["depends_on"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|d| d.as_str().unwrap())
            .collect();
        assert_eq!(deps, ["web", "pagos"], "el servicio interno no se publica");

        let nginx = &files[1].content;
        assert!(
            nginx.contains("location /api/pagos/ {\n        proxy_pass http://pagos:4000/;"),
            "{nginx}"
        );
        assert!(nginx.contains("location / {\n        proxy_pass http://web:8080;"));
        assert!(!nginx.contains("worker"));

        let wf: serde_yaml_ng::Value = serde_yaml_ng::from_str(&files[2].content).unwrap();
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
        assert!(is_generated(&files[2].content));
    }

    /// Un `api` en Rust que compila el .proto de un `service` hermano: el
    /// contrato entra en la build como contexto, en Compose y en Actions.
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
        assert!(svc.spec.postgres && !api.spec.postgres);
        assert_eq!(api.spec.proto_deps, ["pedidos"]);

        let docker = &module_files(&api)[0].content;
        assert!(docker.contains("WORKDIR /work/tienda-api\nCOPY . .\nCOPY --from=proto-pedidos . /work/pedidos/proto\n"), "{docker}");
        let plain = &module_files(&svc)[0].content;
        assert!(
            plain.contains("WORKDIR /src\nCOPY . .\nRUN cargo build"),
            "{plain}"
        );

        let files = project_files("tienda", &[svc, api]);
        let compose: serde_yaml_ng::Value = serde_yaml_ng::from_str(&files[0].content).unwrap();
        let build = &compose["services"]["tienda-api"]["build"];
        assert_eq!(build["context"], "../tienda-api");
        assert_eq!(
            build["additional_contexts"]["proto-pedidos"],
            "../pedidos/proto"
        );
        assert!(compose["services"]["pedidos"]["build"]["additional_contexts"].is_null());
        // El api sabe dónde está el servicio en la red interna.
        let port = compose["services"]["pedidos"]["expose"][0]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            compose["services"]["tienda-api"]["environment"]["PEDIDOS_GRPC_ADDR"],
            format!("http://pedidos:{port}").as_str()
        );
        assert_eq!(grpc_addr_var("pedidos-core"), "PEDIDOS_CORE_GRPC_ADDR");
        // El servicio guarda en el Postgres del proyecto; el api, no.
        let svc_env = &compose["services"]["pedidos"]["environment"];
        assert_eq!(svc_env["DATABASE_URL"], DATABASE_URL);
        assert_eq!(
            compose["services"]["pedidos"]["depends_on"]["postgres"]["condition"],
            "service_healthy"
        );
        assert!(compose["services"]["tienda-api"]["environment"]["DATABASE_URL"].is_null());
        assert_eq!(compose["services"]["postgres"]["image"], POSTGRES_IMAGE);
        assert!(compose["volumes"]["pgdata"].is_null() && compose["volumes"].is_mapping());
        assert_eq!(
            compose["services"]["tienda-api"]["image"],
            "tienda/tienda-api:latest"
        );

        let wf_file = files
            .iter()
            .find(|f| f.path.ends_with("images.yml"))
            .unwrap();
        let wf: serde_yaml_ng::Value = serde_yaml_ng::from_str(&wf_file.content).unwrap();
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
            ["deploy/compose.yaml", ".github/workflows/images.yml"]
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
