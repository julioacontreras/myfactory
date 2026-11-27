//! Agente de extracción: de los hechos (`facts/v1`) a las reglas (`rules/v1`).
//!
//! Es un agente de solo lectura sin herramientas: cada llamada recibe un
//! trozo acotado de hechos, en una línea por hecho, y devuelve JSON.
//!
//! 1. Vocabulario, con los tipos y los accesos a datos.
//! 2. Operaciones, con las funciones públicas, los endpoints y las llamadas
//!    de fuera (no en un `frontend`).
//! 3. Reglas y decisiones, con las condiciones, validaciones y constantes.
//! 4. Pantallas (solo en un `frontend`), con los componentes, sus
//!    validaciones y las llamadas a la API.
//!
//! Después se juntan los trozos, se renumeran los ids, se enlazan reglas y
//! operaciones y se valida con `myfactory-rules`. Lo que el validador
//! rechaza vuelve al modelo con el motivo (hasta [`REPAIR_ROUNDS`] veces);
//! lo que siga sin pasar se descarta y se apunta en el informe. Al final se
//! mide la cobertura: qué hechos de lógica no acabaron en ninguna regla.

use std::collections::{BTreeMap, BTreeSet};

use myfactory_rules::{Options, RuleSet, Status, VERSION};
use serde_json::{Value, json};

use super::llm::CallError;
use super::schema;
use crate::analysis::facts::{Fact, FactData, FactSet};

/// Caracteres de hechos por llamada (unos 15.000 tokens).
pub const MAX_CHUNK_CHARS: usize = 60_000;
/// Veces que se devuelve al modelo lo que el validador rechaza.
pub const REPAIR_ROUNDS: usize = 3;
/// Hechos sin cubrir que se listan en el informe.
const MAX_UNCOVERED: usize = 500;

/// Nombres de frameworks y librerías que no pueden aparecer en las reglas.
pub const FORBIDDEN_WORDS: &[&str] = &[
    "laravel",
    "eloquent",
    "symfony",
    "doctrine",
    "express",
    "nestjs",
    "fastify",
    "prisma",
    "sequelize",
    "mongoose",
    "typeorm",
    "django",
    "flask",
    "fastapi",
    "spring",
    "hibernate",
    "rails",
    "activerecord",
    "axios",
    "guzzle",
    "zod",
    "joi",
    "yup",
    "jquery",
    "angular",
    "vue",
    "react",
    "redux",
    "graphql",
    "controller",
    "repository",
    "middleware",
    "dto",
];

/// Una llamada al modelo: instrucciones y mensaje, devuelve el texto.
/// Lo gastado hasta ahora: llamadas, tokens y coste.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spent {
    pub calls: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_micros_usd: i64,
    /// Milisegundos de las llamadas, sumados (ver `Shared::call_millis`).
    pub call_millis: u64,
    /// Reintentos y lo perdido en ellos (fallos y esperas), en milisegundos.
    pub retries: u32,
    pub lost_millis: u64,
}

/// Lo que gasta cada paso de la extracción (para el informe).
struct Meter {
    last: Spent,
    /// Cuándo empezó el paso en curso.
    since: std::time::Instant,
    passes: Vec<Value>,
}

impl Meter {
    fn new(start: Spent) -> Self {
        Self {
            last: start,
            since: std::time::Instant::now(),
            passes: Vec::new(),
        }
    }

    /// Cierra el paso `name` con lo gastado desde el anterior. Los pasos
    /// sin llamadas que tardan menos de un segundo no se apuntan (no se
    /// hicieron: las pantallas de una API).
    fn mark(&mut self, name: &str, now: Spent) {
        self.close(name, now, false);
    }

    /// Como [`Meter::mark`], pero se apunta siempre (la estimación de lo que
    /// queda la necesita aunque no haya llamadas).
    fn mark_always(&mut self, name: &str, now: Spent) {
        self.close(name, now, true);
    }

    fn close(&mut self, name: &str, now: Spent, always: bool) {
        let d = Spent {
            calls: now.calls - self.last.calls,
            input_tokens: now.input_tokens - self.last.input_tokens,
            output_tokens: now.output_tokens - self.last.output_tokens,
            cost_micros_usd: now.cost_micros_usd - self.last.cost_micros_usd,
            call_millis: now.call_millis - self.last.call_millis,
            retries: now.retries - self.last.retries,
            lost_millis: now.lost_millis - self.last.lost_millis,
        };
        self.last = now;
        // Lo que tardó (para el informe y para estimar lo que queda).
        let seconds = self.since.elapsed().as_secs_f64().round();
        self.since = std::time::Instant::now();
        if always || d.calls > 0 || seconds >= 1.0 {
            self.passes.push(pass_json(name, seconds, &d));
        }
    }
}

/// Un paso del informe (`passes[]`): cuánto tardó (de reloj), cuánto
/// estuvo el modelo trabajando (sumando las llamadas a la vez), llamadas,
/// tokens, coste y reintentos.
pub fn pass_json(name: &str, seconds: f64, d: &Spent) -> Value {
    json!({
        "pass": name,
        "seconds": seconds,
        "model_seconds": (d.call_millis as f64 / 1000.0).round(),
        "calls": d.calls,
        "input_tokens": d.input_tokens,
        "output_tokens": d.output_tokens,
        "cost_micros_usd": d.cost_micros_usd,
        "retries": d.retries,
        "lost_seconds": (d.lost_millis as f64 / 1000.0).round(),
    })
}

/// Qué modelo usan las preguntas de un paso: el de `extract_rules` para
/// lo que razona (reglas, decisiones, flujos, pantallas) o el de
/// `extract_rules_light` para lo que transcribe o corrige (vocabulario,
/// operaciones y reparación), más rápido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Deep,
    Light,
}

#[tonic::async_trait]
pub trait Ask: Send {
    /// Pregunta al modelo. Con `schema`, la respuesta es un JSON que lo
    /// cumple (salida estructurada); si el proveedor no lo admite, se puede
    /// ignorar: la respuesta se lee igual.
    async fn ask(
        &mut self,
        system: &str,
        prompt: String,
        schema: Option<&Value>,
    ) -> Result<String, CallError>;

    /// Lo gastado hasta ahora (para medir cada paso).
    fn spent(&self) -> Spent {
        Spent::default()
    }

    /// Líneas `from..=to` de un fichero de `legacy/`, numeradas. El agente
    /// las pide cuando un hecho no le basta. `Err` con el motivo si no se
    /// puede (fuera de la carpeta de origen, no existe...).
    async fn read_code(&mut self, _file: &str, _from: u32, _to: u32) -> Result<String, String> {
        Err("leer código no está disponible".into())
    }

    /// Busca en el grafo del código (funciones, clases, endpoints y reglas)
    /// por nombre o ruta: dónde está y quién lo importa, sin leer código.
    async fn search(&mut self, _query: &str) -> Result<String, String> {
        Err("buscar no está disponible".into())
    }

    /// Otro que pregunta a la vez que este, con el mismo gasto y presupuesto
    /// (para los trozos en paralelo). `None` si no se puede.
    fn fork(&self) -> Option<Box<dyn Ask>> {
        None
    }

    /// Preguntas que se pueden hacer a la vez (1 = de una en una).
    fn parallel(&self) -> usize {
        1
    }

    /// Empieza un paso: su nombre (para Tracking) y el modelo de las
    /// preguntas siguientes (y de los `fork`).
    fn set_pass(&mut self, _pass: &str, _tier: Tier) {}
}

/// Búsquedas por ronda.
const MAX_SEARCHES: usize = 5;

/// Rondas de lectura de código por llamada, trozos por ronda y líneas por trozo.
const MAX_READ_ROUNDS: usize = 2;
const MAX_READS: usize = 3;
pub const MAX_READ_LINES: u32 = 150;

/// Un fichero que el agente puede leer: dentro de `source/`, sin `..`.
pub fn readable(source: &str, file: &str) -> bool {
    file.starts_with(&format!("{source}/"))
        && !file
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
        && !file.contains('\\')
}

/// Líneas `from..=to` de un texto, numeradas como en un editor.
pub fn numbered(text: &str, from: u32, to: u32) -> String {
    text.lines()
        .enumerate()
        .skip(from.saturating_sub(1) as usize)
        .take((to.saturating_sub(from) + 1).min(MAX_READ_LINES) as usize)
        .map(|(i, l)| format!("{:>5}| {l}\n", i + 1))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Frontend,
    Api,
    Service,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Frontend => "frontend",
            Kind::Api => "api",
            Kind::Service => "service",
        }
    }

    fn exposure(self) -> &'static str {
        match self {
            Kind::Service => "internal",
            _ => "public",
        }
    }
}

pub struct Input<'a> {
    pub module: &'a str,
    pub kind: Kind,
    /// Carpeta de origen en el repositorio (`legacy/<importación>/<parte>`);
    /// vacía en un módulo nuevo.
    pub source: &'a str,
    /// Hechos del legacy; vacíos en un módulo nuevo.
    pub facts: &'a FactSet,
    /// El plan que escribió la persona: la fuente de las reglas en un módulo
    /// nuevo, e instrucciones que mandan sobre el legacy en uno migrado.
    pub plan: Option<&'a str>,
    /// Los otros módulos del proyecto: a quién llama este.
    pub others: &'a [crate::extraction::connections::OtherModule],
    /// Las tablas de la base de datos legacy que son de este módulo en un
    /// reparto aprobado (`databases/<nombre>/split.json`). Guían el
    /// vocabulario: un término por tabla, con `table` y `column`.
    pub tables: &'a [myfactory_dbschema::Table],
    /// El término de cada tabla legacy según el enlace guardado (Linkar):
    /// `public.users` → `user`. Ese es el nombre del término (y el de su
    /// tabla en el servicio), así que no cambia de una extracción a otra.
    pub names: &'a BTreeMap<String, String>,
}

/// Las tablas del módulo para el prompt: una línea por tabla, con el
/// término que le dio el enlace, si lo tiene.
pub fn tables_text(
    tables: &[myfactory_dbschema::Table],
    names: &BTreeMap<String, String>,
) -> String {
    tables
        .iter()
        .map(|t| {
            let cols: Vec<String> = t
                .columns
                .iter()
                .map(|c| {
                    let mut s = format!("{} {}", c.name, c.data_type.to_lowercase());
                    if t.primary_key.contains(&c.name) {
                        s.push_str(" PK");
                    } else if !c.nullable {
                        s.push_str(" NOT NULL");
                    }
                    s
                })
                .collect();
            let fks: Vec<String> = t
                .foreign_keys
                .iter()
                .map(|f| format!("{} → {}", f.columns.join(", "), f.ref_table))
                .collect();
            let id = t.id();
            let mut line = match names.get(&id) {
                Some(term) => format!("- {id} (término: {term}): {}", cols.join(", ")),
                None => format!("- {id}: {}", cols.join(", ")),
            };
            if !fks.is_empty() {
                line.push_str(&format!("; FK {}", fks.join("; ")));
            }
            if let Some(c) = &t.comment {
                line.push_str(&format!(" ({c})"));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Da a cada término el nombre que el enlace (Linkar) le puso a su tabla,
/// si el modelo eligió otro: cambia su `id` y los `ref` que apuntan a él.
/// No lo cambia si ya hay otro término con ese nombre. Devuelve lo que hizo
/// y lo que no pudo hacer.
pub fn link_names(terms: &mut [Value], names: &BTreeMap<String, String>) -> Vec<String> {
    let mut notes = Vec::new();
    let mut renames: Vec<(String, String)> = Vec::new();
    for i in 0..terms.len() {
        let Some(table) = terms[i].get("table").and_then(Value::as_str) else {
            continue;
        };
        let Some(want) = names.get(table) else {
            continue;
        };
        let Some(id) = terms[i]
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        if &id == want {
            continue;
        }
        let taken = terms
            .iter()
            .any(|t| t.get("id").and_then(Value::as_str) == Some(want.as_str()));
        if taken {
            notes.push(format!(
                "{id}: el enlace llama {want} a la tabla {table}, pero ya hay otro término {want}"
            ));
            continue;
        }
        notes.push(format!("{id} → {want} (el nombre del enlace de {table})"));
        terms[i]["id"] = Value::String(want.clone());
        renames.push((id, want.clone()));
    }
    for term in terms.iter_mut() {
        let Some(attrs) = term.get_mut("attributes").and_then(Value::as_array_mut) else {
            continue;
        };
        for a in attrs {
            let Some(r) = a.get("ref").and_then(Value::as_str) else {
                continue;
            };
            if let Some((_, to)) = renames.iter().find(|(from, _)| from == r) {
                a["ref"] = Value::String(to.clone());
            }
        }
    }
    notes
}

/// Pone el atributo `id` (string, obligatorio) el primero en los términos
/// que no lo tienen. Si el término sale de una tabla con clave primaria de
/// una columna, el `id` sale de esa columna; con una compuesta, la
/// migración lo rellena con la clave unida (como `_key`).
pub fn add_ids(terms: &mut [Value], tables: &[myfactory_dbschema::Table]) {
    for term in terms.iter_mut() {
        let Some(obj) = term.as_object_mut() else {
            continue;
        };
        let column = obj
            .get("table")
            .and_then(Value::as_str)
            .and_then(|id| tables.iter().find(|t| t.id() == id))
            .and_then(|t| match t.primary_key.as_slice() {
                [one] => Some(one.clone()),
                _ => None,
            });
        let attrs = obj
            .entry("attributes")
            .or_insert_with(|| Value::Array(Vec::new()));
        let Some(attrs) = attrs.as_array_mut() else {
            continue;
        };
        let id = myfactory_rules::ID_ATTRIBUTE;
        if attrs
            .iter()
            .any(|a| a.get("id").and_then(Value::as_str) == Some(id))
        {
            continue;
        }
        let attr = serde_json::to_value(myfactory_rules::Attribute::id(column))
            .expect("un atributo es JSON");
        attrs.insert(0, attr);
    }
}

/// Quita lo que el modelo puso y no está en las tablas del módulo (una tabla
/// de otro, una columna que no existe) y dice qué tablas quedaron sin
/// término: `{"total", "with_term", "missing", "dropped"}`.
pub fn check_tables(set: &mut RuleSet, tables: &[myfactory_dbschema::Table]) -> Value {
    let mut dropped = Vec::new();
    if let Some(voc) = &mut set.vocabulary {
        for term in &mut voc.terms {
            let table = term
                .table
                .as_deref()
                .and_then(|id| tables.iter().find(|t| t.id() == id));
            match table {
                Some(t) => {
                    for a in &mut term.attributes {
                        if let Some(c) = &a.column
                            && t.column(c).is_none()
                        {
                            dropped.push(format!(
                                "{}.{}: columna {c} no está en {}",
                                term.id,
                                a.id,
                                t.id()
                            ));
                            a.column = None;
                        }
                    }
                }
                None => {
                    if let Some(id) = term.table.take() {
                        dropped.push(format!("{}: la tabla {id} no es de este módulo", term.id));
                    }
                    for a in &mut term.attributes {
                        a.column = None;
                    }
                }
            }
        }
    }
    let with: std::collections::BTreeSet<String> = set
        .vocabulary
        .iter()
        .flat_map(|v| &v.terms)
        .filter_map(|t| t.table.clone())
        .collect();
    let missing: Vec<String> = tables
        .iter()
        .map(|t| t.id())
        .filter(|id| !with.contains(id))
        .collect();
    json!({
        "total": tables.len(),
        "with_term": tables.len() - missing.len(),
        "missing": missing,
        "dropped": dropped,
    })
}

pub struct Outcome {
    pub set: RuleSet,
    pub report: Value,
}

pub const SYSTEM: &str = r#"Eres el analista de una fábrica de software. Lees hechos sacados del AST de un código legacy (o, en un módulo nuevo, el plan que escribió una persona) y escribes las reglas de negocio que ese código implementa (o que el plan pide), en un formato genérico (rules/v1) que no depende de ningún lenguaje ni framework. Con esas reglas se escribirá el código nuevo desde cero, así que importa QUÉ hace el sistema, no CÓMO lo hace el legacy.

Reglas del formato:
- Nunca copies código: ni en enunciados, ni en descripciones, ni en nombres. No nombres frameworks, librerías ni piezas técnicas (Controller, Repository, Service, Model, Request, DTO, middleware).
- Ids: términos y atributos en snake_case y en inglés (order, min_order_amount); operaciones en PascalCase y en inglés (ConfirmOrder); errores en SCREAMING_SNAKE_CASE (ORDER_BELOW_MINIMUM); reglas R-001; decisiones D-001.
- Los textos para personas (name, statement, description, label) van en español y en lenguaje natural.
- Tipos: string, integer, decimal (importes), boolean, date, datetime, enum (con "values" en snake_case), ref (con "ref": el id del término; "many": true si es una lista).
- Expresiones (condition, value y celdas de las decisiones) en FEEL acotado: = != < <= > >=, + - * /, and, or, not(...), x in ["a", "b"], x in [1..10], x between a and b, literales ("texto", 12.5, true, null, @"2024-01-31") y solo las funciones date, time, duration, today, now, count, sum, min, max, mean, abs, floor, ceiling y decimal. Los identificadores son rutas del vocabulario (order.total, order.customer.tier). Nada de ==, &&, ||, llamadas a métodos ni variables del código.
- trace: cada elemento apunta a los hechos de los que sale: {"file": ..., "line": ..., "fact": ...}, copiados tal cual del hecho (el id va entre corchetes al principio de cada hecho).
- confidence: "high" si los hechos lo dicen claramente; "medium" o "low" si lo deduces. status: "extracted" solo con confidence "high"; si no, "needs_review".
- Ignora lo técnico: logs, caché, utilidades, configuración, scripts, migraciones y tests.
- Si un hecho no basta para entender qué hace el código (una condición que llama a una función, un valor que no se ve), puedes pedir el código antes de responder: responde solo {"read": [{"file": "<fichero del hecho>", "from": 80, "to": 130}]} (como mucho 3 trozos de 150 líneas). Recibirás esas líneas y repetirás la petición. Pídelo solo cuando haga falta.
- Para saber dónde está algo (una función que se llama en una condición, una clase, una ruta) o qué operaciones tienen otros módulos del proyecto, busca antes en el grafo del código, que es más barato que leer: responde solo {"search": ["confirmOrder", "/orders"]} (hasta 5 términos; puedes juntarlo con "read"). Recibirás fichero:línea de cada coincidencia y quién la importa; después lee solo las líneas que necesites.
- Responde solo con un objeto JSON, sin texto alrededor ni bloques de código."#;

// ---------------------------------------------------------------------------
// Hechos en una línea

/// Rutas que no describen el negocio: no se mandan al modelo.
pub(crate) fn is_noise(path: &str) -> bool {
    const NOISE: &[&str] = &[
        "/scripts/",
        "/script/",
        "/migrations/",
        "/migration/",
        "/seeders/",
        "/seeds/",
        "/factories/",
        "/fixtures/",
        "/tests/",
        "/test/",
        "/__tests__/",
        "/e2e/",
        "/mocks/",
        "/stubs/",
        "/vendor/",
        "/dist/",
        "/build/",
    ];
    let p = format!("/{path}");
    NOISE.iter().any(|n| p.contains(n))
}

/// Un hecho en una línea, con su id, fichero, línea y ámbito.
pub fn line(f: &Fact) -> String {
    let mut s = format!("[{}] {}:{}", f.id, f.file, f.line);
    if !f.scope.is_empty() {
        s.push_str(&format!(" ({})", f.scope));
    }
    s.push(' ');
    let fields = |fs: &[crate::analysis::facts::Field]| {
        fs.iter()
            .map(|f| {
                let mut x = f.name.clone();
                if f.optional {
                    x.push('?');
                }
                if !f.type_hint.is_empty() {
                    x.push_str(&format!(": {}", f.type_hint));
                }
                x
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    match &f.data {
        FactData::Type {
            name,
            source,
            extends,
            table,
            fields: fs,
        } => {
            s.push_str(&format!("type {source} {name}"));
            if !extends.is_empty() {
                s.push_str(&format!(" extends {extends}"));
            }
            if !table.is_empty() {
                s.push_str(&format!(" table {table}"));
            }
            s.push_str(&format!(" {{ {} }}", fields(fs)));
        }
        FactData::Operation {
            name,
            params,
            returns,
            exported,
            http,
            io,
        } => {
            match http {
                Some(h) => s.push_str(&format!("endpoint {} {}", h.method.to_uppercase(), h.route)),
                None => {
                    s.push_str(&format!("function {name}({})", fields(params)));
                    if !returns.is_empty() {
                        s.push_str(&format!(": {returns}"));
                    }
                    if !exported {
                        s.push_str(" [privada]");
                    }
                }
            }
            if let Some(io) = io.as_ref().filter(|io| !io.is_empty()) {
                s.push_str(&format!(" [{}]", crate::analysis::facts::io_summary(io)));
            }
        }
        FactData::Branch {
            condition,
            outcome,
            detail,
        } => {
            s.push_str(&format!("if {condition} → {outcome} {detail}"));
        }
        FactData::Validation {
            target,
            rules,
            library,
        } => {
            s.push_str(&format!(
                "validate {target}: {} ({library})",
                rules.join("; ")
            ));
        }
        FactData::Constant {
            name,
            source,
            values,
        } => {
            let vs: Vec<String> = values
                .iter()
                .map(|v| {
                    if v.value.is_empty() {
                        v.name.clone()
                    } else {
                        format!("{} = {}", v.name, v.value)
                    }
                })
                .collect();
            s.push_str(&format!("{source} {name}: {}", vs.join(", ")));
        }
        FactData::DataAccess {
            entity,
            operation,
            via,
        } => {
            s.push_str(&format!("{operation} {entity} ({via})"));
        }
        FactData::ExternalCall {
            target,
            method,
            via,
        } => {
            s.push_str(&format!("call {via} {method} {target}"));
        }
        FactData::Config {
            name,
            source,
            via,
            file_path,
            ..
        } => {
            s.push_str(&format!("config {source} {name} {file_path} ({via})"));
        }
    }
    s
}

/// Parte las líneas en trozos de hasta `max` caracteres.
pub fn chunks(lines: &[String], max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for l in lines {
        if !cur.is_empty() && cur.len() + l.len() + 1 > max {
            out.push(std::mem::take(&mut cur));
        }
        cur.push_str(l);
        cur.push('\n');
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// El objeto JSON de una respuesta (admite bloques ``` y texto alrededor).
pub fn parse_json(text: &str) -> Result<Value, String> {
    let start = text
        .find('{')
        .ok_or("la respuesta no tiene un objeto JSON")?;
    let end = text
        .rfind('}')
        .ok_or("la respuesta no tiene un objeto JSON")?;
    if end < start {
        return Err("la respuesta no tiene un objeto JSON".into());
    }
    serde_json::from_str(&text[start..=end]).map_err(|e| format!("JSON no válido: {e}"))
}

/// Pregunta y lee el JSON. Si el modelo pide código (`{"read": [...]}`),
/// se lo da y repite la pregunta, como mucho [`MAX_READ_ROUNDS`] veces.
async fn ask_json(
    ask: &mut dyn Ask,
    prompt: String,
    schema: Option<&Value>,
) -> Result<Value, CallError> {
    let mut current = prompt.clone();
    for round in 0..=MAX_READ_ROUNDS {
        let v = ask_json_once(ask, current, schema).await?;
        // Solo `read` y/o `search`: pide código o búsquedas antes de responder.
        let only_requests = v
            .as_object()
            .is_some_and(|o| !o.is_empty() && o.keys().all(|k| k == "read" || k == "search"));
        let (reads, searches): (Vec<Value>, Vec<Value>) =
            if only_requests && round < MAX_READ_ROUNDS {
                (array(&v, "read"), array(&v, "search"))
            } else {
                (Vec::new(), Vec::new())
            };
        if reads.is_empty() && searches.is_empty() {
            return Ok(v);
        }
        let mut found = String::new();
        for q in searches.iter().filter_map(Value::as_str).take(MAX_SEARCHES) {
            match ask.search(q).await {
                Ok(text) => found.push_str(&format!("--- buscar `{q}`\n{text}")),
                Err(e) => found.push_str(&format!("--- buscar `{q}`: {e}\n")),
            }
        }
        let mut code = String::new();
        for r in reads.iter().take(MAX_READS) {
            let file = r["file"].as_str().unwrap_or_default();
            let from = r["from"].as_u64().unwrap_or(1).max(1) as u32;
            let to = (r["to"].as_u64().unwrap_or(u64::from(from) + 50) as u32)
                .clamp(from, from + MAX_READ_LINES - 1);
            match ask.read_code(file, from, to).await {
                Ok(text) => code.push_str(&format!("--- {file}:{from}-{to}\n{text}")),
                Err(e) => code.push_str(&format!("--- {file}: no se puede leer: {e}\n")),
            }
        }
        let found = if found.is_empty() {
            String::new()
        } else {
            format!("\n\n<busqueda>\n{found}</busqueda>")
        };
        let code = if code.is_empty() {
            String::new()
        } else {
            format!("\n\n<codigo>\n{code}</codigo>")
        };
        current = format!(
            "{prompt}{found}{code}\n\nYa tienes lo que pediste. Responde ahora con el formato pedido; pide más solo si es imprescindible."
        );
    }
    unreachable!("la última ronda siempre devuelve")
}

/// Pregunta y lee el JSON. Si no se puede leer, lo pide otra vez una vez.
async fn ask_json_once(
    ask: &mut dyn Ask,
    prompt: String,
    schema: Option<&Value>,
) -> Result<Value, CallError> {
    let text = ask.ask(SYSTEM, prompt.clone(), schema).await?;
    match parse_json(&text) {
        Ok(v) => Ok(v),
        Err(e) => {
            let again = format!(
                "{prompt}\n\nTu respuesta anterior no se pudo leer ({e}). Responde solo con el objeto JSON."
            );
            let text = ask.ask(SYSTEM, again, schema).await?;
            parse_json(&text)
                .map_err(|e| CallError::Other(anyhow::anyhow!("el modelo no devolvió JSON: {e}")))
        }
    }
}

/// Pregunta por cada trozo. Los trozos no dependen unos de otros: con
/// [`Ask::parallel`] > 1 se reparten en carriles (el trozo `i` va al carril
/// `i % carriles`) que preguntan a la vez, cada uno con su [`Ask::fork`]. Las
/// respuestas vuelven en el orden de los trozos. Si una falla, se cortan las
/// demás.
async fn ask_chunks(
    ask: &mut dyn Ask,
    lines: &[String],
    prompt: &(dyn Fn(&str, usize, usize) -> String + Sync),
    schema: Option<&Value>,
) -> Result<Vec<Value>, CallError> {
    let chunks = chunks(lines, MAX_CHUNK_CHARS);
    let total = chunks.len();
    let lanes = ask.parallel().clamp(1, total.max(1));
    let mut forks: Vec<Box<dyn Ask>> = (1..lanes).filter_map(|_| ask.fork()).collect();
    if forks.is_empty() {
        let mut out = Vec::new();
        for (i, chunk) in chunks.into_iter().enumerate() {
            out.extend(ask_chunk(ask, chunk, i + 1, total, prompt, schema).await?);
        }
        return Ok(out);
    }
    let lanes = forks.len() + 1;
    let mut groups: Vec<Vec<(usize, String)>> = vec![Vec::new(); lanes];
    for (i, chunk) in chunks.into_iter().enumerate() {
        groups[i % lanes].push((i, chunk));
    }
    let mut askers: Vec<&mut dyn Ask> = Vec::with_capacity(lanes);
    askers.push(ask);
    askers.extend(forks.iter_mut().map(|f| f.as_mut() as &mut dyn Ask));
    let runs = askers.into_iter().zip(groups).map(|(a, group)| async move {
        let mut out = Vec::new();
        for (i, chunk) in group {
            out.push((i, ask_chunk(a, chunk, i + 1, total, prompt, schema).await?));
        }
        Ok::<_, CallError>(out)
    });
    let mut all: Vec<(usize, Vec<Value>)> = futures_util::future::try_join_all(runs)
        .await?
        .into_iter()
        .flatten()
        .collect();
    all.sort_by_key(|(i, _)| *i);
    Ok(all.into_iter().flat_map(|(_, v)| v).collect())
}

/// Pregunta por un trozo. Si la respuesta es demasiado larga, lo parte en
/// dos (hasta tres veces) y pregunta por cada mitad.
async fn ask_chunk(
    ask: &mut dyn Ask,
    chunk: String,
    n: usize,
    total: usize,
    prompt: &(dyn Fn(&str, usize, usize) -> String + Sync),
    schema: Option<&Value>,
) -> Result<Vec<Value>, CallError> {
    let mut pending: Vec<(String, u8)> = vec![(chunk, 0)];
    let mut out = Vec::new();
    while let Some((chunk, splits)) = pending.pop() {
        match ask_json(ask, prompt(&chunk, n, total), schema).await {
            Ok(v) => out.push(v),
            Err(CallError::TooLong) if splits < 3 => {
                let ls: Vec<String> = chunk.lines().map(str::to_owned).collect();
                if ls.len() < 2 {
                    return Err(CallError::Other(anyhow::anyhow!(
                        "un solo hecho da una respuesta demasiado larga"
                    )));
                }
                let (a, b) = ls.split_at(ls.len() / 2);
                pending.push((b.join("\n") + "\n", splits + 1));
                pending.push((a.join("\n") + "\n", splits + 1));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Resúmenes para dar contexto entre pasos

pub fn vocabulary_summary(terms: &[Value]) -> String {
    terms
        .iter()
        .map(|t| {
            let attrs: Vec<String> = t["attributes"]
                .as_array()
                .map(|a| a.as_slice())
                .unwrap_or_default()
                .iter()
                .map(|a| {
                    let ty = a["type"].as_str().unwrap_or("?");
                    let many = a["many"].as_bool() == Some(true);
                    let detail = match ty {
                        "ref" => format!("→ {}", a["ref"].as_str().unwrap_or("?")),
                        "enum" => format!(
                            "enum[{}]",
                            a["values"]
                                .as_array()
                                .map(|v| v
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join("|"))
                                .unwrap_or_default()
                        ),
                        t => t.to_owned(),
                    };
                    format!(
                        "{} {}{detail}",
                        a["id"].as_str().unwrap_or("?"),
                        if many { "lista " } else { "" }
                    )
                })
                .collect();
            format!(
                "- {} ({}): {}",
                t["id"].as_str().unwrap_or("?"),
                t["name"].as_str().unwrap_or(""),
                attrs.join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Cómo se escribe un flujo, para el agente.
const FLOW_STEPS: &str = r#"Escribe el flujo de cada operación: los pasos que hace, en orden, para generar su código sin programar. Las expresiones son FEEL sobre variables: `input` (los campos de input) y las que crean los pasos con `as`. Pasos ("step"):
- load: {"step": "load", "as": "order", "term": "order", "key": "input.order_id", "error": "ORDER_NOT_FOUND"}. Busca por clave (`key`, texto), por atributos (`where`: {"email": "input.email"}) o, sin ninguno, la única entidad (configuración: `settings`). Con `error`, si no la encuentra termina con él; sin `error`, la variable queda nula.
- list: {"step": "list", "as": "users", "term": "user", "where": {"is_active": "true"}} (where opcional).
- create: {"step": "create", "as": "user", "term": "user", "values": {"email": "input.email"}}. Si el término tiene `id` y no lo das, se genera.
- check: {"step": "check", "rule": "R-002", "error": "ORDER_BELOW_MINIMUM"}: comprueba una regla con condición (obligation, prohibition, permission); si no se cumple, termina con el error. Los términos de la regla son las variables que se llaman igual (o di cuáles en "with": {"user": "target"}).
- fail: {"step": "fail", "when": "existing != null", "error": "EMAIL_ALREADY_REGISTERED"}: termina con el error si se cumple.
- derive: {"step": "derive", "rule": "R-001"}: calcula el atributo de una regla derivation.
- decide: {"step": "decide", "decision": "D-001", "as": "discount"}: sus salidas quedan como atributos (`discount.discount_rate`).
- set: {"step": "set", "target": "order.status", "value": "\"confirmed\""}: un atributo de una variable (un nivel). Un ref se da con una variable entera ("value": "customer").
- append: {"step": "append", "target": "order.lines", "value": "line"}: añade un elemento a un atributo que es una lista (una variable entera si es una lista de ref, por ejemplo una creada con `create`).
- save / delete: {"step": "save", "var": "order"}: con la clave `key` (por defecto, su atributo `id`).
- call: {"step": "call", "name": "hash_password", "description": "Calcula el hash de input.password y lo deja en user.password_hash.", "errors": ["..."]}: solo para lo que no se dice con reglas ni con los pasos anteriores (cifrar o verificar contraseñas, firmar o leer tokens, generar códigos o secretos, enviar correos, saber quién llama, otros sistemas). Lo escribirá un programador: describe qué lee y qué deja en las variables. Si produce valores nuevos (un token, un código), dales una variable: "as": "tokens", "outputs": [{"id": "access_token", "type": "string", "required": true}], y úsalos después como `tokens.access_token`. Usa `call` lo menos posible y solo con estos campos.
- return: {"step": "return", "values": {"order": "order"}}: siempre el último. Cada campo de output toma la expresión de values o, si no está, la variable que se llama igual. Un ref de output se da con una variable; una lista de ref, con la de un `list`.
Los errores son ids de `errors` de la operación; si necesitas otro (por ejemplo, un X_NOT_FOUND), añádelo en new_errors con su descripción. Usa las reglas y decisiones de la operación donde el legacy las aplica, sin inventar condiciones que no estén en las reglas (para eso, `fail` con una condición del vocabulario)."#;

/// Respuesta del paso de flujos.
const FLOW_FORMAT: &str = r#"Formato: {"flows": [{"operation": "ConfirmOrder", "new_errors": [{"id": "ORDER_NOT_FOUND", "description": "..."}], "flow": [{"step": "load", "as": "order", "term": "order", "key": "input.order_id", "error": "ORDER_NOT_FOUND"}, {"step": "load", "as": "settings", "term": "settings"}, {"step": "check", "rule": "R-002", "error": "ORDER_BELOW_MINIMUM"}, {"step": "set", "target": "order.status", "value": "\"confirmed\""}, {"step": "save", "var": "order", "key": "input.order_id"}, {"step": "return"}]}]}"#;

/// Reglas para el paso de flujos: id, tipo, condición o cálculo y enunciado.
pub fn rules_summary(rules: &[Value]) -> String {
    if rules.is_empty() {
        return "(ninguna)".into();
    }
    rules
        .iter()
        .map(|r| {
            let what = match (
                r["condition"].as_str(),
                r["target"].as_str(),
                r["value"].as_str(),
            ) {
                (Some(c), _, _) => format!(" `{c}`"),
                (_, Some(t), Some(v)) => format!(" `{t} = {v}`"),
                _ => String::new(),
            };
            format!(
                "- {} ({}){what}: {}",
                id_of(r),
                r["kind"].as_str().unwrap_or("?"),
                r["statement"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decisiones para el paso de flujos: entradas y salidas.
pub fn decisions_summary(decisions: &[Value]) -> String {
    if decisions.is_empty() {
        return "(ninguna)".into();
    }
    decisions
        .iter()
        .map(|d| {
            let inputs: Vec<String> = array(d, "inputs")
                .iter()
                .map(|i| {
                    format!(
                        "{} = {}",
                        i["id"].as_str().unwrap_or("?"),
                        i["expression"].as_str().unwrap_or("?")
                    )
                })
                .collect();
            let outputs: Vec<String> = array(d, "outputs")
                .iter()
                .map(|o| {
                    format!(
                        "{} ({})",
                        o["id"].as_str().unwrap_or("?"),
                        o["type"].as_str().unwrap_or("?")
                    )
                })
                .collect();
            format!(
                "- {} ({}): {}. Entradas: {}. Salidas: {}.",
                id_of(d),
                d["hit_policy"].as_str().unwrap_or("?"),
                d["name"].as_str().unwrap_or(""),
                inputs.join(", "),
                outputs.join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Pone el flujo de cada operación y sus errores nuevos.
pub fn merge_flows(ops: &mut [Value], parts: &[Value]) {
    for item in parts.iter().flat_map(|p| array(p, "flows")) {
        let Some(id) = item["operation"].as_str() else {
            continue;
        };
        let Some(op) = ops.iter_mut().find(|o| o["id"] == id) else {
            continue;
        };
        let Some(flow) = item["flow"].as_array().filter(|f| !f.is_empty()) else {
            continue;
        };
        op["flow"] = Value::Array(flow.clone());
        for e in array(&item, "new_errors") {
            let Some(eid) = e["id"].as_str() else {
                continue;
            };
            let errors = match op.get_mut("errors").and_then(Value::as_array_mut) {
                Some(list) => list,
                None => {
                    op["errors"] = json!([]);
                    op["errors"].as_array_mut().expect("recién creado")
                }
            };
            if !errors.iter().any(|x| x["id"] == eid) {
                errors.push(json!({
                    "id": eid,
                    "description": e["description"].as_str().unwrap_or(eid),
                    "rules": []
                }));
            }
        }
    }
}

/// Lo que sale de un plan no tiene origen en `legacy/`: lo escribió una
/// persona (`edited`, sin `trace`).
pub fn planned(files: &mut Files) {
    for (file, v) in files.iter_mut() {
        let Some(list) = list_key(file).and_then(|k| list_mut(v, k)) else {
            continue;
        };
        for el in list.iter_mut().filter_map(Value::as_object_mut) {
            el.insert("trace".into(), json!([]));
            el.insert("status".into(), json!("edited"));
        }
    }
}

/// Campos de cada tipo de paso de un flujo.
fn step_fields(step: &str) -> Option<&'static [&'static str]> {
    Some(match step {
        "load" => &["step", "as", "term", "key", "where", "error"],
        "list" => &["step", "as", "term", "where"],
        "create" => &["step", "as", "term", "values"],
        "check" => &["step", "rule", "with", "error"],
        "fail" => &["step", "when", "error"],
        "derive" => &["step", "rule", "with"],
        "decide" => &["step", "decision", "as", "with", "error"],
        "set" | "append" => &["step", "target", "value"],
        "save" | "delete" => &["step", "var", "key"],
        "call" => &["step", "name", "description", "errors", "as", "outputs"],
        "return" => &["step", "values"],
        _ => return None,
    })
}

/// Arregla lo que el modelo escribe de más en un flujo, para que un campo
/// suelto no impida leer el fichero entero: quita los campos que no son de
/// su paso y pasa a texto las expresiones que vienen como número o booleano.
/// Con un tipo de paso que no existe, quita el flujo (la operación queda
/// para el programador).
pub fn normalize_flow(op: &mut Value) {
    let Some(flow) = op.get_mut("flow").and_then(Value::as_array_mut) else {
        return;
    };
    let mut broken = false;
    for st in flow.iter_mut() {
        let Some(obj) = st.as_object_mut() else {
            broken = true;
            break;
        };
        let Some(fields) = obj
            .get("step")
            .and_then(Value::as_str)
            .and_then(step_fields)
        else {
            broken = true;
            break;
        };
        obj.retain(|k, _| fields.contains(&k.as_str()));
        let text = |v: &mut Value| {
            if v.is_number() || v.is_boolean() {
                *v = Value::String(v.to_string());
            }
        };
        for k in ["key", "when", "value"] {
            if let Some(v) = obj.get_mut(k) {
                text(v);
            }
        }
        for k in ["where", "values", "with"] {
            if let Some(m) = obj.get_mut(k).and_then(Value::as_object_mut) {
                m.values_mut().for_each(text);
            }
        }
    }
    if broken && let Some(o) = op.as_object_mut() {
        o.remove("flow");
    }
}

/// Quita el flujo de las operaciones cuyos únicos errores son de su flujo:
/// sin flujo, la operación vale (la escribirá el programador). Devuelve lo
/// quitado, como `discard`.
fn drop_broken_flows(
    files: &mut Files,
    errors: &BTreeMap<(String, usize), Vec<String>>,
) -> Vec<(String, String, Vec<String>)> {
    let mut out = Vec::new();
    let file = myfactory_rules::OPERATIONS;
    let Some(list) = files.get_mut(file).and_then(|v| list_mut(v, "operations")) else {
        return out;
    };
    for ((f, idx), msgs) in errors {
        if f != file || *idx >= list.len() {
            continue;
        }
        let only_flow = msgs
            .iter()
            .all(|m| m.starts_with(&format!("operations[{idx}].flow")));
        if only_flow
            && let Some(op) = list[*idx].as_object_mut()
            && op.remove("flow").is_some()
        {
            out.push((
                file.to_owned(),
                format!(
                    "{} (su flujo)",
                    op.get("id").and_then(Value::as_str).unwrap_or("?")
                ),
                msgs.clone(),
            ));
        }
    }
    out
}

pub fn operations_summary(ops: &[Value]) -> String {
    if ops.is_empty() {
        return "(ninguna: este módulo no expone operaciones; deja applies_to vacío)".into();
    }
    ops.iter()
        .map(|o| {
            let errors: Vec<&str> = o["errors"]
                .as_array()
                .map(|a| a.iter().filter_map(|e| e["id"].as_str()).collect())
                .unwrap_or_default();
            let mut s = format!(
                "- {} ({}): {}",
                o["id"].as_str().unwrap_or("?"),
                o["kind"].as_str().unwrap_or("?"),
                o["description"].as_str().unwrap_or("")
            );
            if !errors.is_empty() {
                s.push_str(&format!(" Errores: {}.", errors.join(", ")));
            }
            s
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// Unir trozos

/// La lista `key` de un objeto, para cambiarla. A diferencia de
/// `v[key].as_array_mut()`, no crea el campo (con `null`) si no existe.
fn list_mut<'v>(v: &'v mut Value, key: &str) -> Option<&'v mut Vec<Value>> {
    v.get_mut(key)?.as_array_mut()
}

fn array(v: &Value, key: &str) -> Vec<Value> {
    v[key].as_array().cloned().unwrap_or_default()
}

fn id_of(v: &Value) -> String {
    v["id"].as_str().unwrap_or_default().to_owned()
}

/// Une términos: los repetidos suman los atributos y el origen que faltan.
pub fn merge_terms(parts: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for t in parts.iter().flat_map(|p| array(p, "terms")) {
        match out.iter_mut().find(|x| id_of(x) == id_of(&t)) {
            None => out.push(t),
            Some(existing) => {
                for key in ["attributes", "trace"] {
                    let mut list = array(existing, key);
                    for item in array(&t, key) {
                        let dup = list.iter().any(|x| {
                            if key == "attributes" {
                                id_of(x) == id_of(&item)
                            } else {
                                *x == item
                            }
                        });
                        if !dup {
                            list.push(item);
                        }
                    }
                    existing[key] = Value::Array(list);
                }
            }
        }
    }
    out
}

/// Une la lista `key` de los trozos: si un id se repite, se queda el primero.
pub fn merge_by_id(parts: &[Value], key: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for o in parts.iter().flat_map(|p| array(p, key)) {
        if !out.iter().any(|x| id_of(x) == id_of(&o)) {
            out.push(o);
        }
    }
    out
}

/// Une operaciones: si un id se repite, se queda la primera.
pub fn merge_operations(parts: &[Value]) -> Vec<Value> {
    merge_by_id(parts, "operations")
}

/// Primera línea de origen de un elemento, para ordenar.
fn first_trace(v: &Value) -> (String, u64) {
    let t = &v["trace"][0];
    (
        t["file"].as_str().unwrap_or("~").to_owned(),
        t["line"].as_u64().unwrap_or(0),
    )
}

/// Une reglas y decisiones de todos los trozos, las ordena por origen y las
/// renumera (R-001, D-001...). Devuelve también los enlaces error → regla
/// con los ids nuevos.
/// Qué regla produce un error de una operación: (operación, error, regla).
pub type ErrorLink = (String, String, String);

pub fn merge_rules(parts: &[Value]) -> (Vec<Value>, Vec<Value>, Vec<ErrorLink>) {
    // (elemento, nº de trozo) para traducir los ids de cada trozo.
    let mut rules: Vec<(Value, usize)> = Vec::new();
    let mut decisions: Vec<(Value, usize)> = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        rules.extend(array(p, "rules").into_iter().map(|r| (r, i)));
        decisions.extend(array(p, "decisions").into_iter().map(|d| (d, i)));
    }
    rules.sort_by_key(|(r, _)| first_trace(r));
    decisions.sort_by_key(|(d, _)| first_trace(d));
    let mut rule_ids: BTreeMap<(usize, String), String> = BTreeMap::new();
    for (n, (r, chunk)) in rules.iter_mut().enumerate() {
        let new = format!("R-{:03}", n + 1);
        rule_ids.insert((*chunk, id_of(r)), new.clone());
        r["id"] = Value::String(new);
    }
    for (n, (d, _)) in decisions.iter_mut().enumerate() {
        d["id"] = Value::String(format!("D-{:03}", n + 1));
    }
    let mut links = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        for l in array(p, "error_links") {
            let (Some(op), Some(err), Some(rule)) = (
                l["operation"].as_str(),
                l["error"].as_str(),
                l["rule"].as_str(),
            ) else {
                continue;
            };
            if let Some(new) = rule_ids.get(&(i, rule.to_owned())) {
                links.push((op.to_owned(), err.to_owned(), new.clone()));
            }
        }
    }
    (
        rules.into_iter().map(|(r, _)| r).collect(),
        decisions.into_iter().map(|(d, _)| d).collect(),
        links,
    )
}

/// Rellena en cada operación sus reglas y decisiones (las que dicen
/// aplicarse en ella) y las reglas de sus errores.
pub fn link_operations(
    ops: &mut [Value],
    rules: &[Value],
    decisions: &[Value],
    links: &[ErrorLink],
) {
    for op in ops.iter_mut() {
        let id = id_of(op);
        let applies = |v: &Value| {
            v["applies_to"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(&id)))
        };
        op["rules"] = Value::Array(
            rules
                .iter()
                .filter(|r| applies(r))
                .map(|r| r["id"].clone())
                .collect(),
        );
        op["decisions"] = Value::Array(
            decisions
                .iter()
                .filter(|d| applies(d))
                .map(|d| d["id"].clone())
                .collect(),
        );
        if let Some(errors) = list_mut(op, "errors") {
            for e in errors.iter_mut() {
                let eid = id_of(e);
                let rs: Vec<Value> = links
                    .iter()
                    .filter(|(o, er, _)| *o == id && *er == eid)
                    .map(|(_, _, r)| Value::String(r.clone()))
                    .collect();
                e["rules"] = Value::Array(rs);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Ficheros como JSON, para corregir y descartar elementos

/// `vocabulary.json` → `terms`, etc.
fn list_key(file: &str) -> Option<&'static str> {
    Some(match file {
        myfactory_rules::VOCABULARY => "terms",
        myfactory_rules::RULES => "rules",
        myfactory_rules::DECISIONS => "decisions",
        myfactory_rules::OPERATIONS => "operations",
        myfactory_rules::SCREENS => "screens",
        _ => return None,
    })
}

pub type Files = BTreeMap<String, Value>;

fn to_ruleset(files: &Files) -> (RuleSet, Vec<myfactory_rules::Issue>) {
    let text: BTreeMap<String, String> = files
        .iter()
        .map(|(k, v)| (k.clone(), v.to_string()))
        .collect();
    RuleSet::parse(&text)
}

fn validate(files: &Files) -> myfactory_rules::Report {
    let (set, mut issues) = to_ruleset(files);
    let opts = Options {
        forbidden_words: FORBIDDEN_WORDS.iter().map(|s| (*s).to_owned()).collect(),
    };
    // Si un fichero no se puede leer, los tipos darían problemas falsos (lo
    // que falta en el conjunto): se miran cuando se pueda.
    let readable = issues.is_empty();
    let mut report = myfactory_rules::validate(&set, &opts);
    issues.append(&mut report.issues);
    // Los tipos (los necesita el generador de código), en la misma ronda que
    // el validador: sus problemas vuelven al modelo igual que los demás. Se
    // dejan fuera los de elementos que ya tienen errores, o que citan uno que
    // los tiene: salen de esos errores y se van con ellos.
    if readable {
        let broken = broken_elements(files, &issues);
        issues.extend(
            myfactory_ir::type_issues("module", &set)
                .into_iter()
                .filter(|i| !caused_by(i, &broken)),
        );
    }
    myfactory_rules::Report { issues }
}

/// Elementos con errores: (fichero, índice) e id.
fn broken_elements(
    files: &Files,
    issues: &[myfactory_rules::Issue],
) -> (BTreeSet<(String, usize)>, BTreeSet<String>) {
    let mut at = BTreeSet::new();
    let mut ids = BTreeSet::new();
    for i in issues
        .iter()
        .filter(|i| i.severity == myfactory_rules::Severity::Error)
    {
        let Some(idx) = element_index(&i.file, &i.path) else {
            continue;
        };
        if let Some(id) = list_key(&i.file)
            .and_then(|k| files.get(&i.file).and_then(|v| v[k].get(idx)))
            .and_then(|el| el["id"].as_str())
        {
            ids.insert(id.to_owned());
        }
        at.insert((i.file.clone(), idx));
    }
    (at, ids)
}

/// Si un problema de tipos sale de un elemento con errores.
fn caused_by(
    issue: &myfactory_rules::Issue,
    (at, ids): &(BTreeSet<(String, usize)>, BTreeSet<String>),
) -> bool {
    element_index(&issue.file, &issue.path).is_some_and(|i| at.contains(&(issue.file.clone(), i)))
        || ids
            .iter()
            .any(|id| issue.message.contains(&format!("`{id}`")))
}

/// Índice del elemento de un problema: `rules[3].condition` → 3.
fn element_index(file: &str, path: &str) -> Option<usize> {
    let key = list_key(file)?;
    let rest = path.strip_prefix(key)?.strip_prefix('[')?;
    rest[..rest.find(']')?].parse().ok()
}

/// Errores agrupados por elemento: (fichero, índice) → mensajes.
fn errors_by_element(report: &myfactory_rules::Report) -> BTreeMap<(String, usize), Vec<String>> {
    let mut out: BTreeMap<(String, usize), Vec<String>> = BTreeMap::new();
    for i in report.errors() {
        if let Some(idx) = element_index(&i.file, &i.path) {
            out.entry((i.file.clone(), idx))
                .or_default()
                .push(format!("{}: {}", i.path, i.message));
        }
    }
    out
}

/// Completa sin el modelo la lista `terms` de cada regla con los términos que
/// usa su condición o su cálculo y no lista (el aviso
/// [`myfactory_rules::UNLISTED_TERMS`] del validador). Devuelve cuántas
/// reglas cambió.
fn list_used_terms(files: &mut Files, report: &myfactory_rules::Report) -> usize {
    let mut changed = 0;
    for i in report.warnings() {
        let Some(missing) = i.message.strip_prefix(myfactory_rules::UNLISTED_TERMS) else {
            continue;
        };
        if i.file != myfactory_rules::RULES || !i.path.ends_with(".terms") {
            continue;
        }
        let Some(idx) = element_index(&i.file, &i.path) else {
            continue;
        };
        let Some(rule) = files
            .get_mut(myfactory_rules::RULES)
            .and_then(|v| list_mut(v, "rules"))
            .and_then(|l| l.get_mut(idx))
        else {
            continue;
        };
        if !rule["terms"].is_array() {
            rule["terms"] = json!([]);
        }
        let terms = rule["terms"].as_array_mut().expect("lista");
        let before = terms.len();
        for t in missing.split(", ").map(str::trim).filter(|t| !t.is_empty()) {
            if !terms.iter().any(|x| x == t) {
                terms.push(Value::String(t.to_owned()));
            }
        }
        if terms.len() > before {
            changed += 1;
        }
    }
    changed
}

/// Lo que se manda a reparar, para el informe: qué errores salen y cuántas
/// veces, y así saber cuáles se pueden arreglar sin el modelo.
fn repair_requests(
    files: &Files,
    errors: &BTreeMap<(String, usize), Vec<String>>,
    round: usize,
) -> Vec<Value> {
    errors
        .iter()
        .map(|((file, idx), msgs)| {
            let id = list_key(file)
                .and_then(|k| files.get(file).and_then(|v| v[k].get(*idx)))
                .and_then(|el| el["id"].as_str())
                .unwrap_or_default();
            json!({"round": round, "file": file, "id": id, "problems": msgs})
        })
        .collect()
}

/// Errores de cada elemento: los del validador y los de los elementos que no
/// se pueden leer (un tipo de regla que no existe, un campo que falta). Un
/// elemento ilegible haría ilegible su fichero entero; así se corrige o se
/// descarta solo él.
fn element_errors(
    files: &Files,
    report: &myfactory_rules::Report,
) -> BTreeMap<(String, usize), Vec<String>> {
    let mut out = errors_by_element(report);
    for (k, msgs) in unreadable(files) {
        out.entry(k).or_default().extend(msgs);
    }
    out
}

/// Elementos que no se pueden leer con su tipo de rules/v1, con el motivo.
/// En una operación, si sin su flujo sí se lee, el problema es del flujo
/// (y la ruta lo dice: así se quita el flujo y no la operación).
pub fn unreadable(files: &Files) -> BTreeMap<(String, usize), Vec<String>> {
    use myfactory_rules::{Decision, Operation, Rule, Screen, Term};
    fn read<T: serde::de::DeserializeOwned>(v: &Value) -> Result<(), String> {
        serde_json::from_value::<T>(v.clone())
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    let mut out = BTreeMap::new();
    for (file, v) in files {
        let Some(key) = list_key(file) else { continue };
        let Some(list) = v.get(key).and_then(Value::as_array) else {
            continue;
        };
        for (i, el) in list.iter().enumerate() {
            let result = match key {
                "terms" => read::<Term>(el),
                "rules" => read::<Rule>(el),
                "decisions" => read::<Decision>(el),
                "screens" => read::<Screen>(el),
                _ => read::<Operation>(el),
            };
            let Err(e) = result else { continue };
            let mut without_flow = el.clone();
            let flow_only = key == "operations"
                && without_flow
                    .as_object_mut()
                    .is_some_and(|o| o.remove("flow").is_some())
                && read::<Operation>(&without_flow).is_ok();
            let path = if flow_only {
                format!("{key}[{i}].flow")
            } else {
                format!("{key}[{i}]")
            };
            out.insert(
                (file.clone(), i),
                vec![format!("{path}: no se puede leer: {e}")],
            );
        }
    }
    out
}

/// Errores que no son de un elemento (un fichero que no se puede leer...).
fn file_errors(report: &myfactory_rules::Report) -> Vec<String> {
    report
        .errors()
        .filter(|i| element_index(&i.file, &i.path).is_none())
        .map(ToString::to_string)
        .collect()
}

/// Ajustes que no necesitan al modelo: versión, exposición según el tipo
/// del módulo, estado según la confianza y orígenes con ids de hecho que no
/// existen.
pub fn normalize(files: &mut Files, kind: Kind, known_facts: &BTreeSet<String>) {
    for (file, v) in files.iter_mut() {
        v["version"] = Value::String(VERSION.into());
        let Some(key) = list_key(file) else { continue };
        let Some(list) = list_mut(v, key) else {
            continue;
        };
        for el in list.iter_mut() {
            if file == myfactory_rules::OPERATIONS {
                el["exposure"] = Value::String(kind.exposure().into());
                // La ruta HTTP solo es de una api.
                if kind != Kind::Api
                    && let Some(o) = el.as_object_mut()
                {
                    o.remove("http");
                }
                normalize_flow(el);
            }
            // Un frontend no tiene operaciones propias: una acción solo puede
            // citar la de otro módulo (`<módulo>/<Operación>`).
            if file == myfactory_rules::SCREENS
                && let Some(actions) = list_mut(el, "actions")
            {
                for a in actions.iter_mut() {
                    if a["operation"].as_str().is_some_and(|o| !o.contains('/'))
                        && let Some(o) = a.as_object_mut()
                    {
                        o.remove("operation");
                    }
                }
            }
            plain_words(el);
            if el["status"] == "extracted" && el["confidence"] != "high" {
                el["status"] = Value::String("needs_review".into());
            }
            if let Some(trace) = list_mut(el, "trace") {
                for t in trace.iter_mut() {
                    if t["fact"].as_str().is_some_and(|f| !known_facts.contains(f))
                        && let Some(o) = t.as_object_mut()
                    {
                        o.remove("fact");
                    }
                }
            }
        }
    }
}

/// Funciones de fecha escritas como código en los textos (`now()`): el
/// validador las rechaza y el modelo solo las cambia por palabras.
const DATE_CALLS: [(&str, &str); 4] = [
    ("now()", "la fecha y hora actual"),
    ("today()", "la fecha de hoy"),
    ("Date.now()", "la fecha y hora actual"),
    ("new Date()", "la fecha y hora actual"),
];

/// Cambia [`DATE_CALLS`] por palabras en las descripciones y enunciados de
/// un elemento (también en los pasos de su flujo), sin el modelo.
fn plain_words(v: &mut Value) {
    match v {
        Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                if matches!(k.as_str(), "description" | "statement")
                    && let Value::String(text) = x
                {
                    // Primero las largas: `Date.now()` antes que `now()`.
                    for (code, words) in DATE_CALLS.iter().rev() {
                        if text.contains(code) {
                            *text = text.replace(code, words);
                        }
                    }
                } else {
                    plain_words(x);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(plain_words),
        _ => {}
    }
}

/// Quita las referencias a lo que ya no existe (después de descartar).
pub fn prune_references(files: &mut Files) {
    let ids = |file: &str, files: &Files| -> BTreeSet<String> {
        let key = list_key(file).unwrap_or_default();
        files
            .get(file)
            .map(|v| array(v, key).iter().map(id_of).collect())
            .unwrap_or_default()
    };
    let terms = ids(myfactory_rules::VOCABULARY, files);
    let rules = ids(myfactory_rules::RULES, files);
    let decisions = ids(myfactory_rules::DECISIONS, files);
    let ops = ids(myfactory_rules::OPERATIONS, files);
    let keep = |v: &mut Value, key: &str, valid: &BTreeSet<String>| {
        if let Some(a) = list_mut(v, key) {
            a.retain(|x| x.as_str().is_some_and(|s| valid.contains(s)));
        }
    };
    let term_root = |s: &str| s.split('.').next().unwrap_or_default().to_owned();
    let drop_bad_refs = |attrs: Option<&mut Vec<Value>>| {
        if let Some(a) = attrs {
            a.retain(|x| {
                x["type"] != "ref" || x["ref"].as_str().is_some_and(|r| terms.contains(r))
            });
        }
    };
    if let Some(v) = files.get_mut(myfactory_rules::VOCABULARY) {
        for t in list_mut(v, "terms").into_iter().flatten() {
            drop_bad_refs(list_mut(t, "attributes"));
        }
    }
    if let Some(v) = files.get_mut(myfactory_rules::RULES) {
        for r in list_mut(v, "rules").into_iter().flatten() {
            keep(r, "applies_to", &ops);
            if let Some(a) = list_mut(r, "terms") {
                a.retain(|x| x.as_str().is_some_and(|s| terms.contains(&term_root(s))));
            }
        }
    }
    if let Some(v) = files.get_mut(myfactory_rules::DECISIONS) {
        for d in list_mut(v, "decisions").into_iter().flatten() {
            keep(d, "applies_to", &ops);
        }
    }
    if let Some(v) = files.get_mut(myfactory_rules::OPERATIONS) {
        for o in list_mut(v, "operations").into_iter().flatten() {
            keep(o, "rules", &rules);
            keep(o, "decisions", &decisions);
            keep(o, "reads", &terms);
            keep(o, "writes", &terms);
            drop_bad_refs(list_mut(o, "input"));
            drop_bad_refs(list_mut(o, "output"));
            for e in list_mut(o, "errors").into_iter().flatten() {
                keep(e, "rules", &rules);
            }
        }
    }
}

/// Quita los elementos con errores. Devuelve lo descartado: (fichero, id,
/// motivos).
fn discard(
    files: &mut Files,
    errors: &BTreeMap<(String, usize), Vec<String>>,
) -> Vec<(String, String, Vec<String>)> {
    let mut out = Vec::new();
    let mut by_file: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (file, idx) in errors.keys() {
        by_file.entry(file).or_default().push(*idx);
    }
    for (file, mut idxs) in by_file {
        let key = list_key(file).unwrap_or_default();
        let Some(list) = files.get_mut(file).and_then(|v| list_mut(v, key)) else {
            continue;
        };
        idxs.sort_unstable();
        for idx in idxs.into_iter().rev() {
            if idx < list.len() {
                let el = list.remove(idx);
                out.push((
                    file.to_owned(),
                    id_of(&el),
                    errors[&(file.to_owned(), idx)].clone(),
                ));
            }
        }
    }
    out
}

/// Elementos por lote de reparación, y caracteres (de los elementos) por
/// lote: la respuesta reescribe cada elemento, así que un lote grande no
/// termina a tiempo.
const REPAIR_BATCH_ITEMS: usize = 15;
const REPAIR_BATCH_CHARS: usize = 20_000;

/// Agrupa los elementos (en orden) en lotes de como mucho
/// [`REPAIR_BATCH_ITEMS`] y [`REPAIR_BATCH_CHARS`]; uno solo más grande va
/// en su propio lote.
fn repair_batches<T>(items: Vec<(T, String)>) -> Vec<Vec<(T, String)>> {
    let mut out: Vec<Vec<(T, String)>> = Vec::new();
    let mut chars = 0;
    for (key, text) in items {
        let full = out.last().is_none_or(|b| {
            b.len() >= REPAIR_BATCH_ITEMS || chars + text.len() > REPAIR_BATCH_CHARS
        });
        if full {
            out.push(Vec::new());
            chars = 0;
        }
        chars += text.len();
        out.last_mut().expect("hay lote").push((key, text));
    }
    out
}

/// Hace varias preguntas, a la vez si [`Ask::parallel`] > 1 (como
/// [`ask_chunks`]), y devuelve las respuestas en su orden. Una respuesta
/// demasiado larga vuelve como `{}` (sin nada).
async fn ask_many(
    ask: &mut dyn Ask,
    prompts: Vec<String>,
    schema: Option<&Value>,
) -> Result<Vec<Value>, CallError> {
    async fn one(
        a: &mut dyn Ask,
        prompt: String,
        schema: Option<&Value>,
    ) -> Result<Value, CallError> {
        match ask_json(a, prompt, schema).await {
            Err(CallError::TooLong) => Ok(json!({})),
            r => r,
        }
    }
    let total = prompts.len();
    let lanes = ask.parallel().clamp(1, total.max(1));
    let mut forks: Vec<Box<dyn Ask>> = (1..lanes).filter_map(|_| ask.fork()).collect();
    if forks.is_empty() {
        let mut out = Vec::new();
        for prompt in prompts {
            out.push(one(ask, prompt, schema).await?);
        }
        return Ok(out);
    }
    let lanes = forks.len() + 1;
    let mut groups: Vec<Vec<(usize, String)>> = vec![Vec::new(); lanes];
    for (i, prompt) in prompts.into_iter().enumerate() {
        groups[i % lanes].push((i, prompt));
    }
    let mut askers: Vec<&mut dyn Ask> = Vec::with_capacity(lanes);
    askers.push(ask);
    askers.extend(forks.iter_mut().map(|f| f.as_mut() as &mut dyn Ask));
    let runs = askers.into_iter().zip(groups).map(|(a, group)| async move {
        let mut out = Vec::new();
        for (i, prompt) in group {
            out.push((i, one(a, prompt, schema).await?));
        }
        Ok::<_, CallError>(out)
    });
    let mut all: Vec<(usize, Value)> = futures_util::future::try_join_all(runs)
        .await?
        .into_iter()
        .flatten()
        .collect();
    all.sort_by_key(|(i, _)| *i);
    Ok(all.into_iter().map(|(_, v)| v).collect())
}

/// Pide al modelo que corrija los elementos con errores, por lotes (a la vez
/// si se puede). Devuelve cuántos cambió.
async fn repair(
    ask: &mut dyn Ask,
    files: &mut Files,
    errors: &BTreeMap<(String, usize), Vec<String>>,
) -> Result<usize, CallError> {
    let terms = files
        .get(myfactory_rules::VOCABULARY)
        .map(|v| array(v, "terms"))
        .unwrap_or_default();
    let ops = files
        .get(myfactory_rules::OPERATIONS)
        .map(|v| array(v, "operations"))
        .unwrap_or_default();
    let mut items = Vec::new();
    for ((file, idx), msgs) in errors {
        let key = list_key(file).unwrap_or_default();
        let Some(el) = files.get(file).and_then(|v| v[key].get(*idx)) else {
            continue;
        };
        let flow = msgs.iter().any(|m| m.contains("].flow"));
        items.push((
            flow,
            format!(
                "- file: {file}, index: {idx}\n  problemas:\n{}\n  elemento: {el}\n",
                msgs.iter()
                    .map(|m| format!("    - {m}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        ));
    }
    // Para corregir un flujo hace falta saber qué reglas y decisiones existen
    // (una puede haberse descartado) y cómo se escriben sus pasos.
    let rules = files
        .get(myfactory_rules::RULES)
        .map(|v| array(v, "rules"))
        .unwrap_or_default();
    let decisions = files
        .get(myfactory_rules::DECISIONS)
        .map(|v| array(v, "decisions"))
        .unwrap_or_default();
    let vocab = vocabulary_summary(&terms);
    let ops_text = operations_summary(&ops);
    let flow_help = format!(
        "\n\nReglas que existen:\n{}\n\nDecisiones que existen:\n{}\n\nSi un flujo cita una regla o decisión que no existe, usa una que exista o di esa condición con `fail` o ese cálculo con `set`.\n\n{FLOW_STEPS}",
        rules_summary(&rules),
        decisions_summary(&decisions)
    );
    let prompts = repair_batches(items)
        .into_iter()
        .map(|batch| {
            let flows = batch.iter().any(|(flow, _)| *flow);
            let items: String = batch.into_iter().map(|(_, t)| t).collect();
            let help = if flows { flow_help.as_str() } else { "" };
            format!(
                "El validador rechaza estos elementos de las reglas. Corrige cada uno con lo mínimo para que pase, sin cambiar su id ni su significado. Si no se puede corregir sin inventar, devuélvelo con \"element\": null y se descartará.\n\nVocabulario:\n{vocab}\n\nOperaciones:\n{ops_text}{help}\n\nElementos:\n{items}\nFormato: {{\"fixes\": [{{\"file\": \"rules.json\", \"index\": 3, \"element\": {{...}}}}]}}"
            )
        })
        .collect();
    // Sin esquema: un arreglo puede ser un elemento de cualquier fichero.
    // Todos los lotes miran los mismos índices: se aplican al final.
    let answers = ask_many(ask, prompts, None).await?;
    let fixes: Vec<Value> = answers.iter().flat_map(|a| array(a, "fixes")).collect();
    let mut changed = 0;
    let mut removals: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for fix in fixes {
        let (Some(file), Some(idx)) = (fix["file"].as_str(), fix["index"].as_u64()) else {
            continue;
        };
        let idx = idx as usize;
        // Solo se tocan los elementos que se pidieron.
        if !errors.contains_key(&(file.to_owned(), idx)) {
            continue;
        }
        let key = list_key(file).unwrap_or_default();
        let Some(list) = files.get_mut(file).and_then(|v| list_mut(v, key)) else {
            continue;
        };
        if idx >= list.len() {
            continue;
        }
        match &fix["element"] {
            Value::Null => removals.entry(file.to_owned()).or_default().push(idx),
            el @ Value::Object(_) => {
                list[idx] = el.clone();
                changed += 1;
            }
            _ => {}
        }
    }
    for (file, mut idxs) in removals {
        let key = list_key(&file).unwrap_or_default();
        if let Some(list) = files.get_mut(&file).and_then(|v| list_mut(v, key)) {
            idxs.sort_unstable();
            idxs.dedup();
            for idx in idxs.into_iter().rev() {
                list.remove(idx);
                changed += 1;
            }
        }
    }
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Cobertura

/// Hechos de lógica (condiciones, validaciones, constantes) que ninguna
/// regla, decisión u operación cita en su origen.
pub fn coverage(facts: &[Fact], set: &RuleSet) -> Value {
    let mut cited: BTreeSet<&str> = BTreeSet::new();
    let traces = set
        .vocabulary
        .iter()
        .flat_map(|v| v.terms.iter().flat_map(|t| &t.trace))
        .chain(
            set.rules
                .iter()
                .flat_map(|r| r.rules.iter().flat_map(|x| &x.trace)),
        )
        .chain(
            set.decisions
                .iter()
                .flat_map(|d| d.decisions.iter().flat_map(|x| &x.trace)),
        )
        .chain(
            set.operations
                .iter()
                .flat_map(|o| o.operations.iter().flat_map(|x| &x.trace)),
        )
        .chain(
            set.screens
                .iter()
                .flat_map(|s| s.screens.iter().flat_map(|x| &x.trace)),
        );
    for t in traces {
        if let Some(f) = &t.fact {
            cited.insert(f.as_str());
        }
    }
    let logic: Vec<&Fact> = facts
        .iter()
        .filter(|f| {
            matches!(
                f.data,
                FactData::Branch { .. } | FactData::Validation { .. } | FactData::Constant { .. }
            )
        })
        .filter(|f| !is_noise(&f.file))
        .collect();
    let uncovered: Vec<&&Fact> = logic
        .iter()
        .filter(|f| !cited.contains(f.id.as_str()))
        .collect();
    let covered = logic.len() - uncovered.len();
    let percent = if logic.is_empty() {
        100.0
    } else {
        (covered as f64 * 1000.0 / logic.len() as f64).round() / 10.0
    };
    json!({
        "total": logic.len(),
        "covered": covered,
        "percent": percent,
        "uncovered": uncovered.iter().take(MAX_UNCOVERED).map(|f| json!({
            "id": f.id,
            "file": f.file,
            "line": f.line,
            "kind": f.data.kind(),
            "summary": line(f),
        })).collect::<Vec<_>>(),
        "uncovered_truncated": uncovered.len() > MAX_UNCOVERED,
    })
}

// ---------------------------------------------------------------------------
// La extracción

/// Progreso: un texto por etapa.
pub type Progress<'a> = &'a (dyn Fn(String) + Sync);

/// Trozos (llamadas) del vocabulario de este módulo: su tamaño, comparable
/// con el de extracciones anteriores (`passes[].calls` del vocabulario).
pub fn vocabulary_chunks(input: &Input<'_>) -> usize {
    if input.facts.facts.is_empty() {
        return 1;
    }
    let lines: Vec<String> = input
        .facts
        .facts
        .iter()
        .filter(|f| !is_noise(&f.file))
        .filter(|f| {
            !matches!(
                f.data,
                FactData::Branch { .. } | FactData::ExternalCall { .. } | FactData::Config { .. }
            )
        })
        .map(line)
        .collect();
    chunks(&lines, MAX_CHUNK_CHARS).len().max(1)
}

pub async fn extract(
    ask: &mut dyn Ask,
    input: &Input<'_>,
    progress: Progress<'_>,
) -> Result<Outcome, CallError> {
    let facts: Vec<&Fact> = input
        .facts
        .facts
        .iter()
        .filter(|f| !is_noise(&f.file))
        .collect();
    let known: BTreeSet<String> = input.facts.facts.iter().map(|f| f.id.clone()).collect();
    let mut meter = Meter::new(ask.spent());
    // El plan, sin las instrucciones de la plantilla; nada si está en blanco.
    let plan = input
        .plan
        .filter(|p| !myfactory_rules::plan::is_blank(p))
        .map(myfactory_rules::plan::without_comments);
    // Sin hechos, las reglas salen solo del plan.
    let from_plan = input.facts.facts.is_empty();
    if from_plan && plan.is_none() {
        return Err(CallError::Other(anyhow::anyhow!(
            "el módulo {} no tiene hechos de legacy ni plan: escribe su plan",
            input.module
        )));
    }
    let header = if from_plan {
        format!(
            "Módulo `{}` (tipo {}), nuevo: sus reglas salen del plan que escribió una persona, no de un legacy. Escribe lo que el plan pide o se deduce directamente de él, sin inventar. En cada elemento: \"trace\": [], \"status\": \"edited\" y \"confidence\": \"high\" si el plan lo dice o \"medium\" si lo deduces.",
            input.module,
            input.kind.as_str()
        )
    } else {
        let mut h = format!(
            "Módulo `{}` (tipo {}), sacado de `{}/`.",
            input.module,
            input.kind.as_str(),
            input.source
        );
        if let Some(p) = &plan {
            h.push_str(&format!(
                "\nInstrucciones de la persona para este módulo (mandan sobre el legacy: añade lo que pidan, corrige lo que digan y deja fuera lo que excluyan; lo que añadas sin hecho de origen lleva \"trace\": [] y \"status\": \"edited\"):\n<plan>\n{p}\n</plan>"
            ));
        }
        h
    };
    let plan_lines: Vec<String> = plan
        .as_deref()
        .map(|p| p.lines().map(str::to_owned).collect())
        .unwrap_or_default();
    // Lo que lee cada paso: los hechos que le tocan o, sin legacy, el plan.
    let pick = |pred: &dyn Fn(&FactData) -> bool| -> Vec<String> {
        if from_plan {
            return plan_lines.clone();
        }
        facts
            .iter()
            .filter(|f| pred(&f.data))
            .map(|f| line(f))
            .collect()
    };
    let intro = |what: &str| -> String {
        if from_plan {
            "Con este plan".to_owned()
        } else {
            format!("Con estos hechos ({what})")
        }
    };
    let label = if from_plan { "Plan" } else { "Hechos" };

    let intro_vocab =
        intro("tipos, accesos a datos, operaciones y rutas, validaciones y constantes");
    let intro_ops = intro("endpoints, funciones públicas y llamadas de fuera");
    let intro_rules =
        intro("condiciones que cortan el flujo, validaciones, constantes y tablas de valores");
    let intro_screens = intro("componentes, formularios y sus validaciones, llamadas a la API");

    // 1. Vocabulario.
    progress("Reglas: vocabulario".into());
    ask.set_pass("vocabulario", Tier::Light);
    // El vocabulario sale de todo lo que nombra datos: tipos, accesos a
    // datos, operaciones (también las rutas de los endpoints: `/orders`),
    // validaciones (sus campos) y constantes (los enums). No de las
    // condiciones, de las llamadas de fuera ni de la configuración (va a
    // config.json sin LLM).
    let vocab_lines = pick(&|d| {
        !matches!(
            d,
            FactData::Branch { .. } | FactData::ExternalCall { .. } | FactData::Config { .. }
        )
    });
    // Con tablas legacy y sin hechos de datos, el vocabulario sale de ellas.
    let vocab_lines = if vocab_lines.is_empty() && !input.tables.is_empty() {
        vec!["(sin hechos de datos: el vocabulario sale de las tablas)".to_owned()]
    } else {
        vocab_lines
    };
    let tables_note = if input.tables.is_empty() {
        String::new()
    } else {
        format!(
            "\nTablas de la base de datos legacy que son de este módulo (reparto aprobado). Cada tabla de negocio es un término: pon en \"table\" su nombre tal cual (esquema.tabla) y, en cada atributo que sale de una columna, \"column\" con el nombre de la columna. Las FK a otra de estas tablas son atributos ref a su término; a una tabla de otro módulo, un atributo con su id. La clave primaria no es técnica: es el atributo \"id\" (string) del término, con su \"column\". Deja fuera lo técnico (columnas de auditoría o de control) si el negocio no lo usa. No pongas \"table\" ni \"column\" que no estén aquí. Si una tabla dice (término: x), su término se llama x: ese nombre ya está enlazado con la tabla y con la base de datos del servicio.\n{}\n",
            tables_text(input.tables, input.names)
        )
    };
    let mut terms: Vec<Value> = Vec::new();
    let vocab_schema = schema::response(schema::Pass::Vocabulary);
    if !vocab_lines.is_empty() {
        let mut parts = Vec::new();
        for (n, chunk) in chunks(&vocab_lines, MAX_CHUNK_CHARS).iter().enumerate() {
            let known_terms = if terms.is_empty() {
                String::new()
            } else {
                format!(
                    "\nYa existen estos términos. No los repitas; si añades atributos a uno, repítelo con el mismo id y solo los atributos nuevos:\n{}\n",
                    vocabulary_summary(&terms)
                )
            };
            let prompt = format!(
                "{header}\nPaso 1 de 3 (trozo {}): el vocabulario. {intro_vocab} escribe los términos del dominio: las entidades, sus atributos y sus relaciones (atributos `ref`). Une en un solo término lo que el legacy reparte en varias clases (modelo, petición, respuesta). No incluyas términos técnicos.\n{tables_note}{known_terms}\nFormato: {{\"terms\": [{{\"id\": \"order\", \"name\": \"Pedido\", \"description\": \"...\", \"attributes\": [{{\"id\": \"total\", \"name\": \"Importe total\", \"type\": \"decimal\", \"required\": true}}], \"trace\": [{{\"file\": \"...\", \"line\": 9, \"fact\": \"type:7\"}}], \"confidence\": \"high\", \"status\": \"extracted\"}}]}}\n\n{label}:\n{chunk}",
                n + 1
            );
            parts.push(ask_json(ask, prompt, Some(&vocab_schema)).await?);
            terms = merge_terms(&parts);
        }
    }
    // Cada término lleva su `id`, lo diga o no el modelo.
    add_ids(&mut terms, input.tables);
    // Y el nombre que le dio el enlace, aunque el modelo eligiera otro: las
    // operaciones y las reglas ya se escriben con él.
    for note in link_names(&mut terms, input.names) {
        tracing::info!(module = input.module, "vocabulario: {note}");
    }
    if terms.is_empty() {
        return Err(CallError::Other(anyhow::anyhow!(
            "no se encontró ningún término del dominio en los hechos de {}/ ({} hechos útiles)",
            input.source,
            vocab_lines.len()
        )));
    }

    meter.mark("vocabulario", ask.spent());

    // 2. Operaciones.
    let mut ops: Vec<Value> = Vec::new();
    if input.kind != Kind::Frontend {
        progress("Reglas: operaciones".into());
        ask.set_pass("operaciones", Tier::Light);
        // Los endpoints ya dicen qué operaciones hay (sin LLM): el agente
        // recibe una línea por endpoint y las llamadas de fuera, no todas las
        // funciones públicas.
        let skeletons = if from_plan {
            Vec::new()
        } else {
            crate::extraction::skeleton::skeletons(&facts)
        };
        let op_lines = if skeletons.is_empty() {
            pick(&|d| match d {
                FactData::Operation { exported, http, .. } => *exported || http.is_some(),
                FactData::ExternalCall { .. } => true,
                _ => false,
            })
        } else {
            let mut l = crate::extraction::skeleton::lines(&skeletons);
            l.extend(pick(&|d| matches!(d, FactData::ExternalCall { .. })));
            l
        };
        let endpoints_note = if skeletons.is_empty() {
            ""
        } else {
            " Cada línea `endpoint` ya es una operación, con el nombre propuesto tras la flecha: escríbela con ese id (o con uno de negocio mejor, y entonces pon en \"endpoint\" su método y ruta tal cual: \"POST /orders/{order_id}/confirm\"). Lo que va entre corchetes sale del código, sin adivinar: la entrada de la ruta, el cuerpo y la query, las respuestas con su código y lo que corre antes (autenticación, roles). Esa entrada y esos errores (con su código) se añaden solos con sus tipos: escribe input solo para lo que no se ve ahí, y errors con un id de negocio para las respuestas 4xx si el mensaje no lo dice. Las llamadas de fuera dicen qué usa cada operación (otro sistema o servicio)."
        };
        let others_note = if input.others.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nOtros módulos del proyecto (si esta parte llama a uno, no rehagas su trabajo: es una dependencia):\n{}",
                crate::extraction::connections::summary(input.others)
            )
        };
        let vocab = vocabulary_summary(&terms);
        let exposure = input.kind.exposure();
        // En una api, cada operación lleva su ruta HTTP (la del endpoint).
        let http = if input.kind == Kind::Api {
            " http: el método y la ruta del endpoint ({\"method\": \"POST\", \"path\": \"/orders/{order_id}/confirm\"}); los parámetros entre llaves son campos de input, y GET o DELETE no llevan cuerpo (sus input van en la ruta o la query, sin listas ni ref)."
        } else {
            ""
        };
        let prompt = |chunk: &str, n: usize, total: usize| {
            format!(
                "{header}\nPaso 2 de 3 (trozo {n} de {total}): las operaciones. Vocabulario:\n{vocab}\n\n{intro_ops} escribe las operaciones de negocio que expone esta parte. Une en una operación lo que el legacy reparte (ruta, controlador y servicio). Ignora las funciones de utilidad. exposure: \"{exposure}\". kind: \"command\" si cambia algo, \"query\" si solo lee, \"event\" si avisa de algo que ha pasado (sin output). input y output con los mismos tipos que los atributos (\"ref\" para un término). El output dice campo a campo lo que devuelve (p. ej. access_token, refresh_token, expires_at, mfa_required): nunca un único texto que envuelva un JSON (\"result\", \"data\", \"payload\"). errors: los errores de negocio que puede devolver, con id y descripción (deja sus rules vacías). reads y writes: ids de términos. Deja rules y decisions vacías: se rellenan en el paso 3.{http}{endpoints_note}{others_note}\n\nFormato: {{\"operations\": [{{\"id\": \"ConfirmOrder\", \"kind\": \"command\", \"description\": \"...\", \"exposure\": \"{exposure}\", \"input\": [{{\"id\": \"order_id\", \"type\": \"string\", \"required\": true}}], \"output\": [{{\"id\": \"order\", \"type\": \"ref\", \"ref\": \"order\", \"required\": true}}], \"errors\": [{{\"id\": \"ORDER_BELOW_MINIMUM\", \"description\": \"...\", \"rules\": []}}], \"rules\": [], \"decisions\": [], \"reads\": [\"order\"], \"writes\": [\"order\"], \"trace\": [...], \"confidence\": \"high\", \"status\": \"extracted\"}}]}}\n\n{label}:\n{chunk}"
            )
        };
        if !op_lines.is_empty() {
            let parts = ask_chunks(
                ask,
                &op_lines,
                &prompt,
                Some(&schema::response(schema::Pass::Operations)),
            )
            .await?;
            ops = merge_operations(&parts);
        }
        // Rutas exactas, parámetros de ruta y los endpoints que faltaran.
        crate::extraction::skeleton::apply(&mut ops, &skeletons, input.kind == Kind::Api, exposure);
    }
    // A quién llama el módulo (sin LLM): otros módulos, servicios pendientes
    // y sistemas externos.
    let dependencies = crate::extraction::connections::dependencies(&facts, &ops, input.others);

    meter.mark("operaciones", ask.spent());

    // 3. Reglas y decisiones.
    progress("Reglas: reglas y decisiones".into());
    ask.set_pass("reglas y decisiones", Tier::Deep);
    let rule_lines = pick(&|d| {
        matches!(
            d,
            FactData::Branch { .. } | FactData::Validation { .. } | FactData::Constant { .. }
        )
    });
    let (rules, decisions, links) = if rule_lines.is_empty() {
        (Vec::new(), Vec::new(), Vec::new())
    } else {
        let vocab = vocabulary_summary(&terms);
        let ops_text = operations_summary(&ops);
        let prompt = |chunk: &str, n: usize, total: usize| {
            format!(
                "{header}\nPaso 3 de 3 (trozo {n} de {total}): reglas y decisiones. Vocabulario:\n{vocab}\n\nOperaciones:\n{ops_text}\n\n{intro_rules} escribe:\n- rules: las reglas de negocio. kind: \"definition\" (qué es algo), \"derivation\" (cómo se calcula un atributo: target y value), \"obligation\" (debe cumplirse condition), \"prohibition\" (no puede darse condition) o \"permission\" (se permite solo si condition). statement: el enunciado en español. terms: las rutas del vocabulario que usa. applies_to: las operaciones donde se aplica.\n- decisions: cuando varios casos dan valores distintos (un switch, una tabla de precios o de descuentos), una tabla de decisión: inputs (id, expression FEEL, type), outputs (id, type; values si es enum), rows con una celda por entrada (tests unarios FEEL: -, < 100, [1..10], \"gold\", \"vip\", not(\"x\")) y una por salida, y hit_policy \"unique\" si las filas no se solapan (si no, \"first\").\n- error_links: qué regla produce cada error de una operación.\nLos ids R- y D- son solo de esta respuesta: se renumeran después. Un hecho técnico no es una regla: ignóralo.\n\nFormato: {{\"rules\": [{{\"id\": \"R-001\", \"kind\": \"prohibition\", \"statement\": \"...\", \"condition\": \"order.total < settings.min_order_amount\", \"terms\": [\"order.total\", \"settings.min_order_amount\"], \"applies_to\": [\"ConfirmOrder\"], \"trace\": [...], \"confidence\": \"high\", \"status\": \"extracted\"}}], \"decisions\": [{{\"id\": \"D-001\", \"name\": \"...\", \"hit_policy\": \"unique\", \"inputs\": [{{\"id\": \"tier\", \"expression\": \"order.customer.tier\", \"type\": \"string\"}}], \"outputs\": [{{\"id\": \"discount_rate\", \"type\": \"decimal\"}}], \"rows\": [{{\"inputs\": [\"\\\"gold\\\"\"], \"outputs\": [\"0.1\"]}}], \"applies_to\": [], \"trace\": [...], \"confidence\": \"high\", \"status\": \"extracted\"}}], \"error_links\": [{{\"operation\": \"ConfirmOrder\", \"error\": \"ORDER_BELOW_MINIMUM\", \"rule\": \"R-001\"}}]}}\n\n{label}:\n{chunk}"
            )
        };
        let parts = ask_chunks(
            ask,
            &rule_lines,
            &prompt,
            Some(&schema::response(schema::Pass::Rules)),
        )
        .await?;
        merge_rules(&parts)
    };
    link_operations(&mut ops, &rules, &decisions, &links);

    meter.mark("reglas y decisiones", ask.spent());

    // 3b. Flujos (service y api): qué hace cada operación, paso a paso, para
    // generar su código sin LLM.
    if matches!(input.kind, Kind::Service | Kind::Api) && !ops.is_empty() {
        progress("Reglas: flujos de las operaciones".into());
        ask.set_pass("flujos", Tier::Deep);
        let vocab = vocabulary_summary(&terms);
        let rules_text = rules_summary(&rules);
        let decisions_text = decisions_summary(&decisions);
        let deps_text = crate::extraction::connections::deps_summary(&dependencies);
        let lines: Vec<String> = ops
            .iter()
            .filter(|o| o["kind"] != "event")
            .map(|o| {
                let mut o = o.clone();
                if let Some(m) = o.as_object_mut() {
                    for k in ["trace", "confidence", "status", "flow"] {
                        m.remove(k);
                    }
                }
                o.to_string()
            })
            .collect();
        let prompt = |chunk: &str, n: usize, total: usize| {
            format!(
                "{header}\nPaso de flujos (trozo {n} de {total}). Vocabulario:\n{vocab}\n\nReglas:\n{rules_text}\n\nDecisiones:\n{decisions_text}\n\n{FLOW_STEPS}\n\nDependencias (otros módulos, servicios pendientes y sistemas externos):\n{deps_text}\nSi un paso llama a una, usa `call` con su id como name (\"pedidos\", \"payment_service\") y di en description qué operación usa y qué deja.\n\n{FLOW_FORMAT}\n\nOperaciones (una por línea):\n{chunk}"
            )
        };
        // Sin esquema: los pasos de un flujo usan mapas, que la salida
        // estructurada no admite.
        let parts = ask_chunks(ask, &lines, &prompt, None).await?;
        merge_flows(&mut ops, &parts);
    }

    meter.mark("flujos", ask.spent());

    // 4. Pantallas (frontend).
    let mut screens: Vec<Value> = Vec::new();
    if input.kind == Kind::Frontend {
        let screen_lines = pick(&|d| {
            matches!(
                d,
                FactData::Operation { .. }
                    | FactData::ExternalCall { .. }
                    | FactData::Validation { .. }
                    | FactData::Type { .. }
            )
        });
        if !screen_lines.is_empty() {
            progress("Reglas: pantallas".into());
            ask.set_pass("pantallas", Tier::Deep);
            let vocab = vocabulary_summary(&terms);
            let rule_list = rules
                .iter()
                .map(|r| format!("- {}: {}", id_of(r), r["statement"].as_str().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("\n");
            let prompt = |chunk: &str, n: usize, total: usize| {
                format!(
                    "{header}\nPaso 4 de 4 (trozo {n} de {total}): las pantallas. Vocabulario:\n{vocab}\n\nReglas:\n{rule_list}\n\n{intro_screens} escribe las pantallas de la aplicación: lo que ve y hace la persona, no los componentes técnicos. fields: los datos que muestra o pide, con term (ruta del vocabulario) y rules (ids de las reglas que valida). actions: lo que puede hacer, con navigates_to (id de otra pantalla) y, solo si sabes el módulo que la sirve, operation como `<módulo>/<Operación>`; si no, sin operation.\n\nFormato: {{\"screens\": [{{\"id\": \"checkout\", \"name\": \"Confirmar pedido\", \"description\": \"...\", \"fields\": [{{\"id\": \"total\", \"label\": \"Total\", \"term\": \"order.total\", \"rules\": [\"R-001\"]}}], \"actions\": [{{\"id\": \"confirm\", \"label\": \"Confirmar\", \"navigates_to\": \"done\"}}], \"trace\": [...], \"confidence\": \"high\", \"status\": \"extracted\"}}]}}\n\n{label}:\n{chunk}"
                )
            };
            let parts = ask_chunks(
                ask,
                &screen_lines,
                &prompt,
                Some(&schema::response(schema::Pass::Screens)),
            )
            .await?;
            screens = merge_by_id(&parts, "screens");
        }
    }

    meter.mark("pantallas", ask.spent());

    // Ficheros.
    let mut files: Files = BTreeMap::new();
    files.insert(
        myfactory_rules::VOCABULARY.into(),
        json!({"version": VERSION, "terms": terms}),
    );
    if !rules.is_empty() {
        files.insert(
            myfactory_rules::RULES.into(),
            json!({"version": VERSION, "rules": rules}),
        );
    }
    if !decisions.is_empty() {
        files.insert(
            myfactory_rules::DECISIONS.into(),
            json!({"version": VERSION, "decisions": decisions}),
        );
    }
    if !ops.is_empty() {
        files.insert(
            myfactory_rules::OPERATIONS.into(),
            if dependencies.is_empty() {
                json!({"version": VERSION, "operations": ops})
            } else {
                json!({"version": VERSION, "operations": ops, "dependencies": dependencies})
            },
        );
    }
    if !screens.is_empty() {
        files.insert(
            myfactory_rules::SCREENS.into(),
            json!({"version": VERSION, "screens": screens}),
        );
    }
    normalize(&mut files, input.kind, &known);
    if from_plan {
        planned(&mut files);
    }

    // Validación: corregir con el modelo y, lo que quede, descartar.
    progress("Reglas: validación".into());
    ask.set_pass("reparación", Tier::Light);
    let mut repaired = 0;
    let mut requests = Vec::new();
    for round in 1..=REPAIR_ROUNDS {
        let report = validate(&files);
        let errors = element_errors(&files, &report);
        if errors.is_empty() {
            break;
        }
        requests.extend(repair_requests(&files, &errors, round));
        repaired += repair(ask, &mut files, &errors).await?;
        normalize(&mut files, input.kind, &known);
        if from_plan {
            planned(&mut files);
        }
        prune_references(&mut files);
    }
    let mut discarded = Vec::new();
    let mut report = validate(&files);
    for _ in 0..10 {
        let errors = element_errors(&files, &report);
        if errors.is_empty() {
            break;
        }
        // Un flujo roto cuesta el flujo, no la operación.
        let dropped = drop_broken_flows(&mut files, &errors);
        if !dropped.is_empty() {
            discarded.extend(dropped);
            report = validate(&files);
            continue;
        }
        discarded.extend(discard(&mut files, &errors));
        prune_references(&mut files);
        report = validate(&files);
    }
    // Términos que usan las reglas y no listan: sin el modelo.
    let listed = list_used_terms(&mut files, &report);
    if listed > 0 {
        report = validate(&files);
    }
    let fatal = file_errors(&report);
    if !fatal.is_empty() || !report.is_valid() {
        return Err(CallError::Other(anyhow::anyhow!(
            "las reglas no pasan el validador:\n{}",
            report
                .errors()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        )));
    }
    // Ficheros que se quedaron vacíos.
    files.retain(|file, v| {
        file == myfactory_rules::VOCABULARY
            || list_key(file).is_some_and(|k| !array(v, k).is_empty())
    });
    prune_dependencies(&mut files);
    let (set, _) = to_ruleset(&files);
    if set.vocabulary.as_ref().is_none_or(|v| v.terms.is_empty()) {
        return Err(CallError::Other(anyhow::anyhow!(
            "no quedó ningún término válido en el vocabulario"
        )));
    }

    meter.mark_always("validación y reparación", ask.spent());
    progress("Reglas: cobertura".into());
    let covered = coverage(&input.facts.facts, &set);
    meter.mark("cobertura", ask.spent());
    let needs_review = count_needs_review(&set);
    let report = json!({
        "counts": {
            "terms": set.vocabulary.as_ref().map_or(0, |v| v.terms.len()),
            "rules": set.rules.as_ref().map_or(0, |r| r.rules.len()),
            "decisions": set.decisions.as_ref().map_or(0, |d| d.decisions.len()),
            "operations": set.operations.as_ref().map_or(0, |o| o.operations.len()),
            "screens": set.screens.as_ref().map_or(0, |s| s.screens.len()),
        },
        "needs_review": needs_review,
        "repaired": repaired,
        // Qué se mandó a reparar (hasta 200), y reglas con `terms` completada
        // sin el modelo.
        "repair_requests": requests.iter().take(200).collect::<Vec<_>>(),
        "terms_listed": listed,
        "discarded": discarded.iter().map(|(f, id, why)| json!({"file": f, "id": id, "reasons": why})).collect::<Vec<_>>(),
        "warnings": report.warnings().take(200).map(ToString::to_string).collect::<Vec<_>>(),
        "coverage": covered,
        "facts_truncated": input.facts.truncated,
        // Tiempo, llamadas, tokens y coste de cada paso.
        "passes": meter.passes,
    });
    Ok(Outcome { set, report })
}

/// Las dependencias solo citan operaciones que siguen ahí.
fn prune_dependencies(files: &mut Files) {
    let Some(v) = files.get_mut(myfactory_rules::OPERATIONS) else {
        return;
    };
    let ids: BTreeSet<String> = array(v, "operations")
        .iter()
        .filter_map(|o| o["id"].as_str().map(str::to_owned))
        .collect();
    for d in list_mut(v, "dependencies").into_iter().flatten() {
        if let Some(u) = d["used_by"].as_array_mut() {
            u.retain(|x| x.as_str().is_some_and(|x| ids.contains(x)));
        }
    }
}

fn count_needs_review(set: &RuleSet) -> usize {
    let n = |s: Status| usize::from(s == Status::NeedsReview);
    set.vocabulary
        .iter()
        .flat_map(|v| &v.terms)
        .map(|t| n(t.status))
        .sum::<usize>()
        + set
            .rules
            .iter()
            .flat_map(|r| &r.rules)
            .map(|x| n(x.status))
            .sum::<usize>()
        + set
            .decisions
            .iter()
            .flat_map(|d| &d.decisions)
            .map(|x| n(x.status))
            .sum::<usize>()
        + set
            .operations
            .iter()
            .flat_map(|o| &o.operations)
            .map(|x| n(x.status))
            .sum::<usize>()
        + set
            .screens
            .iter()
            .flat_map(|x| &x.screens)
            .map(|x| n(x.status))
            .sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::facts::{Field, Http};
    use std::collections::VecDeque;

    /// Respuestas guionizadas, guardando las preguntas.
    pub struct Fake {
        pub answers: VecDeque<String>,
        pub prompts: Vec<String>,
        /// Si cada pregunta llevó esquema de respuesta.
        pub schemas: Vec<bool>,
        /// Modelo de cada pregunta (el que estaba puesto al hacerla).
        pub tier: Tier,
        pub tiers: Vec<Tier>,
    }

    #[tonic::async_trait]
    impl Ask for Fake {
        async fn ask(
            &mut self,
            _system: &str,
            prompt: String,
            schema: Option<&Value>,
        ) -> Result<String, CallError> {
            self.prompts.push(prompt);
            self.schemas.push(schema.is_some());
            self.tiers.push(self.tier);
            self.answers
                .pop_front()
                .ok_or_else(|| CallError::Other(anyhow::anyhow!("sin más respuestas")))
        }

        fn set_pass(&mut self, _pass: &str, tier: Tier) {
            self.tier = tier;
        }

        /// Una llamada por prompt; unos 4 caracteres por token.
        fn spent(&self) -> Spent {
            Spent {
                calls: self.prompts.len() as u32,
                input_tokens: self.prompts.iter().map(|p| p.len() as u64 / 4).sum(),
                ..Default::default()
            }
        }

        /// El grafo: una función con ese nombre.
        async fn search(&mut self, query: &str) -> Result<String, String> {
            Ok(format!(
                "- function {query} — legacy/shop/app/Order.php:2\n"
            ))
        }

        /// Un fichero de tres líneas dentro de legacy/shop/.
        async fn read_code(&mut self, file: &str, from: u32, to: u32) -> Result<String, String> {
            if !readable("legacy/shop", file) {
                return Err("fuera del origen".into());
            }
            Ok(numbered("<?php\nclass Order {}\n// fin\n", from, to))
        }
    }

    /// Responde con el número de trozo tras una espera, contando cuántas
    /// preguntas van a la vez. Se puede clonar (fork) si `parallel` > 1.
    #[derive(Clone)]
    struct Concurrent {
        parallel: usize,
        state: std::sync::Arc<std::sync::Mutex<(usize, usize, Vec<usize>)>>,
        /// Trozo cuya respuesta es demasiado larga la primera vez.
        too_long: Option<usize>,
    }

    impl Concurrent {
        fn new(parallel: usize) -> Self {
            Self {
                parallel,
                state: Default::default(),
                too_long: None,
            }
        }
        /// (máximo a la vez, trozos preguntados en orden de llegada).
        fn seen(&self) -> (usize, Vec<usize>) {
            let s = self.state.lock().unwrap();
            (s.1, s.2.clone())
        }
    }

    #[tonic::async_trait]
    impl Ask for Concurrent {
        async fn ask(
            &mut self,
            _system: &str,
            prompt: String,
            _schema: Option<&Value>,
        ) -> Result<String, CallError> {
            let n: usize = prompt
                .split("trozo ")
                .nth(1)
                .and_then(|r| r.split(' ').next())
                .and_then(|n| n.parse().ok())
                .unwrap();
            let halves = prompt.lines().filter(|l| l.starts_with("h")).count();
            {
                let mut s = self.state.lock().unwrap();
                s.0 += 1;
                s.1 = s.1.max(s.0);
                s.2.push(n);
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            self.state.lock().unwrap().0 -= 1;
            if self.too_long == Some(n) && halves > 1 {
                return Err(CallError::TooLong);
            }
            Ok(format!("{{\"n\": {n}, \"lines\": {halves}}}"))
        }

        fn fork(&self) -> Option<Box<dyn Ask>> {
            (self.parallel > 1).then(|| Box::new(self.clone()) as Box<dyn Ask>)
        }

        fn parallel(&self) -> usize {
            self.parallel
        }
    }

    /// Repara lo que le piden: cada `index: N` vuelve con `fixed` (y el 0, con
    /// null: se descarta). Cuenta cuántos preguntan a la vez.
    #[derive(Clone)]
    struct Repairer {
        state: std::sync::Arc<std::sync::Mutex<(usize, usize, usize)>>,
    }

    #[tonic::async_trait]
    impl Ask for Repairer {
        async fn ask(
            &mut self,
            _system: &str,
            prompt: String,
            _schema: Option<&Value>,
        ) -> Result<String, CallError> {
            {
                let mut s = self.state.lock().unwrap();
                s.0 += 1;
                s.1 = s.1.max(s.0);
                s.2 += 1;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            self.state.lock().unwrap().0 -= 1;
            let fixes: Vec<Value> = prompt
                .lines()
                .filter_map(|l| l.strip_prefix("- file: rules.json, index: "))
                .map(|i| {
                    let i: u64 = i.parse().unwrap();
                    let element = if i == 0 {
                        Value::Null
                    } else {
                        json!({"id": format!("r{i}"), "fixed": true})
                    };
                    json!({"file": "rules.json", "index": i, "element": element})
                })
                .collect();
            Ok(json!({"fixes": fixes}).to_string())
        }

        fn fork(&self) -> Option<Box<dyn Ask>> {
            Some(Box::new(self.clone()))
        }

        fn parallel(&self) -> usize {
            2
        }
    }

    #[test]
    fn repair_batches_are_capped_by_items_and_size() {
        let small: Vec<(usize, String)> = (0..40).map(|i| (i, "x".repeat(10))).collect();
        let sizes: Vec<usize> = repair_batches(small).iter().map(Vec::len).collect();
        assert_eq!(sizes, [15, 15, 10]);
        let big: Vec<(usize, String)> = (0..5).map(|i| (i, "x".repeat(9_000))).collect();
        let sizes: Vec<usize> = repair_batches(big).iter().map(Vec::len).collect();
        assert_eq!(sizes, [2, 2, 1]);
        // Uno solo más grande que el máximo va en su lote.
        let huge = vec![(0, "x".repeat(50_000)), (1, "y".into())];
        let sizes: Vec<usize> = repair_batches(huge).iter().map(Vec::len).collect();
        assert_eq!(sizes, [1, 1]);
        assert!(repair_batches(Vec::<(usize, String)>::new()).is_empty());
    }

    #[tokio::test]
    async fn repair_asks_batches_at_the_same_time_and_applies_every_fix() {
        let rules: Vec<Value> = (0..40).map(|i| json!({"id": format!("r{i}")})).collect();
        let mut files = Files::new();
        files.insert(myfactory_rules::RULES.into(), json!({"rules": rules}));
        let errors: BTreeMap<(String, usize), Vec<String>> = (0..40)
            .map(|i| {
                (
                    (myfactory_rules::RULES.to_owned(), i),
                    vec!["mal".to_owned()],
                )
            })
            .collect();
        let mut ask = Repairer {
            state: Default::default(),
        };
        let changed = repair(&mut ask, &mut files, &errors).await.unwrap();
        assert_eq!(changed, 40, "39 corregidas y 1 descartada");
        let (_, max, calls) = *ask.state.lock().unwrap();
        assert_eq!(calls, 3, "tres lotes de 15, 15 y 10");
        assert_eq!(max, 2, "dos a la vez");
        let left = array(&files[myfactory_rules::RULES], "rules");
        assert_eq!(left.len(), 39);
        assert!(left.iter().all(|r| r["fixed"] == true));
        assert_eq!(left[0]["id"], "r1");
    }

    /// Siete trozos de dos líneas cada uno (cada línea casi llena un trozo).
    fn seven_chunks() -> Vec<String> {
        (0..14)
            .map(|i| format!("h{i} {}", "x".repeat(MAX_CHUNK_CHARS / 2 - 10)))
            .collect()
    }

    fn prompt_of(chunk: &str, n: usize, total: usize) -> String {
        format!("trozo {n} de {total}\n{chunk}")
    }

    #[tokio::test]
    async fn chunks_are_asked_at_the_same_time_and_come_back_in_order() {
        let lines = seven_chunks();
        assert_eq!(chunks(&lines, MAX_CHUNK_CHARS).len(), 7);
        let mut ask = Concurrent::new(3);
        let out = ask_chunks(&mut ask, &lines, &prompt_of, None)
            .await
            .unwrap();
        let ns: Vec<u64> = out.iter().map(|v| v["n"].as_u64().unwrap()).collect();
        assert_eq!(ns, [1, 2, 3, 4, 5, 6, 7]);
        let (max, asked) = ask.seen();
        assert_eq!(max, 3, "tres a la vez");
        assert_eq!(asked.len(), 7);
    }

    #[tokio::test]
    async fn one_at_a_time_without_parallelism() {
        let lines = seven_chunks();
        let mut ask = Concurrent::new(1);
        let out = ask_chunks(&mut ask, &lines, &prompt_of, None)
            .await
            .unwrap();
        assert_eq!(out.len(), 7);
        let (max, asked) = ask.seen();
        assert_eq!(max, 1);
        assert_eq!(asked, [1, 2, 3, 4, 5, 6, 7]);
    }

    #[tokio::test]
    async fn a_chunk_too_long_is_split_in_its_lane_and_keeps_its_place() {
        let lines = seven_chunks();
        let mut ask = Concurrent::new(3);
        ask.too_long = Some(2);
        let out = ask_chunks(&mut ask, &lines, &prompt_of, None)
            .await
            .unwrap();
        // El trozo 2 vuelve en dos mitades de una línea, en su sitio.
        let got: Vec<(u64, u64)> = out
            .iter()
            .map(|v| (v["n"].as_u64().unwrap(), v["lines"].as_u64().unwrap()))
            .collect();
        assert_eq!(
            got,
            [
                (1, 2),
                (2, 1),
                (2, 1),
                (3, 2),
                (4, 2),
                (5, 2),
                (6, 2),
                (7, 2)
            ]
        );
    }

    fn fact(id: &str, file: &str, line: usize, data: FactData) -> Fact {
        Fact {
            id: id.into(),
            file: file.into(),
            line,
            scope: "OrderController.confirm".into(),
            data,
        }
    }

    pub fn shop_facts() -> FactSet {
        FactSet::new(vec![
            fact(
                "type:1",
                "legacy/shop/app/Models/Order.php",
                4,
                FactData::Type {
                    name: "Order".into(),
                    source: "orm_model".into(),
                    extends: "Model".into(),
                    table: "orders".into(),
                    fields: vec![Field {
                        name: "total".into(),
                        type_hint: "decimal:2".into(),
                        optional: false,
                    }],
                },
            ),
            fact(
                "operation:1",
                "legacy/shop/routes/api.php",
                3,
                FactData::Operation {
                    name: String::new(),
                    params: vec![],
                    returns: String::new(),
                    exported: true,
                    http: Some(Http {
                        method: "post".into(),
                        route: "/orders/{id}/confirm".into(),
                    }),
                    io: None,
                },
            ),
            fact(
                "branch:1",
                "legacy/shop/app/Http/Controllers/OrderController.php",
                20,
                FactData::Branch {
                    condition: "$order->total < config('shop.min')".into(),
                    outcome: "throw".into(),
                    detail: "new BelowMinimum".into(),
                },
            ),
            fact(
                "branch:2",
                "legacy/shop/app/Http/Controllers/OrderController.php",
                25,
                FactData::Branch {
                    condition: "!$user".into(),
                    outcome: "abort".into(),
                    detail: "403".into(),
                },
            ),
            fact(
                "branch:3",
                "legacy/shop/scripts/fix.php",
                2,
                FactData::Branch {
                    condition: "$x".into(),
                    outcome: "return".into(),
                    detail: String::new(),
                },
            ),
        ])
    }

    fn trace(fact: &str, line: u32) -> Value {
        json!([{"file": "legacy/shop/app/Http/Controllers/OrderController.php", "line": line, "fact": fact}])
    }

    pub fn shop_answers() -> Vec<String> {
        vec![
            json!({"terms": [
                {"id": "order", "name": "Pedido", "attributes": [{"id": "total", "type": "decimal", "required": true}],
                 "trace": [{"file": "legacy/shop/app/Models/Order.php", "line": 4, "fact": "type:1"}], "confidence": "high", "status": "extracted"},
                {"id": "settings", "name": "Ajustes", "attributes": [{"id": "min_order_amount", "type": "decimal", "required": true}],
                 "trace": [{"file": "legacy/shop/config/shop.php", "line": 3}], "confidence": "medium", "status": "extracted"}
            ]}).to_string(),
            // Con texto y bloque de código alrededor: se admite.
            format!("Aquí está:\n```json\n{}\n```", json!({"operations": [
                {"id": "ConfirmOrder", "kind": "command", "description": "Confirma un pedido.", "exposure": "public",
                 "input": [{"id": "order_id", "type": "string", "required": true}],
                 "output": [{"id": "order", "type": "ref", "ref": "order", "required": true}],
                 "errors": [{"id": "ORDER_BELOW_MINIMUM", "description": "No llega al mínimo.", "rules": []}],
                 "reads": ["order", "settings"], "writes": ["order"],
                 "trace": [{"file": "legacy/shop/routes/api.php", "line": 3, "fact": "operation:1"}], "confidence": "high", "status": "extracted"}
            ]})),
            json!({"rules": [
                {"id": "R-001", "kind": "prohibition", "statement": "Un pedido no puede confirmarse por debajo del importe mínimo.",
                 "condition": "order.total < settings.min_order_amount", "terms": ["order.total", "settings.min_order_amount"],
                 "applies_to": ["ConfirmOrder"], "trace": trace("branch:1", 20), "confidence": "high", "status": "extracted"},
                // Con código en la condición: el validador la rechaza.
                {"id": "R-002", "kind": "obligation", "statement": "Hace falta un usuario.",
                 "condition": "$user != null", "terms": [], "applies_to": ["ConfirmOrder"],
                 "trace": trace("branch:2", 25), "confidence": "high", "status": "extracted"}
            ], "decisions": [], "error_links": [{"operation": "ConfirmOrder", "error": "ORDER_BELOW_MINIMUM", "rule": "R-001"}]}).to_string(),
        ]
    }

    /// La respuesta del paso de flujos para la tienda.
    pub fn flows_answer() -> String {
        json!({"flows": [{"operation": "ConfirmOrder",
            "new_errors": [{"id": "ORDER_NOT_FOUND", "description": "No hay ningún pedido con ese id."}],
            "flow": [
                {"step": "load", "as": "order", "term": "order", "key": "input.order_id", "error": "ORDER_NOT_FOUND"},
                {"step": "load", "as": "settings", "term": "settings"},
                {"step": "check", "rule": "R-001", "error": "ORDER_BELOW_MINIMUM"},
                {"step": "return"}
            ]}]}).to_string()
    }

    /// Las respuestas de un `service`: las de la tienda y su flujo.
    pub fn service_answers() -> VecDeque<String> {
        let mut a: VecDeque<String> = shop_answers().into();
        a.push_back(flows_answer());
        a
    }

    /// Un plan de una tienda pequeña, como lo escribiría una persona con la
    /// plantilla.
    const SHOP_PLAN: &str = "# Plan de orders\n<!-- Responsabilidad del servicio. -->\n\n## Responsabilidad\nConfirma los pedidos de la tienda.\n\n## Reglas de negocio\n- Un pedido no se confirma por debajo del importe mínimo.\n";

    #[tokio::test]
    async fn rules_come_from_the_plan_without_legacy() {
        let empty = FactSet::default();
        let mut answers = service_answers();
        // R-002 no pasa el validador: se descarta.
        answers.push_back(
            json!({"fixes": [{"file": "rules.json", "index": 1, "element": null}]}).to_string(),
        );
        let mut fake = Fake {
            answers,
            prompts: vec![],
            schemas: vec![],
            tier: Tier::Deep,
            tiers: vec![],
        };
        let input = Input {
            module: "orders",
            kind: Kind::Service,
            source: "",
            facts: &empty,
            others: &[],
            tables: &[],
            names: &BTreeMap::new(),
            plan: Some(SHOP_PLAN),
        };
        let out = extract(&mut fake, &input, &|_| {}).await.unwrap();
        // Cada paso lee el plan (sin los comentarios de la plantilla).
        assert!(fake.prompts[0].contains("nuevo: sus reglas salen del plan"));
        assert!(
            fake.prompts[0].contains("Plan:\n# Plan de orders"),
            "{}",
            fake.prompts[0]
        );
        assert!(
            fake.prompts
                .iter()
                .all(|p| !p.contains("Responsabilidad del servicio."))
        );
        assert!(fake.prompts.iter().all(|p| !p.contains("Hechos:")));
        // Todo queda escrito por la persona: `edited`, sin origen en legacy.
        let set = &out.set;
        let op = &set.operations.as_ref().unwrap().operations[0];
        assert_eq!(op.status, Status::Edited);
        assert!(op.trace.is_empty());
        assert_eq!(op.flow.len(), 4);
        assert!(
            set.vocabulary
                .as_ref()
                .unwrap()
                .terms
                .iter()
                .all(|t| t.status == Status::Edited)
        );
        assert!(myfactory_rules::validate(set, &Options::default()).is_valid());
        assert_eq!(out.report["coverage"]["percent"], 100.0);
    }

    #[test]
    fn link_names_keep_the_name_of_the_link() {
        let names: BTreeMap<String, String> = [
            (
                "public.reschedules".to_owned(),
                "booking_reschedule".to_owned(),
            ),
            ("public.doctors".to_owned(), "booking".to_owned()),
        ]
        .into();
        let mut terms = vec![
            json!({"id": "booking", "table": "public.bookings", "attributes": []}),
            json!({"id": "booking_reschedule_history", "table": "public.reschedules",
                   "attributes": [{"id": "booking", "type": "ref", "ref": "booking"}]}),
            json!({"id": "doctor", "table": "public.doctors", "attributes": []}),
            json!({"id": "note", "attributes": [
                {"id": "change", "type": "ref", "ref": "booking_reschedule_history"}]}),
        ];
        let notes = link_names(&mut terms, &names);
        assert_eq!(terms[1]["id"], "booking_reschedule");
        assert_eq!(terms[3]["attributes"][0]["ref"], "booking_reschedule");
        assert_eq!(terms[1]["attributes"][0]["ref"], "booking");
        // El nombre ya es de otro término: no se toca.
        assert_eq!(terms[2]["id"], "doctor");
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[1].contains("ya hay otro término booking"),
            "{notes:?}"
        );
        let tables =
            myfactory_dbschema::parse("CREATE TABLE public.reschedules (id text PRIMARY KEY);")
                .schema
                .tables;
        assert_eq!(
            tables_text(&tables, &names),
            "- public.reschedules (término: booking_reschedule): id text PK"
        );
    }

    #[tokio::test]
    async fn legacy_tables_guide_the_vocabulary() {
        let empty = FactSet::default();
        let tables = myfactory_dbschema::parse(
            "CREATE TABLE public.orders (id text PRIMARY KEY, total numeric NOT NULL,
               customer_id text REFERENCES public.customers(id));
             CREATE TABLE public.audit (id int PRIMARY KEY);",
        )
        .schema
        .tables;
        let mut answers: VecDeque<String> = shop_answers().into();
        // El modelo pone la tabla y las columnas; una tabla que no es del
        // módulo y una columna que no existe se quitan después.
        answers[0] = json!({"terms": [
            {"id": "order", "name": "Pedido", "table": "public.orders",
             "attributes": [{"id": "total", "type": "decimal", "required": true, "column": "total"},
                            {"id": "note", "type": "string", "column": "nota"}],
             "trace": [], "confidence": "high", "status": "extracted"},
            {"id": "settings", "name": "Ajustes", "table": "public.settings",
             "attributes": [{"id": "min_order_amount", "type": "decimal", "required": true, "column": "min"}],
             "trace": [], "confidence": "medium", "status": "extracted"}
        ]})
        .to_string();
        answers.push_back(flows_answer());
        answers.push_back(
            json!({"fixes": [{"file": "rules.json", "index": 1, "element": null}]}).to_string(),
        );
        let mut fake = Fake {
            answers,
            prompts: vec![],
            schemas: vec![],
            tier: Tier::Deep,
            tiers: vec![],
        };
        let input = Input {
            module: "orders",
            kind: Kind::Service,
            source: "",
            facts: &empty,
            others: &[],
            tables: &tables,
            names: &BTreeMap::new(),
            plan: Some(SHOP_PLAN),
        };
        let mut out = extract(&mut fake, &input, &|_| {}).await.unwrap();
        let p = &fake.prompts[0];
        assert!(p.contains("Tablas de la base de datos legacy"), "{p}");
        assert!(
            p.contains("- public.orders: id text PK, total numeric NOT NULL, customer_id text; FK customer_id → public.customers"),
            "{p}"
        );
        let check = check_tables(&mut out.set, &tables);
        let voc = out.set.vocabulary.as_ref().unwrap();
        let order = voc.terms.iter().find(|t| t.id == "order").unwrap();
        assert_eq!(order.table.as_deref(), Some("public.orders"));
        // El `id` lo pone add_ids, de la clave primaria de su tabla.
        assert_eq!(order.attributes[0].id, "id");
        assert_eq!(order.attributes[0].column.as_deref(), Some("id"));
        assert_eq!(order.attributes[1].column.as_deref(), Some("total"));
        assert_eq!(order.attributes[2].column, None);
        let settings = voc.terms.iter().find(|t| t.id == "settings").unwrap();
        assert_eq!(settings.table, None);
        assert_eq!(settings.attributes[0].id, "id");
        assert_eq!(settings.attributes[1].column, None);
        assert_eq!(check["total"], 2);
        assert_eq!(check["with_term"], 1);
        assert_eq!(check["missing"], json!(["public.audit"]));
        assert_eq!(check["dropped"].as_array().unwrap().len(), 2, "{check}");
        assert!(myfactory_rules::validate(&out.set, &Options::default()).is_valid());
    }

    #[tokio::test]
    async fn a_blank_plan_without_legacy_is_an_error() {
        let empty = FactSet::default();
        let mut fake = Fake {
            answers: VecDeque::new(),
            prompts: vec![],
            schemas: vec![],
            tier: Tier::Deep,
            tiers: vec![],
        };
        let input = Input {
            module: "orders",
            kind: Kind::Service,
            source: "",
            facts: &empty,
            others: &[],
            tables: &[],
            names: &BTreeMap::new(),
            plan: Some("# Plan de orders\n<!-- rellena -->\n## Responsabilidad\n- \n"),
        };
        let Err(CallError::Other(e)) = extract(&mut fake, &input, &|_| {}).await else {
            panic!("tenía que fallar");
        };
        assert!(e.to_string().contains("escribe su plan"), "{e}");
        assert!(fake.prompts.is_empty(), "no se llama al modelo");
    }

    #[tokio::test]
    async fn a_plan_guides_a_migrated_module() {
        let facts = shop_facts();
        let mut answers = service_answers();
        answers.push_back(
            json!({"fixes": [{"file": "rules.json", "index": 1, "element": null}]}).to_string(),
        );
        let mut fake = Fake {
            answers,
            prompts: vec![],
            schemas: vec![],
            tier: Tier::Deep,
            tiers: vec![],
        };
        let input = Input {
            module: "orders",
            kind: Kind::Service,
            source: "legacy/shop",
            facts: &facts,
            others: &[],
            tables: &[],
            names: &BTreeMap::new(),
            plan: Some("No migres los cupones.\n<!-- comentario -->"),
        };
        extract(&mut fake, &input, &|_| {}).await.unwrap();
        // Los hechos siguen siendo la fuente, y el plan va en cada paso.
        assert!(fake.prompts[0].contains("Hechos:"));
        assert!(
            fake.prompts
                .iter()
                .take(4)
                .all(|p| p.contains("<plan>\nNo migres los cupones.\n</plan>"))
        );
        assert!(fake.prompts.iter().all(|p| !p.contains("comentario")));
    }

    #[test]
    fn an_unreadable_element_does_not_break_its_file() {
        let mut files: Files = BTreeMap::new();
        files.insert(
            myfactory_rules::RULES.into(),
            json!({"version": "rules/v1", "rules": [
                {"id": "R-001", "kind": "constraint", "statement": "x", "trace": [], "confidence": "high", "status": "edited"}
            ]}),
        );
        files.insert(
            myfactory_rules::OPERATIONS.into(),
            json!({"version": "rules/v1", "operations": [
                {"id": "A", "kind": "query", "description": "d", "exposure": "internal",
                 "flow": [{"step": "check", "error": "X"}],
                 "trace": [], "confidence": "high", "status": "edited"}
            ]}),
        );
        let errors = unreadable(&files);
        let rule = &errors[&(myfactory_rules::RULES.to_owned(), 0)][0];
        assert!(
            rule.starts_with("rules[0]: no se puede leer") && rule.contains("constraint"),
            "{rule}"
        );
        // La operación se lee sin su flujo: el problema es del flujo.
        let op = &errors[&(myfactory_rules::OPERATIONS.to_owned(), 0)][0];
        assert!(
            op.starts_with("operations[0].flow: no se puede leer"),
            "{op}"
        );
        // Así se quita solo el flujo.
        let dropped = drop_broken_flows(&mut files, &errors);
        assert_eq!(dropped.len(), 1);
        assert!(
            unreadable(&files)
                .keys()
                .all(|(f, _)| f != myfactory_rules::OPERATIONS)
        );
    }

    #[test]
    fn stray_fields_in_a_flow_are_cleaned() {
        let mut op = json!({"id": "Login", "flow": [
            {"step": "load", "as": "user", "term": "user", "where": {"is_active": true}, "note": "x"},
            {"step": "call", "name": "issue", "description": "d", "as": "tokens", "outputs": []},
            {"step": "set", "target": "user.attempts", "value": 0},
            {"step": "return"}
        ]});
        normalize_flow(&mut op);
        assert_eq!(op["flow"][0]["where"]["is_active"], "true");
        assert!(op["flow"][0].get("note").is_none());
        assert_eq!(op["flow"][1]["as"], "tokens");
        assert_eq!(op["flow"][2]["value"], "0");
        // Un paso que no existe: fuera el flujo, no la operación.
        let mut op = json!({"id": "X", "flow": [{"step": "persist", "var": "x"}]});
        normalize_flow(&mut op);
        assert!(op.get("flow").is_none());
        assert_eq!(op["id"], "X");
    }

    #[test]
    fn a_broken_flow_costs_the_flow_not_the_operation() {
        let mut files: Files = BTreeMap::new();
        files.insert(
            myfactory_rules::OPERATIONS.into(),
            json!({"operations": [
                {"id": "A", "flow": [{"step": "return"}]},
                {"id": "B", "flow": [{"step": "return"}]}
            ]}),
        );
        let mut errors = BTreeMap::new();
        // A: solo errores de su flujo. B: también de la operación.
        errors.insert(
            (myfactory_rules::OPERATIONS.to_owned(), 0),
            vec!["operations[0].flow[0]: `x` no es una variable del flujo".to_owned()],
        );
        errors.insert(
            (myfactory_rules::OPERATIONS.to_owned(), 1),
            vec![
                "operations[1].flow[0]: mal".to_owned(),
                "operations[1].id: id no válido".to_owned(),
            ],
        );
        let dropped = drop_broken_flows(&mut files, &errors);
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].1, "A (su flujo)");
        let ops = &files[myfactory_rules::OPERATIONS]["operations"];
        assert!(ops[0].get("flow").is_none());
        assert!(ops[1].get("flow").is_some(), "B se descarta entera después");
    }

    #[test]
    fn reading_code_is_limited_to_the_source() {
        assert!(readable("legacy/shop", "legacy/shop/app/Order.php"));
        assert!(!readable("legacy/shop", "legacy/shopping/x.php"));
        assert!(!readable("legacy/shop", "legacy/shop/../../etc/passwd"));
        assert!(!readable("legacy/shop", "other/x.php"));
        assert_eq!(numbered("a\nb\nc\n", 2, 3), "    2| b\n    3| c\n");
        assert_eq!(numbered("a\n", 5, 9), "");
    }

    #[tokio::test]
    async fn the_model_can_search_the_graph() {
        let facts = shop_facts();
        let mut answers = service_answers();
        // Antes del vocabulario busca en el grafo y lee un trozo a la vez.
        answers.push_front(
            json!({"search": ["confirmOrder"], "read": [{"file": "legacy/shop/app/Order.php", "from": 1, "to": 3}]})
                .to_string(),
        );
        answers.push_back(
            json!({"fixes": [{"file": "rules.json", "index": 1, "element": null}]}).to_string(),
        );
        let mut fake = Fake {
            answers,
            prompts: vec![],
            schemas: vec![],
            tier: Tier::Deep,
            tiers: vec![],
        };
        let input = Input {
            module: "orders",
            kind: Kind::Service,
            source: "legacy/shop",
            facts: &facts,
            plan: None,
            others: &[],
            tables: &[],
            names: &BTreeMap::new(),
        };
        extract(&mut fake, &input, &|_| {}).await.unwrap();
        let second = &fake.prompts[1];
        assert!(second.contains("<busqueda>\n--- buscar `confirmOrder`\n- function confirmOrder — legacy/shop/app/Order.php:2"), "{second}");
        assert!(second.contains("<codigo>"), "{second}");
    }

    #[tokio::test]
    async fn the_model_can_ask_for_code() {
        let facts = shop_facts();
        let mut answers: VecDeque<String> = service_answers();
        // Antes del vocabulario pide dos trozos: uno válido y otro fuera.
        answers.push_front(
            json!({"read": [
                {"file": "legacy/shop/app/Models/Order.php", "from": 1, "to": 2},
                {"file": "/etc/passwd", "from": 1, "to": 5}
            ]})
            .to_string(),
        );
        answers.push_back(
            json!({"fixes": [{"file": "rules.json", "index": 1, "element": null}]}).to_string(),
        );
        let mut fake = Fake {
            answers,
            prompts: vec![],
            schemas: vec![],
            tier: Tier::Deep,
            tiers: vec![],
        };
        let input = Input {
            module: "orders",
            kind: Kind::Service,
            source: "legacy/shop",
            facts: &facts,
            plan: None,
            others: &[],
            tables: &[],
            names: &BTreeMap::new(),
        };
        let out = extract(&mut fake, &input, &|_| {}).await.unwrap();
        assert_eq!(out.report["counts"]["terms"], 2);
        let second = &fake.prompts[1];
        assert!(second.starts_with(&fake.prompts[0]), "la misma pregunta");
        assert!(second.contains("<codigo>\n--- legacy/shop/app/Models/Order.php:1-2\n    1| <?php\n    2| class Order {}\n"), "{second}");
        assert!(
            second.contains("--- /etc/passwd: no se puede leer: fuera del origen"),
            "{second}"
        );
    }

    #[test]
    fn lines_and_chunks() {
        let facts = shop_facts();
        let l: Vec<String> = facts.facts.iter().map(line).collect();
        assert_eq!(
            l[0],
            "[type:1] legacy/shop/app/Models/Order.php:4 (OrderController.confirm) type orm_model Order extends Model table orders { total: decimal:2 }"
        );
        assert!(
            l[1].ends_with("endpoint POST /orders/{id}/confirm"),
            "{}",
            l[1]
        );
        assert!(l[2].ends_with("if $order->total < config('shop.min') → throw new BelowMinimum"));
        let c = chunks(&l, 200);
        assert!(c.len() >= 3);
        assert_eq!(c.concat().lines().count(), l.len());
    }

    #[test]
    fn parses_json_with_noise() {
        assert_eq!(parse_json("```json\n{\"a\": 1}\n```").unwrap()["a"], 1);
        assert!(parse_json("nada").is_err());
        assert!(parse_json("{ roto").is_err());
    }

    #[test]
    fn merges_terms_and_renumbers_rules() {
        let a = json!({"terms": [{"id": "order", "attributes": [{"id": "total"}], "trace": [1]}]});
        let b = json!({"terms": [{"id": "order", "attributes": [{"id": "total"}, {"id": "status"}], "trace": [2]}, {"id": "customer"}]});
        let t = merge_terms(&[a, b]);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0]["attributes"].as_array().unwrap().len(), 2);
        assert_eq!(t[0]["trace"], json!([1, 2]));

        let tr = |f: &str, l: u32| json!([{"file": f, "line": l}]);
        let p1 = json!({"rules": [{"id": "R-001", "trace": tr("b.php", 5)}], "error_links": [{"operation": "Op", "error": "E", "rule": "R-001"}]});
        let p2 = json!({"rules": [{"id": "R-001", "trace": tr("a.php", 9)}], "decisions": [{"id": "D-007", "trace": tr("a.php", 1)}]});
        let (rules, decisions, links) = merge_rules(&[p1, p2]);
        // Ordenadas por origen: a.php primero.
        assert_eq!(rules[0]["trace"][0]["file"], "a.php");
        assert_eq!(
            (rules[0]["id"].as_str(), rules[1]["id"].as_str()),
            (Some("R-001"), Some("R-002"))
        );
        assert_eq!(decisions[0]["id"], "D-001");
        // El enlace del trozo 1 apuntaba a su R-001, que ahora es R-002.
        assert_eq!(
            links,
            [("Op".to_owned(), "E".to_owned(), "R-002".to_owned())]
        );
    }

    #[tokio::test]
    async fn extracts_repairs_and_measures_coverage() {
        let facts = shop_facts();
        let mut answers: VecDeque<String> = service_answers();
        // El validador rechaza R-002: el modelo la descarta.
        answers.push_back(
            json!({"fixes": [{"file": "rules.json", "index": 1, "element": null}]}).to_string(),
        );
        let mut fake = Fake {
            answers,
            prompts: vec![],
            schemas: vec![],
            tier: Tier::Deep,
            tiers: vec![],
        };
        let input = Input {
            module: "orders",
            kind: Kind::Service,
            source: "legacy/shop",
            facts: &facts,
            plan: None,
            others: &[],
            tables: &[],
            names: &BTreeMap::new(),
        };
        let stages = std::sync::Mutex::new(Vec::new());
        let progress = |s: String| stages.lock().unwrap().push(s);
        let out = extract(&mut fake, &input, &progress).await.unwrap();

        // Los scripts no se mandan al modelo.
        assert!(fake.prompts.iter().all(|p| !p.contains("scripts/fix.php")));
        assert_eq!(
            fake.prompts.len(),
            5,
            "vocabulario, operaciones, reglas, flujos y una corrección"
        );
        assert!(
            fake.prompts[3].contains("$user != null"),
            "la corrección lleva el elemento"
        );
        // Salida estructurada en vocabulario, operaciones y reglas; los
        // flujos (mapas) y la corrección (cualquier fichero) van sin esquema.
        assert_eq!(fake.schemas, [true, true, true, false, false]);
        // Vocabulario, operaciones y corrección con el modelo rápido; reglas y
        // flujos con el de razonar.
        use Tier::{Deep, Light};
        assert_eq!(fake.tiers, [Light, Light, Deep, Deep, Light]);

        let set = &out.set;
        let op = &set.operations.as_ref().unwrap().operations[0];
        // service: la exposición es interna, aunque el modelo dijera public.
        assert_eq!(op.exposure, myfactory_rules::Exposure::Internal);
        assert_eq!(op.rules, ["R-001"]);
        assert_eq!(op.errors[0].rules, ["R-001"]);
        // Su flujo, con el error nuevo que pidió.
        assert_eq!(op.flow.len(), 4);
        assert!(op.errors.iter().any(|e| e.id == "ORDER_NOT_FOUND"));
        // settings tenía confianza media: queda para revisar.
        let settings = set.term("settings").unwrap();
        assert_eq!(settings.status, Status::NeedsReview);
        assert!(myfactory_rules::validate(set, &Options::default()).is_valid());
        // El .proto sale de estas reglas.
        assert!(
            myfactory_rules::proto::generate("orders", set)
                .unwrap()
                .contains("rpc ConfirmOrder")
        );

        let r = &out.report;
        assert_eq!(r["counts"]["rules"], 1);
        assert_eq!(r["needs_review"], 1);
        assert_eq!(r["repaired"], 1);
        // Queda constancia de lo que se mandó a reparar.
        let req = &r["repair_requests"][0];
        assert_eq!(req["round"], 1);
        assert_eq!(req["file"], "rules.json");
        assert_eq!(req["id"], "R-002");
        assert!(!req["problems"].as_array().unwrap().is_empty());
        // branch:2 (la regla descartada) queda sin cubrir; branch:3 es un script.
        assert_eq!(r["coverage"]["total"], 2);
        assert_eq!(r["coverage"]["covered"], 1);
        assert_eq!(r["coverage"]["uncovered"][0]["id"], "branch:2");
        assert_eq!(stages.lock().unwrap().len(), 6);
        // Lo que gastó cada paso.
        let passes: Vec<&str> = r["passes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["pass"].as_str().unwrap())
            .collect();
        assert_eq!(
            passes,
            [
                "vocabulario",
                "operaciones",
                "reglas y decisiones",
                "flujos",
                "validación y reparación"
            ]
        );
        assert!(r["passes"][0]["input_tokens"].as_u64().unwrap() > 0);
        // Y cuánto tardó, con lo que estuvo el modelo y lo perdido en fallos.
        for p in r["passes"].as_array().unwrap() {
            assert!(p["seconds"].is_number(), "{p}");
            assert!(p["model_seconds"].is_number(), "{p}");
            assert_eq!(p["retries"], 0);
            assert_eq!(p["lost_seconds"], 0.0);
        }
    }

    #[tokio::test]
    async fn discards_what_cannot_be_repaired() {
        let facts = shop_facts();
        let mut answers: VecDeque<String> = service_answers();
        // El modelo no corrige nada en ninguna ronda.
        for _ in 0..REPAIR_ROUNDS {
            answers.push_back(json!({"fixes": []}).to_string());
        }
        let mut fake = Fake {
            answers,
            prompts: vec![],
            schemas: vec![],
            tier: Tier::Deep,
            tiers: vec![],
        };
        let input = Input {
            module: "orders",
            kind: Kind::Api,
            source: "legacy/shop",
            facts: &facts,
            plan: None,
            others: &[],
            tables: &[],
            names: &BTreeMap::new(),
        };
        let out = extract(&mut fake, &input, &|_| {}).await.unwrap();
        assert_eq!(out.report["counts"]["rules"], 1);
        let discarded = out.report["discarded"].as_array().unwrap();
        assert_eq!(discarded.len(), 1);
        assert_eq!(discarded[0]["id"], "R-002");
        assert_eq!(
            out.set.operations.unwrap().operations[0].exposure,
            myfactory_rules::Exposure::Public
        );
    }

    #[tokio::test]
    async fn frontend_skips_operations() {
        let facts = shop_facts();
        let answers = shop_answers();
        let rules_answer = json!({"rules": [
            {"id": "R-001", "kind": "obligation", "statement": "El importe total no puede ser negativo.",
             "condition": "order.total >= 0", "terms": ["order.total"], "applies_to": [],
             "trace": trace("branch:1", 20), "confidence": "high", "status": "extracted"}
        ]}).to_string();
        let screens_answer = json!({"screens": [
            {"id": "checkout", "name": "Confirmar pedido",
             "fields": [{"id": "total", "label": "Total", "term": "order.total", "rules": ["R-001"]}],
             "actions": [
                {"id": "confirm", "label": "Confirmar", "operation": "shop-api/ConfirmOrder", "navigates_to": "done"},
                {"id": "pay", "label": "Pagar", "operation": "Pay"}
             ],
             "trace": [{"file": "legacy/shop/web/Checkout.jsx", "line": 3}], "confidence": "high", "status": "extracted"},
            {"id": "done", "name": "Pedido confirmado",
             "trace": [{"file": "legacy/shop/web/Done.jsx", "line": 1}], "confidence": "medium", "status": "extracted"}
        ]}).to_string();
        let mut fake = Fake {
            answers: vec![answers[0].clone(), rules_answer, screens_answer].into(),
            prompts: vec![],
            schemas: vec![],
            tier: Tier::Deep,
            tiers: vec![],
        };
        let input = Input {
            module: "web",
            kind: Kind::Frontend,
            source: "legacy/shop/web",
            facts: &facts,
            plan: None,
            others: &[],
            tables: &[],
            names: &BTreeMap::new(),
        };
        let out = extract(&mut fake, &input, &|_| {}).await.unwrap();
        assert_eq!(fake.prompts.len(), 3, "vocabulario, reglas y pantallas");
        assert!(fake.prompts[2].contains("Paso 4 de 4") && fake.prompts[2].contains("R-001"));
        assert!(out.set.operations.is_none());
        assert_eq!(out.report["counts"]["rules"], 1);
        assert_eq!(out.report["counts"]["screens"], 2);
        assert_eq!(out.report["needs_review"], 2, "settings y la pantalla done");
        let screens = &out.set.screens.as_ref().unwrap().screens;
        assert_eq!(
            screens[0].actions[0].operation.as_deref(),
            Some("shop-api/ConfirmOrder")
        );
        assert_eq!(
            screens[0].actions[1].operation, None,
            "sin módulo no se puede citar"
        );
    }

    /// Las listas opcionales que faltan siguen faltando (no se convierten
    /// en `null`, que no se puede leer).
    #[test]
    fn missing_lists_stay_missing() {
        let mut files: Files = BTreeMap::new();
        files.insert("vocabulary.json".into(), json!({"version": VERSION, "terms": [
            {"id": "order", "name": "Pedido", "attributes": [{"id": "total", "type": "decimal"}],
             "confidence": "high", "status": "edited"}
        ]}));
        files.insert(
            "rules.json".into(),
            json!({"version": VERSION, "rules": [
                {"id": "R-001", "kind": "obligation", "statement": "El total no es negativo.",
                 "condition": "order.total >= 0", "confidence": "high", "status": "edited"}
            ]}),
        );
        files.insert(
            "screens.json".into(),
            json!({"version": VERSION, "screens": [
                {"id": "home", "name": "Inicio", "confidence": "high", "status": "edited"}
            ]}),
        );
        normalize(&mut files, Kind::Frontend, &BTreeSet::new());
        prune_references(&mut files);
        let (_, issues) = to_ruleset(&files);
        assert!(issues.is_empty(), "{issues:?}");
        assert!(files["rules.json"]["rules"][0].get("applies_to").is_none());
        assert!(files["screens.json"]["screens"][0].get("actions").is_none());
    }

    #[test]
    fn prunes_dangling_references() {
        let mut files: Files = BTreeMap::new();
        files.insert("vocabulary.json".into(), json!({"terms": [{"id": "order", "attributes": [{"id": "c", "type": "ref", "ref": "gone"}, {"id": "t", "type": "string"}]}]}));
        files.insert("operations.json".into(), json!({"operations": [{"id": "Op", "rules": ["R-001", "R-404"], "reads": ["order", "gone"], "errors": [{"id": "E", "rules": ["R-404"]}]}]}));
        files.insert("rules.json".into(), json!({"rules": [{"id": "R-001", "applies_to": ["Op", "Gone"], "terms": ["order.t", "gone.x"]}]}));
        prune_references(&mut files);
        assert_eq!(
            files["vocabulary.json"]["terms"][0]["attributes"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            files["operations.json"]["operations"][0]["rules"],
            json!(["R-001"])
        );
        assert_eq!(
            files["operations.json"]["operations"][0]["reads"],
            json!(["order"])
        );
        assert_eq!(
            files["operations.json"]["operations"][0]["errors"][0]["rules"],
            json!([])
        );
        assert_eq!(files["rules.json"]["rules"][0]["applies_to"], json!(["Op"]));
        assert_eq!(files["rules.json"]["rules"][0]["terms"], json!(["order.t"]));
    }

    #[test]
    fn lists_the_terms_a_rule_uses() {
        let mut files: Files = BTreeMap::new();
        files.insert(
            myfactory_rules::RULES.into(),
            json!({"version": VERSION, "rules": [
                {"id": "R-001", "terms": ["order.total"]},
                {"id": "R-002"}
            ]}),
        );
        let warn = |path: &str, msg: &str| {
            myfactory_rules::Issue::warning(myfactory_rules::RULES, path, msg)
        };
        let report = myfactory_rules::Report {
            issues: vec![
                warn(
                    "rules[0].terms",
                    &format!(
                        "{}order.total, order.status",
                        myfactory_rules::UNLISTED_TERMS
                    ),
                ),
                warn(
                    "rules[1].terms",
                    &format!("{}user", myfactory_rules::UNLISTED_TERMS),
                ),
                // Otros avisos no se tocan.
                warn("rules[1].statement", "otra cosa"),
            ],
        };
        assert_eq!(list_used_terms(&mut files, &report), 2);
        let rules = &files[myfactory_rules::RULES]["rules"];
        assert_eq!(rules[0]["terms"], json!(["order.total", "order.status"]));
        assert_eq!(rules[1]["terms"], json!(["user"]));
    }

    #[test]
    fn date_calls_become_words() {
        let mut op = json!({"id": "Login", "description": "Guarda now() como último acceso.",
            "flow": [{"step": "set", "target": "user.last_login", "value": "now()",
                      "description": "Date.now() en milisegundos y today()"}]});
        plain_words(&mut op);
        assert_eq!(
            op["description"],
            "Guarda la fecha y hora actual como último acceso."
        );
        assert_eq!(
            op["flow"][0]["description"],
            "la fecha y hora actual en milisegundos y la fecha de hoy"
        );
        // Las expresiones no son texto: no se tocan.
        assert_eq!(op["flow"][0]["value"], "now()");
    }

    #[test]
    fn types_are_checked_with_the_other_errors() {
        let mut files: Files = BTreeMap::new();
        files.insert(
            myfactory_rules::VOCABULARY.into(),
            json!({"version": VERSION, "terms": [
            {"id": "order", "name": "Pedido", "attributes": [
                {"id": "id", "type": "string", "required": true},
                {"id": "total", "type": "decimal", "required": true}],
             "trace": [], "confidence": "high", "status": "edited"},
            {"id": "settings", "name": "Ajustes", "attributes": [
                {"id": "min_order_amount", "type": "decimal", "required": true}],
             "trace": [], "confidence": "high", "status": "edited"}]}),
        );
        files.insert(myfactory_rules::RULES.into(), json!({"version": VERSION, "rules": [
            {"id": "R-001", "kind": "prohibition", "statement": "Un pedido no puede confirmarse por debajo del mínimo.",
             "condition": "order.total < settings.min_order_amount",
             "terms": ["order.total", "settings.min_order_amount"], "applies_to": ["ConfirmOrder"],
             "trace": [], "confidence": "high", "status": "edited"},
            // Con código en la condición: error del validador.
            {"id": "R-002", "kind": "obligation", "statement": "Hace falta un usuario.",
             "condition": "$user != null", "terms": [], "applies_to": [],
             "trace": [], "confidence": "high", "status": "edited"}]}));
        files.insert(myfactory_rules::OPERATIONS.into(), json!({"version": VERSION, "operations": [
            {"id": "ConfirmOrder", "kind": "command", "description": "Confirma un pedido.", "exposure": "internal",
             "input": [{"id": "order_id", "type": "string", "required": true}],
             "output": [{"id": "order", "type": "ref", "ref": "order", "required": true}],
             "errors": [{"id": "ORDER_BELOW_MINIMUM", "description": "No llega.", "rules": ["R-001"]},
                        {"id": "ORDER_NOT_FOUND", "description": "No existe.", "rules": []}],
             "rules": ["R-001"], "decisions": [], "reads": ["order", "settings"], "writes": ["order"],
             // Sin cargar settings: lo dicen los tipos, no el validador.
             "flow": [
                {"step": "load", "as": "order", "term": "order", "key": "input.order_id", "error": "ORDER_NOT_FOUND"},
                {"step": "check", "rule": "R-001", "error": "ORDER_BELOW_MINIMUM"},
                {"step": "return"}],
             "trace": [], "confidence": "high", "status": "edited"}]}));
        let errors = element_errors(&files, &validate(&files));
        let rules = &errors[&(myfactory_rules::RULES.to_owned(), 1)];
        assert!(
            rules.iter().any(|m| m.contains("rules[1].condition")),
            "{errors:?}"
        );
        let ops = &errors[&(myfactory_rules::OPERATIONS.to_owned(), 0)];
        assert!(
            ops.iter().any(|m| m.contains("usa `settings`")),
            "{errors:?}"
        );
    }
}
