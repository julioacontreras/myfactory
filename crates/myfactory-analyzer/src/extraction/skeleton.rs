//! Operaciones desde los endpoints, sin LLM.
//!
//! Cada endpoint del legacy (método y ruta, con la función que lo atiende si
//! se ve) da el esqueleto de una operación: su nombre, su método y su ruta
//! exactos (los de la API original, así sus clientes no cambian) y los
//! parámetros de la ruta como entrada. El agente solo los completa
//! (descripción, cuerpo, salida, errores, qué lee y escribe), con una línea
//! por endpoint en lugar de trozos de hechos.

use std::collections::BTreeMap;

use myfactory_rules::proto::pascal;
use serde_json::{Value, json};

use crate::analysis::facts::{Fact, FactData};

/// Una operación que sale de un endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skeleton {
    /// Nombre propuesto (`ConfirmOrder`).
    pub id: String,
    pub method: String,
    /// Ruta canónica, con los parámetros entre llaves (`/orders/{order_id}`).
    pub path: String,
    /// Parámetros de la ruta, en snake_case.
    pub params: Vec<String>,
    /// La función que lo atiende (`confirm(orderId: string)`), si se ve.
    pub handler: String,
    pub file: String,
    pub line: usize,
    pub fact: String,
}

impl Skeleton {
    /// `POST /orders/{order_id}/confirm`: cómo se cita en el prompt y en la
    /// respuesta del agente.
    pub fn key(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

/// `orderId` → `order_id`.
fn snake(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 && !out.ends_with('_') {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

/// Ruta canónica y sus parámetros: `:id`, `<int:id>`, `{id:int}`, `{id?}` →
/// `{id}`; sin barras repetidas ni la del final.
pub fn normalize_route(route: &str) -> (String, Vec<String>) {
    let mut params = Vec::new();
    let mut segments = Vec::new();
    for seg in route.split('/').filter(|s| !s.is_empty()) {
        let name = if let Some(p) = seg.strip_prefix(':') {
            Some(p.trim_end_matches('?'))
        } else if seg.starts_with('<') && seg.ends_with('>') {
            Some(seg[1..seg.len() - 1].rsplit(':').next().unwrap_or(""))
        } else if seg.starts_with('{') && seg.ends_with('}') {
            Some(
                seg[1..seg.len() - 1]
                    .split(':')
                    .next()
                    .unwrap_or("")
                    .trim_end_matches('?'),
            )
        } else {
            None
        };
        match name {
            Some(n) if !n.is_empty() => {
                let n = snake(n);
                segments.push(format!("{{{n}}}"));
                params.push(n);
            }
            _ => segments.push(seg.to_owned()),
        }
    }
    (format!("/{}", segments.join("/")), params)
}

fn singular(word: &str) -> String {
    if let Some(w) = word.strip_suffix("ies") {
        format!("{w}y")
    } else if word.ends_with("ss") {
        word.to_owned()
    } else {
        word.strip_suffix('s').unwrap_or(word).to_owned()
    }
}

/// Nombre de negocio de un endpoint sin función a la vista:
/// `GET /orders` → `ListOrders`, `GET /orders/{id}` → `GetOrder`,
/// `POST /orders` → `CreateOrder`, `POST /orders/{id}/confirm` →
/// `ConfirmOrder`, `PUT|PATCH` → `Update…`, `DELETE` → `Delete…`.
/// Rutas que son acciones, no recursos.
const VERBS: &[&str] = &[
    "login",
    "logout",
    "signin",
    "signout",
    "signup",
    "register",
    "refresh",
    "verify",
    "validate",
    "authorize",
    "authenticate",
    "reset",
    "search",
    "export",
    "import",
    "sync",
    "confirm",
    "cancel",
    "approve",
    "reject",
    "activate",
    "deactivate",
    "send",
    "upload",
];

/// Rutas técnicas (salud, métricas, documentación): no son operaciones de
/// negocio.
fn technical(path: &str) -> bool {
    let first = path.split('/').find(|s| !s.is_empty()).unwrap_or("");
    [
        "health",
        "healthz",
        "healthcheck",
        "ready",
        "readyz",
        "live",
        "livez",
        "ping",
        "metrics",
        "status",
        "version",
        "docs",
        "swagger",
        "openapi",
        "openapi.json",
        "favicon.ico",
    ]
    .contains(&first.to_ascii_lowercase().as_str())
        || path.contains("swagger")
}

pub fn op_name(method: &str, path: &str) -> String {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // Los tramos fijos, sin `api` ni versiones (`v1`).
    let is_version =
        |s: &str| s.len() > 1 && s.starts_with('v') && s[1..].chars().all(|c| c.is_ascii_digit());
    let statics: Vec<&str> = segs
        .iter()
        .copied()
        .filter(|s| !s.starts_with('{') && *s != "api" && !is_version(s))
        .collect();
    let last_is_param = segs.last().is_some_and(|s| s.starts_with('{'));
    let pascal_of = |s: &str| pascal(&s.replace('-', "_"));
    match (statics.as_slice(), method) {
        ([], _) => format!("{}Root", pascal_of(&method.to_ascii_lowercase())),
        // Una acción sobre un recurso: POST /orders/{id}/confirm.
        ([.., resource, action], "POST" | "PUT" | "PATCH")
            if !last_is_param
                && segs.iter().position(|s| s == resource)
                    < segs.iter().position(|s| s == action)
                && segs
                    .iter()
                    .skip_while(|s| *s != resource)
                    .any(|s| s.starts_with('{')) =>
        {
            format!("{}{}", pascal_of(action), pascal_of(&singular(resource)))
        }
        // Un verbo como ruta: POST /auth/login → Login.
        ([.., action], "POST" | "PUT" | "PATCH")
            if !last_is_param && VERBS.contains(&action.to_ascii_lowercase().as_str()) =>
        {
            pascal_of(action)
        }
        ([.., resource], "GET") if last_is_param => {
            format!("Get{}", pascal_of(&singular(resource)))
        }
        ([.., resource], "GET") => format!("List{}", pascal_of(resource)),
        ([.., resource], "POST") => format!("Create{}", pascal_of(&singular(resource))),
        ([.., resource], "PUT" | "PATCH") => format!("Update{}", pascal_of(&singular(resource))),
        ([.., resource], "DELETE") => format!("Delete{}", pascal_of(&singular(resource))),
        ([.., resource], m) => format!(
            "{}{}",
            pascal_of(&m.to_ascii_lowercase()),
            pascal_of(resource)
        ),
    }
}

/// Los esqueletos de los endpoints de unos hechos, sin repetir (método y
/// ruta) y en orden.
pub fn skeletons(facts: &[&Fact]) -> Vec<Skeleton> {
    let mut out: BTreeMap<String, Skeleton> = BTreeMap::new();
    for f in facts {
        let FactData::Operation {
            name,
            params,
            http: Some(h),
            ..
        } = &f.data
        else {
            continue;
        };
        let method = h.method.to_ascii_uppercase();
        let (path, route_params) = normalize_route(&h.route);
        if technical(&path) {
            continue;
        }
        let id = if name.is_empty() {
            op_name(&method, &path)
        } else {
            pascal(&snake(name))
        };
        let handler = if name.is_empty() {
            String::new()
        } else {
            let ps: Vec<String> = params
                .iter()
                .map(|p| {
                    if p.type_hint.is_empty() {
                        p.name.clone()
                    } else {
                        format!("{}: {}", p.name, p.type_hint)
                    }
                })
                .collect();
            format!("{name}({})", ps.join(", "))
        };
        let s = Skeleton {
            id,
            method,
            path,
            params: route_params,
            handler,
            file: f.file.clone(),
            line: f.line,
            fact: f.id.clone(),
        };
        out.entry(s.key()).or_insert(s);
    }
    let mut v: Vec<Skeleton> = out.into_values().collect();
    v.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    // Dos endpoints con el mismo nombre propuesto: se distinguen por método.
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for s in &v {
        *seen.entry(s.id.clone()).or_default() += 1;
    }
    for s in v.iter_mut() {
        if seen[&s.id] > 1 {
            s.id = format!("{}{}", s.id, pascal(&s.method.to_ascii_lowercase()));
        }
    }
    v
}

/// Una línea por esqueleto, para el prompt.
pub fn lines(skeletons: &[Skeleton]) -> Vec<String> {
    skeletons
        .iter()
        .map(|s| {
            let mut l = format!(
                "[{}] {}:{} endpoint {} → {}",
                s.fact,
                s.file,
                s.line,
                s.key(),
                s.id
            );
            if !s.handler.is_empty() {
                l.push_str(&format!(" (lo atiende {})", s.handler));
            }
            l
        })
        .collect()
}

/// Aplica los esqueletos a las operaciones que devolvió el agente:
/// - la que cita un endpoint (`"endpoint": "POST /x"`) o tiene el mismo id
///   lleva sus parámetros de ruta en la entrada y, en una api, su ruta HTTP
///   exacta;
/// - un endpoint que el agente no devolvió entra como operación para revisar;
/// - `endpoint` no es parte de rules/v1: se quita.
pub fn apply(ops: &mut Vec<Value>, skeletons: &[Skeleton], api: bool, exposure: &str) {
    for s in skeletons {
        let key = s.key();
        let found = ops
            .iter()
            .position(|o| o["endpoint"] == key.as_str())
            .or_else(|| ops.iter().position(|o| o["id"] == s.id.as_str()));
        let idx = match found {
            Some(i) => i,
            None => {
                ops.push(json!({
                    "id": s.id,
                    "kind": if s.method == "GET" { "query" } else { "command" },
                    "description": format!("Endpoint {key} del legacy, sin completar: revisa qué hace."),
                    "exposure": exposure,
                    "input": [],
                    "output": [],
                    "trace": [{"file": s.file, "line": s.line, "fact": s.fact}],
                    "confidence": "low",
                    "status": "needs_review"
                }));
                ops.len() - 1
            }
        };
        let op = &mut ops[idx];
        // Los parámetros de la ruta son campos de la entrada.
        if !op["input"].is_array() {
            op["input"] = json!([]);
        }
        let input = op["input"].as_array_mut().expect("lista");
        for p in &s.params {
            if !input.iter().any(|a| a["id"] == p.as_str()) {
                input.push(json!({"id": p, "type": "string", "required": true}));
            }
        }
        if api {
            op["http"] = json!({"method": s.method, "path": s.path});
        }
    }
    for op in ops.iter_mut() {
        if let Some(o) = op.as_object_mut() {
            o.remove("endpoint");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::facts::{Field, Http};

    #[test]
    fn routes_and_names() {
        assert_eq!(
            normalize_route("/orders/:orderId/confirm/"),
            (
                "/orders/{order_id}/confirm".to_owned(),
                vec!["order_id".to_owned()]
            )
        );
        assert_eq!(normalize_route("/u/<int:user_id>").0, "/u/{user_id}");
        assert_eq!(normalize_route("users/{id:int}").0, "/users/{id}");
        assert_eq!(op_name("GET", "/orders"), "ListOrders");
        assert_eq!(op_name("GET", "/orders/{id}"), "GetOrder");
        assert_eq!(op_name("POST", "/orders"), "CreateOrder");
        assert_eq!(op_name("POST", "/orders/{id}/confirm"), "ConfirmOrder");
        assert_eq!(op_name("DELETE", "/api/users/{id}"), "DeleteUser");
        assert_eq!(op_name("PATCH", "/categories/{id}"), "UpdateCategory");
        assert_eq!(op_name("POST", "/auth/login"), "Login");
        assert_eq!(op_name("POST", "/api/v1/users/refresh"), "Refresh");
        assert!(technical("/health") && technical("/metrics") && !technical("/orders"));
    }

    fn endpoint(id: &str, line: usize, name: &str, method: &str, route: &str) -> Fact {
        Fact {
            id: id.into(),
            file: "legacy/shop/routes.ts".into(),
            line,
            scope: String::new(),
            data: FactData::Operation {
                name: name.into(),
                params: vec![Field {
                    name: "orderId".into(),
                    type_hint: "string".into(),
                    optional: false,
                }],
                returns: String::new(),
                exported: true,
                http: Some(Http {
                    method: method.into(),
                    route: route.into(),
                }),
            },
        }
    }

    #[test]
    fn skeletons_are_applied() {
        let facts = [
            endpoint(
                "operation:1",
                3,
                "confirmOrder",
                "post",
                "/orders/:orderId/confirm",
            ),
            endpoint("operation:2", 9, "", "GET", "/orders/:orderId"),
        ];
        let refs: Vec<&Fact> = facts.iter().collect();
        let sk = skeletons(&refs);
        assert_eq!(sk[0].id, "ConfirmOrder");
        assert_eq!(sk[0].key(), "POST /orders/{order_id}/confirm");
        assert_eq!(sk[1].id, "GetOrder");
        assert!(lines(&sk)[0].contains("lo atiende confirmOrder(orderId: string)"));
        // El agente devolvió ConfirmOrder con otro nombre (citando el endpoint) y se olvidó de GetOrder.
        let mut ops = vec![
            json!({"id": "ConfirmPurchase", "endpoint": "POST /orders/{order_id}/confirm",
            "input": [], "kind": "command"}),
        ];
        apply(&mut ops, &sk, true, "public");
        assert_eq!(ops[0]["http"]["path"], "/orders/{order_id}/confirm");
        assert_eq!(ops[0]["input"][0]["id"], "order_id");
        assert!(ops[0].get("endpoint").is_none());
        assert_eq!(ops[1]["id"], "GetOrder");
        assert_eq!(ops[1]["status"], "needs_review");
        assert_eq!(ops[1]["http"]["method"], "GET");
    }
}
