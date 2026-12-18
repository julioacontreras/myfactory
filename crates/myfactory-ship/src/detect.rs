//! Detección de lo que necesita la plantilla de un módulo: ecosistema,
//! framework, gestor de paquetes, órdenes de build y de arranque, carpeta de
//! salida y puerto.
//!
//! Solo lee ficheros: no ejecuta nada del módulo. Lo que no se puede deducir
//! queda como hueco ([`Gap`]) para que lo complete el LLM o una persona.

use std::path::Path;

use regex::Regex;
use serde::Serialize;

/// Ficheros de código que se miran como mucho para buscar el puerto o el
/// punto de entrada.
const MAX_SCAN_FILES: usize = 400;
const MAX_SCAN_BYTES: u64 = 256 * 1024;
/// Carpetas que no se recorren.
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    "target",
    "dist",
    "build",
    ".next",
    "vendor",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Ecosystem {
    Node,
    Python,
    Go,
    Rust,
}

impl Ecosystem {
    pub fn as_str(self) -> &'static str {
        match self {
            Ecosystem::Node => "node",
            Ecosystem::Python => "python",
            Ecosystem::Go => "go",
            Ecosystem::Rust => "rust",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageManager {
    Npm { lockfile: bool },
    Pnpm,
    Yarn,
}

impl PackageManager {
    /// Ficheros que se copian antes de instalar (para la caché de capas).
    pub fn manifests(self) -> &'static str {
        match self {
            PackageManager::Npm { .. } => "package*.json",
            PackageManager::Pnpm => "package.json pnpm-lock.yaml",
            PackageManager::Yarn => "package.json yarn.lock",
        }
    }

    pub fn install(self) -> &'static str {
        match self {
            PackageManager::Npm { lockfile: true } => "npm ci",
            PackageManager::Npm { lockfile: false } => "npm install",
            PackageManager::Pnpm => "pnpm install --frozen-lockfile",
            PackageManager::Yarn => "yarn install --frozen-lockfile",
        }
    }

    pub fn run(self, script: &str) -> String {
        match self {
            PackageManager::Npm { .. } => format!("npm run {script}"),
            PackageManager::Pnpm => format!("pnpm run {script}"),
            PackageManager::Yarn => format!("yarn run {script}"),
        }
    }

    /// pnpm y yarn vienen con corepack.
    pub fn needs_corepack(self) -> bool {
        !matches!(self, PackageManager::Npm { .. })
    }
}

/// Cómo se sirve un frontend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Serve {
    /// Ficheros estáticos con NGINX (SPA).
    Static,
    /// Un servidor propio (Next, Nuxt, SvelteKit...) o una API.
    Server,
}

/// Dato que la plantilla necesita y no se pudo deducir.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Gap {
    StartCommand,
    OutputDir,
    GoMain,
    RustBin,
}

impl Gap {
    pub fn describe(self) -> &'static str {
        match self {
            Gap::StartCommand => "la orden que arranca el servidor",
            Gap::OutputDir => "la carpeta donde la build deja los ficheros estáticos",
            Gap::GoMain => "el paquete main que hay que compilar",
            Gap::RustBin => "el binario que hay que compilar",
        }
    }

    /// Lo mismo, para los avisos de la interfaz (`describe` va en el prompt).
    pub fn label(self) -> &'static str {
        match self {
            Gap::StartCommand => "the command that starts the server",
            Gap::OutputDir => "the folder where the build leaves the static files",
            Gap::GoMain => "the main package to compile",
            Gap::RustBin => "the binary to compile",
        }
    }
}

/// Lo que la plantilla necesita para un módulo.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub ecosystem: Option<Ecosystem>,
    pub framework: String,
    pub serve: Serve,
    pub package_manager: Option<PackageManager>,
    /// Orden de build (Node: un script; vacío = no hay build).
    pub build_command: String,
    pub start_command: String,
    /// Frontend estático: carpeta de salida de la build ("." = sin build).
    pub output_dir: String,
    pub port: u16,
    /// Go: paquete main (`.` o `./cmd/api`).
    pub go_main: String,
    /// Rust: nombre del binario.
    pub rust_bin: String,
    /// Rust: hay Cargo.lock (se compila con --locked).
    pub rust_locked: bool,
    /// Rust: módulos hermanos cuyo `.proto` compila `build.rs`
    /// (`../<módulo>/proto`). Su carpeta `proto/` entra en la build como un
    /// contexto más (`proto-<módulo>`).
    pub proto_deps: Vec<String>,
    /// Servicios de apoyo que necesita (bases de datos, caché): cada uno va
    /// en su compose, solo para él.
    pub backing: Vec<Backing>,
    /// Python: se instala con requirements.txt (si no, con pyproject.toml).
    pub python_requirements: bool,
    pub gaps: Vec<Gap>,
    pub warnings: Vec<String>,
}

impl Spec {
    fn empty(port: u16) -> Self {
        Self {
            ecosystem: None,
            framework: String::new(),
            serve: Serve::Server,
            package_manager: None,
            build_command: String::new(),
            start_command: String::new(),
            output_dir: String::new(),
            port,
            go_main: String::new(),
            rust_bin: String::new(),
            rust_locked: false,
            proto_deps: Vec::new(),
            backing: Vec::new(),
            python_requirements: false,
            gaps: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// Recalcula los huecos con lo que hay ahora.
    pub fn refresh_gaps(&mut self) {
        let mut gaps = Vec::new();
        match self.ecosystem {
            Some(Ecosystem::Node) | Some(Ecosystem::Python) => {
                if self.serve == Serve::Static {
                    if self.output_dir.is_empty() {
                        gaps.push(Gap::OutputDir);
                    }
                } else if self.start_command.is_empty() {
                    gaps.push(Gap::StartCommand);
                }
            }
            Some(Ecosystem::Go) if self.go_main.is_empty() => gaps.push(Gap::GoMain),
            Some(Ecosystem::Rust) if self.rust_bin.is_empty() => gaps.push(Gap::RustBin),
            _ => {}
        }
        self.gaps = gaps;
    }
}

/// Puerto por defecto del contenedor según el ecosistema.
pub fn default_port(eco: Option<Ecosystem>, serve: Serve) -> u16 {
    match (eco, serve) {
        (_, Serve::Static) => 8080,
        (Some(Ecosystem::Node), _) => 3000,
        (Some(Ecosystem::Python), _) => 8000,
        _ => 8080,
    }
}

fn read(dir: &Path, name: &str) -> Option<String> {
    let p = dir.join(name);
    let meta = std::fs::symlink_metadata(&p).ok()?;
    if !meta.is_file() || meta.len() > MAX_SCAN_BYTES {
        return None;
    }
    std::fs::read_to_string(p).ok()
}

/// Ficheros de código del módulo (rutas relativas), sin seguir enlaces.
pub fn source_files(dir: &Path, exts: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((d, rel)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let p = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                    stack.push((e.path(), p));
                }
            } else if exts.iter().any(|x| name.ends_with(x)) {
                out.push(p);
                if out.len() >= MAX_SCAN_FILES {
                    out.sort();
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

/// Primer puerto que encuentra `re` en los ficheros de código.
fn find_port(dir: &Path, files: &[String], re: &Regex) -> Option<u16> {
    for f in files {
        let Some(text) = read(dir, f) else { continue };
        for c in re.captures_iter(&text) {
            if let Some(p) = c
                .iter()
                .skip(1)
                .flatten()
                .find_map(|m| m.as_str().parse::<u16>().ok())
                .filter(|p| *p >= 80)
            {
                return Some(p);
            }
        }
    }
    None
}

/// Detecta el ecosistema por su manifiesto.
pub fn ecosystem(dir: &Path) -> Option<Ecosystem> {
    if dir.join("package.json").is_file() {
        Some(Ecosystem::Node)
    } else if dir.join("go.mod").is_file() {
        Some(Ecosystem::Go)
    } else if dir.join("Cargo.toml").is_file() {
        Some(Ecosystem::Rust)
    } else if dir.join("requirements.txt").is_file() || dir.join("pyproject.toml").is_file() {
        Some(Ecosystem::Python)
    } else {
        None
    }
}

/// Un servicio de apoyo de un módulo: va en su compose, con su imagen, su
/// volumen y la variable con la que el módulo lo encuentra.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Backing {
    Postgres,
    Mysql,
    Redis,
    Mongo,
}

impl Backing {
    pub fn as_str(self) -> &'static str {
        match self {
            Backing::Postgres => "postgres",
            Backing::Mysql => "mysql",
            Backing::Redis => "redis",
            Backing::Mongo => "mongodb",
        }
    }
}

/// Los servicios de apoyo que declaran sus dependencias (package.json,
/// requirements.txt, pyproject.toml, go.mod, Cargo.toml, schema.prisma) o
/// que necesita un servicio generado con tablas (`src/generated/schema.sql`).
pub fn backing(dir: &Path) -> Vec<Backing> {
    let mut deps: Vec<String> = Vec::new();
    if let Some(pkg) =
        read(dir, "package.json").and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
    {
        for key in ["dependencies", "optionalDependencies"] {
            if let Some(o) = pkg[key].as_object() {
                deps.extend(o.keys().map(|k| k.to_ascii_lowercase()));
            }
        }
    }
    let mut text = String::new();
    for f in [
        "requirements.txt",
        "pyproject.toml",
        "go.mod",
        "Cargo.toml",
        "prisma/schema.prisma",
    ] {
        if let Some(t) = read(dir, f) {
            text.push_str(&t.to_ascii_lowercase());
            text.push('\n');
        }
    }
    let word = |w: &str| {
        Regex::new(&format!(
            r"(^|[^a-z0-9_.-]){}($|[^a-z0-9_-])",
            regex::escape(w)
        ))
        .expect("regex válida")
        .is_match(&text)
    };
    let any = |names: &[&str]| names.iter().any(|n| deps.iter().any(|d| d == n) || word(n));
    let prisma = |provider: &str| text.contains(&format!("provider = \"{provider}\""));
    let mut out = Vec::new();
    if dir.join("src/generated/schema.sql").is_file()
        || any(&[
            "pg",
            "postgres",
            "pg-promise",
            "psycopg",
            "psycopg2",
            "psycopg2-binary",
            "asyncpg",
            "github.com/lib/pq",
            "github.com/jackc/pgx/v5",
            "github.com/jackc/pgx/v4",
            "tokio-postgres",
        ])
        || prisma("postgresql")
        || (word("sqlx") && text.contains("\"postgres\""))
    {
        out.push(Backing::Postgres);
    }
    if any(&[
        "mysql",
        "mysql2",
        "pymysql",
        "mysqlclient",
        "aiomysql",
        "github.com/go-sql-driver/mysql",
    ]) || prisma("mysql")
        || (word("sqlx") && text.contains("\"mysql\""))
    {
        out.push(Backing::Mysql);
    }
    if any(&[
        "redis",
        "ioredis",
        "bull",
        "bullmq",
        "github.com/redis/go-redis/v9",
        "github.com/go-redis/redis/v8",
    ]) {
        out.push(Backing::Redis);
    }
    if any(&[
        "mongoose",
        "mongodb",
        "pymongo",
        "motor",
        "go.mongodb.org/mongo-driver",
    ]) || prisma("mongodb")
    {
        out.push(Backing::Mongo);
    }
    out
}

/// Lo que la plantilla necesita para el módulo de `kind` en `dir`.
pub fn detect(dir: &Path, kind: &str) -> Spec {
    let mut s = detect_runtime(dir, kind);
    // Un frontend estático no habla con bases de datos: las usa su API.
    if s.serve == Serve::Server {
        s.backing = backing(dir);
    }
    s
}

fn detect_runtime(dir: &Path, kind: &str) -> Spec {
    let frontend = kind == "frontend";
    match ecosystem(dir) {
        Some(Ecosystem::Node) => node(dir, frontend),
        Some(Ecosystem::Python) => python(dir),
        Some(Ecosystem::Go) => go(dir),
        Some(Ecosystem::Rust) => rust(dir),
        None if frontend && dir.join("index.html").is_file() => {
            // HTML estático sin build.
            let mut s = Spec::empty(8080);
            s.serve = Serve::Static;
            s.framework = "html".into();
            s.output_dir = ".".into();
            s
        }
        // Un módulo recién creado, todavía sin código: el stack de la fábrica
        // según su tipo. Al generar su código se vuelve a detectar de verdad.
        None if !has_code(dir) => factory_stack(dir, kind),
        None => {
            let mut s = Spec::empty(8080);
            s.warnings.push(
                "The ecosystem is not recognized (there is no package.json, requirements.txt, \
                 pyproject.toml, go.mod or Cargo.toml): there is no template for this module."
                    .into(),
            );
            s
        }
    }
}

/// Tiene código (algo más que su `.gitkeep`, su README, sus reglas o su contrato).
pub fn has_code(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        !matches!(
            name.as_str(),
            ".gitkeep"
                | "README.md"
                | "rules"
                | "proto"
                | ".dockerignore"
                | "Dockerfile"
                | "compose.yaml"
        )
    })
}

/// El stack con el que la fábrica genera cada tipo de módulo: `service` en
/// Rust con tonic (gRPC, 50051), `api` en Rust con axum (8080) y `frontend`
/// en React con Vite (estático). El binario de Rust se llama como el módulo.
pub fn factory_stack(dir: &Path, kind: &str) -> Spec {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut s = match kind {
        "frontend" => {
            let mut s = Spec::empty(8080);
            s.ecosystem = Some(Ecosystem::Node);
            s.serve = Serve::Static;
            s.framework = "vite".into();
            s.package_manager = Some(PackageManager::Npm { lockfile: false });
            s.build_command = "npm run build".into();
            s.output_dir = "dist".into();
            s
        }
        _ => {
            let service = kind == "service";
            let mut s = Spec::empty(if service { 50051 } else { 8080 });
            s.ecosystem = Some(Ecosystem::Rust);
            s.framework = if service { "tonic" } else { "axum" }.into();
            s.rust_bin = name;
            s
        }
    };
    s.warnings.push(
        "It has no code yet: Docker with the factory stack for its type. It is generated \
         again when its code is finished."
            .into(),
    );
    s.refresh_gaps();
    s
}

/// Frameworks de Node que se reconocen, en orden de prioridad.
/// (paquete, nombre, sirve con su propio servidor, carpeta de salida si es estático)
const NODE_FRAMEWORKS: &[(&str, &str, bool, &str)] = &[
    ("next", "next", true, ""),
    ("nuxt", "nuxt", true, ""),
    ("@sveltejs/kit", "sveltekit", true, ""),
    ("@remix-run/node", "remix", true, ""),
    ("@angular/core", "angular", false, ""),
    ("react-scripts", "create-react-app", false, "build"),
    ("@vue/cli-service", "vue-cli", false, "dist"),
    ("vite", "vite", false, "dist"),
    ("@nestjs/core", "nestjs", true, ""),
    ("fastify", "fastify", true, ""),
    ("express", "express", true, ""),
    ("koa", "koa", true, ""),
    ("hono", "hono", true, ""),
];

fn node(dir: &Path, frontend: bool) -> Spec {
    let mut s = Spec::empty(3000);
    s.ecosystem = Some(Ecosystem::Node);
    let pkg: serde_json::Value = read(dir, "package.json")
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let has_dep = |name: &str| {
        ["dependencies", "devDependencies"]
            .iter()
            .any(|k| pkg[k].get(name).is_some())
    };
    let script = |name: &str| {
        pkg["scripts"][name]
            .as_str()
            .filter(|s| !s.trim().is_empty())
    };

    let pm = if dir.join("pnpm-lock.yaml").is_file() {
        PackageManager::Pnpm
    } else if dir.join("yarn.lock").is_file() {
        PackageManager::Yarn
    } else {
        PackageManager::Npm {
            lockfile: dir.join("package-lock.json").is_file(),
        }
    };
    if pm == (PackageManager::Npm { lockfile: false }) {
        s.warnings.push(
            "There is no package-lock.json: the build installs with npm install and versions may \
             change between builds."
                .into(),
        );
    }
    s.package_manager = Some(pm);

    let found = NODE_FRAMEWORKS.iter().find(|(dep, ..)| has_dep(dep));
    let (framework, own_server, out_dir) = found
        .map(|(_, name, server, out)| (*name, *server, *out))
        .unwrap_or(("", true, ""));
    s.framework = framework.to_owned();

    if script("build").is_some() {
        s.build_command = pm.run("build");
    }
    if frontend && !own_server {
        s.serve = Serve::Static;
        s.port = 8080;
        if script("build").is_none() {
            if dir.join("index.html").is_file() {
                s.output_dir = ".".into();
            }
        } else {
            s.output_dir = out_dir.to_owned();
        }
    } else {
        s.serve = Serve::Server;
        if script("start").is_some() {
            s.start_command = pm.run("start");
        } else if let Some(main) = pkg["main"].as_str().filter(|m| !m.trim().is_empty()) {
            s.start_command = format!("node {main}");
        }
        let files = source_files(dir, &[".js", ".mjs", ".cjs", ".ts", ".mts"]);
        let re = Regex::new(
            r"(?:\.listen\(\s*(\d{2,5})|PORT\s*(?:\|\||\?\?)\s*(\d{2,5})|port\s*:\s*(\d{2,5}))",
        )
        .expect("regex válida");
        s.port = find_port(dir, &files, &re).unwrap_or(3000);
    }
    s.refresh_gaps();
    s
}

fn python(dir: &Path) -> Spec {
    let mut s = Spec::empty(8000);
    s.ecosystem = Some(Ecosystem::Python);
    s.python_requirements = dir.join("requirements.txt").is_file();
    let deps = format!(
        "{}\n{}",
        read(dir, "requirements.txt").unwrap_or_default(),
        read(dir, "pyproject.toml").unwrap_or_default()
    )
    .to_lowercase();
    let has = |name: &str| {
        Regex::new(&format!(
            r"(?m)(^|[\s\x22'\[,]){}(\s|[\x22'=<>~!\[;,]|$)",
            regex::escape(name)
        ))
        .expect("regex válida")
        .is_match(&deps)
    };
    let files = source_files(dir, &[".py"]);
    // Módulo de Python de un fichero: app/main.py → app.main
    let module_of = |f: &str| f.trim_end_matches(".py").replace('/', ".");
    let find_app = |ctor: &str| -> Option<String> {
        let re = Regex::new(&format!(r"(?m)^(\w+)\s*=\s*{ctor}\(")).expect("regex válida");
        files.iter().find_map(|f| {
            let text = read(dir, f)?;
            let var = re.captures(&text)?.get(1)?.as_str().to_owned();
            Some(format!("{}:{var}", module_of(f)))
        })
    };
    if has("fastapi") {
        s.framework = "fastapi".into();
        if let Some(app) = find_app("FastAPI") {
            s.start_command = format!("uvicorn {app} --host 0.0.0.0 --port 8000");
        }
        if !has("uvicorn") {
            s.warnings
                .push("FastAPI without uvicorn in the dependencies: add it to start.".into());
        }
    } else if has("django") {
        s.framework = "django".into();
        if let Some(wsgi) = files.iter().find(|f| f.ends_with("/wsgi.py")) {
            s.start_command = format!(
                "gunicorn --bind 0.0.0.0:8000 {}:application",
                module_of(wsgi)
            );
        }
        if !has("gunicorn") {
            s.warnings
                .push("Django without gunicorn in the dependencies: add it to start.".into());
        }
    } else if has("flask") {
        s.framework = "flask".into();
        if let Some(app) = find_app("Flask") {
            s.start_command = format!("gunicorn --bind 0.0.0.0:8000 {app}");
        }
        if !has("gunicorn") {
            s.warnings
                .push("Flask without gunicorn in the dependencies: add it to start.".into());
        }
    }
    s.refresh_gaps();
    s
}

fn go(dir: &Path) -> Spec {
    let mut s = Spec::empty(8080);
    s.ecosystem = Some(Ecosystem::Go);
    let files = source_files(dir, &[".go"]);
    let is_main =
        |f: &str| read(dir, f).is_some_and(|t| t.lines().any(|l| l.trim() == "package main"));
    let mut mains: Vec<String> = files
        .iter()
        .filter(|f| f.ends_with(".go") && !f.ends_with("_test.go") && is_main(f))
        .map(|f| match f.rsplit_once('/') {
            Some((d, _)) => format!("./{d}"),
            None => ".".to_owned(),
        })
        .collect();
    mains.sort();
    mains.dedup();
    match mains.as_slice() {
        [] => {}
        [one] => s.go_main = one.clone(),
        many => {
            // Varios binarios: el de la raíz o el primero de cmd/.
            s.go_main = many
                .iter()
                .find(|m| *m == ".")
                .or_else(|| many.iter().find(|m| m.starts_with("./cmd/")))
                .cloned()
                .unwrap_or_default();
            if !s.go_main.is_empty() {
                s.warnings.push(format!(
                    "There are several main packages ({}): {} is compiled.",
                    many.join(", "),
                    s.go_main
                ));
            }
        }
    }
    s.framework = ["gin", "echo", "fiber", "chi"]
        .iter()
        .find(|f| read(dir, "go.mod").is_some_and(|m| m.contains(&format!("/{f}"))))
        .map(|f| f.to_string())
        .unwrap_or_default();
    let re = Regex::new(r#"(?:Listen(?:AndServe)?|Run|Start)\(\s*"[\w.]*:(\d{2,5})""#)
        .expect("regex válida");
    s.port = find_port(dir, &files, &re).unwrap_or(8080);
    s.refresh_gaps();
    s
}

/// Módulos hermanos cuyo `.proto` usa `build.rs` (`../pagos/proto/...`) y
/// que existen junto a este, con su carpeta `proto/`.
pub fn proto_deps(dir: &Path) -> Vec<String> {
    let Some(build) = read(dir, "build.rs") else {
        return Vec::new();
    };
    let re = Regex::new(r"\.\./([a-z][a-z0-9-]*)/proto\b").expect("regex válida");
    let mut deps: Vec<String> = re
        .captures_iter(&build)
        .map(|c| c[1].to_owned())
        .filter(|m| {
            dir.parent()
                .is_some_and(|p| p.join(m).join("proto").is_dir())
        })
        .collect();
    deps.sort();
    deps.dedup();
    deps
}

fn rust(dir: &Path) -> Spec {
    let mut s = Spec::empty(8080);
    s.ecosystem = Some(Ecosystem::Rust);
    s.rust_locked = dir.join("Cargo.lock").is_file();
    let manifest: toml::Value = read(dir, "Cargo.toml")
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or(toml::Value::Table(Default::default()));
    let bin = manifest
        .get("bin")
        .and_then(|b| b.as_array())
        .and_then(|bins| bins.first())
        .and_then(|b| b.get("name"))
        .and_then(|n| n.as_str())
        .or_else(|| {
            dir.join("src/main.rs")
                .is_file()
                .then(|| manifest.get("package")?.get("name")?.as_str())
                .flatten()
        });
    match bin {
        Some(b) if Regex::new(r"^[A-Za-z0-9_-]+$").expect("regex").is_match(b) => {
            s.rust_bin = b.to_owned()
        }
        _ if manifest.get("workspace").is_some() => s
            .warnings
            .push("It is a Cargo workspace: specify which binary is deployed.".into()),
        _ => {}
    }
    s.proto_deps = proto_deps(dir);
    let deps = read(dir, "Cargo.toml").unwrap_or_default();
    s.framework = ["tonic", "axum", "actix-web", "rocket", "warp"]
        .iter()
        .find(|f| deps.contains(*f))
        .map(|f| f.to_string())
        .unwrap_or_default();
    let files = source_files(dir, &[".rs"]);
    let re = Regex::new(r#""(?:0\.0\.0\.0|127\.0\.0\.1|localhost|\[::\])?:(\d{2,5})""#)
        .expect("regex válida");
    s.port = find_port(dir, &files, &re).unwrap_or(8080);
    s.refresh_gaps();
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (p, c) in files {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        }
        d
    }

    #[test]
    fn vite_frontend_is_static() {
        let d = dir(&[
            (
                "package.json",
                r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"5"}}"#,
            ),
            ("package-lock.json", "{}"),
        ]);
        let s = detect(d.path(), "frontend");
        assert_eq!(s.serve, Serve::Static);
        assert_eq!(s.framework, "vite");
        assert_eq!(s.build_command, "npm run build");
        assert_eq!(s.output_dir, "dist");
        assert_eq!(s.port, 8080);
        assert!(s.gaps.is_empty(), "{:?}", s.gaps);
        assert_eq!(s.package_manager.unwrap().install(), "npm ci");
    }

    #[test]
    fn angular_needs_its_output_dir() {
        let d = dir(&[(
            "package.json",
            r#"{"scripts":{"build":"ng build"},"dependencies":{"@angular/core":"18"}}"#,
        )]);
        let s = detect(d.path(), "frontend");
        assert_eq!(s.gaps, [Gap::OutputDir]);
        assert!(s.warnings[0].contains("package-lock.json"));
    }

    #[test]
    fn next_frontend_runs_its_server() {
        let d = dir(&[
            (
                "package.json",
                r#"{"scripts":{"build":"next build","start":"next start"},"dependencies":{"next":"15"}}"#,
            ),
            ("pnpm-lock.yaml", ""),
        ]);
        let s = detect(d.path(), "frontend");
        assert_eq!(s.serve, Serve::Server);
        assert_eq!(s.start_command, "pnpm run start");
        assert!(s.package_manager.unwrap().needs_corepack());
    }

    #[test]
    fn express_api_port_and_start() {
        let d = dir(&[
            (
                "package.json",
                r#"{"main":"src/index.js","dependencies":{"express":"4"}}"#,
            ),
            (
                "src/index.js",
                "const app = require('express')();\napp.listen(process.env.PORT || 4100);\n",
            ),
            ("node_modules/x/index.js", "app.listen(9999)"),
        ]);
        let s = detect(d.path(), "api");
        assert_eq!(s.framework, "express");
        assert_eq!(s.start_command, "node src/index.js");
        assert_eq!(s.port, 4100);
        assert!(s.gaps.is_empty());
    }

    #[test]
    fn node_api_without_start_is_a_gap() {
        let d = dir(&[("package.json", r#"{"dependencies":{"koa":"2"}}"#)]);
        let s = detect(d.path(), "service");
        assert_eq!(s.gaps, [Gap::StartCommand]);
        assert_eq!(s.port, 3000);
    }

    #[test]
    fn python_frameworks() {
        let d = dir(&[
            ("requirements.txt", "fastapi==0.115\nuvicorn[standard]\n"),
            (
                "app/main.py",
                "from fastapi import FastAPI\napi = FastAPI()\n",
            ),
        ]);
        let s = detect(d.path(), "api");
        assert_eq!(s.framework, "fastapi");
        assert_eq!(
            s.start_command,
            "uvicorn app.main:api --host 0.0.0.0 --port 8000"
        );
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
        assert!(s.python_requirements);

        let d = dir(&[
            (
                "pyproject.toml",
                "[project]\ndependencies = [\"Django>=5\"]\n",
            ),
            ("shop/wsgi.py", "application = get_wsgi_application()\n"),
        ]);
        let s = detect(d.path(), "api");
        assert_eq!(s.framework, "django");
        assert_eq!(
            s.start_command,
            "gunicorn --bind 0.0.0.0:8000 shop.wsgi:application"
        );
        assert!(s.warnings[0].contains("gunicorn"));
        assert!(!s.python_requirements);

        // flask-cors no es flask.
        let d = dir(&[("requirements.txt", "flask-cors\n")]);
        assert_eq!(detect(d.path(), "api").framework, "");
    }

    #[test]
    fn go_main_package_and_port() {
        let d = dir(&[
            ("go.mod", "module x\nrequire github.com/gin-gonic/gin v1\n"),
            (
                "cmd/api/main.go",
                "package main\nfunc main() { r.Run(\":9090\") }\n",
            ),
            ("internal/x.go", "package internal\n"),
        ]);
        let s = detect(d.path(), "api");
        assert_eq!(s.go_main, "./cmd/api");
        assert_eq!(s.framework, "gin");
        assert_eq!(s.port, 9090);
        assert!(s.gaps.is_empty());
    }

    #[test]
    fn rust_binary() {
        let d = dir(&[
            (
                "Cargo.toml",
                "[package]\nname = \"pagos\"\n[dependencies]\naxum = \"0.8\"\n",
            ),
            ("Cargo.lock", ""),
            (
                "src/main.rs",
                "let l = TcpListener::bind(\"0.0.0.0:7000\").await;\n",
            ),
        ]);
        let s = detect(d.path(), "service");
        assert_eq!(s.rust_bin, "pagos");
        assert!(s.rust_locked);
        assert_eq!(s.framework, "axum");
        assert_eq!(s.port, 7000);

        let d = dir(&[("Cargo.toml", "[workspace]\nmembers = [\"a\"]\n")]);
        let s = detect(d.path(), "service");
        assert_eq!(s.gaps, [Gap::RustBin]);
    }

    #[test]
    fn plain_html_and_unknown() {
        let d = dir(&[("index.html", "<html></html>")]);
        let s = detect(d.path(), "frontend");
        assert_eq!((s.serve, s.output_dir.as_str()), (Serve::Static, "."));
        let d = dir(&[("main.c", "int main(){}")]);
        let s = detect(d.path(), "api");
        assert_eq!(s.ecosystem, None);
        assert!(s.warnings[0].contains("is not recognized"));
    }

    #[test]
    fn backing_services_from_manifests() {
        use Backing::*;
        let node = dir(&[(
            "package.json",
            r#"{"dependencies":{"express":"4","pg":"8","ioredis":"5"},"devDependencies":{"mongodb-memory-server":"9"}}"#,
        )]);
        assert_eq!(backing(node.path()), [Postgres, Redis]);
        let prisma = dir(&[
            ("package.json", r#"{"dependencies":{"@prisma/client":"5"}}"#),
            (
                "prisma/schema.prisma",
                "datasource db {\n  provider = \"mysql\"\n}",
            ),
        ]);
        assert_eq!(backing(prisma.path()), [Mysql]);
        let py = dir(&[(
            "requirements.txt",
            "fastapi==0.110\npsycopg2-binary>=2.9\npymongo\n",
        )]);
        assert_eq!(backing(py.path()), [Postgres, Mongo]);
        let go = dir(&[(
            "go.mod",
            "module x\nrequire (\n\tgithub.com/jackc/pgx/v5 v5.5.0\n\tgithub.com/redis/go-redis/v9 v9.0.0\n)\n",
        )]);
        assert_eq!(backing(go.path()), [Postgres, Redis]);
        let rust = dir(&[(
            "Cargo.toml",
            "[dependencies]\nsqlx = { version = \"0.8\", features = [\"postgres\"] }\n",
        )]);
        assert_eq!(backing(rust.path()), [Postgres]);
        let generated = dir(&[("src/generated/schema.sql", "CREATE TABLE x ();")]);
        assert_eq!(backing(generated.path()), [Postgres]);
        assert!(
            backing(dir(&[("package.json", r#"{"dependencies":{"react":"19"}}"#)]).path())
                .is_empty()
        );
    }

    #[test]
    fn new_modules_get_the_factory_stack() {
        let base = tempfile::tempdir().unwrap();
        let mk = |name: &str, files: &[&str]| {
            let d = base.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            for f in files {
                std::fs::write(d.join(f), "").unwrap();
            }
            d
        };
        let svc = detect(&mk("pedidos", &[".gitkeep"]), "service");
        assert_eq!(svc.ecosystem, Some(Ecosystem::Rust));
        assert_eq!(
            (svc.rust_bin.as_str(), svc.port, svc.framework.as_str()),
            ("pedidos", 50051, "tonic")
        );
        assert!(svc.gaps.is_empty());
        let api = detect(&mk("tienda-api", &["README.md"]), "api");
        assert_eq!((api.rust_bin.as_str(), api.port), ("tienda-api", 8080));
        let web = detect(&mk("web", &[]), "frontend");
        assert_eq!(
            (web.serve, web.output_dir.as_str()),
            (Serve::Static, "dist")
        );
        assert!(web.warnings[0].contains("factory stack"));
        // Con código que no se reconoce, no se inventa nada.
        let raro = detect(&mk("raro", &["main.c"]), "api");
        assert!(raro.ecosystem.is_none());
    }
}
