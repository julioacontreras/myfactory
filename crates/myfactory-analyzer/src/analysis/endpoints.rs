//! Detección de endpoints HTTP por patrones de los frameworks habituales.
//!
//! Es una búsqueda por expresiones regulares línea a línea: rápida y sin
//! ejecutar nada, pero aproximada. Los prefijos de clase (`@Controller('x')`,
//! `@RequestMapping("/x")`, `[Route("x")]`) se aplican a los métodos del mismo
//! fichero. Los ficheros de pruebas se saltan, porque sus llamadas HTTP no son
//! endpoints.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use super::parse::{Lang, RouteCall};

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub method: String,
    pub route: String,
    pub framework: String,
    /// Ruta del fichero relativa a la carpeta analizada.
    pub file: String,
    pub line: usize,
}

fn re(s: &str) -> Regex {
    Regex::new(s).expect("regex válida")
}

const Q: &str = r#"['"`]"#;

// Objetos que hacen peticiones (clientes), no las atienden.
pub(crate) static CLIENT_OBJECTS: &[&str] = &[
    "axios",
    "http",
    "https",
    "request",
    "client",
    "api",
    "$http",
    "fetch",
    "ky",
    "superagent",
    "supertest",
    "agent",
    "instance",
    "httpClient",
    "apiClient",
    "service",
    "this",
];

static NEST_CONTROLLER: LazyLock<Regex> =
    LazyLock::new(|| re(&format!(r"@Controller\s*\(\s*(?:{Q}([^'`\x22]*){Q})?")));
static NEST_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"@(Get|Post|Put|Patch|Delete|All|Options|Head)\s*\(\s*(?:{Q}([^'`\x22]*){Q})?\s*\)"
    ))
});
static PY_ROUTE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"@\s*[\w.]+\.route\s*\(\s*['"]([^'"]*)['"](.*)"#));
static PY_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"@\s*[\w.]+\.(get|post|put|patch|delete|options|head|websocket)\s*\(\s*['"]([^'"]*)['"]"#)
});
static PY_METHODS_ARG: LazyLock<Regex> = LazyLock::new(|| re(r"methods\s*=\s*\[([^\]]*)\]"));
static DJANGO: LazyLock<Regex> =
    LazyLock::new(|| re(r#"\b(?:re_)?path\s*\(\s*r?['"]([^'"]*)['"]"#));
static SPRING_CLASS: LazyLock<Regex> =
    LazyLock::new(|| re(r#"@RequestMapping\s*\(\s*(?:(?:value|path)\s*=\s*)?\{?\s*"([^"]*)""#));
static SPRING_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"@(Get|Post|Put|Patch|Delete|Request)Mapping\b(?:\s*\(\s*(?:(?:value|path)\s*=\s*)?\{?\s*"([^"]*)")?"#,
    )
});
static SPRING_REQ_METHOD: LazyLock<Regex> =
    LazyLock::new(|| re(r"RequestMethod\.(GET|POST|PUT|PATCH|DELETE)"));
static GO_ROUTE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"\.\s*(GET|POST|PUT|PATCH|DELETE|Any|Get|Post|Put|Patch|Delete|Handle|HandleFunc)\s*\(\s*"((?:GET |POST |PUT |PATCH |DELETE )?/[^"]*)""#,
    )
});
static LARAVEL: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"Route::(get|post|put|patch|delete|any|match|resource|apiResource)\s*\(\s*(?:\[[^\]]*\]\s*,\s*)?['"]([^'"]*)['"]"#,
    )
});
static ASPNET_CLASS: LazyLock<Regex> = LazyLock::new(|| re(r#"\[Route\(\s*"([^"]*)"\s*\)\]"#));
static ASPNET_METHOD: LazyLock<Regex> =
    LazyLock::new(|| re(r#"\[Http(Get|Post|Put|Patch|Delete)(?:\(\s*"([^"]*)"\s*\))?\]"#));
static ASPNET_MINIMAL: LazyLock<Regex> =
    LazyLock::new(|| re(r#"\.Map(Get|Post|Put|Patch|Delete)\s*\(\s*"([^"]*)""#));
static RAILS: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"^\s*(get|post|put|patch|delete|resources|resource)\s+['":]([\w/:.\-]*)"#)
});
static AXUM: LazyLock<Regex> = LazyLock::new(|| re(r#"\.route\s*\(\s*"(/[^"]*)"\s*,(.*)"#));
static AXUM_METHODS: LazyLock<Regex> =
    LazyLock::new(|| re(r"\b(get|post|put|patch|delete|any)\s*\("));
static ACTIX: LazyLock<Regex> =
    LazyLock::new(|| re(r#"#\[(get|post|put|patch|delete)\s*\(\s*"([^"]*)""#));

pub(crate) fn join_route(prefix: &str, route: &str) -> String {
    let p = prefix.trim_matches('/');
    let r = route.trim_start_matches('/');
    let joined = match (p.is_empty(), r.is_empty()) {
        (true, _) => r.to_owned(),
        (false, true) => p.to_owned(),
        (false, false) => format!("{p}/{r}"),
    };
    format!("/{joined}")
}

/// Busca endpoints en un fichero. En JS/TS, las rutas de Express, Fastify,
/// Koa... llegan ya extraídas con tree-sitter en `calls`.
pub fn find(path: &str, text: &str, calls: &[RouteCall]) -> Vec<Endpoint> {
    let lang = Lang::from_path(path);
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut out = Vec::new();
    let mut push = |method: &str, route: String, framework: &str, line: usize| {
        out.push(Endpoint {
            method: method.to_uppercase(),
            route,
            framework: framework.to_owned(),
            file: path.to_owned(),
            line,
        });
    };
    let lines: Vec<&str> = text.lines().collect();
    match lang {
        Some(Lang::JavaScript | Lang::TypeScript | Lang::Tsx) => {
            let prefix = NEST_CONTROLLER
                .captures(text)
                .and_then(|c| c.get(1).map(|m| m.as_str().to_owned()));
            if let Some(prefix) = &prefix {
                for (i, l) in lines.iter().enumerate() {
                    if let Some(c) = NEST_METHOD.captures(l) {
                        let route = c.get(2).map_or("", |m| m.as_str());
                        push(&c[1], join_route(prefix, route), "nestjs", i + 1);
                    }
                }
            }
            let framework = if text.contains("fastify") {
                "fastify"
            } else if text.contains("koa") {
                "koa"
            } else if text.contains("hono") {
                "hono"
            } else {
                "express"
            };
            for c in calls {
                if !CLIENT_OBJECTS.contains(&c.object.as_str()) {
                    let method = if c.method == "all" { "ANY" } else { &c.method };
                    push(method, c.route.clone(), framework, c.line);
                }
            }
        }
        Some(Lang::Python) => {
            for (i, l) in lines.iter().enumerate() {
                if let Some(c) = PY_ROUTE.captures(l) {
                    let methods = PY_METHODS_ARG
                        .captures(&c[2])
                        .map(|m| {
                            m[1].split(',')
                                .map(|x| x.trim().trim_matches(['\'', '"']).to_owned())
                                .filter(|x| !x.is_empty())
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_else(|| vec!["GET".into()]);
                    for m in methods {
                        push(&m, c[1].to_owned(), "flask", i + 1);
                    }
                } else if let Some(c) = PY_METHOD.captures(l) {
                    push(&c[1], c[2].to_owned(), "fastapi", i + 1);
                } else if name == "urls.py"
                    && let Some(c) = DJANGO.captures(l)
                {
                    push("ANY", join_route("", &c[1]), "django", i + 1);
                }
            }
        }
        Some(Lang::Java) => {
            // El primer @RequestMapping antes de la clase es el prefijo.
            let class_line = lines
                .iter()
                .position(|l| l.contains(" class ") || l.starts_with("class "))
                .unwrap_or(0);
            let prefix = lines[..class_line]
                .iter()
                .find_map(|l| SPRING_CLASS.captures(l).map(|c| c[1].to_owned()))
                .unwrap_or_default();
            for (i, l) in lines.iter().enumerate().skip(class_line) {
                if let Some(c) = SPRING_METHOD.captures(l) {
                    let route = c.get(2).map_or("", |m| m.as_str());
                    let method = if &c[1] == "Request" {
                        SPRING_REQ_METHOD
                            .captures(l)
                            .map_or("ANY".to_owned(), |m| m[1].to_owned())
                    } else {
                        c[1].to_owned()
                    };
                    push(&method, join_route(&prefix, route), "spring", i + 1);
                }
            }
        }
        Some(Lang::Go) => {
            for (i, l) in lines.iter().enumerate() {
                if let Some(c) = GO_ROUTE.captures(l) {
                    let (mut method, mut route) = (c[1].to_owned(), c[2].to_owned());
                    // net/http 1.22: "GET /x"
                    if let Some((m, r)) = route.split_once(' ') {
                        (method, route) = (m.to_owned(), r.to_owned());
                    } else if matches!(method.as_str(), "Handle" | "HandleFunc" | "Any") {
                        method = "ANY".into();
                    }
                    push(&method, route, "go", i + 1);
                }
            }
        }
        Some(Lang::Php) => {
            for (i, l) in lines.iter().enumerate() {
                if let Some(c) = LARAVEL.captures(l) {
                    let method = match &c[1] {
                        "resource" | "apiResource" | "any" | "match" => "ANY",
                        m => m,
                    };
                    push(method, join_route("", &c[2]), "laravel", i + 1);
                }
            }
        }
        Some(Lang::CSharp) => {
            let prefix = ASPNET_CLASS
                .captures(text)
                .map(|c| c[1].to_owned())
                .unwrap_or_default();
            for (i, l) in lines.iter().enumerate() {
                if let Some(c) = ASPNET_METHOD.captures(l) {
                    let route = c.get(2).map_or("", |m| m.as_str());
                    push(&c[1], join_route(&prefix, route), "aspnet", i + 1);
                } else if let Some(c) = ASPNET_MINIMAL.captures(l) {
                    push(&c[1], join_route("", &c[2]), "aspnet", i + 1);
                }
            }
        }
        Some(Lang::Ruby) if name == "routes.rb" => {
            for (i, l) in lines.iter().enumerate() {
                if let Some(c) = RAILS.captures(l) {
                    let method = if c[1].starts_with("resource") {
                        "ANY"
                    } else {
                        &c[1]
                    };
                    push(method, join_route("", &c[2]), "rails", i + 1);
                }
            }
        }
        Some(Lang::Rust) => {
            for (i, l) in lines.iter().enumerate() {
                if let Some(c) = AXUM.captures(l) {
                    let methods: Vec<_> = AXUM_METHODS
                        .captures_iter(&c[2])
                        .map(|m| m[1].to_owned())
                        .collect();
                    if methods.is_empty() {
                        push("ANY", c[1].to_owned(), "axum", i + 1);
                    }
                    for m in methods {
                        push(&m, c[1].to_owned(), "axum", i + 1);
                    }
                } else if let Some(c) = ACTIX.captures(l) {
                    push(&c[1], c[2].to_owned(), "actix", i + 1);
                }
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes(path: &str, text: &str) -> Vec<(String, String, String)> {
        let calls = Lang::from_path(path)
            .and_then(|l| super::super::parse::parse(l, text))
            .map(|p| p.route_calls)
            .unwrap_or_default();
        find(path, text, &calls)
            .into_iter()
            .map(|e| (e.method, e.route, e.framework))
            .collect()
    }

    fn t(m: &str, r: &str, f: &str) -> (String, String, String) {
        (m.into(), r.into(), f.into())
    }

    #[test]
    fn express_skips_clients() {
        let src = "router.get('/users/:id', h);\napp.post(\"/login\", auth, h)\naxios.get('/api/x')\nrouter.route('/items').get(list)\n";
        assert_eq!(
            routes("src/routes.js", src),
            [
                t("GET", "/users/:id", "express"),
                t("POST", "/login", "express"),
                t("GET", "/items", "express")
            ]
        );
    }

    #[test]
    fn nestjs() {
        let src = "@Controller('users')\nexport class UsersController {\n  @Get()\n  list() {}\n  @Post(':id/roles')\n  add() {}\n}\n";
        assert_eq!(
            routes("src/users.controller.ts", src),
            [
                t("GET", "/users", "nestjs"),
                t("POST", "/users/:id/roles", "nestjs")
            ]
        );
    }

    #[test]
    fn python_frameworks() {
        let src = "@app.route('/a', methods=['GET', 'POST'])\ndef a(): pass\n@router.get(\"/b/{id}\")\nasync def b(): pass\n";
        assert_eq!(
            routes("app/main.py", src),
            [
                t("GET", "/a", "flask"),
                t("POST", "/a", "flask"),
                t("GET", "/b/{id}", "fastapi")
            ]
        );
        assert_eq!(
            routes("app/urls.py", "urlpatterns = [path('users/', views.users)]"),
            [t("ANY", "/users/", "django")]
        );
    }

    #[test]
    fn spring_go_laravel_aspnet_rails_axum() {
        let java = "@RestController\n@RequestMapping(\"/api/users\")\npublic class UserController {\n  @GetMapping(\"/{id}\")\n  public User get() {}\n  @PostMapping\n  public void add() {}\n}\n";
        assert_eq!(
            routes("UserController.java", java),
            [
                t("GET", "/api/users/{id}", "spring"),
                t("POST", "/api/users", "spring")
            ]
        );
        assert_eq!(
            routes(
                "main.go",
                "r.GET(\"/ping\", h)\nhttp.HandleFunc(\"/x\", h)\nmux.HandleFunc(\"POST /y\", h)\n"
            ),
            [
                t("GET", "/ping", "go"),
                t("ANY", "/x", "go"),
                t("POST", "/y", "go")
            ]
        );
        assert_eq!(
            routes(
                "routes/api.php",
                "Route::get('/users', [UserController::class, 'index']);\nRoute::apiResource('posts', PostController::class);\n"
            ),
            [t("GET", "/users", "laravel"), t("ANY", "/posts", "laravel")]
        );
        assert_eq!(
            routes(
                "HomeController.cs",
                "[Route(\"api/home\")]\npublic class HomeController {\n  [HttpGet(\"{id}\")]\n  public IActionResult Get() {}\n}\n"
            ),
            [t("GET", "/api/home/{id}", "aspnet")]
        );
        assert_eq!(
            routes(
                "config/routes.rb",
                "  get 'health', to: 'h#i'\n  resources :users\n"
            ),
            [t("GET", "/health", "rails"), t("ANY", "/users", "rails")]
        );
        assert_eq!(
            routes(
                "src/main.rs",
                ".route(\"/items\", get(list).post(create))\n"
            ),
            [t("GET", "/items", "axum"), t("POST", "/items", "axum")]
        );
    }
}
