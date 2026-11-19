//! Casos de prueba de un módulo desde su IR, sin LLM.
//!
//! Por cada operación:
//! - `minimal`: una petición válida mínima (campos obligatorios con un valor
//!   de su tipo). No se sabe si los datos existen, así que solo se exige que
//!   no sea un fallo del servidor (5xx, `INTERNAL`, `UNIMPLEMENTED`...).
//! - `invalid`: una entrada mal formada → 400 `INVALID_INPUT` (HTTP) o
//!   `INVALID_ARGUMENT` (gRPC).
//! - `not_found`: si lo primero que puede fallar es cargar una entidad por
//!   una clave de la petición, con una clave que no existe → su error de
//!   negocio (`ORDER_NOT_FOUND`).
//! - `rule`: los casos de las reglas (`myfactory_ir::cases`) que se comprueban
//!   con un paso `check` sobre la petición (`input.*`) antes de que nada más
//!   pueda fallar: si la regla no se cumple, su error; si se cumple, ese error no.
//!
//! Además, por módulo, `contract`: en un `service`, que existen todas sus
//! RPC; en una `api`, que `/openapi.json` es el generado.

use std::collections::BTreeMap;

use myfactory_ir::{
    Expected, ExprKind, FieldDef, Ir, IrType, Lit, LoadBy, OperationIr, StepIr, TypeDef,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Clave que no existe en ningún almacén.
pub const MISSING_KEY: &str = "mfv-no-existe";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Http,
    Grpc,
}

/// La petición de un caso.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Http {
        method: String,
        path: String,
        /// Cuerpo en crudo (puede no ser JSON a propósito).
        body: String,
    },
    Grpc {
        /// `order_service.v1.OrderService`.
        service: String,
        method: String,
        /// El mensaje en JSON (nombres de campo del .proto).
        body: Value,
    },
    /// Un escenario de `scenarios.json` (fase `stack`): pasos en orden.
    Scenario {
        scenario: String,
        steps: Vec<PlanStep>,
        /// Si no está vacío, el escenario falla sin ejecutarse (una tabla
        /// que no existe, un módulo sin base de datos...).
        #[serde(default, skip_serializing_if = "String::is_empty")]
        problem: String,
    },
}

impl Request {
    /// En corto, para mostrarlo.
    pub fn describe(&self) -> String {
        match self {
            Request::Http { method, path, body } if body.is_empty() => format!("{method} {path}"),
            Request::Http { method, path, body } => format!("{method} {path} {body}"),
            Request::Grpc {
                service,
                method,
                body,
            } => format!("{service}/{method} {body}"),
            Request::Scenario {
                scenario, steps, ..
            } => {
                let names: Vec<&str> = steps.iter().map(|s| s.label.as_str()).collect();
                format!("{scenario}: {}", names.join(" → "))
            }
        }
    }
}

/// Un paso de un escenario, ya resuelto para la sonda (`{{...}}` se
/// sustituye al ejecutarlo).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanStep {
    /// `POST /auth/register` o `SQL auth`.
    pub label: String,
    #[serde(flatten)]
    pub action: StepAction,
    #[serde(default)]
    pub capture: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StepAction {
    Call {
        method: String,
        path: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        #[serde(default)]
        body: Option<Value>,
        #[serde(default)]
        expect: myfactory_rules::StepExpect,
    },
    Sql {
        /// La `DATABASE_URL` del módulo en su compose.
        url: String,
        query: String,
        #[serde(default)]
        args: Vec<String>,
    },
}

/// Lo que se espera.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Expect {
    /// Que no sea un fallo del servidor ni una ruta o RPC que no existe.
    NoServerError,
    /// Un error de negocio concreto (`reason`), con su código HTTP.
    Business { reason: String, http_status: u16 },
    /// Cualquier cosa menos ese error de negocio (ni un fallo del servidor).
    NotBusiness { reason: String },
    /// Entrada no válida.
    Invalid,
    /// El documento es exactamente este JSON (OpenAPI).
    JsonEquals { json: Value },
    /// Con sus servicios caídos: responde a tiempo y con un error con motivo
    /// (no se cuelga ni da un 500 sin cuerpo).
    CleanError,
    /// Un escenario: que pase cada paso (lo que espera cada uno va en él).
    Steps,
}

impl Expect {
    pub fn describe(&self) -> String {
        match self {
            Expect::NoServerError => "sin fallo del servidor".into(),
            Expect::Business {
                reason,
                http_status,
            } => format!("error {reason} ({http_status})"),
            Expect::NotBusiness { reason } => format!("sin el error {reason}"),
            Expect::Invalid => "entrada no válida (400 / INVALID_ARGUMENT)".into(),
            Expect::JsonEquals { .. } => "el OpenAPI generado".into(),
            Expect::CleanError => "un error limpio a tiempo".into(),
            Expect::Steps => "que pase cada paso".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Case {
    pub id: String,
    pub module: String,
    pub transport: Transport,
    pub operation: String,
    /// contract, minimal, invalid, not_found, rule.
    pub kind: String,
    pub description: String,
    pub request: Request,
    pub expect: Expect,
}

/// Valor mínimo válido de un tipo, en el JSON de cada transporte.
fn sample(ir: &Ir, ty: &IrType, t: Transport) -> Value {
    match ty {
        IrType::String => json!("mfv"),
        IrType::Integer => json!(1),
        IrType::Decimal => json!("1"),
        IrType::Boolean => json!(false),
        IrType::Date => json!("2026-01-01"),
        IrType::DateTime => json!("2026-01-01T00:00:00Z"),
        IrType::Duration => json!("P1D"),
        IrType::Enum(e) => match (t, ir.enum_def(e).and_then(|d| d.values.first())) {
            // En el .proto el 0 es UNSPECIFIED: el primero de verdad es el 1.
            (Transport::Grpc, Some(_)) => json!(1),
            (Transport::Http, Some(v)) => json!(v),
            (_, None) => Value::Null,
        },
        IrType::Ref(_) => json!({}),
        IrType::List(_) => json!([]),
        IrType::Null => Value::Null,
    }
}

/// La petición mínima: los campos obligatorios con un valor de su tipo.
fn minimal(ir: &Ir, req: &TypeDef, t: Transport) -> Map<String, Value> {
    req.fields
        .iter()
        .filter(|f| !f.optional && !matches!(f.ty, IrType::Ref(_) | IrType::List(_)))
        .map(|f| (f.name.clone(), sample(ir, &f.ty, t)))
        .collect()
}

/// Un valor mal formado para el campo, si su tipo lo admite.
fn malformed(f: &FieldDef, t: Transport) -> Option<Value> {
    match (&f.ty, t) {
        (IrType::Decimal | IrType::Date | IrType::DateTime, _) => Some(json!("no-es-valido")),
        (IrType::Enum(_), Transport::Grpc) => Some(json!(999)),
        (IrType::Enum(_), Transport::Http) => Some(json!("valor-que-no-existe")),
        (IrType::Integer, Transport::Http) => Some(json!("no-es-un-numero")),
        (IrType::Boolean, Transport::Http) => Some(json!("no-es-un-booleano")),
        _ => None,
    }
}

/// Un literal de la IR en el JSON de cada transporte.
fn lit(ir: &Ir, l: &Lit, ty: &IrType, t: Transport) -> Value {
    match (l, ty) {
        (Lit::Null, _) => Value::Null,
        (Lit::Bool(b), _) => json!(b),
        (Lit::Number(n), IrType::Integer) => n.parse::<i64>().map(Value::from).unwrap_or(json!(n)),
        (Lit::Number(n), _) => json!(n),
        (Lit::String(s), IrType::Enum(e)) if t == Transport::Grpc => ir
            .enum_def(e)
            .and_then(|d| d.values.iter().position(|v| v == s))
            .map(|i| json!(i + 1))
            .unwrap_or(json!(0)),
        (Lit::String(s) | Lit::Temporal(s), _) => json!(s),
    }
}

/// Tipo del campo `path` (`total` o `customer.tier`) de la petición.
fn field_type(ir: &Ir, req: &TypeDef, path: &[&str]) -> Option<IrType> {
    let (first, rest) = path.split_first()?;
    let f = req.field(first)?;
    if rest.is_empty() {
        return Some(f.ty.clone());
    }
    match &f.ty {
        IrType::Ref(term) => field_type(ir, ir.type_def(term)?, rest),
        _ => None,
    }
}

fn set_path(obj: &mut Map<String, Value>, path: &[&str], v: Value) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        obj.insert((*first).to_owned(), v);
        return;
    }
    let child = obj.entry((*first).to_owned()).or_insert_with(|| json!({}));
    if !child.is_object() {
        *child = json!({});
    }
    if let Some(c) = child.as_object_mut() {
        set_path(c, rest, v);
    }
}

/// Nombres `{x}` de una ruta HTTP.
fn path_params(path: &str) -> Vec<String> {
    path.split('/')
        .filter_map(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
        .map(str::to_owned)
        .collect()
}

/// Ruta con los parámetros sustituidos (los que no vienen, con su muestra).
fn fill_path(ir: &Ir, path: &str, req: &TypeDef, body: &mut Map<String, Value>) -> String {
    let mut out = path.to_owned();
    for p in path_params(path) {
        let v = body.remove(&p).unwrap_or_else(|| {
            req.field(&p)
                .map(|f| sample(ir, &f.ty, Transport::Http))
                .unwrap_or(json!("mfv"))
        });
        let text = match v {
            Value::String(s) => s,
            other => other.to_string(),
        };
        let encoded: String = text
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        out = out.replace(&format!("{{{p}}}"), &encoded);
    }
    out
}

/// Un paso que puede terminar en error.
fn can_fail(step: &StepIr) -> bool {
    match step {
        StepIr::Load { error, .. } | StepIr::Decide { error, .. } => error.is_some(),
        StepIr::Check { .. } | StepIr::Fail { .. } | StepIr::Call { .. } => true,
        StepIr::Save { .. } | StepIr::Delete { .. } | StepIr::Create { .. } => false,
        _ => false,
    }
}

/// El campo de la petición del que sale una clave (`input.order_id`).
fn input_field(x: &myfactory_ir::TExpr) -> Option<String> {
    match &x.kind {
        ExprKind::Path { root, steps } if root == "input" && steps.len() == 1 => {
            Some(steps[0].attr.clone())
        }
        _ => None,
    }
}

struct Builder<'a> {
    ir: &'a Ir,
    transport: Transport,
    cases: Vec<Case>,
    /// Errores de negocio: nombre (`OrderNotFound`) → (motivo, código HTTP).
    errors: BTreeMap<String, (String, u16)>,
}

/// El código HTTP de un motivo, igual que `status_of` en el `http.rs` generado.
pub fn http_status_of(reason: &str, explicit: Option<u16>) -> u16 {
    if let Some(s) = explicit {
        return s;
    }
    if reason.ends_with("NOT_FOUND") {
        404
    } else if reason == "FORBIDDEN" || reason.ends_with("_FORBIDDEN") {
        403
    } else if reason == "UNAUTHORIZED"
        || (reason.starts_with("INVALID_") && reason.ends_with("TOKEN"))
    {
        401
    } else {
        422
    }
}

impl Builder<'_> {
    fn push(
        &mut self,
        op: &str,
        kind: &str,
        description: String,
        request: Request,
        expect: Expect,
    ) {
        let id = format!("{}-{:03}", self.ir.module, self.cases.len() + 1);
        self.cases.push(Case {
            id,
            module: self.ir.module.clone(),
            transport: self.transport,
            operation: op.to_owned(),
            kind: kind.to_owned(),
            description,
            request,
            expect,
        });
    }

    fn request(
        &self,
        op: &OperationIr,
        req: &TypeDef,
        body: Map<String, Value>,
        raw: Option<String>,
    ) -> Option<Request> {
        match self.transport {
            Transport::Http => {
                let (method, path) = op.http.clone()?;
                let mut body = body;
                let path = fill_path(self.ir, &path, req, &mut body);
                Some(Request::Http {
                    method,
                    path,
                    body: raw.unwrap_or_else(|| Value::Object(body).to_string()),
                })
            }
            Transport::Grpc => Some(Request::Grpc {
                service: format!("{}.{}", self.ir.proto_package, self.ir.service),
                method: op.id.clone(),
                body: Value::Object(body),
            }),
        }
    }

    fn operation(&mut self, op: &OperationIr) {
        let req = request_type(op);
        let t = self.transport;
        let base = minimal(self.ir, &req, t);

        if let Some(r) = self.request(op, &req, base.clone(), None) {
            self.push(
                &op.id,
                "minimal",
                "Petición mínima válida".into(),
                r,
                Expect::NoServerError,
            );
        }

        // Entrada mal formada.
        let bad = match t {
            Transport::Http => self
                .request(op, &req, base.clone(), Some("[1]".into()))
                .map(|r| (r, "El cuerpo no es un objeto JSON".to_owned())),
            Transport::Grpc => req.fields.iter().find_map(|f| {
                let v = malformed(f, t)?;
                let mut body = base.clone();
                body.insert(f.name.clone(), v);
                self.request(op, &req, body, None)
                    .map(|r| (r, format!("{} con un valor no válido", f.name)))
            }),
        };
        if let Some((r, d)) = bad {
            self.push(&op.id, "invalid", d, r, Expect::Invalid);
        }

        let Some(flow) = &op.flow else { return };
        // Lo primero que puede fallar.
        let first = flow.steps.iter().position(can_fail);
        // No encontrado.
        if let Some(i) = first
            && let StepIr::Load {
                by: LoadBy::Key(key),
                error: Some(error),
                term,
                ..
            } = &flow.steps[i]
            && let Some(field) = input_field(key)
            && let Some((reason, status)) = self.errors.get(error).cloned()
        {
            let mut body = base.clone();
            body.insert(field.clone(), json!(MISSING_KEY));
            if let Some(r) = self.request(op, &req, body, None) {
                self.push(
                    &op.id,
                    "not_found",
                    format!("{term} con una clave que no existe ({field})"),
                    r,
                    Expect::Business {
                        reason,
                        http_status: status,
                    },
                );
            }
        }
        // Reglas comprobadas sobre la petición antes de nada más.
        for (i, step) in flow.steps.iter().enumerate() {
            let StepIr::Check {
                rule_fn,
                args,
                error,
            } = step
            else {
                continue;
            };
            if first.is_some_and(|f| f < i) {
                break;
            }
            if args.iter().any(|a| a != "input") {
                break;
            }
            let Some(rule) = self.ir.rules.iter().find(|r| &r.fn_name == rule_fn) else {
                continue;
            };
            let Some((reason, status)) = self.errors.get(error).cloned() else {
                continue;
            };
            for c in self.ir.cases.iter().filter(|c| c.subject == rule.id) {
                let Expected::Holds(holds) = c.expected else {
                    continue;
                };
                let mut body = base.clone();
                let mut ok = true;
                for (path, l) in &c.inputs {
                    let parts: Vec<&str> = path.split('.').collect();
                    let Some(("input", rest)) = parts.split_first().map(|(a, b)| (*a, b)) else {
                        ok = false;
                        break;
                    };
                    let Some(ty) = field_type(self.ir, &req, rest) else {
                        ok = false;
                        break;
                    };
                    set_path(&mut body, rest, lit(self.ir, l, &ty, t));
                }
                if !ok {
                    continue;
                }
                let Some(r) = self.request(op, &req, body, None) else {
                    continue;
                };
                let expect = if holds {
                    Expect::NotBusiness {
                        reason: reason.clone(),
                    }
                } else {
                    Expect::Business {
                        reason: reason.clone(),
                        http_status: status,
                    }
                };
                self.push(
                    &op.id,
                    "rule",
                    format!("{} ({}): {}", rule.id, c.name, rule.statement),
                    r,
                    expect,
                );
            }
            break;
        }
    }
}

/// Petición de una operación como tipo del dominio (la de su flujo o, sin
/// flujo, con sus campos), igual que el generador.
fn request_type(op: &OperationIr) -> TypeDef {
    match &op.flow {
        Some(f) => f.request.clone(),
        None => TypeDef {
            term: format!("{}_request", op.fn_name),
            name: format!("{}Request", op.id),
            doc: String::new(),
            fields: op.input.clone(),
        },
    }
}

/// Operaciones que expone el módulo, igual que el generador (`rpcs`).
fn exposed(ir: &Ir) -> impl Iterator<Item = &OperationIr> {
    ir.operations
        .iter()
        .filter(|o| o.kind != myfactory_rules::OperationKind::Event)
}

/// Los casos de un módulo. `openapi` es el `openapi.json` generado (api).
pub fn cases(ir: &Ir, transport: Transport, openapi: Option<&str>) -> Vec<Case> {
    let errors = ir
        .errors
        .iter()
        .map(|e| {
            (
                e.name.clone(),
                (e.id.clone(), http_status_of(&e.id, e.status)),
            )
        })
        .collect();
    let mut b = Builder {
        ir,
        transport,
        cases: Vec::new(),
        errors,
    };
    if transport == Transport::Http
        && let Some(doc) = openapi.and_then(|o| serde_json::from_str::<Value>(o).ok())
    {
        b.push(
            "openapi",
            "contract",
            "/openapi.json es el generado desde las reglas".into(),
            Request::Http {
                method: "GET".into(),
                path: "/openapi.json".into(),
                body: String::new(),
            },
            Expect::JsonEquals { json: doc },
        );
    }
    for op in exposed(ir) {
        b.operation(op);
    }
    b.cases
}

/// Para la fase `service_down`: los mismos casos de una api, esperando solo
/// un error limpio a tiempo en las operaciones que llaman a otros módulos.
pub fn service_down(cases: &[Case], ir: &Ir) -> Vec<Case> {
    let calling: Vec<&str> = exposed(ir)
        .filter(|o| o.flow.as_ref().is_none_or(|f| !f.hooks.is_empty()))
        .map(|o| o.id.as_str())
        .collect();
    cases
        .iter()
        .filter(|c| c.kind == "minimal" && calling.contains(&c.operation.as_str()))
        .map(|c| Case {
            id: format!("{}-down", c.id),
            kind: "service_down".into(),
            description: "Con sus servicios parados".into(),
            expect: Expect::CleanError,
            ..c.clone()
        })
        .collect()
}
