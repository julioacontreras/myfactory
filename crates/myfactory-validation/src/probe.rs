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

use crate::cases::{Case, Expect, PlanStep, Request, StepAction, Transport};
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
    /// Los pasos de un escenario.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepOut>,
}

/// Lo que pasó en un paso de un escenario.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StepOut {
    pub label: String,
    /// La petición o la sentencia, con los valores ya puestos.
    pub request: String,
    pub expected: String,
    pub actual: String,
    pub passed: bool,
    pub skipped: bool,
    pub ms: i64,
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
                Expect::Business { .. }
                | Expect::Invalid
                | Expect::JsonEquals { .. }
                | Expect::Steps => false,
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
                Expect::Steps => false,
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
        return (false, "did not respond in time".into());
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
        None if route_missing => format!("{status} (the route does not exist)"),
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
        Expect::Steps => false,
    };
    let actual = match (expect, passed) {
        (Expect::JsonEquals { .. }, false) if status == 200 => "200 with a different document".into(),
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
        .expect("HTTP client");
    // Cada módulo: listo o no, y su contrato si es gRPC.
    let mut ready: BTreeMap<String, Result<Option<prost_reflect::DescriptorPool>, String>> =
        BTreeMap::new();
    for t in &plan.targets {
        let state = if !wait_ready(&t.address, ready_timeout).await {
            Err(format!(
                "{} is not listening on {} after {} s",
                t.module,
                t.address,
                ready_timeout.as_secs()
            ))
        } else if t.transport == Transport::Grpc {
            grpc::compile(&t.protos, &t.includes)
                .map(Some)
                .map_err(|e| format!("could not compile the .proto of {}: {e:#}", t.module))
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
            o.actual = "the module is not in this phase".into();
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
        if let Request::Scenario { steps, problem, .. } = &c.request {
            let (passed, actual, steps) = if problem.is_empty() {
                let uniq = uniq(&plan.tracking_prefix, &c.id);
                run_scenario(&http, &target.address, steps, &tid, &uniq).await
            } else {
                (false, problem.clone(), Vec::new())
            };
            o.ms = start.elapsed().as_millis() as i64;
            o.passed = passed;
            o.actual = actual;
            o.steps = steps;
            out.push(o);
            continue;
        }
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
                    Err(e) => Some((0, format!("no response: {e}"))),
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
                Err(e) => (false, format!("could not connect: {e:#}"), false),
                Ok(ch) => match grpc::call(pool, ch, service, method, body, &tid).await {
                    Err(e) => (false, format!("{e:#}"), true),
                    Ok(r) => {
                        let (p, a) = judge_grpc(&c.expect, &r);
                        (p, a, false)
                    }
                },
            },
            (Request::Grpc { .. }, _) => (false, "no gRPC contract".into(), true),
            (Request::Scenario { .. }, _) => (false, String::new(), true),
        };
        o.ms = start.elapsed().as_millis() as i64;
        o.passed = passed && !skipped;
        o.skipped = skipped;
        o.actual = actual;
        out.push(o);
    }
    out
}

// ---------------------------------------------------------------------------
// Escenarios

/// `{{uniq}}` de un escenario: único por validación y caso, y válido en un
/// correo o una clave (`mfv0193a4b27c1d-s001`).
pub fn uniq(prefix: &str, case: &str) -> String {
    let short: String = prefix
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect();
    let case: String = case
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    format!("mfv{short}-{case}").to_ascii_lowercase()
}

/// Un valor capturado, como texto.
fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Sustituye `{{nombre}}` en un texto.
pub fn fill(s: &str, vars: &BTreeMap<String, Value>) -> String {
    let mut out = s.to_owned();
    for (k, v) in vars {
        out = out.replace(&format!("{{{{{k}}}}}"), &as_text(v));
    }
    out
}

/// Sustituye `{{nombre}}` en un JSON. Un texto que es solo `{{nombre}}` toma
/// el valor capturado tal cual (un número sigue siendo un número).
pub fn fill_json(v: &Value, vars: &BTreeMap<String, Value>) -> Value {
    match v {
        Value::String(s) => {
            if let Some(name) = s.strip_prefix("{{").and_then(|r| r.strip_suffix("}}"))
                && let Some(val) = vars.get(name)
            {
                return val.clone();
            }
            Value::String(fill(s, vars))
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| fill_json(x, vars)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), fill_json(x, vars)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `$.session.access_token`, `$.items[0].id`, `$` (todo).
pub fn json_path<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let rest = path.strip_prefix('$')?;
    let mut cur = v;
    for part in rest.split('.').filter(|p| !p.is_empty()) {
        let (name, idx) = match part.split_once('[') {
            Some((n, i)) => (n, Some(i.trim_end_matches(']').parse::<usize>().ok()?)),
            None => (part, None),
        };
        if !name.is_empty() {
            cur = cur.get(name)?;
        }
        if let Some(i) = idx {
            cur = cur.get(i)?;
        }
    }
    Some(cur)
}

fn expect_text(e: &myfactory_rules::StepExpect) -> String {
    let mut parts = Vec::new();
    match e.status {
        Some(s) => parts.push(s.to_string()),
        None if e.reason.is_none() => parts.push("2xx".into()),
        None => {}
    }
    if let Some(r) = &e.reason {
        parts.push(r.clone());
    }
    if !e.has.is_empty() {
        parts.push(format!("with {}", e.has.join(", ")));
    }
    parts.join(" ")
}

/// Ejecuta los pasos de un escenario: (pasa, qué pasó, cada paso).
pub async fn run_scenario(
    http: &reqwest::Client,
    address: &str,
    steps: &[PlanStep],
    tracking_id: &str,
    uniq: &str,
) -> (bool, String, Vec<StepOut>) {
    let mut vars: BTreeMap<String, Value> = BTreeMap::new();
    vars.insert("uniq".into(), Value::String(uniq.to_owned()));
    let mut out = Vec::new();
    let mut failed: Option<String> = None;
    for step in steps {
        if failed.is_some() {
            out.push(StepOut {
                label: step.label.clone(),
                skipped: true,
                actual: "not run: a previous step failed".into(),
                ..Default::default()
            });
            continue;
        }
        let start = Instant::now();
        let mut so = StepOut {
            label: step.label.clone(),
            ..Default::default()
        };
        let result: Result<Value, String> = match &step.action {
            StepAction::Call {
                method,
                path,
                headers,
                body,
                expect,
            } => {
                let path = fill(path, &vars);
                let body = body.as_ref().map(|b| fill_json(b, &vars));
                so.request = match &body {
                    Some(b) => format!("{method} {path} {}", short(&b.to_string(), 600)),
                    None => format!("{method} {path}"),
                };
                so.expected = expect_text(expect);
                let m =
                    reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
                let mut req = http
                    .request(m, format!("http://{address}{path}"))
                    .header("x-tracking-id", tracking_id);
                for (k, v) in headers {
                    req = req.header(k.as_str(), fill(v, &vars));
                }
                if let Some(b) = &body {
                    req = req.json(b);
                }
                match req.send().await {
                    Err(e) if e.is_timeout() => Err("did not respond in time".into()),
                    Err(e) => Err(format!("no response: {e}")),
                    Ok(r) => {
                        let status = r.status().as_u16();
                        let text = r.text().await.unwrap_or_default();
                        let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        let reason = json.get("reason").and_then(Value::as_str);
                        so.actual = match reason {
                            Some(r) => format!("{status} {r}"),
                            None => format!("{status} {}", short(&text, 300)),
                        };
                        let status_ok = match expect.status {
                            Some(s) => status == s,
                            None if expect.reason.is_some() => true,
                            None => (200..300).contains(&status),
                        };
                        let reason_ok = expect.reason.as_deref().is_none_or(|r| reason == Some(r));
                        let missing: Vec<&str> = expect
                            .has
                            .iter()
                            .filter(|p| json_path(&json, p).is_none_or(Value::is_null))
                            .map(String::as_str)
                            .collect();
                        if !status_ok || !reason_ok {
                            Err(so.actual.clone())
                        } else if !missing.is_empty() {
                            Err(format!("{}: missing {}", so.actual, missing.join(", ")))
                        } else {
                            Ok(json)
                        }
                    }
                }
            }
            StepAction::Sql { url, query, args } => {
                let args: Vec<String> = args.iter().map(|a| fill(a, &vars)).collect();
                so.request = if args.is_empty() {
                    query.clone()
                } else {
                    format!("{query} ← [{}]", args.join(", "))
                };
                so.expected = if step.capture.is_empty() {
                    "at least one row".into()
                } else {
                    "one row".into()
                };
                let r = sql(url, query, &args, !step.capture.is_empty()).await;
                if let Ok(v) = &r {
                    so.actual = short(&v.to_string(), 300);
                }
                r
            }
        };
        match result {
            Ok(json) => {
                let mut missing = Vec::new();
                for (name, path) in &step.capture {
                    match json_path(&json, path).filter(|v| !v.is_null()) {
                        Some(v) => {
                            vars.insert(name.clone(), v.clone());
                        }
                        None => missing.push(path.as_str()),
                    }
                }
                if missing.is_empty() {
                    so.passed = true;
                } else {
                    so.actual = format!("{}: does not include {}", so.actual, missing.join(", "));
                    failed = Some(format!("{}: {}", step.label, so.actual));
                }
            }
            Err(e) => {
                so.actual = e.clone();
                failed = Some(format!("{}: {e}", step.label));
            }
        }
        so.ms = start.elapsed().as_millis() as i64;
        out.push(so);
    }
    match failed {
        None => (true, format!("{} pasos", out.len()), out),
        Some(f) => (false, f, out),
    }
}

/// Una sentencia SQL con sus parámetros como texto. Con `rows`, la primera
/// fila en JSON (columna → valor); sin ella, cuántas filas cambió (falla si
/// ninguna: el escenario daría por hecho algo que no pasó).
async fn sql(url: &str, query: &str, args: &[String], rows: bool) -> Result<Value, String> {
    use sqlx::{Column, Connection, Row};
    let mut conn = sqlx::PgConnection::connect(url)
        .await
        .map_err(|e| format!("could not connect to the database: {e}"))?;
    // La escribe la persona en scenarios.json y corre en la base de datos
    // desechable de la validación.
    let mut q = sqlx::query(sqlx::AssertSqlSafe(query.to_owned()));
    for a in args {
        q = q.bind(a.clone());
    }
    if !rows {
        let r = q.execute(&mut conn).await.map_err(|e| e.to_string())?;
        let n = r.rows_affected();
        if n == 0 {
            return Err("no row changed".into());
        }
        return Ok(serde_json::json!({ "rows": n }));
    }
    let all = q.fetch_all(&mut conn).await.map_err(|e| e.to_string())?;
    let Some(row) = all.first() else {
        return Err("no row returned".into());
    };
    let mut obj = serde_json::Map::new();
    for (i, col) in row.columns().iter().enumerate() {
        let v = if let Ok(v) = row.try_get::<Option<String>, _>(i) {
            v.map(Value::String)
        } else if let Ok(v) = row.try_get::<Option<i64>, _>(i) {
            v.map(Value::from)
        } else if let Ok(v) = row.try_get::<Option<i32>, _>(i) {
            v.map(Value::from)
        } else if let Ok(v) = row.try_get::<Option<bool>, _>(i) {
            v.map(Value::Bool)
        } else if let Ok(v) = row.try_get::<Option<f64>, _>(i) {
            v.map(Value::from)
        } else if let Ok(v) = row.try_get::<Option<Value>, _>(i) {
            v
        } else {
            Some(Value::String(format!(
                "(unreadable type: use {}::text)",
                col.name()
            )))
        };
        obj.insert(col.name().to_owned(), v.unwrap_or(Value::Null));
    }
    Ok(Value::Object(obj))
}

/// `probe wait <segundos> <host:puerto>...`: espera a que todos escuchen
/// (el orden de arranque del compose, `depends_on`). Sale con 1 si alguno no.
pub async fn wait_main(args: &[String]) -> anyhow::Result<()> {
    let (Some(secs), addrs) = (
        args.first().and_then(|s| s.parse::<u64>().ok()),
        &args[1.min(args.len())..],
    ) else {
        anyhow::bail!("usage: myfactory-validation wait <seconds> <host:port>...");
    };
    let timeout = Duration::from_secs(secs.max(1));
    let mut missing = Vec::new();
    for a in addrs {
        if !wait_ready(a, timeout).await {
            missing.push(a.clone());
        }
    }
    if missing.is_empty() {
        println!("ready: {}", addrs.join(", "));
        Ok(())
    } else {
        eprintln!("not listening after {secs} s: {}", missing.join(", "));
        std::process::exit(1);
    }
}

/// `probe <plan.json> <resultados.json>`.
pub async fn main(plan_path: &str, out_path: &str) -> anyhow::Result<()> {
    let plan: Plan = serde_json::from_str(&std::fs::read_to_string(plan_path)?)?;
    let results = run(&plan).await;
    let tmp = format!("{out_path}.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&results)?)?;
    std::fs::rename(&tmp, out_path)?;
    let failed = results.iter().filter(|r| !r.passed && !r.skipped).count();
    println!("{} cases, {failed} fail", results.len());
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
        assert!(actual.contains("does not exist"), "{actual}");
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

    #[test]
    fn fills_and_reads_paths() {
        let vars = BTreeMap::from([
            ("uniq".to_owned(), json!("mfv1")),
            ("n".to_owned(), json!(3)),
        ]);
        assert_eq!(fill("{{uniq}}@test.local", &vars), "mfv1@test.local");
        assert_eq!(
            fill_json(
                &json!({"e": "{{uniq}}@x", "n": "{{n}}", "l": ["{{n}}-a"]}),
                &vars
            ),
            json!({"e": "mfv1@x", "n": 3, "l": ["3-a"]})
        );
        let doc = json!({"session": {"access_token": "t"}, "items": [{"id": 7}]});
        assert_eq!(json_path(&doc, "$.session.access_token"), Some(&json!("t")));
        assert_eq!(json_path(&doc, "$.items[0].id"), Some(&json!(7)));
        assert_eq!(json_path(&doc, "$.nada"), None);
        assert_eq!(json_path(&doc, "$"), Some(&doc));
        let u = uniq("0193a4b2-7c1d-7e00-8000", "api-registro_y_login");
        assert_eq!(u, "mfv0193a4b27c1d-api-registroylogin");
    }

    /// Un servidor HTTP mínimo: `POST /login` da un token, `GET /me` lo pide.
    async fn fake_server() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = l.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let (status, body) = if req.starts_with("POST /login") {
                        if req.contains("\"password\":\"bien\"") {
                            ("200 OK", r#"{"session":{"access_token":"tok-1"}}"#)
                        } else {
                            ("401 Unauthorized", r#"{"reason":"INVALID_CREDENTIALS"}"#)
                        }
                    } else if req.starts_with("GET /me") && req.contains("bearer tok-1") {
                        ("200 OK", r#"{"email":"a@b"}"#)
                    } else {
                        ("401 Unauthorized", r#"{"reason":"UNAUTHORIZED"}"#)
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        addr
    }

    fn call(path: &str, body: Option<Value>, expect: myfactory_rules::StepExpect) -> PlanStep {
        let (method, path) = path.split_once(' ').unwrap();
        PlanStep {
            label: format!("{method} {path}"),
            action: StepAction::Call {
                method: method.into(),
                path: path.into(),
                headers: BTreeMap::new(),
                body,
                expect,
            },
            capture: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn runs_a_scenario_with_captures() {
        let addr = fake_server().await;
        let http = reqwest::Client::new();
        let mut login = call(
            "POST /login",
            Some(json!({"email": "{{uniq}}@x", "password": "bien"})),
            Default::default(),
        );
        login
            .capture
            .insert("token".into(), "$.session.access_token".into());
        let mut me = call(
            "GET /me",
            None,
            myfactory_rules::StepExpect {
                has: vec!["$.email".into()],
                ..Default::default()
            },
        );
        if let StepAction::Call { headers, .. } = &mut me.action {
            headers.insert("authorization".into(), "bearer {{token}}".into());
        }
        let (ok, actual, steps) =
            run_scenario(&http, &addr, &[login.clone(), me.clone()], "t1", "mfv1").await;
        assert!(ok, "{actual} {steps:?}");
        assert!(steps.iter().all(|s| s.passed));
        assert!(steps[0].request.contains("mfv1@x"), "{:?}", steps[0]);

        // Una contraseña mala: falla el login y el siguiente no se ejecuta.
        let mut bad = login.clone();
        if let StepAction::Call { body, .. } = &mut bad.action {
            *body = Some(json!({"email": "a", "password": "mal"}));
        }
        let (ok, actual, steps) = run_scenario(&http, &addr, &[bad, me], "t2", "mfv1").await;
        assert!(!ok);
        assert!(actual.contains("401 INVALID_CREDENTIALS"), "{actual}");
        assert!(steps[1].skipped);

        // Se espera ese error: pasa.
        let mut expected_401 = login;
        if let StepAction::Call { body, expect, .. } = &mut expected_401.action {
            *body = Some(json!({"email": "a", "password": "mal"}));
            *expect = myfactory_rules::StepExpect {
                status: Some(401),
                reason: Some("INVALID_CREDENTIALS".into()),
                has: vec![],
            };
        }
        expected_401.capture.clear();
        let (ok, actual, _) = run_scenario(&http, &addr, &[expected_401], "t3", "mfv1").await;
        assert!(ok, "{actual}");
    }
}
