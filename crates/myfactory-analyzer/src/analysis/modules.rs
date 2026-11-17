//! Módulos (carpetas con un manifiesto de dependencias), sus frameworks y un
//! resumen de la arquitectura.
//!
//! Lo que aquí se decide es orientativo: si hay un monolito, si el frontend
//! está separado, qué grupos de endpoints podrían ser servicios propios. La
//! decisión final sobre dividir un monolito es del LLM con revisión humana
//! (fase siguiente).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use super::endpoints::Endpoint;
use super::files::{SourceFile, is_programming};

#[derive(Serialize, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Dependency {
    /// Ecosistema con los nombres de OSV: npm, PyPI, Maven, Go, crates.io,
    /// Packagist, RubyGems, NuGet.
    pub ecosystem: String,
    pub name: String,
    /// Versión o rango tal como está en el manifiesto ('' si no hay).
    pub version: String,
    pub dev: bool,
    /// Manifiesto del que sale.
    pub manifest: String,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Module {
    /// Carpeta relativa a la carpeta analizada ('' = raíz).
    pub path: String,
    pub name: String,
    /// frontend, backend, fullstack, gateway, library.
    pub kind: String,
    pub manifests: Vec<String>,
    pub languages: Vec<String>,
    pub frameworks: Vec<String>,
    /// Bases de datos que usa (por sus dependencias): postgres, mysql,
    /// mongodb, redis, sqlite, sqlserver, oracle.
    pub databases: Vec<String>,
    pub files: usize,
    pub lines: usize,
    pub dependencies: usize,
    pub endpoints: usize,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct RouteGroup {
    /// Primer tramo de la ruta (`/users`).
    pub prefix: String,
    pub endpoints: usize,
    pub files: Vec<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct Frontend {
    pub module: String,
    pub frameworks: Vec<String>,
    pub styling: Vec<String>,
    /// Ya usa React y Tailwind CSS.
    pub on_target_stack: bool,
    pub notes: Vec<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct Architecture {
    /// monolith, monolith_with_frontend, services, frontend_only, library, unknown.
    pub style: String,
    pub summary: String,
    pub backend_modules: usize,
    pub frontend_modules: usize,
    /// Pasarelas o proxies detectados (fichero y tipo).
    pub gateways: Vec<String>,
    pub compose_services: Vec<String>,
    pub dockerfiles: Vec<String>,
    /// Grupos de endpoints por primer tramo de la ruta: candidatos a dominios.
    pub route_groups: Vec<RouteGroup>,
    pub frontends: Vec<Frontend>,
}

const FRONTEND_FRAMEWORKS: &[(&str, &str)] = &[
    ("react", "React"),
    ("vue", "Vue"),
    ("@angular/core", "Angular"),
    ("angular", "AngularJS"),
    ("svelte", "Svelte"),
    ("preact", "Preact"),
    ("solid-js", "Solid"),
    ("jquery", "jQuery"),
    ("backbone", "Backbone"),
    ("ember-source", "Ember"),
    ("astro", "Astro"),
];

const FULLSTACK_FRAMEWORKS: &[(&str, &str)] = &[
    ("next", "Next.js"),
    ("nuxt", "Nuxt"),
    ("@remix-run/node", "Remix"),
    ("@sveltejs/kit", "SvelteKit"),
];

const BACKEND_FRAMEWORKS: &[(&str, &str)] = &[
    // npm
    ("express", "Express"),
    ("@nestjs/core", "NestJS"),
    ("fastify", "Fastify"),
    ("koa", "Koa"),
    ("@hapi/hapi", "hapi"),
    ("hapi", "hapi"),
    ("restify", "Restify"),
    ("hono", "Hono"),
    ("@apollo/server", "Apollo Server"),
    ("apollo-server", "Apollo Server"),
    ("@adonisjs/core", "AdonisJS"),
    ("sails", "Sails"),
    // PyPI
    ("django", "Django"),
    ("flask", "Flask"),
    ("fastapi", "FastAPI"),
    ("tornado", "Tornado"),
    ("aiohttp", "aiohttp"),
    ("sanic", "Sanic"),
    ("starlette", "Starlette"),
    ("falcon", "Falcon"),
    // Maven
    (
        "org.springframework.boot:spring-boot-starter-web",
        "Spring Boot",
    ),
    (
        "org.springframework.boot:spring-boot-starter-webflux",
        "Spring Boot",
    ),
    ("io.quarkus:quarkus-resteasy", "Quarkus"),
    ("io.micronaut:micronaut-http", "Micronaut"),
    // Go
    ("github.com/gin-gonic/gin", "Gin"),
    ("github.com/labstack/echo", "Echo"),
    ("github.com/labstack/echo/v4", "Echo"),
    ("github.com/gofiber/fiber/v2", "Fiber"),
    ("github.com/go-chi/chi/v5", "chi"),
    ("github.com/gorilla/mux", "Gorilla mux"),
    // Packagist
    ("laravel/framework", "Laravel"),
    ("symfony/framework-bundle", "Symfony"),
    ("slim/slim", "Slim"),
    // RubyGems
    ("rails", "Rails"),
    ("sinatra", "Sinatra"),
    // crates.io
    ("axum", "axum"),
    ("actix-web", "actix-web"),
    ("rocket", "Rocket"),
    ("warp", "warp"),
];

/// Dependencias que dicen qué base de datos usa una parte.
const DATABASE_DEPS: &[(&str, &str)] = &[
    // npm
    ("pg", "postgres"),
    ("postgres", "postgres"),
    ("pg-promise", "postgres"),
    ("mysql", "mysql"),
    ("mysql2", "mysql"),
    ("mongoose", "mongodb"),
    ("mongodb", "mongodb"),
    ("redis", "redis"),
    ("ioredis", "redis"),
    ("sqlite3", "sqlite"),
    ("better-sqlite3", "sqlite"),
    ("mssql", "sqlserver"),
    ("tedious", "sqlserver"),
    ("oracledb", "oracle"),
    // PyPI
    ("psycopg", "postgres"),
    ("psycopg2", "postgres"),
    ("psycopg2-binary", "postgres"),
    ("asyncpg", "postgres"),
    ("pymysql", "mysql"),
    ("mysqlclient", "mysql"),
    ("aiomysql", "mysql"),
    ("pymongo", "mongodb"),
    ("motor", "mongodb"),
    // Maven
    ("org.postgresql:postgresql", "postgres"),
    ("mysql:mysql-connector-java", "mysql"),
    ("com.mysql:mysql-connector-j", "mysql"),
    ("org.mongodb:mongodb-driver-sync", "mongodb"),
    (
        "org.springframework.boot:spring-boot-starter-data-mongodb",
        "mongodb",
    ),
    (
        "org.springframework.boot:spring-boot-starter-data-redis",
        "redis",
    ),
    ("com.microsoft.sqlserver:mssql-jdbc", "sqlserver"),
    // Go
    ("github.com/lib/pq", "postgres"),
    ("github.com/jackc/pgx/v5", "postgres"),
    ("github.com/jackc/pgx/v4", "postgres"),
    ("github.com/go-sql-driver/mysql", "mysql"),
    ("go.mongodb.org/mongo-driver", "mongodb"),
    ("github.com/redis/go-redis/v9", "redis"),
    ("github.com/go-redis/redis/v8", "redis"),
    ("github.com/mattn/go-sqlite3", "sqlite"),
    // crates.io
    ("tokio-postgres", "postgres"),
    ("postgres", "postgres"),
    ("mongodb", "mongodb"),
    ("redis", "redis"),
    ("rusqlite", "sqlite"),
    // NuGet
    ("npgsql", "postgres"),
    ("npgsql.entityframeworkcore.postgresql", "postgres"),
    ("mysql.data", "mysql"),
    ("mongodb.driver", "mongodb"),
    ("stackexchange.redis", "redis"),
    ("microsoft.entityframeworkcore.sqlserver", "sqlserver"),
    // Packagist
    ("predis/predis", "redis"),
    ("mongodb/mongodb", "mongodb"),
];

const GATEWAY_DEPS: &[(&str, &str)] = &[
    ("http-proxy-middleware", "http-proxy-middleware"),
    ("express-http-proxy", "express-http-proxy"),
    ("express-gateway", "Express Gateway"),
    ("@nestjs/microservices", "NestJS microservices"),
    (
        "org.springframework.cloud:spring-cloud-starter-gateway",
        "Spring Cloud Gateway",
    ),
    ("ocelot", "Ocelot"),
];

const STYLING: &[(&str, &str)] = &[
    ("tailwindcss", "Tailwind CSS"),
    ("bootstrap", "Bootstrap"),
    ("react-bootstrap", "React Bootstrap"),
    ("@mui/material", "Material UI"),
    ("@material-ui/core", "Material UI"),
    ("@angular/material", "Angular Material"),
    ("styled-components", "styled-components"),
    ("@emotion/react", "Emotion"),
    ("sass", "Sass"),
    ("node-sass", "Sass"),
    ("antd", "Ant Design"),
    ("@chakra-ui/react", "Chakra UI"),
    ("bulma", "Bulma"),
    ("vuetify", "Vuetify"),
];

fn re(s: &str) -> Regex {
    Regex::new(s).expect("regex válida")
}

static POM_DEP: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?s)<dependency>.*?<groupId>\s*([^<\s]+)\s*</groupId>.*?<artifactId>\s*([^<\s]+)\s*</artifactId>(?:\s*<version>\s*([^<\s]*)\s*</version>)?(.*?)</dependency>",
    )
});
static GRADLE_DEP: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"(?m)^\s*(implementation|api|compile|runtimeOnly|compileOnly|testImplementation|testCompile)\s*\(?\s*['"]([^:'"\s]+):([^:'"\s]+)(?::([^'"\s]*))?['"]"#,
    )
});
static GO_REQUIRE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^\s*(?:require\s+)?([a-z0-9.\-]+\.[a-z]{2,}/\S+)\s+(v[\w.\-+]+)"));
static GEM: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?m)^\s*gem\s+['"]([^'"]+)['"](?:\s*,\s*['"]([^'"]+)['"])?"#));
static CSPROJ_REF: LazyLock<Regex> =
    LazyLock::new(|| re(r#"<PackageReference\s+Include="([^"]+)"(?:\s+Version="([^"]*)")?"#));
static REQ_LINE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\s*([A-Za-z0-9][A-Za-z0-9_.\-]*)(?:\[[^\]]*\])?\s*(.*)$"));
static COMPOSE_SERVICE: LazyLock<Regex> = LazyLock::new(|| re(r"^  ([A-Za-z0-9][\w.\-]*):\s*$"));

const MANIFESTS: &[&str] = &[
    "package.json",
    "requirements.txt",
    "pyproject.toml",
    "setup.py",
    "Pipfile",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "go.mod",
    "Cargo.toml",
    "composer.json",
    "Gemfile",
];

fn is_manifest(name: &str) -> bool {
    MANIFESTS.contains(&name) || name.ends_with(".csproj")
}

fn dep(ecosystem: &str, name: &str, version: &str, dev: bool, manifest: &str) -> Dependency {
    Dependency {
        ecosystem: ecosystem.to_owned(),
        name: name.trim().to_owned(),
        version: version.trim().to_owned(),
        dev,
        manifest: manifest.to_owned(),
    }
}

fn json_deps(
    text: &str,
    ecosystem: &str,
    sections: &[(&str, bool)],
    manifest: &str,
) -> (Option<String>, Vec<Dependency>) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return (None, Vec::new());
    };
    let mut out = Vec::new();
    for (section, dev) in sections {
        if let Some(obj) = v.get(section).and_then(|d| d.as_object()) {
            for (name, ver) in obj {
                if ecosystem == "Packagist" && (name == "php" || name.starts_with("ext-")) {
                    continue;
                }
                out.push(dep(
                    ecosystem,
                    name,
                    ver.as_str().unwrap_or(""),
                    *dev,
                    manifest,
                ));
            }
        }
    }
    (
        v.get("name").and_then(|n| n.as_str()).map(String::from),
        out,
    )
}

fn toml_table_deps(
    table: Option<&toml::Value>,
    ecosystem: &str,
    dev: bool,
    manifest: &str,
    out: &mut Vec<Dependency>,
) {
    if let Some(t) = table.and_then(|t| t.as_table()) {
        for (name, v) in t {
            if name == "python" {
                continue;
            }
            let version = match v {
                toml::Value::String(s) => s.clone(),
                toml::Value::Table(t) => t
                    .get("version")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned(),
                _ => String::new(),
            };
            out.push(dep(ecosystem, name, &version, dev, manifest));
        }
    }
}

fn pep508(spec: &str, dev: bool, manifest: &str) -> Option<Dependency> {
    let spec = spec.split(';').next()?.trim();
    if spec.is_empty() || spec.starts_with(['#', '-']) || spec.contains("://") {
        return None;
    }
    let c = REQ_LINE.captures(spec)?;
    let version = c[2].split('#').next().unwrap_or("").trim().to_owned();
    Some(dep("PyPI", &c[1].to_lowercase(), &version, dev, manifest))
}

/// Lee las dependencias de un manifiesto. Devuelve también el nombre del
/// módulo si el manifiesto lo declara.
pub fn parse_manifest(path: &str, text: &str) -> (Option<String>, Vec<Dependency>) {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name {
        "package.json" => json_deps(
            text,
            "npm",
            &[
                ("dependencies", false),
                ("peerDependencies", false),
                ("devDependencies", true),
            ],
            path,
        ),
        "composer.json" => json_deps(
            text,
            "Packagist",
            &[("require", false), ("require-dev", true)],
            path,
        ),
        "requirements.txt" => (
            None,
            text.lines()
                .filter_map(|l| pep508(l, false, path))
                .collect(),
        ),
        "pyproject.toml" | "Cargo.toml" | "Pipfile" => {
            let Ok(v) = text.parse::<toml::Table>() else {
                return (None, Vec::new());
            };
            let mut out = Vec::new();
            if name == "Cargo.toml" {
                toml_table_deps(v.get("dependencies"), "crates.io", false, path, &mut out);
                toml_table_deps(v.get("dev-dependencies"), "crates.io", true, path, &mut out);
                let n = v
                    .get("package")
                    .and_then(|p| p.get("name"))
                    .and_then(|n| n.as_str())
                    .map(String::from);
                return (n, out);
            }
            if name == "Pipfile" {
                toml_table_deps(v.get("packages"), "PyPI", false, path, &mut out);
                toml_table_deps(v.get("dev-packages"), "PyPI", true, path, &mut out);
                return (None, out);
            }
            let project = v.get("project");
            if let Some(list) = project
                .and_then(|p| p.get("dependencies"))
                .and_then(|d| d.as_array())
            {
                out.extend(
                    list.iter()
                        .filter_map(|s| s.as_str())
                        .filter_map(|s| pep508(s, false, path)),
                );
            }
            let poetry = v.get("tool").and_then(|t| t.get("poetry"));
            toml_table_deps(
                poetry.and_then(|p| p.get("dependencies")),
                "PyPI",
                false,
                path,
                &mut out,
            );
            toml_table_deps(
                poetry.and_then(|p| p.get("dev-dependencies")),
                "PyPI",
                true,
                path,
                &mut out,
            );
            let n = project
                .or(poetry)
                .and_then(|p| p.get("name"))
                .and_then(|n| n.as_str())
                .map(String::from);
            (n, out)
        }
        "pom.xml" => {
            // Sin <parent> ni propiedades: solo las dependencias declaradas.
            let body = text
                .split_once("<dependencies>")
                .map_or(text, |(_, rest)| rest);
            let out = POM_DEP
                .captures_iter(body)
                .map(|c| {
                    let version = c.get(3).map_or("", |m| m.as_str());
                    let dev = c
                        .get(4)
                        .is_some_and(|m| m.as_str().contains("<scope>test</scope>"));
                    dep("Maven", &format!("{}:{}", &c[1], &c[2]), version, dev, path)
                })
                .collect();
            let artifact = re(r"<artifactId>\s*([^<\s]+)\s*</artifactId>")
                .captures(text.split("<dependencies>").next().unwrap_or(""))
                .map(|c| c[1].to_owned());
            (artifact, out)
        }
        "build.gradle" | "build.gradle.kts" => (
            None,
            GRADLE_DEP
                .captures_iter(text)
                .map(|c| {
                    dep(
                        "Maven",
                        &format!("{}:{}", &c[2], &c[3]),
                        c.get(4).map_or("", |m| m.as_str()),
                        c[1].starts_with("test"),
                        path,
                    )
                })
                .collect(),
        ),
        "go.mod" => {
            let module = re(r"(?m)^module\s+(\S+)")
                .captures(text)
                .map(|c| c[1].to_owned());
            (
                module,
                GO_REQUIRE
                    .captures_iter(text)
                    .map(|c| dep("Go", &c[1], &c[2], false, path))
                    .collect(),
            )
        }
        "Gemfile" => (
            None,
            GEM.captures_iter(text)
                .map(|c| {
                    dep(
                        "RubyGems",
                        &c[1],
                        c.get(2).map_or("", |m| m.as_str()),
                        false,
                        path,
                    )
                })
                .collect(),
        ),
        n if n.ends_with(".csproj") => (
            Some(n.trim_end_matches(".csproj").to_owned()),
            CSPROJ_REF
                .captures_iter(text)
                .map(|c| {
                    dep(
                        "NuGet",
                        &c[1],
                        c.get(2).map_or("", |m| m.as_str()),
                        false,
                        path,
                    )
                })
                .collect(),
        ),
        _ => (None, Vec::new()),
    }
}

/// Grupo de una ruta HTTP: su primer tramo sin prefijos de API (`/api/v1/users/:id`
/// → `/users`).
pub(crate) fn route_group(route: &str) -> String {
    let segment = route
        .split('/')
        .filter(|s| !s.is_empty())
        .find(|s| {
            !matches!(*s, "api" | "rest")
                && !(s.starts_with('v')
                    && s[1..].chars().all(|c| c.is_ascii_digit())
                    && s.len() > 1)
        })
        .unwrap_or("");
    format!("/{segment}")
}

pub(crate) fn inside(path: &str, dir: &str) -> bool {
    dir.is_empty() || path.starts_with(&format!("{dir}/"))
}

fn lookup(table: &[(&str, &'static str)], names: &BTreeSet<String>) -> Vec<String> {
    let mut out: Vec<String> = table
        .iter()
        .filter(|(dep, _)| names.contains(*dep))
        .map(|(_, label)| label.to_string())
        .collect();
    out.dedup();
    out
}

/// Manifiestos, nombre declarado y dependencias de una carpeta.
type DirManifests = (Vec<String>, Option<String>, Vec<Dependency>);

/// Resultado de esta parte del análisis.
pub struct ModulesReport {
    pub modules: Vec<Module>,
    pub dependencies: Vec<Dependency>,
    pub architecture: Architecture,
}

/// Agrupa los ficheros en módulos y resume la arquitectura.
pub fn analyze(files: &[SourceFile], endpoints: &[Endpoint]) -> ModulesReport {
    // 1. Manifiestos por carpeta.
    let mut by_dir: BTreeMap<String, DirManifests> = BTreeMap::new();
    for f in files {
        if !is_manifest(f.name()) {
            continue;
        }
        let Some(text) = &f.text else { continue };
        let (name, deps) = parse_manifest(&f.path, text);
        let e = by_dir.entry(f.dir().to_owned()).or_default();
        e.0.push(f.path.clone());
        if e.1.is_none() {
            e.1 = name;
        }
        e.2.extend(deps);
    }
    // Sin manifiestos: la raíz es un único módulo.
    if by_dir.is_empty() {
        by_dir.insert(String::new(), Default::default());
    }
    let dirs: Vec<String> = by_dir.keys().cloned().collect();
    // Módulo más profundo que contiene la ruta.
    let owner = |path: &str| -> Option<&String> {
        dirs.iter()
            .filter(|d| inside(path, d))
            .max_by_key(|d| d.len())
    };

    let mut file_stats: BTreeMap<&String, (usize, usize, BTreeMap<&str, usize>)> = BTreeMap::new();
    for f in files {
        if let Some(d) = owner(&f.path) {
            let e = file_stats.entry(d).or_default();
            e.0 += 1;
            e.1 += f.lines;
            if let Some(l) = f.language.filter(|l| is_programming(l)) {
                *e.2.entry(l).or_default() += f.lines;
            }
        }
    }
    let mut endpoint_count: BTreeMap<&String, usize> = BTreeMap::new();
    for e in endpoints {
        if let Some(d) = owner(&e.file) {
            *endpoint_count.entry(d).or_default() += 1;
        }
    }

    // 2. Pasarelas por configuración.
    let mut gateways = Vec::new();
    let mut compose_services = Vec::new();
    let mut dockerfiles = Vec::new();
    for f in files {
        let name = f.name().to_lowercase();
        let text = f.text.as_deref().unwrap_or("");
        if name == "dockerfile" || name.starts_with("dockerfile.") || name.ends_with(".dockerfile")
        {
            dockerfiles.push(f.path.clone());
        }
        if (name.starts_with("docker-compose") || name.starts_with("compose"))
            && (name.ends_with(".yml") || name.ends_with(".yaml"))
        {
            let mut in_services = false;
            for l in text.lines() {
                if l.starts_with("services:") {
                    in_services = true;
                } else if !l.starts_with(' ') && !l.trim().is_empty() && !l.starts_with('#') {
                    in_services = false;
                } else if in_services && let Some(c) = COMPOSE_SERVICE.captures(l) {
                    compose_services.push(c[1].to_owned());
                }
            }
        }
        let gw = if name.ends_with(".conf") && text.contains("proxy_pass") {
            Some("nginx (proxy_pass)")
        } else if name.starts_with("kong") && (name.ends_with(".yml") || name.ends_with(".yaml")) {
            Some("Kong")
        } else if name.starts_with("traefik") {
            Some("Traefik")
        } else if name.starts_with("envoy") && name.ends_with(".yaml") {
            Some("Envoy")
        } else if name == "serverless.yml" || name == "serverless.yaml" {
            Some("Serverless (API Gateway)")
        } else {
            None
        };
        if let Some(gw) = gw {
            gateways.push(format!("{gw}: {}", f.path));
        }
    }
    compose_services.sort();
    compose_services.dedup();

    // 3. Módulos.
    let mut modules = Vec::new();
    let mut frontends = Vec::new();
    let mut all_deps = Vec::new();
    for (dir, (manifests, name, deps)) in &by_dir {
        let names: BTreeSet<String> = deps.iter().map(|d| d.name.to_lowercase()).collect();
        let fe = lookup(FRONTEND_FRAMEWORKS, &names);
        let fs = lookup(FULLSTACK_FRAMEWORKS, &names);
        let mut be = lookup(BACKEND_FRAMEWORKS, &names);
        let gw = lookup(GATEWAY_DEPS, &names);
        let csproj_web = manifests.iter().any(|m| m.ends_with(".csproj"))
            && files.iter().any(|f| {
                manifests.contains(&f.path)
                    && f.text
                        .as_deref()
                        .is_some_and(|t| t.contains("Microsoft.NET.Sdk.Web"))
            });
        if csproj_web {
            be.push("ASP.NET Core".into());
        }
        let has_endpoints = endpoint_count.get(dir).copied().unwrap_or(0) > 0;
        let kind = if !gw.is_empty() && fe.is_empty() {
            "gateway"
        } else if !fs.is_empty() || (!fe.is_empty() && !be.is_empty()) {
            "fullstack"
        } else if !fe.is_empty() {
            "frontend"
        } else if !be.is_empty() || has_endpoints {
            "backend"
        } else {
            "library"
        };
        let mut frameworks: Vec<String> = fs
            .iter()
            .chain(&fe)
            .chain(&be)
            .chain(&gw)
            .cloned()
            .collect();
        frameworks.dedup();
        // Bases de datos: por sus dependencias y, con Prisma, por su provider.
        let mut databases = lookup(DATABASE_DEPS, &names);
        if names.contains("@prisma/client") || names.contains("prisma") {
            for f in files.iter().filter(|f| {
                f.path.ends_with(".prisma")
                    && (dir.is_empty() || f.path.starts_with(&format!("{dir}/")))
            }) {
                if let Some(t) = &f.text {
                    for (provider, db) in [
                        ("postgresql", "postgres"),
                        ("mysql", "mysql"),
                        ("mongodb", "mongodb"),
                        ("sqlite", "sqlite"),
                        ("sqlserver", "sqlserver"),
                    ] {
                        if t.contains(&format!("provider = \"{provider}\"")) {
                            databases.push(db.to_owned());
                        }
                    }
                }
            }
        }
        databases.sort();
        databases.dedup();
        let (nfiles, nlines, langs) = file_stats.get(dir).cloned().unwrap_or_default();
        let mut langs: Vec<(&str, usize)> = langs.into_iter().collect();
        langs.sort_by_key(|l| std::cmp::Reverse(l.1));
        let module_name = name.clone().unwrap_or_else(|| {
            if dir.is_empty() {
                "(raíz)".to_owned()
            } else {
                dir.rsplit('/').next().unwrap_or(dir).to_owned()
            }
        });
        if matches!(kind, "frontend" | "fullstack") {
            let styling = lookup(STYLING, &names);
            let react = fe.iter().any(|f| f == "React")
                || fs.iter().any(|f| f == "Next.js" || f == "Remix");
            let tailwind = styling.iter().any(|s| s == "Tailwind CSS");
            let mut notes = Vec::new();
            if !react {
                notes.push(format!(
                    "Migrar de {} a React",
                    if fe.is_empty() {
                        fs.join(", ")
                    } else {
                        fe.join(", ")
                    }
                ));
            }
            if !tailwind {
                notes.push(if styling.is_empty() {
                    "Añadir Tailwind CSS".to_owned()
                } else {
                    format!("Sustituir {} por Tailwind CSS", styling.join(", "))
                });
            }
            frontends.push(Frontend {
                module: dir.clone(),
                frameworks: fs.iter().chain(&fe).cloned().collect(),
                styling,
                on_target_stack: react && tailwind,
                notes,
            });
        }
        modules.push(Module {
            path: dir.clone(),
            name: module_name,
            kind: kind.to_owned(),
            manifests: manifests.clone(),
            languages: langs.into_iter().map(|(l, _)| l.to_owned()).collect(),
            frameworks,
            databases,
            files: nfiles,
            lines: nlines,
            dependencies: deps.len(),
            endpoints: endpoint_count.get(dir).copied().unwrap_or(0),
        });
        all_deps.extend(deps.iter().cloned());
    }
    all_deps.sort();
    all_deps.dedup();

    // 4. Grupos de endpoints por primer tramo de la ruta (sin prefijos de API).
    let mut groups: BTreeMap<String, (usize, BTreeSet<String>)> = BTreeMap::new();
    for e in endpoints {
        let g = groups.entry(route_group(&e.route)).or_default();
        g.0 += 1;
        g.1.insert(e.file.clone());
    }
    let mut route_groups: Vec<RouteGroup> = groups
        .into_iter()
        .map(|(prefix, (n, files))| RouteGroup {
            prefix,
            endpoints: n,
            files: files.into_iter().collect(),
        })
        .collect();
    route_groups.sort_by_key(|g| std::cmp::Reverse(g.endpoints));

    let backend = modules
        .iter()
        .filter(|m| matches!(m.kind.as_str(), "backend" | "fullstack"))
        .count();
    let frontend = modules
        .iter()
        .filter(|m| matches!(m.kind.as_str(), "frontend" | "fullstack"))
        .count();
    let (style, summary) = match (backend, frontend) {
        (0, 0) => (
            "library",
            "No se detectan servicios ni frontends: parece una librería o un conjunto de scripts."
                .to_owned(),
        ),
        (0, _) => (
            "frontend_only",
            format!(
                "Solo frontend ({frontend} aplicación/es), sin backend en el código importado."
            ),
        ),
        (1, 0) => ("monolith", "Un único backend: monolito.".to_owned()),
        (1, _) if modules.iter().any(|m| m.kind == "fullstack") && modules.len() == 1 => (
            "monolith",
            "Una única aplicación que sirve backend y frontend: monolito.".to_owned(),
        ),
        (1, _) => (
            "monolith_with_frontend",
            format!("Un backend monolítico y {frontend} frontend/s separado/s."),
        ),
        (n, _) => (
            "services",
            format!("{n} backends independientes: arquitectura de servicios."),
        ),
    };
    let mut summary = summary;
    if style.starts_with("monolith") && route_groups.len() > 1 {
        summary.push_str(&format!(
            " Sus endpoints se reparten en {} grupos de rutas, candidatos a dominios si se divide.",
            route_groups.len()
        ));
    }
    ModulesReport {
        modules,
        dependencies: all_deps,
        architecture: Architecture {
            style: style.to_owned(),
            summary,
            backend_modules: backend,
            frontend_modules: frontend,
            gateways,
            compose_services,
            dockerfiles,
            route_groups,
            frontends,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, text: &str) -> SourceFile {
        SourceFile {
            path: path.into(),
            language: super::super::files::language_of(path.rsplit('/').next().unwrap()),
            size: text.len() as u64,
            lines: text.lines().count(),
            text: Some(text.into()),
        }
    }

    #[test]
    fn manifests() {
        let (name, deps) = parse_manifest(
            "package.json",
            r#"{"name":"api","dependencies":{"express":"^4.18.0"},"devDependencies":{"jest":"29"}}"#,
        );
        assert_eq!(name.as_deref(), Some("api"));
        assert_eq!(deps.len(), 2);
        assert!(deps.iter().any(|d| d.name == "jest" && d.dev));

        let (_, deps) = parse_manifest(
            "requirements.txt",
            "Flask==2.0.1\n# c\nrequests>=2 ; python_version>'3'\n-r other.txt\n",
        );
        let v: Vec<_> = deps
            .iter()
            .map(|d| (d.name.as_str(), d.version.as_str()))
            .collect();
        assert_eq!(v, [("flask", "==2.0.1"), ("requests", ">=2")]);

        let (_, deps) = parse_manifest(
            "pom.xml",
            "<project><artifactId>app</artifactId><dependencies><dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-web</artifactId></dependency><dependency><groupId>junit</groupId><artifactId>junit</artifactId><version>4.12</version><scope>test</scope></dependency></dependencies></project>",
        );
        assert_eq!(deps.len(), 2);
        assert!(
            deps.iter()
                .any(|d| d.name == "junit:junit" && d.dev && d.version == "4.12")
        );

        let (m, deps) = parse_manifest(
            "go.mod",
            "module github.com/acme/app\n\nrequire (\n\tgithub.com/gin-gonic/gin v1.9.1\n)\n",
        );
        assert_eq!(m.as_deref(), Some("github.com/acme/app"));
        assert_eq!(deps[0].name, "github.com/gin-gonic/gin");

        let (_, deps) = parse_manifest(
            "pyproject.toml",
            "[project]\nname='x'\ndependencies=['fastapi>=0.100', 'uvicorn']\n",
        );
        assert_eq!(deps.len(), 2);
    }

    #[test]
    fn monolith_with_frontend() {
        let files = vec![
            file(
                "api/package.json",
                r#"{"name":"api","dependencies":{"express":"4"}}"#,
            ),
            file("api/src/app.js", "x\n"),
            file(
                "web/package.json",
                r#"{"name":"web","dependencies":{"vue":"3","bootstrap":"5"}}"#,
            ),
            file("web/src/main.js", "x\n"),
            file(
                "docker-compose.yml",
                "services:\n  api:\n    build: api\n  db:\n    image: postgres\n",
            ),
        ];
        let ep = |route: &str| Endpoint {
            method: "GET".into(),
            route: route.into(),
            framework: "express".into(),
            file: "api/src/app.js".into(),
            line: 1,
        };
        let r = analyze(
            &files,
            &[
                ep("/api/users"),
                ep("/api/v1/orders/:id"),
                ep("/api/users/:id"),
            ],
        );
        let kinds: Vec<_> = r
            .modules
            .iter()
            .map(|m| (m.path.as_str(), m.kind.as_str()))
            .collect();
        assert_eq!(kinds, [("api", "backend"), ("web", "frontend")]);
        assert_eq!(r.architecture.style, "monolith_with_frontend");
        assert_eq!(r.architecture.compose_services, ["api", "db"]);
        let groups: Vec<_> = r
            .architecture
            .route_groups
            .iter()
            .map(|g| (g.prefix.as_str(), g.endpoints))
            .collect();
        assert_eq!(groups, [("/users", 2), ("/orders", 1)]);
        let fe = &r.architecture.frontends[0];
        assert!(!fe.on_target_stack);
        assert_eq!(
            fe.notes,
            [
                "Migrar de Vue a React",
                "Sustituir Bootstrap por Tailwind CSS"
            ]
        );
        assert_eq!(r.modules[0].endpoints, 3);
    }

    #[test]
    fn databases_by_dependencies() {
        let files = vec![
            file(
                "api/package.json",
                r#"{"name":"api","dependencies":{"express":"4","pg":"8","ioredis":"5"}}"#,
            ),
            file("api/src/app.js", "x\n"),
            file(
                "orm/package.json",
                r#"{"name":"orm","dependencies":{"express":"4","@prisma/client":"5"}}"#,
            ),
            file(
                "orm/prisma/schema.prisma",
                "datasource db {\n  provider = \"mysql\"\n}\n",
            ),
            file("py/requirements.txt", "fastapi\npymongo==4\n"),
            file(
                "web/package.json",
                r#"{"name":"web","dependencies":{"react":"19"}}"#,
            ),
        ];
        let r = analyze(&files, &[]);
        let dbs = |n: &str| {
            r.modules
                .iter()
                .find(|m| m.path == n)
                .unwrap()
                .databases
                .clone()
        };
        assert_eq!(dbs("api"), ["postgres", "redis"]);
        assert_eq!(dbs("orm"), ["mysql"]);
        assert_eq!(dbs("py"), ["mongodb"]);
        assert!(dbs("web").is_empty());
    }
}
