//! Hechos (`facts/v1`): lo que dice el AST de cada fichero, en un formato
//! común a todos los lenguajes.
//!
//! Es la capa 2 de las reglas genéricas: de aquí el agente de extracción saca
//! el vocabulario, las operaciones y las reglas (capa 3, `myfactory-rules`).
//! Se extrae sin LLM, con el mismo árbol de tree-sitter que los símbolos.
//!
//! Los hechos sí pueden llevar fragmentos de código (una condición, una regla
//! de validación): son la entrada del agente, no el resultado. Por eso los
//! fragmentos se recortan a [`MAX_SNIPPET`] caracteres.
//!
//! Por ahora: JavaScript, TypeScript, PHP, Python y Java. Los demás lenguajes
//! no dan hechos (ver [`supports`]); sus endpoints sí, porque salen de
//! [`super::endpoints`].

mod java;
mod js;
mod php;
mod py;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use super::parse::Lang;

pub const VERSION: &str = "facts/v1";
/// Longitud máxima de un fragmento de código, en caracteres.
pub const MAX_SNIPPET: usize = 240;
/// Hechos por fichero: un fichero generado o gigante no debe llenar la tabla.
pub const MAX_PER_FILE: usize = 400;
/// Hechos por parte detectada que se guardan.
pub const MAX_PER_PART: usize = 20_000;
const MAX_DEPTH: usize = 400;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Fact {
    /// `branch:12`. Único dentro de un análisis; se asigna al final.
    #[serde(default)]
    pub id: String,
    /// Ruta del fichero. Mientras se analiza, relativa a la carpeta
    /// analizada; al guardarse, relativa al repositorio (`legacy/...`).
    #[serde(default)]
    pub file: String,
    pub line: usize,
    /// Clase, función o método que lo contiene (`OrderController.confirm`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    #[serde(flatten)]
    pub data: FactData,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FactData {
    /// Clase, interfaz, modelo de ORM o tipo con campos.
    Type {
        name: String,
        /// class, interface, type_alias u orm_model.
        source: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        extends: String,
        /// Tabla de un modelo de ORM, si se declara.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        table: String,
        fields: Vec<Field>,
    },
    /// Función, método o endpoint.
    Operation {
        name: String,
        params: Vec<Field>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        returns: String,
        /// Exportada o pública: la puede usar otro fichero.
        exported: bool,
        /// Si es un endpoint: método y ruta.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        http: Option<Http>,
        /// Qué recibe y qué responde un handler HTTP (JS/TS), si se ve.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        io: Option<Io>,
    },
    /// Condición que corta el flujo (cláusula de guarda).
    Branch {
        condition: String,
        /// throw, return, abort o http_error.
        outcome: String,
        /// Lo que se lanza o devuelve.
        detail: String,
    },
    /// Regla de una librería de validación.
    Validation {
        /// Campo validado.
        target: String,
        rules: Vec<String>,
        /// zod, joi, yup, class-validator, laravel...
        library: String,
    },
    /// Enum, constantes de una clase o tabla de valores (`switch`).
    Constant {
        name: String,
        /// enum, class_constants, const o switch.
        source: String,
        values: Vec<NamedValue>,
    },
    /// Lectura o escritura de una tabla o un modelo.
    DataAccess {
        entity: String,
        /// read, write, delete o unknown.
        operation: String,
        /// sql, eloquent, query_builder, prisma, orm, repository...
        via: String,
    },
    /// Configuración que lee el código: una variable de entorno o un
    /// fichero de configuración (`env.json`). Sin `name` (o con `resolved`
    /// a `false`), el nombre no se pudo saber aquí: lo intenta
    /// `resolve_config` con el resto del módulo y, si no, queda sin resolver.
    Config {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        name: String,
        /// env o file.
        source: String,
        /// process.env, import.meta.env, destructuring, helper:<función>,
        /// readFileSync, .env.example... Mientras no se resuelve una función
        /// auxiliar: `helper:<función>:<parámetro>`.
        via: String,
        /// Fichero de configuración (`env.json`), si `source` es `file`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        file_path: String,
        /// Valor por defecto literal (`process.env.X || '2'`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
        /// Tiene alternativa (`||`, `??`, valor por defecto) o es un campo
        /// opcional del tipo.
        #[serde(default)]
        optional: bool,
        resolved: bool,
        /// La expresión, si no se resolvió.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },
    /// Llamada a algo de fuera: HTTP, correo, colas.
    ExternalCall {
        target: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        method: String,
        /// fetch, axios, http, guzzle, curl, mail, queue...
        via: String,
    },
}

impl FactData {
    pub fn kind(&self) -> &'static str {
        match self {
            FactData::Type { .. } => "type",
            FactData::Operation { .. } => "operation",
            FactData::Branch { .. } => "branch",
            FactData::Validation { .. } => "validation",
            FactData::Constant { .. } => "constant",
            FactData::DataAccess { .. } => "data_access",
            FactData::ExternalCall { .. } => "external_call",
            FactData::Config { .. } => "config",
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Field {
    pub name: String,
    /// Tipo tal como está escrito ('' si no hay).
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty")]
    pub type_hint: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct NamedValue {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
}

/// La entrada y las respuestas de un handler HTTP, sacadas del AST: los
/// campos que lee de `req.body`, `req.query` y `req.params` (o de sus tipos
/// y decoradores), las respuestas con estado y quién lo atiende.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Io {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body: Vec<Field>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub query: Vec<Field>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<Field>,
    /// Tipo o esquema del cuerpo entero (`CreateOrderDto`, `createOrderSchema`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body_type: String,
    /// Tipo o esquema de la query entera.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub query_type: String,
    /// Respuestas con estado explícito (`res.status(404).json(...)`,
    /// `throw new NotFoundException(...)`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<Reply>,
    /// Lo que corre antes del handler (`authenticate`, `requireRole('admin')`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub middlewares: Vec<String>,
    /// La función que lo atiende, si está en otro sitio (`ordersController.create`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub handler: String,
}

impl Io {
    pub fn is_empty(&self) -> bool {
        *self == Io::default()
    }
}

/// Una línea con lo que recibe y responde un handler, para el prompt:
/// `body {email: string, password} · responde 201, 404 "Not found" · antes: auth`.
pub fn io_summary(io: &Io) -> String {
    let fields = |fs: &[Field]| {
        fs.iter()
            .map(|f| {
                let opt = if f.optional { "?" } else { "" };
                if f.type_hint.is_empty() {
                    format!("{}{opt}", f.name)
                } else {
                    format!("{}{opt}: {}", f.name, f.type_hint)
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut parts = Vec::new();
    for (label, fs, ty) in [
        ("path", &io.path, ""),
        ("body", &io.body, io.body_type.as_str()),
        ("query", &io.query, io.query_type.as_str()),
    ] {
        match (fs.is_empty(), ty.is_empty()) {
            (true, true) => {}
            (false, true) => parts.push(format!("{label} {{{}}}", fields(fs))),
            (true, false) => parts.push(format!("{label}: {ty}")),
            (false, false) => parts.push(format!("{label}: {ty} {{{}}}", fields(fs))),
        }
    }
    if !io.replies.is_empty() {
        let rs: Vec<String> = io
            .replies
            .iter()
            .map(|r| {
                if r.detail.is_empty() {
                    r.status.to_string()
                } else {
                    format!("{} {:?}", r.status, r.detail)
                }
            })
            .collect();
        parts.push(format!("responde {}", rs.join(", ")));
    }
    if !io.middlewares.is_empty() {
        parts.push(format!("antes: {}", io.middlewares.join(", ")));
    }
    if !io.handler.is_empty() {
        parts.push(format!("lo atiende {}", io.handler));
    }
    parts.join(" · ")
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    /// El mensaje o lo que se devuelve, recortado.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Http {
    pub method: String,
    pub route: String,
}

/// Los hechos de una parte detectada, como se guardan.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct FactSet {
    pub version: String,
    /// Se descartaron hechos por pasar de [`MAX_PER_PART`].
    #[serde(default)]
    pub truncated: bool,
    pub facts: Vec<Fact>,
}

impl FactSet {
    pub fn new(mut facts: Vec<Fact>) -> Self {
        let truncated = facts.len() > MAX_PER_PART;
        facts.truncate(MAX_PER_PART);
        Self {
            version: VERSION.to_owned(),
            truncated,
            facts,
        }
    }

    /// Cuántos hay de cada tipo.
    pub fn counts(&self) -> BTreeMap<&'static str, usize> {
        counts(&self.facts)
    }
}

pub fn counts(facts: &[Fact]) -> BTreeMap<&'static str, usize> {
    let mut out = BTreeMap::new();
    for f in facts {
        *out.entry(f.data.kind()).or_default() += 1;
    }
    out
}

/// Lenguajes de los que se extraen hechos.
pub fn supports(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx | Lang::Php | Lang::Python | Lang::Java
    )
}

/// Llamada con algún argumento literal en MAYÚSCULAS (`readInt("MAX", 10)`):
/// con ellas se resuelven las funciones auxiliares que leen el entorno con
/// un nombre que reciben (`process.env[name]`). No es un hecho.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CallSite {
    /// Último nombre de lo que se llama (`readInt`, `this.cfg.readInt` → `readInt`).
    pub callee: String,
    /// Cada argumento: su texto si es un literal de texto.
    pub args: Vec<Option<String>>,
    pub line: usize,
}

/// Lo que sale de un fichero: sus hechos y sus llamadas con nombres.
#[derive(Debug, Clone, Default)]
pub struct Extracted {
    pub facts: Vec<Fact>,
    pub calls: Vec<CallSite>,
}

/// Hechos de un fichero ya analizado. `file` e `id` quedan vacíos.
pub fn extract(lang: Lang, root: Node, src: &[u8]) -> Vec<Fact> {
    extract_all(lang, root, src).facts
}

/// Hechos y llamadas de un fichero ya analizado.
pub fn extract_all(lang: Lang, root: Node, src: &[u8]) -> Extracted {
    let mut cx = Cx {
        src,
        facts: Vec::new(),
        calls: Vec::new(),
    };
    match lang {
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => js::walk(&mut cx, root, "", 0),
        Lang::Php => php::walk(&mut cx, root, "", 0),
        Lang::Python => py::walk(&mut cx, root, "", 0),
        Lang::Java => java::walk(&mut cx, root, "", 0),
        _ => {}
    }
    cx.facts.sort_by_key(|f| f.line);
    Extracted {
        facts: cx.facts,
        calls: cx.calls,
    }
}

/// Pone los ids (`<tipo>:<n>`, contando por tipo) en el orden dado.
pub fn assign_ids(facts: &mut [Fact]) {
    let mut next: BTreeMap<&'static str, usize> = BTreeMap::new();
    for f in facts {
        let n = next.entry(f.data.kind()).or_insert(0);
        *n += 1;
        f.id = format!("{}:{n}", f.data.kind());
    }
}

/// Estado de la extracción de un fichero.
pub(crate) struct Cx<'a> {
    pub src: &'a [u8],
    pub facts: Vec<Fact>,
    pub calls: Vec<CallSite>,
}

impl Cx<'_> {
    pub fn push(&mut self, node: Node, scope: &str, data: FactData) {
        if self.facts.len() < MAX_PER_FILE {
            self.facts.push(Fact {
                id: String::new(),
                file: String::new(),
                line: node.start_position().row + 1,
                scope: scope.to_owned(),
                data,
            });
        }
    }

    pub fn text(&self, n: Node) -> &str {
        n.utf8_text(self.src).unwrap_or("")
    }

    /// Texto recortado, en una línea.
    pub fn snippet(&self, n: Node) -> String {
        snippet(self.text(n))
    }

    pub fn deep(depth: usize) -> bool {
        depth > MAX_DEPTH
    }
}

/// Texto en una sola línea, con los espacios juntos y recortado.
pub fn snippet(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= MAX_SNIPPET {
        one
    } else {
        let mut cut: String = one.chars().take(MAX_SNIPPET - 1).collect();
        cut.push('…');
        cut
    }
}

/// Quita un par de paréntesis exteriores: `(a && f(b))` → `a && f(b)`.
pub fn unparen(s: &str) -> &str {
    let t = s.trim();
    t.strip_prefix('(')
        .and_then(|x| x.strip_suffix(')'))
        .map(str::trim)
        .unwrap_or(t)
}

/// Une `Clase` y `método` en `Clase.método`.
pub fn join_scope(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}.{name}")
    }
}

/// Qué hace un método de acceso a datos según su nombre.
pub fn access_kind(method: &str) -> &'static str {
    let m = method.to_ascii_lowercase();
    const DELETE: &[&str] = &[
        "delete",
        "destroy",
        "remove",
        "truncate",
        "forcedelete",
        "softdelete",
    ];
    const WRITE: &[&str] = &[
        "create",
        "insert",
        "update",
        "save",
        "upsert",
        "increment",
        "decrement",
        "push",
        "attach",
        "detach",
        "sync",
        "fill",
        "replace",
        "bulkcreate",
        "persist",
        "merge",
    ];
    const READ: &[&str] = &[
        "find",
        "get",
        "first",
        "all",
        "where",
        "select",
        "count",
        "aggregate",
        "exists",
        "pluck",
        "paginate",
        "query",
        "sum",
        "avg",
        "max",
        "min",
        "with",
        "latest",
        "oldest",
        "value",
        "load",
        "distinct",
        "lookup",
    ];
    if DELETE.iter().any(|p| m.starts_with(p)) {
        "delete"
    } else if WRITE.iter().any(|p| m.starts_with(p)) {
        "write"
    } else if READ.iter().any(|p| m.starts_with(p)) {
        "read"
    } else {
        "unknown"
    }
}

/// Si el nombre de un método es de acceso a datos de un ORM.
pub fn is_orm_method(method: &str) -> bool {
    const METHODS: &[&str] = &[
        "find",
        "findOne",
        "findAll",
        "findByPk",
        "findById",
        "findOrFail",
        "findMany",
        "findUnique",
        "findFirst",
        "findOneBy",
        "findBy",
        "firstOrCreate",
        "firstOrNew",
        "updateOrCreate",
        "create",
        "createMany",
        "insert",
        "insertMany",
        "update",
        "updateOne",
        "updateMany",
        "upsert",
        "save",
        "destroy",
        "delete",
        "deleteOne",
        "deleteMany",
        "remove",
        "count",
        "countDocuments",
        "aggregate",
        "where",
        "whereIn",
        "all",
        "query",
        "with",
        "first",
        "firstOrFail",
        "paginate",
        "pluck",
        "exists",
    ];
    METHODS.contains(&method)
}

static SQL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?is)^\s*(select\b.*?\bfrom|insert\s+into|update|delete\s+from)\s+[`"\[]?([A-Za-z_][\w.]*)"#,
    )
    .unwrap()
});

/// Tabla y operación de una consulta SQL escrita en un texto.
pub fn sql_access(s: &str) -> Option<(String, &'static str)> {
    let c = SQL.captures(s)?;
    let verb = c.get(1)?.as_str().to_ascii_lowercase();
    let table = c.get(2)?.as_str().rsplit('.').next()?.to_owned();
    let op = if verb.starts_with("select") {
        "read"
    } else if verb.starts_with("delete") {
        "delete"
    } else {
        "write"
    };
    Some((table, op))
}

/// Estado HTTP de error (4xx o 5xx) en un texto, si lo hay.
pub fn http_error_status(s: &str) -> Option<&str> {
    static STATUS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([45][0-9]{2})\b").unwrap());
    STATUS
        .captures(s)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
}

/// Es un nombre en PascalCase (una clase).
pub fn is_pascal(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase())
        && s.chars().any(|c| c.is_ascii_lowercase())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Es un nombre en SCREAMING_SNAKE_CASE (una constante).
pub fn is_screaming(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase())
        && s.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql() {
        assert_eq!(
            sql_access("SELECT id, total FROM orders WHERE id = ?"),
            Some(("orders".into(), "read"))
        );
        assert_eq!(
            sql_access("insert into shop.order_lines (a) values (1)"),
            Some(("order_lines".into(), "write"))
        );
        assert_eq!(
            sql_access("DELETE FROM customers"),
            Some(("customers".into(), "delete"))
        );
        assert_eq!(
            sql_access("UPDATE orders SET x = 1"),
            Some(("orders".into(), "write"))
        );
        assert_eq!(sql_access("Select your plan"), None);
    }

    #[test]
    fn access_kinds() {
        assert_eq!(access_kind("findUnique"), "read");
        assert_eq!(access_kind("updateOrCreate"), "write");
        assert_eq!(access_kind("forceDelete"), "delete");
        assert_eq!(access_kind("frobnicate"), "unknown");
    }

    #[test]
    fn snippets_are_cut() {
        assert_eq!(snippet("a\n   b"), "a b");
        let long = "x".repeat(500);
        assert_eq!(snippet(&long).chars().count(), MAX_SNIPPET);
    }

    #[test]
    fn ids_count_per_kind() {
        let f = |data| Fact {
            id: String::new(),
            file: String::new(),
            line: 1,
            scope: String::new(),
            data,
        };
        let br = || FactData::Branch {
            condition: "x".into(),
            outcome: "throw".into(),
            detail: String::new(),
        };
        let ty = FactData::Type {
            name: "A".into(),
            source: "class".into(),
            extends: String::new(),
            table: String::new(),
            fields: vec![],
        };
        let mut v = vec![f(br()), f(ty), f(br())];
        assert_eq!(v[0].data.kind(), "branch");
        assign_ids(&mut v);
        let ids: Vec<&str> = v.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["branch:1", "type:1", "branch:2"]);
        // Mismo formato que exige myfactory-rules en `trace.fact`.
        let json = serde_json::to_value(&v[0]).unwrap();
        assert_eq!(json["kind"], "branch");
        let back: Fact = serde_json::from_value(json).unwrap();
        assert_eq!(back, v[0]);
    }
}
