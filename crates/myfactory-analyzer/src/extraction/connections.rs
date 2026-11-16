//! Las conexiones del módulo con otros, sin LLM.
//!
//! Cada llamada de fuera del legacy (`ExternalCall`: HTTP, gRPC, colas,
//! correo) se cruza con los otros módulos del proyecto:
//! - por la ruta (`/orders/{id}/confirm` es la de una operación de otro
//!   módulo), por el servicio gRPC (`PedidosService` → `pedidos`) o por el
//!   host (`http://pedidos:8080`): una dependencia de ese módulo;
//! - si parece interna (gRPC, un host sin dominio, una variable
//!   `*_SERVICE_URL`) y no hay módulo: un servicio **pendiente**, que se deja
//!   para después (en el código, un stub);
//! - lo demás (una API pública, correo, colas): un sistema **externo**.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use myfactory_rules::proto::pascal;
use regex::Regex;
use serde_json::{Value, json};

use crate::analysis::facts::{Fact, FactData};

/// Otro módulo del proyecto, con sus operaciones.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OtherModule {
    pub name: String,
    /// `service`, `api` o `frontend`.
    pub kind: String,
    /// (id, ruta HTTP canónica si la tiene: `POST /orders/{order_id}`).
    pub operations: Vec<(String, Option<String>)>,
}

impl OtherModule {
    /// Nombre de su servicio gRPC (`pedidos` → `PedidosService`).
    fn service(&self) -> String {
        let p = pascal(&self.name.replace('-', "_"));
        if p.ends_with("Service") {
            p
        } else {
            format!("{p}Service")
        }
    }
}

/// Resumen de los otros módulos para el prompt.
pub fn summary(others: &[OtherModule]) -> String {
    if others.is_empty() {
        return "(ninguno)".into();
    }
    others
        .iter()
        .map(|m| {
            let ops: Vec<String> = m
                .operations
                .iter()
                .take(40)
                .map(|(id, route)| match route {
                    Some(r) => format!("{id} ({r})"),
                    None => id.clone(),
                })
                .collect();
            format!(
                "- {} ({}): {}",
                m.name,
                m.kind,
                if ops.is_empty() {
                    "sin operaciones aún".into()
                } else {
                    ops.join(", ")
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn snake(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 && !out.ends_with('_') {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

static URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^https?://([^/:?#]+)(?::\d+)?([^?#]*)").unwrap());
/// Un trozo de ruta dentro de código (`${API}/orders/${id}`).
static PATH_IN_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(/[A-Za-z0-9_\-{}$:.]+(?:/[A-Za-z0-9_\-{}$:.]+)*)").unwrap());
/// Una variable que dice "servicio interno" (`PAYMENTS_SERVICE_URL`).
static SERVICE_VAR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b([A-Z][A-Z0-9_]*?)_(?:SERVICE|SVC|API)_(?:URL|HOST|ADDR|ENDPOINT)\b").unwrap()
});

/// Segmentos de una ruta, con los parámetros como `*`.
fn segments(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.starts_with('{')
                || s.starts_with(':')
                || s.starts_with('$')
                || s.contains("${")
                || s.starts_with('<')
            {
                "*".to_owned()
            } else {
                s.to_ascii_lowercase()
            }
        })
        .collect()
}

/// La operación de otro módulo con esta ruta (y método, si se sabe).
fn by_route<'a>(
    others: &'a [OtherModule],
    method: &str,
    path: &str,
) -> Option<(&'a OtherModule, &'a str)> {
    let want = segments(path);
    if want.is_empty() {
        return None;
    }
    for m in others {
        for (id, route) in &m.operations {
            let Some(r) = route else { continue };
            let (rm, rp) = r.split_once(' ').unwrap_or(("", r));
            let have = segments(rp);
            let same = have.len() == want.len()
                && have
                    .iter()
                    .zip(&want)
                    .all(|(a, b)| a == "*" || b == "*" || a == b);
            if same && (method.is_empty() || rm.eq_ignore_ascii_case(method)) {
                return Some((m, id));
            }
        }
    }
    None
}

/// El módulo cuyo nombre aparece en el host o en el servicio.
fn by_name<'a>(others: &'a [OtherModule], text: &str) -> Option<&'a OtherModule> {
    let t = text.to_ascii_lowercase().replace(['-', '_'], "");
    others.iter().filter(|m| m.kind != "frontend").find(|m| {
        let n = m.name.to_ascii_lowercase().replace(['-', '_'], "");
        !n.is_empty() && t.contains(&n)
    })
}

/// Un host del proyecto (no de Internet): sin dominio, local o de clúster.
fn internal_host(host: &str) -> bool {
    !host.contains('.')
        || host == "localhost"
        || host.starts_with("127.")
        || [".internal", ".local", ".svc", ".cluster.local"]
            .iter()
            .any(|s| host.ends_with(s))
}

/// Qué es una llamada.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Link {
    id: String,
    kind: &'static str,
    target: String,
    via: String,
    module: Option<String>,
    operation: Option<String>,
}

fn classify(f: &Fact, others: &[OtherModule]) -> Option<Link> {
    let FactData::ExternalCall {
        target,
        method,
        via,
    } = &f.data
    else {
        return None;
    };
    let via = if via.is_empty() {
        "http".to_owned()
    } else {
        via.clone()
    };
    let module = |m: &OtherModule, op: Option<&str>| Link {
        id: snake(&m.name),
        kind: "module",
        target: target.clone(),
        via: via.clone(),
        module: Some(m.name.clone()),
        operation: op.map(str::to_owned),
    };
    if via == "grpc" {
        let svc = target.trim_end_matches("Client");
        if let Some(m) = others
            .iter()
            .find(|m| m.service().eq_ignore_ascii_case(svc) || m.name.eq_ignore_ascii_case(svc))
            .or_else(|| by_name(others, svc))
        {
            return Some(module(m, None));
        }
        return Some(Link {
            id: snake(svc),
            kind: "pending",
            target: target.clone(),
            via,
            module: None,
            operation: None,
        });
    }
    if matches!(via.as_str(), "mail" | "smtp") || via.starts_with("queue") {
        return Some(Link {
            id: snake(&format!(
                "{via} {}",
                target.split("::").last().unwrap_or("")
            )),
            kind: "external",
            target: target.clone(),
            via,
            module: None,
            operation: None,
        });
    }
    // HTTP: una URL literal o código que la arma.
    let (host, path) = match URL.captures(target) {
        Some(c) => (c[1].to_ascii_lowercase(), c[2].to_owned()),
        None => (
            String::new(),
            PATH_IN_CODE
                .captures(target)
                .map(|c| c[1].to_owned())
                .unwrap_or_default(),
        ),
    };
    if let Some((m, op)) = by_route(others, method, &path) {
        return Some(module(m, Some(op)));
    }
    if !host.is_empty() {
        if let Some(m) = by_name(others, &host) {
            return Some(module(m, None));
        }
        let internal = internal_host(&host);
        // Un host de Internet se nombra por su dominio (`api.stripe.com` →
        // `stripe`); uno interno, por su primer nombre.
        let labels: Vec<&str> = host.split('.').collect();
        let name = if internal || labels.len() < 2 {
            labels[0]
        } else {
            labels[labels.len() - 2]
        };
        return Some(Link {
            id: snake(name),
            kind: if internal { "pending" } else { "external" },
            target: target.clone(),
            via,
            module: None,
            operation: None,
        });
    }
    if let Some(c) = SERVICE_VAR.captures(target) {
        let name = c[1].to_ascii_lowercase();
        if let Some(m) = by_name(others, &name) {
            return Some(module(m, None));
        }
        return Some(Link {
            id: format!("{}_service", snake(&name)),
            kind: "pending",
            target: target.clone(),
            via,
            module: None,
            operation: None,
        });
    }
    None
}

/// Las dependencias del módulo: una por destino, con las operaciones que la
/// usan (las que tienen en su origen el fichero de la llamada).
pub fn dependencies(facts: &[&Fact], ops: &[Value], others: &[OtherModule]) -> Vec<Value> {
    let mut deps: BTreeMap<String, Value> = BTreeMap::new();
    for f in facts {
        let Some(link) = classify(f, others) else {
            continue;
        };
        if link.id.is_empty() {
            continue;
        }
        let used_by: Vec<String> = ops
            .iter()
            .filter(|o| {
                o["trace"]
                    .as_array()
                    .is_some_and(|t| t.iter().any(|x| x["file"] == f.file.as_str()))
            })
            .filter_map(|o| o["id"].as_str().map(str::to_owned))
            .collect();
        let description = match link.kind {
            "module" => format!(
                "Llama al módulo {}{}.",
                link.module.as_deref().unwrap_or(""),
                link.operation
                    .as_deref()
                    .map(|o| format!(" ({o})"))
                    .unwrap_or_default()
            ),
            "pending" => format!(
                "Servicio interno que aún no existe en el proyecto ({} {}): queda pendiente.",
                link.via, link.target
            ),
            _ => format!("Sistema externo ({} {}).", link.via, link.target),
        };
        let trace = json!({"file": f.file, "line": f.line, "fact": f.id});
        let d = deps.entry(link.id.clone()).or_insert_with(|| {
            let mut d = json!({
                "id": link.id, "kind": link.kind, "target": link.target, "via": link.via,
                "used_by": [], "description": description, "trace": []
            });
            if let Some(m) = &link.module {
                d["module"] = json!(m);
            }
            if let Some(o) = &link.operation {
                d["operation"] = json!(o);
            }
            d
        });
        let list = d["used_by"].as_array_mut().expect("lista");
        for u in used_by {
            if !list.iter().any(|x| x == u.as_str()) {
                list.push(json!(u));
            }
        }
        let traces = d["trace"].as_array_mut().expect("lista");
        if traces.len() < 5 {
            traces.push(trace);
        }
    }
    deps.into_values().collect()
}

/// Resumen de las dependencias para el prompt de los flujos.
pub fn deps_summary(deps: &[Value]) -> String {
    if deps.is_empty() {
        return "(ninguna)".into();
    }
    deps.iter()
        .map(|d| {
            format!(
                "- {} ({}): {}",
                d["id"].as_str().unwrap_or(""),
                d["kind"].as_str().unwrap_or(""),
                d["description"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, file: &str, target: &str, method: &str, via: &str) -> Fact {
        Fact {
            id: id.into(),
            file: file.into(),
            line: 7,
            scope: String::new(),
            data: FactData::ExternalCall {
                target: target.into(),
                method: method.into(),
                via: via.into(),
            },
        }
    }

    #[test]
    fn calls_become_dependencies() {
        let others = vec![OtherModule {
            name: "pedidos".into(),
            kind: "service".into(),
            operations: vec![
                (
                    "ConfirmOrder".into(),
                    Some("POST /orders/{order_id}/confirm".into()),
                ),
                ("GetOrder".into(), None),
            ],
        }];
        let facts = [
            // Por la ruta: una operación de otro módulo.
            call(
                "call:1",
                "legacy/web/checkout.ts",
                "${API_URL}/orders/${id}/confirm",
                "POST",
                "fetch",
            ),
            // Por el servicio gRPC: el módulo.
            call(
                "call:2",
                "legacy/web/orders.ts",
                "PedidosService",
                "",
                "grpc",
            ),
            // gRPC sin módulo: pendiente.
            call("call:3", "legacy/web/pay.ts", "PaymentService", "", "grpc"),
            // Host interno sin módulo: pendiente.
            call(
                "call:4",
                "legacy/web/stock.ts",
                "http://inventario:8080/stock",
                "GET",
                "axios",
            ),
            // Una API pública: externa.
            call(
                "call:5",
                "legacy/web/pay.ts",
                "https://api.stripe.com/v1/charges",
                "POST",
                "fetch",
            ),
            // Una variable de servicio sin módulo: pendiente.
            call(
                "call:6",
                "legacy/web/mail.ts",
                "process.env.NOTIFY_SERVICE_URL + '/send'",
                "POST",
                "fetch",
            ),
        ];
        let refs: Vec<&Fact> = facts.iter().collect();
        let ops = vec![
            json!({"id": "Checkout", "trace": [{"file": "legacy/web/checkout.ts", "line": 1}]}),
        ];
        let deps = dependencies(&refs, &ops, &others);
        let by_id = |id: &str| {
            deps.iter()
                .find(|d| d["id"] == id)
                .cloned()
                .unwrap_or_default()
        };
        let pedidos = by_id("pedidos");
        assert_eq!(pedidos["kind"], "module");
        assert_eq!(pedidos["operation"], "ConfirmOrder");
        assert_eq!(pedidos["used_by"], json!(["Checkout"]));
        assert_eq!(by_id("payment_service")["kind"], "pending");
        assert_eq!(by_id("inventario")["kind"], "pending");
        assert_eq!(by_id("stripe")["kind"], "external");
        assert_eq!(by_id("notify_service")["kind"], "pending");
        assert!(summary(&others).contains("ConfirmOrder (POST /orders/{order_id}/confirm)"));
    }
}
