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

use crate::analysis::facts::{Fact, FactData, Field, Io, Reply, io_summary};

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
    /// La entrada que se ve en el legacy (ruta, cuerpo y query), en rules/v1,
    /// con `true` si su tipo es seguro (de un tipo o una validación).
    pub input: Vec<(Value, bool)>,
    /// Los errores con el código con que responde el legacy.
    pub errors: Vec<Value>,
    /// Lo que recibe y responde, en una línea, para el prompt.
    pub io: String,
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
    "resend",
    "upload",
    "request",
    "setup",
    "enable",
    "disable",
    "regenerate",
    "revoke",
    "change",
    "force",
    "retry",
    "check",
    "start",
    "stop",
    "complete",
    "submit",
    "assign",
    "close",
    "open",
    "publish",
    "archive",
    "restore",
    "invite",
    "accept",
    "decline",
    "pay",
    "refund",
    "checkout",
    "book",
    "rotate",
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
    // Los tramos fijos, sin `api`, `auth` ni versiones (`v1`).
    let is_version =
        |s: &str| s.len() > 1 && s.starts_with('v') && s[1..].chars().all(|c| c.is_ascii_digit());
    let statics: Vec<&str> = segs
        .iter()
        .copied()
        .filter(|s| !s.starts_with('{') && !matches!(*s, "api" | "auth") && !is_version(s))
        .collect();
    let last_is_param = segs.last().is_some_and(|s| s.starts_with('{'));
    let pascal_of = |s: &str| pascal(&s.replace('-', "_").to_ascii_lowercase());
    let words = |s: &str| -> Vec<String> {
        s.split(['-', '_'])
            .filter(|w| !w.is_empty())
            .map(str::to_ascii_lowercase)
            .collect()
    };
    let is_verb = |w: &str| VERBS.contains(&w);
    // Un tramo que es una acción: `confirm`, `change-password`, `password-reset`.
    if let Some(last) = statics.last() {
        let w = words(last);
        let prev = statics.len().checked_sub(2).map(|i| statics[i]);
        if w.first().is_some_and(|v| is_verb(v)) && (method != "GET" || w.len() > 1) {
            return match (w.len(), prev) {
                // POST /orders/{id}/confirm → ConfirmOrder; /mfa/totp/setup → SetupTotp.
                (1, Some(p)) => format!("{}{}", pascal_of(last), pascal_of(&singular(p))),
                _ => pascal_of(last),
            };
        }
        // password-reset → ResetPassword
        if w.len() > 1 && w.last().is_some_and(|v| is_verb(v)) && method != "GET" {
            let (v, rest) = w.split_last().expect("dos palabras");
            return format!("{}{}", pascal_of(v), pascal_of(&rest.join("_")));
        }
        // POST /auth/login/mfa → LoginMfa
        if method != "GET"
            && !last_is_param
            && let Some(p) = prev
            && words(p).first().is_some_and(|v| is_verb(v))
        {
            return format!("{}{}", pascal_of(p), pascal_of(last));
        }
    }
    match (statics.as_slice(), method) {
        ([], _) => format!("{}Root", pascal_of(&method.to_ascii_lowercase())),
        ([.., resource], "GET") if last_is_param => {
            format!("Get{}", pascal_of(&singular(resource)))
        }
        // GET /orders → ListOrders; GET /mfa/status → GetMfaStatus.
        ([.., resource], "GET")
            if resource.ends_with('s') && !resource.ends_with("ss") && *resource != "status" =>
        {
            format!("List{}", pascal_of(resource))
        }
        ([.., prev, resource], "GET") => {
            format!("Get{}{}", pascal_of(&singular(prev)), pascal_of(resource))
        }
        ([resource], "GET") => format!("Get{}", pascal_of(resource)),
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

/// Nombres de handler que no dicen qué hace (se usa la ruta).
const GENERIC: &[&str] = &[
    "create", "store", "index", "show", "list", "get", "getall", "getone", "getbyid", "find",
    "findall", "findone", "findbyid", "update", "edit", "patch", "put", "remove", "delete",
    "destroy", "handle", "handler", "execute", "run", "main", "default", "post", "all", "one",
];

/// `Partial<CreateOrderDto>[]` → `CreateOrderDto`.
fn bare_type(t: &str) -> &str {
    let mut t = t.trim().trim_end_matches("[]");
    for w in [
        "Partial<",
        "Required<",
        "Readonly<",
        "Array<",
        "z.infer<typeof ",
    ] {
        if let Some(x) = t.strip_prefix(w) {
            t = x.trim_end_matches('>');
        }
    }
    t.trim()
}

/// Los campos de un tipo o esquema del legacy, con sus validaciones: una
/// clase o interfaz (`CreateOrderDto`) o un esquema (`createOrderSchema`).
fn type_fields(facts: &[&Fact], name: &str) -> Vec<(Field, Vec<String>)> {
    let base = bare_type(name);
    if base.is_empty() {
        return Vec::new();
    }
    let owned_by = |scope: &str| scope == base || scope.rsplit('.').next() == Some(base);
    let rules_for = |field: &str| -> Vec<String> {
        facts
            .iter()
            .filter_map(|f| match &f.data {
                FactData::Validation { target, rules, .. }
                    if target == field && owned_by(&f.scope) =>
                {
                    Some(rules.clone())
                }
                _ => None,
            })
            .flatten()
            .collect()
    };
    let typed = facts.iter().find_map(|f| match &f.data {
        FactData::Type { name, fields, .. } if name == base => Some(fields.clone()),
        _ => None,
    });
    match typed {
        Some(fs) => fs
            .into_iter()
            .map(|f| {
                let r = rules_for(&f.name);
                (f, r)
            })
            .collect(),
        None => facts
            .iter()
            .filter_map(|f| match &f.data {
                FactData::Validation { target, rules, .. } if owned_by(&f.scope) => Some((
                    Field {
                        name: target.clone(),
                        ..Default::default()
                    },
                    rules.clone(),
                )),
                _ => None,
            })
            .collect(),
    }
}

/// Un valor de enum en snake_case (`IN_PROGRESS`, `inProgress` → `in_progress`).
fn enum_value(v: &str) -> String {
    let v = v.trim().trim_matches(['\'', '"', '`']);
    if v.chars().any(|c| c.is_ascii_lowercase()) {
        snake(v).to_ascii_lowercase()
    } else {
        v.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect::<String>()
            .trim_matches('_')
            .to_owned()
    }
}

/// Los textos entre comillas de una regla (`z.enum(['a', 'b'])`).
fn quoted(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<(char, String)> = None;
    for c in s.chars() {
        match &mut cur {
            Some((q, buf)) if c == *q => {
                out.push(std::mem::take(buf));
                cur = None;
            }
            Some((_, buf)) => buf.push(c),
            None if matches!(c, '\'' | '"' | '`') => cur = Some((c, String::new())),
            None => {}
        }
    }
    out
}

/// Un nombre que suele ser un entero (`page`, `quantity`, `order_id`).
fn integer_name(name: &str) -> bool {
    let n = snake(name).to_ascii_lowercase();
    n == "id"
        || n.ends_with("_id")
        || [
            "page",
            "limit",
            "offset",
            "skip",
            "take",
            "count",
            "quantity",
            "qty",
            "age",
            "year",
            "size",
            "per_page",
            "page_size",
            "position",
            "rank",
            "attempts",
            "days",
            "hours",
            "minutes",
            "seconds",
        ]
        .contains(&n.as_str())
}

/// Un campo del legacy como atributo de rules/v1, con `true` si su tipo es
/// seguro. `None` si es de un tipo que no es escalar (otro DTO, un objeto).
fn attribute(facts: &[&Fact], f: &Field, rules: &[String]) -> Option<(Value, bool)> {
    let rule = rules.join(" ");
    let has = |xs: &[&str]| xs.iter().any(|x| rule.contains(x));
    let mut t = f
        .type_hint
        .trim()
        .trim_end_matches("| undefined")
        .trim_end_matches("| null")
        .trim()
        .to_owned();
    let mut many = false;
    if let Some(x) = t.strip_suffix("[]") {
        t = x.to_owned();
        many = true;
    }
    if let Some(x) = t.strip_prefix("Array<").and_then(|x| x.strip_suffix('>')) {
        t = x.to_owned();
        many = true;
    }
    if has(&["z.array(", "IsArray", "Joi.array(", "yup.array("]) {
        many = true;
    }
    let lower = t.to_ascii_lowercase();
    let union: Vec<&str> = t.split('|').map(str::trim).collect();
    let mut values: Vec<String> = Vec::new();
    let enum_named = |name: &str| -> Option<Vec<String>> {
        facts.iter().find_map(|x| match &x.data {
            FactData::Constant {
                name: n,
                source,
                values,
            } if n == name && source == "enum" => {
                Some(values.iter().map(|v| v.value.clone()).collect())
            }
            _ => None,
        })
    };
    let is_enum_rule = has(&[
        "z.enum(",
        "z.nativeEnum(",
        "IsIn(",
        ".valid(",
        ".oneOf(",
        "IsEnum(",
    ]);
    let ty = if union.len() > 1 && union.iter().all(|u| u.starts_with(['\'', '"'])) {
        values = union.iter().map(|u| enum_value(u)).collect();
        "enum"
    } else if let Some(vs) = enum_named(bare_type(&t)) {
        values = vs.iter().map(|v| enum_value(v)).collect();
        "enum"
    } else if is_enum_rule && !quoted(&rule).is_empty() {
        values = quoted(&rule)
            .iter()
            .filter(|v| !v.contains(' '))
            .map(|v| enum_value(v))
            .collect();
        "enum"
    } else if has(&[".int(", "IsInt", ".integer("]) || lower == "bigint" {
        "integer"
    } else if lower == "number"
        || has(&[
            "z.number",
            "Joi.number",
            "yup.number",
            "IsNumber",
            "IsDecimal",
            "IsPositive",
        ])
    {
        if integer_name(&f.name) {
            "integer"
        } else {
            "decimal"
        }
    } else if lower == "boolean" || has(&["z.boolean", "Joi.boolean", "yup.boolean", "IsBoolean"]) {
        "boolean"
    } else if lower == "date"
        || has(&[
            "z.date",
            "z.coerce.date",
            "Joi.date",
            "yup.date",
            "IsDate",
            "IsISO8601",
        ])
    {
        "datetime"
    } else if t.is_empty()
        && rules.is_empty()
        && !snake(&f.name).ends_with("id")
        && integer_name(&f.name)
    {
        // Sin tipo: `page`, `limit`, `quantity` suelen ser enteros.
        "integer"
    } else if lower == "string"
        || t.is_empty()
        || has(&[
            "z.string",
            "Joi.string",
            "yup.string",
            "IsString",
            "IsEmail",
            "IsUUID",
            "IsUrl",
        ])
    {
        "string"
    } else {
        return None;
    };
    values.dedup();
    if ty == "enum" && values.is_empty() {
        return None;
    }
    let joi_like = has(&["Joi.", "joi.", "yup.", "Yup."]);
    let optional = f.optional
        || has(&[
            ".optional()",
            ".nullish()",
            ".nullable()",
            ".default(",
            "IsOptional",
        ])
        || (joi_like && !rule.contains(".required()"));
    let mut v =
        json!({"id": snake(&f.name).to_ascii_lowercase(), "type": ty, "required": !optional});
    if many {
        v["many"] = json!(true);
    }
    if ty == "enum" {
        v["values"] = json!(values);
    }
    let sure = !t.is_empty() || !rules.is_empty();
    Some((v, sure))
}

/// La entrada de un endpoint: sus parámetros de ruta, su cuerpo y su query.
fn input_of(facts: &[&Fact], method: &str, route_params: &[String], io: &Io) -> Vec<(Value, bool)> {
    let mut out: Vec<(Value, bool)> = Vec::new();
    let mut add = |v: Option<(Value, bool)>| {
        if let Some((v, sure)) = v
            && !v["id"].as_str().unwrap_or("").is_empty()
            && !out.iter().any(|(x, _)| x["id"] == v["id"])
        {
            out.push((v, sure));
        }
    };
    // La ruta: siempre obligatoria y escalar.
    for p in route_params {
        let f = io
            .path
            .iter()
            .find(|f| snake(&f.name).to_ascii_lowercase() == *p)
            .cloned()
            .unwrap_or_else(|| Field {
                name: p.clone(),
                ..Default::default()
            });
        let (mut v, sure) =
            attribute(facts, &f, &[]).unwrap_or((json!({"id": p, "type": "string"}), false));
        if !matches!(v["type"].as_str(), Some("string" | "integer")) || v["many"] == true {
            v = json!({"id": p, "type": "string"});
        }
        v["required"] = json!(true);
        add(Some((v, sure)));
    }
    for (fields, ty, query) in [
        (&io.body, &io.body_type, false),
        (&io.query, &io.query_type, true),
    ] {
        let typed = type_fields(facts, ty);
        for f in fields {
            let rules = typed
                .iter()
                .find(|(t, _)| t.name == f.name)
                .map(|(t, r)| (t.clone(), r.clone()));
            let v = match rules {
                Some((t, r)) => attribute(
                    facts,
                    &Field {
                        optional: t.optional || f.optional,
                        ..t
                    },
                    &r,
                ),
                // En la query, sin más datos, un campo es opcional.
                None => attribute(
                    facts,
                    &Field {
                        optional: f.optional || query,
                        ..f.clone()
                    },
                    &[],
                ),
            };
            add(v);
        }
        for (f, r) in &typed {
            add(attribute(facts, f, r));
        }
    }
    // GET y DELETE no llevan listas en la entrada.
    if matches!(method, "GET" | "DELETE") {
        out.retain(|(v, _)| v["many"] != true);
    }
    out
}

/// Un id de error desde su mensaje (`'Order not found'` → `ORDER_NOT_FOUND`)
/// o, si no hay mensaje, desde su código.
fn error_id(r: &Reply) -> String {
    let d = r.detail.trim().trim_end_matches(['.', '!']);
    if !d.is_empty()
        && d.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    {
        return d.to_owned();
    }
    // `job_not_found` → JOB_NOT_FOUND
    if d.contains('_')
        && d.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return d.to_ascii_uppercase();
    }
    let plain: String = d
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'Á' => 'a',
            'é' | 'è' | 'É' => 'e',
            'í' | 'Í' => 'i',
            'ó' | 'Ó' => 'o',
            'ú' | 'ü' | 'Ú' => 'u',
            'ñ' | 'Ñ' => 'n',
            c => c,
        })
        .collect();
    let message = plain.contains(' ')
        && !plain.contains(['(', '{', '[', '$', '`', '=', '.'])
        && plain.chars().any(|c| c.is_ascii_alphabetic());
    let words: Vec<String> = plain
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(6)
        .map(str::to_ascii_uppercase)
        .collect();
    if message && !words.is_empty() && !words[0].starts_with(|c: char| c.is_ascii_digit()) {
        return words.join("_");
    }
    match r.status {
        400 => "INVALID_REQUEST",
        401 => "UNAUTHORIZED",
        403 => "FORBIDDEN",
        404 => "NOT_FOUND",
        409 => "CONFLICT",
        410 => "GONE",
        422 => "VALIDATION_FAILED",
        429 => "TOO_MANY_REQUESTS",
        s => return format!("HTTP_{s}"),
    }
    .to_owned()
}

/// Los errores de negocio de un endpoint: sus respuestas 4xx.
fn errors_of(replies: &[Reply]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for r in replies.iter().filter(|r| (400..500).contains(&r.status)) {
        let id = error_id(r);
        if out.iter().any(|e| e["id"] == id.as_str()) {
            continue;
        }
        let d = r.detail.trim();
        let description = if d.is_empty() || d.contains(['(', '{', '$', '`', '=']) {
            format!("El legacy responde {} en este caso.", r.status)
        } else {
            format!("{d} (el legacy responde {}).", r.status)
        };
        out.push(json!({"id": id, "description": description, "rules": [], "status": r.status}));
    }
    out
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
            io,
            ..
        } = &f.data
        else {
            continue;
        };
        let io = io.clone().unwrap_or_default();
        let method = h.method.to_ascii_uppercase();
        let (path, route_params) = normalize_route(&h.route);
        if technical(&path) {
            continue;
        }
        // Un nombre genérico (`create`, `findAll`) dice menos que la ruta.
        let id = if name.is_empty() || GENERIC.contains(&name.to_ascii_lowercase().as_str()) {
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
        let input = input_of(facts, &method, &route_params, &io);
        let s = Skeleton {
            input,
            id,
            method,
            path,

            errors: errors_of(&io.replies),
            io: io_summary(&Io {
                handler: String::new(),
                ..io.clone()
            }),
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
    // Si aún chocan (mismo método), con los tramos de la ruta.
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for s in &v {
        *seen.entry(s.id.clone()).or_default() += 1;
    }
    for s in v.iter_mut() {
        if seen[&s.id] > 1 {
            let tail: Vec<&str> = s
                .path
                .split('/')
                .filter(|x| !x.is_empty() && !x.starts_with('{'))
                .collect();
            s.id = format!(
                "{}{}",
                pascal(&s.method.to_ascii_lowercase()),
                pascal(&tail.join("_").replace('-', "_"))
            );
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
            if !s.io.is_empty() {
                l.push_str(&format!(" [{}]", s.io));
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
        // La entrada del legacy: lo seguro manda sobre lo que dijo el agente.
        for (v, sure) in &s.input {
            match input.iter_mut().find(|a| a["id"] == v["id"]) {
                Some(a) if *sure => *a = v.clone(),
                Some(_) => {}
                None => input.push(v.clone()),
            }
        }
        // Sus errores, con el código del legacy.
        if !op["errors"].is_array() {
            op["errors"] = json!([]);
        }
        let errors = op["errors"].as_array_mut().expect("lista");
        for e in &s.errors {
            match errors.iter_mut().find(|x| x["id"] == e["id"]) {
                Some(x) => x["status"] = e["status"].clone(),
                None => errors.push(e.clone()),
            }
        }
        if api
            && matches!(
                s.method.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
            )
        {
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
        assert_eq!(op_name("POST", "/api/v1/users/refresh"), "RefreshUser");
        assert_eq!(op_name("POST", "/auth/activate/verify"), "VerifyActivate");
        assert_eq!(op_name("POST", "/auth/password-reset"), "ResetPassword");
        assert_eq!(
            op_name("POST", "/auth/password-reset/request"),
            "RequestPasswordReset"
        );
        assert_eq!(op_name("POST", "/auth/login/mfa"), "LoginMfa");
        assert_eq!(
            op_name("POST", "/auth/change-password/{user_id}"),
            "ChangePassword"
        );
        assert_eq!(op_name("POST", "/mfa/totp/setup"), "SetupTotp");
        assert_eq!(op_name("POST", "/tenants/jobs/{job_id}/retry"), "RetryJob");
        assert_eq!(op_name("GET", "/auth/me"), "GetMe");
        assert_eq!(op_name("GET", "/mfa/status"), "GetMfaStatus");
        assert_eq!(op_name("GET", "/auth/verify-email/{email}"), "VerifyEmail");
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
                io: None,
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
