//! La sonda: ejecuta los casos contra los módulos en marcha.
//!
//! Corre en un contenedor de la red interna de la validación
//! (`myfactory-validation probe <plan> <resultados>`): lee el plan de `/work`,
//! espera a que cada módulo escuche, lanza los casos y escribe los
//! resultados. myfactory-validation no entra nunca en esa red.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cases::{Case, Expect, Request, Transport};
use crate::grpc;

/// Un módulo al que se llama.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Target {
    pub module: String,
    pub transport: Transport,
    /// `pedidos:50051`.
    pub address: String,
    /// Los `.proto` (gRPC) y sus carpetas de importación.
    #[serde(default)]
    pub protos: Vec<String>,
    #[serde(default)]
    pub includes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub phase: String,
    /// Prefijo del trackingId de cada caso (`<validación>:<caso>`).
    pub tracking_prefix: String,
    pub targets: Vec<Target>,
    pub cases: Vec<Case>,
    pub ready_timeout_secs: u64,
    pub request_timeout_secs: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub case_id: String,
    pub phase: String,
    pub passed: bool,
    pub skipped: bool,
    pub actual: String,
    pub ms: i64,
    pub tracking_id: String,
}

/// Fallos del servidor en gRPC.
fn grpc_server_error(code: tonic::Code) -> bool {
    use tonic::Code::*;
    matches!(
        code,
        Internal | Unknown | Unimplemented | Unavailable | DeadlineExceeded | DataLoss
    )
}

/// El motivo de negocio de un error gRPC (`ORDER_NOT_FOUND: ...`).
fn grpc_reason(s: &tonic::Status) -> Option<&str> {
    (s.code() == tonic::Code::FailedPrecondition || s.code() == tonic::Code::NotFound)
        .then(|| s.message().split(':').next().unwrap_or("").trim())
}

fn short(s: &str, max: usize) -> String {
    let mut s = s.replace('\n', " ");
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push('…');
    }
    s
}

/// ¿Pasa un resultado gRPC? Devuelve (pasa, qué pasó).
pub fn judge_grpc(expect: &Expect, r: &grpc::CallResult) -> (bool, String) {
    match r {
        Ok(v) => {
            let actual = format!("OK {}", short(&v.to_string(), 300));
            let passed = match expect {
                Expect::NoServerError | Expect::NotBusiness { .. } | Expect::CleanError => true,
                Expect::Business { .. } | Expect::Invalid | Expect::JsonEquals { .. } => false,
            };
            (passed, actual)
        }
        Err(s) => {
            let actual = format!("{:?}: {}", s.code(), short(s.message(), 300));
            let reason = grpc_reason(s);
            let passed = match expect {
                Expect::NoServerError => !grpc_server_error(s.code()),
                Expect::Business { reason: r, .. } => reason == Some(r.as_str()),
                Expect::NotBusiness { reason: r } => {
                    !grpc_server_error(s.code()) && reason != Some(r.as_str())
                }
                Expect::Invalid => s.code() == tonic::Code::InvalidArgument,
                Expect::JsonEquals { .. } => false,
                Expect::CleanError => !matches!(
                    s.code(),
                    tonic::Code::Unknown | tonic::Code::DeadlineExceeded | tonic::Code::Cancelled
                ),
            };
            (passed, actual)
        }
    }
}

/// ¿Pasa un resultado HTTP? `None` = no respondió a tiempo.
pub fn judge_http(expect: &Expect, resp: Option<(u16, &str)>) -> (bool, String) {
    let Some((status, text)) = resp else {
        return (false, "no respondió a tiempo".into());
    };
    let body: Option<Value> = serde_json::from_str(text).ok();
    let reason = body
        .as_ref()
        .and_then(|b| b.get("reason"))
        .and_then(|r| r.as_str())
        .map(str::to_owned);
    let route_missing = (status == 404 && reason.is_none()) || status == 405;
    let actual = match &reason {
        Some(r) => format!("{status} {r}"),
        None if route_missing => format!("{status} (la ruta no existe)"),
        None => format!("{status} {}", short(text, 300)),
    };
    let passed = match expect {
        Expect::NoServerError => status < 500 && !route_missing,
        Expect::Business {
            reason: r,
            http_status,
        } => status == *http_status && reason.as_deref() == Some(r),
        Expect::NotBusiness { reason: r } => {
            status < 500 && !route_missing && reason.as_deref() != Some(r)
        }
        Expect::Invalid => status == 400,
        Expect::JsonEquals { json } => status == 200 && body.as_ref() == Some(json),
        Expect::CleanError => status < 400 || reason.is_some(),
    };
    let actual = match (expect, passed) {
        (Expect::JsonEquals { .. }, false) if status == 200 => "200 con otro documento".into(),
        _ => actual,
    };
    (passed, actual)
}

/// Espera a que la dirección acepte conexiones.
async fn wait_ready(addr: &str, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    false
}

fn tracking_id(prefix: &str, case: &str) -> String {
    let mut id = format!("{prefix}:{case}");
    id.truncate(128);
    id
}

/// Ejecuta el plan y devuelve un resultado por caso, en el mismo orden.
pub async fn run(plan: &Plan) -> Vec<Outcome> {
    let ready_timeout = Duration::from_secs(plan.ready_timeout_secs.max(1));
    let timeout = Duration::from_secs(plan.request_timeout_secs.max(1));
    let http = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .expect("cliente HTTP");
    // Cada módulo: listo o no, y su contrato si es gRPC.
    let mut ready: BTreeMap<String, Result<Option<prost_reflect::DescriptorPool>, String>> =
        BTreeMap::new();
    for t in &plan.targets {
        let state = if !wait_ready(&t.address, ready_timeout).await {
            Err(format!(
                "{} no escucha en {} tras {} s",
                t.module,
                t.address,
                ready_timeout.as_secs()
            ))
        } else if t.transport == Transport::Grpc {
            grpc::compile(&t.protos, &t.includes)
                .map(Some)
                .map_err(|e| format!("no se pudo compilar el .proto de {}: {e:#}", t.module))
        } else {
            Ok(None)
        };
        ready.insert(t.module.clone(), state);
    }
    let mut out = Vec::new();
    for c in &plan.cases {
        let tid = tracking_id(&plan.tracking_prefix, &c.id);
        let mut o = Outcome {
            case_id: c.id.clone(),
            phase: plan.phase.clone(),
            tracking_id: tid.clone(),
            ..Default::default()
        };
        let target = plan.targets.iter().find(|t| t.module == c.module);
        let state = ready.get(&c.module);
        let (Some(target), Some(state)) = (target, state) else {
            o.skipped = true;
            o.actual = "el módulo no está en esta fase".into();
            out.push(o);
            continue;
        };
        if let Err(e) = state {
            o.skipped = true;
            o.actual = e.clone();
            out.push(o);
            continue;
        }
        let start = Instant::now();
        let (passed, actual, skipped) = match (&c.request, state) {
            (Request::Http { method, path, body }, _) => {
                let url = format!("http://{}{path}", target.address);
                let m =
                    reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
                let mut req = http.request(m, &url).header("x-tracking-id", &tid);
                if !body.is_empty() {
                    req = req
                        .header("content-type", "application/json")
                        .body(body.clone());
                }
                let resp = match req.send().await {
                    Ok(r) => {
                        let s = r.status().as_u16();
                        let text = r.text().await.unwrap_or_default();
                        Some((s, text))
                    }
                    Err(e) if e.is_timeout() => None,
                    Err(e) => Some((0, format!("sin respuesta: {e}"))),
                };
                let (p, a) = match &resp {
                    Some((0, e)) => (false, e.clone()),
                    r => judge_http(&c.expect, r.as_ref().map(|(s, t)| (*s, t.as_str()))),
                };
                (p, a, false)
            }
            (
                Request::Grpc {
                    service,
                    method,
                    body,
                },
                Ok(Some(pool)),
            ) => match grpc::connect(&target.address, timeout).await {
                Err(e) => (false, format!("no se pudo conectar: {e:#}"), false),
                Ok(ch) => match grpc::call(pool, ch, service, method, body, &tid).await {
                    Err(e) => (false, format!("{e:#}"), true),
                    Ok(r) => {
                        let (p, a) = judge_grpc(&c.expect, &r);
                        (p, a, false)
                    }
                },
            },
            (Request::Grpc { .. }, _) => (false, "sin contrato gRPC".into(), true),
        };
        o.ms = start.elapsed().as_millis() as i64;
        o.passed = passed && !skipped;
        o.skipped = skipped;
        o.actual = actual;
        out.push(o);
    }
    out
}

/// `probe <plan.json> <resultados.json>`.
pub async fn main(plan_path: &str, out_path: &str) -> anyhow::Result<()> {
    let plan: Plan = serde_json::from_str(&std::fs::read_to_string(plan_path)?)?;
    let results = run(&plan).await;
    let tmp = format!("{out_path}.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&results)?)?;
    std::fs::rename(&tmp, out_path)?;
    let failed = results.iter().filter(|r| !r.passed && !r.skipped).count();
    println!("{} casos, {failed} fallan", results.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn judges_http() {
        let biz = Expect::Business {
            reason: "ORDER_NOT_FOUND".into(),
            http_status: 404,
        };
        assert!(judge_http(&biz, Some((404, r#"{"reason":"ORDER_NOT_FOUND"}"#))).0);
        assert!(!judge_http(&biz, Some((404, ""))).0);
        let (ok, actual) = judge_http(&Expect::NoServerError, Some((404, "")));
        assert!(!ok);
        assert!(actual.contains("no existe"), "{actual}");
        assert!(judge_http(&Expect::NoServerError, Some((422, r#"{"reason":"X"}"#))).0);
        assert!(
            !judge_http(
                &Expect::NoServerError,
                Some((501, r#"{"reason":"NOT_IMPLEMENTED"}"#))
            )
            .0
        );
        assert!(judge_http(&Expect::Invalid, Some((400, "{}"))).0);
        assert!(
            !judge_http(
                &Expect::NotBusiness { reason: "X".into() },
                Some((422, r#"{"reason":"X"}"#))
            )
            .0
        );
        assert!(!judge_http(&Expect::CleanError, None).0);
        assert!(judge_http(&Expect::CleanError, Some((500, r#"{"reason":"INTERNAL"}"#))).0);
        assert!(!judge_http(&Expect::CleanError, Some((500, ""))).0);
        let doc = json!({"a": 1});
        assert!(
            judge_http(
                &Expect::JsonEquals { json: doc.clone() },
                Some((200, r#"{"a":1}"#))
            )
            .0
        );
        assert!(!judge_http(&Expect::JsonEquals { json: doc }, Some((200, r#"{"a":2}"#))).0);
    }

    #[test]
    fn judges_grpc() {
        let biz = Expect::Business {
            reason: "ORDER_NOT_FOUND".into(),
            http_status: 404,
        };
        let s = tonic::Status::failed_precondition("ORDER_NOT_FOUND: no existe");
        assert!(judge_grpc(&biz, &Err(s.clone())).0);
        assert!(judge_grpc(&Expect::NoServerError, &Err(s.clone())).0);
        assert!(
            !judge_grpc(
                &Expect::NotBusiness {
                    reason: "ORDER_NOT_FOUND".into()
                },
                &Err(s)
            )
            .0
        );
        assert!(
            !judge_grpc(
                &Expect::NoServerError,
                &Err(tonic::Status::unimplemented("x"))
            )
            .0
        );
        assert!(judge_grpc(&Expect::Invalid, &Err(tonic::Status::invalid_argument("x"))).0);
        assert!(!judge_grpc(&Expect::Invalid, &Ok(json!({}))).0);
    }
}
