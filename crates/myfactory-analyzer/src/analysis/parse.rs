//! Símbolos e imports con tree-sitter.
//!
//! Los símbolos salen de las consultas `tags.scm` de cada gramática (las
//! capturas `@definition.*` con su `@name`). Los imports se sacan recorriendo
//! el árbol, porque cada lenguaje los escribe de una forma; aquí solo se
//! extraen tal cual y [`super::resolve`] los convierte en ficheros o paquetes.

use std::sync::LazyLock;

use tree_sitter::{Language, Node, Parser, Query, QueryCursor, StreamingIterator};

/// Lenguajes con gramática.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    JavaScript,
    TypeScript,
    Tsx,
    Python,
    Java,
    Go,
    Rust,
    Php,
    CSharp,
    Ruby,
}

impl Lang {
    pub fn from_path(path: &str) -> Option<Self> {
        let ext = path.rsplit_once('.')?.1.to_lowercase();
        Some(match ext.as_str() {
            "js" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "py" => Self::Python,
            "java" => Self::Java,
            "go" => Self::Go,
            "rs" => Self::Rust,
            "php" => Self::Php,
            "cs" => Self::CSharp,
            "rb" => Self::Ruby,
            _ => return None,
        })
    }

    fn language(self) -> Language {
        match self {
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Php => tree_sitter_php::LANGUAGE_PHP.into(),
            Self::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Self::Ruby => tree_sitter_ruby::LANGUAGE.into(),
        }
    }

    fn tags_source(self) -> String {
        const JS: &str = include_str!("../../queries/javascript-tags.scm");
        const TS: &str = include_str!("../../queries/typescript-tags.scm");
        match self {
            Self::JavaScript => JS.to_owned(),
            Self::TypeScript | Self::Tsx => format!("{JS}\n{TS}"),
            Self::Python => tree_sitter_python::TAGS_QUERY.to_owned(),
            Self::Java => tree_sitter_java::TAGS_QUERY.to_owned(),
            Self::Go => tree_sitter_go::TAGS_QUERY.to_owned(),
            Self::Rust => tree_sitter_rust::TAGS_QUERY.to_owned(),
            Self::Php => include_str!("../../queries/php-tags.scm").to_owned(),
            Self::CSharp => tree_sitter_c_sharp::TAGS_QUERY.to_owned(),
            Self::Ruby => tree_sitter_ruby::TAGS_QUERY.to_owned(),
        }
    }

    const ALL: [Lang; 10] = [
        Self::JavaScript,
        Self::TypeScript,
        Self::Tsx,
        Self::Python,
        Self::Java,
        Self::Go,
        Self::Rust,
        Self::Php,
        Self::CSharp,
        Self::Ruby,
    ];
}

/// Consulta de símbolos de cada lenguaje, compilada una vez.
static TAGS: LazyLock<Vec<(Lang, Query)>> = LazyLock::new(|| {
    Lang::ALL
        .iter()
        .map(|&l| {
            let q = Query::new(&l.language(), &l.tags_source())
                .unwrap_or_else(|e| panic!("consulta de símbolos de {l:?} no válida: {e}"));
            (l, q)
        })
        .collect()
});

fn tags(lang: Lang) -> &'static Query {
    &TAGS
        .iter()
        .find(|(l, _)| *l == lang)
        .expect("todas compiladas")
        .1
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// function, method, class, interface, module, type, constant...
    pub kind: String,
    pub line: usize,
}

/// Import tal como está escrito.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawImport {
    /// Especificador de módulo: `./x`, `react`, `github.com/a/b`, `os.path`...
    Module(String),
    /// Python: `from <module> import <names>` (los nombres pueden ser submódulos).
    PythonFrom { module: String, names: Vec<String> },
    /// Rust: `mod x;` (fichero hermano).
    RustMod(String),
    /// Ruby: `require_relative`.
    Relative(String),
}

/// Llamada que puede declarar una ruta HTTP (JS/TS): `obj.get('/x', ...)`,
/// `obj.route({ method, url })` o `obj.route('/x').get(...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteCall {
    /// Último identificador del objeto (`fastify`, `router`, `app`...).
    pub object: String,
    /// get, post... en minúsculas.
    pub method: String,
    pub route: String,
    pub line: usize,
}

/// Un router montado bajo un prefijo (JS/TS): `app.use('/api/orders', orders)`,
/// `router.use('/x', require('./x'))` o `app.register(plugin, { prefix: '/x' })`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub prefix: String,
    /// El identificador montado (`orders`) o, con `require('./x')`, el módulo.
    pub target: String,
    /// `target` es un especificador de módulo, no un identificador.
    pub is_module: bool,
}

#[derive(Debug, Default, Clone)]
pub struct Parsed {
    pub symbols: Vec<Symbol>,
    pub imports: Vec<RawImport>,
    /// Solo JS/TS.
    pub route_calls: Vec<RouteCall>,
    /// JS/TS: routers montados bajo un prefijo.
    pub mounts: Vec<Mount>,
    /// JS/TS: nombre importado → módulo (`orders` → `./routes/orders`).
    pub bindings: Vec<(String, String)>,
    /// Hubo errores de sintaxis (el árbol se usa igual).
    pub has_errors: bool,
    /// Hechos (`facts/v1`), sin fichero ni id. Vacío si el lenguaje no da hechos.
    pub facts: Vec<super::facts::Fact>,
    /// Llamadas con nombres en MAYÚSCULAS (para resolver la configuración).
    pub calls: Vec<super::facts::CallSite>,
}

/// Analiza un fichero. `None` si el lenguaje no tiene gramática o no se pudo
/// analizar.
pub fn parse(lang: Lang, source: &str) -> Option<Parsed> {
    let mut parser = Parser::new();
    parser.set_language(&lang.language()).ok()?;
    let tree = parser.parse(source, None)?;
    let root = tree.root_node();
    let bytes = source.as_bytes();
    let mut out = Parsed {
        has_errors: root.has_error(),
        ..Default::default()
    };

    // Símbolos.
    let query = tags(lang);
    let names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, root, bytes);
    let mut seen = std::collections::HashSet::new();
    while let Some(m) = matches.next() {
        let mut name = None;
        let mut kind = None;
        let mut line = 0;
        for c in m.captures {
            let cap = names[c.index as usize];
            if cap == "name" {
                name = c.node.utf8_text(bytes).ok();
            } else if let Some(k) = cap.strip_prefix("definition.") {
                kind = Some(k);
                line = c.node.start_position().row + 1;
            }
        }
        if let (Some(name), Some(kind)) = (name, kind) {
            let name = name.trim();
            if !name.is_empty() && seen.insert((name.to_owned(), line)) {
                out.symbols.push(Symbol {
                    name: name.to_owned(),
                    kind: kind.to_owned(),
                    line,
                });
            }
        }
    }
    out.symbols.sort_by_key(|s| s.line);

    // Imports y, en JS/TS, llamadas que declaran rutas.
    collect_imports(lang, root, bytes, &mut out.imports, 0);
    if matches!(lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx) {
        collect_route_calls(root, bytes, &mut out.route_calls, 0);
        collect_mounts(root, bytes, &mut out.mounts, &mut out.bindings, 0);
    }
    if super::facts::supports(lang) {
        let e = super::facts::extract_all(lang, root, bytes);
        out.facts = e.facts;
        out.calls = e.calls;
    }
    Some(out)
}

const HTTP_METHODS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "del", "all", "options", "head",
];

/// Último identificador de una expresión (`this.app.router` → `router`).
fn last_identifier(n: Node, src: &[u8]) -> String {
    match n.kind() {
        "member_expression" => n
            .child_by_field_name("property")
            .map(|p| text(p, src).to_owned())
            .unwrap_or_default(),
        "identifier" | "this" => text(n, src).to_owned(),
        _ => String::new(),
    }
}

/// Valor de texto de la propiedad `key` de un objeto literal.
fn object_string(obj: Node, key: &str, src: &[u8]) -> Option<String> {
    let mut c = obj.walk();
    obj.named_children(&mut c)
        .filter(|p| p.kind() == "pair")
        .find(|p| {
            p.child_by_field_name("key")
                .is_some_and(|k| text(k, src).trim_matches(['\'', '"']) == key)
        })
        .and_then(|p| p.child_by_field_name("value"))
        .and_then(|v| string_value(v, src))
}

fn collect_route_calls(node: Node, src: &[u8], out: &mut Vec<RouteCall>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    if node.kind() == "call_expression"
        && let Some(f) = node.child_by_field_name("function")
        && f.kind() == "member_expression"
        && let (Some(obj), Some(prop)) = (
            f.child_by_field_name("object"),
            f.child_by_field_name("property"),
        )
        && let Some(args) = node.child_by_field_name("arguments")
    {
        let method = text(prop, src).to_lowercase();
        let line = node.start_position().row + 1;
        let mut c = args.walk();
        let first = args.named_children(&mut c).next();
        if HTTP_METHODS.contains(&method.as_str()) {
            let route = first.and_then(|a| match a.kind() {
                "string" | "template_string" => string_value(a, src),
                _ => None,
            });
            // obj.route('/x').get(...)
            let chained = (obj.kind() == "call_expression")
                .then(|| obj.child_by_field_name("function"))
                .flatten()
                .filter(|g| {
                    g.kind() == "member_expression"
                        && g.child_by_field_name("property")
                            .is_some_and(|p| text(p, src) == "route")
                });
            if let Some(route) = route.filter(|r| r.starts_with('/')) {
                out.push(RouteCall {
                    object: last_identifier(obj, src),
                    method: if method == "del" {
                        "delete".into()
                    } else {
                        method
                    },
                    route,
                    line,
                });
            } else if let Some(g) = chained
                && let Some(route) = obj
                    .child_by_field_name("arguments")
                    .and_then(|a| first_string_arg(a, src))
            {
                out.push(RouteCall {
                    object: g
                        .child_by_field_name("object")
                        .map(|o| last_identifier(o, src))
                        .unwrap_or_default(),
                    method,
                    route,
                    line,
                });
            }
        } else if method == "route"
            && let Some(o) = first.filter(|a| a.kind() == "object")
            && let Some(url) =
                object_string(o, "url", src).or_else(|| object_string(o, "path", src))
        {
            // Fastify / hapi: route({ method: 'POST', url: '/x' })
            let m = object_string(o, "method", src).unwrap_or_else(|| "any".into());
            out.push(RouteCall {
                object: last_identifier(obj, src),
                method: m.to_lowercase(),
                route: url,
                line,
            });
        }
    }
    let mut c = node.walk();
    for child in node.children(&mut c) {
        collect_route_calls(child, src, out, depth + 1);
    }
}

/// `require('./x')` → `./x`.
fn required(n: Node, src: &[u8]) -> Option<String> {
    if n.kind() != "call_expression" {
        return None;
    }
    let f = n.child_by_field_name("function")?;
    if !matches!(text(f, src), "require" | "import") {
        return None;
    }
    first_string_arg(n.child_by_field_name("arguments")?, src)
}

fn collect_mounts(
    node: Node,
    src: &[u8],
    mounts: &mut Vec<Mount>,
    bindings: &mut Vec<(String, String)>,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        return;
    }
    match node.kind() {
        // import orders from './routes/orders'; import { a as b } from '...'
        "import_statement" => {
            if let Some(spec) = node
                .child_by_field_name("source")
                .and_then(|s| string_value(s, src))
            {
                let mut stack = vec![node];
                while let Some(n) = stack.pop() {
                    let mut c = n.walk();
                    for ch in n.named_children(&mut c) {
                        match ch.kind() {
                            "import_clause" | "named_imports" => stack.push(ch),
                            "identifier" => bindings.push((text(ch, src).to_owned(), spec.clone())),
                            "import_specifier" => {
                                let name = ch
                                    .child_by_field_name("alias")
                                    .or_else(|| ch.child_by_field_name("name"));
                                if let Some(n) = name {
                                    bindings.push((text(n, src).to_owned(), spec.clone()));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            return;
        }
        // const orders = require('./routes/orders')
        "variable_declarator" => {
            if let (Some(name), Some(spec)) = (
                node.child_by_field_name("name"),
                node.child_by_field_name("value")
                    .and_then(|v| required(v, src)),
            ) {
                match name.kind() {
                    "identifier" => bindings.push((text(name, src).to_owned(), spec)),
                    "object_pattern" => {
                        let mut c = name.walk();
                        for p in name.named_children(&mut c) {
                            let n = match p.kind() {
                                "shorthand_property_identifier_pattern" => Some(p),
                                "pair_pattern" => p.child_by_field_name("value"),
                                _ => None,
                            };
                            if let Some(n) = n {
                                bindings.push((text(n, src).to_owned(), spec.clone()));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "call_expression" => {
            if let Some(f) = node.child_by_field_name("function")
                && f.kind() == "member_expression"
                && let Some(prop) = f.child_by_field_name("property")
                && let Some(args) = node.child_by_field_name("arguments")
            {
                let mut c = args.walk();
                let list: Vec<Node> = args
                    .named_children(&mut c)
                    .filter(|n| n.kind() != "comment")
                    .collect();
                let target = |n: Node| -> Option<(String, bool)> {
                    match n.kind() {
                        "identifier" | "member_expression" => {
                            Some((last_identifier(n, src), false))
                        }
                        _ => required(n, src).map(|s| (s, true)),
                    }
                };
                match text(prop, src) {
                    // app.use('/api', auth, router): el último es el router.
                    "use" if list.len() >= 2 => {
                        if let Some(prefix) =
                            string_value(list[0], src).filter(|p| p.starts_with('/'))
                            && let Some((t, is_module)) = list.last().and_then(|n| target(*n))
                            && !t.is_empty()
                        {
                            mounts.push(Mount {
                                prefix,
                                target: t,
                                is_module,
                            });
                        }
                    }
                    // fastify.register(plugin, { prefix: '/x' })
                    "register" if list.len() >= 2 => {
                        if let Some(prefix) = (list[1].kind() == "object")
                            .then(|| object_string(list[1], "prefix", src))
                            .flatten()
                            && let Some((t, is_module)) = target(list[0])
                            && !t.is_empty()
                        {
                            mounts.push(Mount {
                                prefix,
                                target: t,
                                is_module,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        collect_mounts(child, src, mounts, bindings, depth + 1);
    }
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    n.utf8_text(src).unwrap_or("")
}

/// Contenido de un literal de texto, sin comillas. `None` si es una plantilla
/// con interpolación.
fn string_value(n: Node, src: &[u8]) -> Option<String> {
    let t = text(n, src).trim();
    if t.contains("${") || t.contains("#{") {
        return None;
    }
    let t = t.trim_start_matches(['r', 'b', '@']);
    let v = t.trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    (!v.is_empty()).then(|| v.to_owned())
}

fn first_string_arg(args: Node, src: &[u8]) -> Option<String> {
    let mut c = args.walk();
    let first = args.named_children(&mut c).next()?;
    match first.kind() {
        "string"
        | "template_string"
        | "interpreted_string_literal"
        | "string_literal"
        | "encapsed_string" => string_value(first, src),
        // Ruby: argument_list > string
        _ => None,
    }
}

const MAX_DEPTH: usize = 200;

fn collect_imports(lang: Lang, node: Node, src: &[u8], out: &mut Vec<RawImport>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let kind = node.kind();
    let mut descend = true;
    match lang {
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => match kind {
            "import_statement" | "export_statement" => {
                if let Some(s) = node
                    .child_by_field_name("source")
                    .and_then(|s| string_value(s, src))
                {
                    out.push(RawImport::Module(s));
                }
            }
            "call_expression" => {
                let f = node.child_by_field_name("function");
                let is_import = f.is_some_and(|f| {
                    f.kind() == "import" || (f.kind() == "identifier" && text(f, src) == "require")
                });
                if is_import
                    && let Some(s) = node
                        .child_by_field_name("arguments")
                        .and_then(|a| first_string_arg(a, src))
                {
                    out.push(RawImport::Module(s));
                }
            }
            _ => {}
        },
        Lang::Python => match kind {
            "import_statement" => {
                let mut c = node.walk();
                for n in node.children_by_field_name("name", &mut c) {
                    let m = if n.kind() == "aliased_import" {
                        n.child_by_field_name("name").map(|x| text(x, src))
                    } else {
                        Some(text(n, src))
                    };
                    if let Some(m) = m {
                        out.push(RawImport::Module(m.to_owned()));
                    }
                }
                descend = false;
            }
            "import_from_statement" => {
                let module = node
                    .child_by_field_name("module_name")
                    .map(|m| text(m, src).to_owned())
                    .unwrap_or_default();
                let mut c = node.walk();
                let names = node
                    .children_by_field_name("name", &mut c)
                    .filter_map(|n| {
                        let n = if n.kind() == "aliased_import" {
                            n.child_by_field_name("name")?
                        } else {
                            n
                        };
                        Some(text(n, src).to_owned())
                    })
                    .collect();
                out.push(RawImport::PythonFrom { module, names });
                descend = false;
            }
            _ => {}
        },
        Lang::Java => {
            if kind == "import_declaration" {
                let t = text(node, src)
                    .trim_start_matches("import")
                    .trim()
                    .trim_start_matches("static")
                    .trim()
                    .trim_end_matches(';')
                    .trim();
                out.push(RawImport::Module(t.to_owned()));
                descend = false;
            }
        }
        Lang::Go => {
            if kind == "import_spec"
                && let Some(s) = node
                    .child_by_field_name("path")
                    .and_then(|p| string_value(p, src))
            {
                out.push(RawImport::Module(s));
                descend = false;
            }
        }
        Lang::Rust => match kind {
            "mod_item" => {
                if node.child_by_field_name("body").is_none()
                    && let Some(n) = node.child_by_field_name("name")
                {
                    out.push(RawImport::RustMod(text(n, src).to_owned()));
                }
            }
            "use_declaration" => {
                if let Some(a) = node.child_by_field_name("argument") {
                    out.push(RawImport::Module(text(a, src).to_owned()));
                }
                descend = false;
            }
            "extern_crate_declaration" => {
                if let Some(n) = node.child_by_field_name("name") {
                    out.push(RawImport::Module(text(n, src).to_owned()));
                }
            }
            _ => {}
        },
        Lang::Php => match kind {
            "namespace_use_clause" => {
                let mut c = node.walk();
                if let Some(n) = node
                    .named_children(&mut c)
                    .find(|n| matches!(n.kind(), "qualified_name" | "name"))
                {
                    out.push(RawImport::Module(
                        text(n, src).trim_start_matches('\\').to_owned(),
                    ));
                }
                descend = false;
            }
            "include_expression"
            | "include_once_expression"
            | "require_expression"
            | "require_once_expression" => {
                let mut c = node.walk();
                if let Some(s) = node
                    .named_children(&mut c)
                    .find(|n| matches!(n.kind(), "string" | "encapsed_string"))
                    .and_then(|s| string_value(s, src))
                {
                    out.push(RawImport::Relative(s));
                }
            }
            _ => {}
        },
        Lang::CSharp => {
            if kind == "using_directive" {
                let mut c = node.walk();
                if let Some(n) = node
                    .named_children(&mut c)
                    .find(|n| matches!(n.kind(), "qualified_name" | "identifier"))
                {
                    out.push(RawImport::Module(text(n, src).to_owned()));
                }
                descend = false;
            }
        }
        Lang::Ruby => {
            if kind == "call" {
                let method = node.child_by_field_name("method").map(|m| text(m, src));
                if let Some(m @ ("require" | "require_relative")) = method
                    && let Some(s) = node
                        .child_by_field_name("arguments")
                        .and_then(|a| {
                            let mut c = a.walk();
                            a.named_children(&mut c).next()
                        })
                        .filter(|s| s.kind() == "string")
                        .and_then(|s| string_value(s, src))
                {
                    out.push(if m == "require" {
                        RawImport::Module(s)
                    } else {
                        RawImport::Relative(s)
                    });
                }
            }
        }
    }
    if descend {
        let mut c = node.walk();
        for child in node.children(&mut c) {
            collect_imports(lang, child, src, out, depth + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn syms(p: &Parsed) -> Vec<(&str, &str)> {
        p.symbols
            .iter()
            .map(|s| (s.name.as_str(), s.kind.as_str()))
            .collect()
    }

    #[test]
    fn all_queries_compile() {
        for l in Lang::ALL {
            let _ = tags(l);
        }
    }

    #[test]
    fn typescript() {
        let src = r#"
import express from "express";
import { db } from "./db";
export * from "../shared/types";
const util = require("./util");
interface User { id: string }
export class UserService {
  find(id: string) { return db.get(id); }
}
export const handler = async () => import("./lazy");
function helper() {}
"#;
        let p = parse(Lang::TypeScript, src).unwrap();
        let s = syms(&p);
        for want in [
            ("User", "interface"),
            ("UserService", "class"),
            ("find", "method"),
            ("handler", "function"),
            ("helper", "function"),
        ] {
            assert!(s.contains(&want), "{want:?} en {s:?}");
        }
        let imports: Vec<_> = p
            .imports
            .iter()
            .map(|i| match i {
                RawImport::Module(m) => m.as_str(),
                _ => "?",
            })
            .collect();
        assert_eq!(
            imports,
            ["express", "./db", "../shared/types", "./util", "./lazy"]
        );
    }

    #[test]
    fn route_calls() {
        let src = r#"
fastify.post<{ Body: Login }>(
  '/auth/login',
  { preHandler: x },
  async () => {}
);
router.route('/items').get(list);
app.route({ method: 'PUT', url: '/x/:id', handler });
axios.get('/api/users');
cache.get(key);
"#;
        let p = parse(Lang::TypeScript, src).unwrap();
        let calls: Vec<_> = p
            .route_calls
            .iter()
            .map(|c| {
                (
                    c.object.as_str(),
                    c.method.as_str(),
                    c.route.as_str(),
                    c.line,
                )
            })
            .collect();
        assert_eq!(
            calls,
            [
                ("fastify", "post", "/auth/login", 2),
                ("router", "get", "/items", 7),
                ("app", "put", "/x/:id", 8),
                ("axios", "get", "/api/users", 9),
            ]
        );
    }

    #[test]
    fn python() {
        let src = "import os, app.models as m\nfrom . import views\nfrom ..core.db import Session\n\nclass A:\n    def run(self):\n        pass\n\ndef main():\n    pass\n";
        let p = parse(Lang::Python, src).unwrap();
        let s = syms(&p);
        assert!(s.contains(&("A", "class")), "{s:?}");
        assert!(s.contains(&("run", "function")), "{s:?}");
        assert!(s.contains(&("main", "function")), "{s:?}");
        assert_eq!(
            p.imports,
            [
                RawImport::Module("os".into()),
                RawImport::Module("app.models".into()),
                RawImport::PythonFrom {
                    module: ".".into(),
                    names: vec!["views".into()]
                },
                RawImport::PythonFrom {
                    module: "..core.db".into(),
                    names: vec!["Session".into()]
                },
            ]
        );
    }

    #[test]
    fn java_go_php_ruby_rust_csharp() {
        let p = parse(
            Lang::Java,
            "package a;\nimport com.acme.users.UserRepo;\nimport static org.junit.Assert.*;\npublic class UserController {\n  public void list() {}\n}\n",
        )
        .unwrap();
        assert!(syms(&p).contains(&("UserController", "class")));
        assert!(syms(&p).contains(&("list", "method")));
        assert_eq!(
            p.imports,
            [
                RawImport::Module("com.acme.users.UserRepo".into()),
                RawImport::Module("org.junit.Assert.*".into())
            ]
        );

        let p = parse(
            Lang::Go,
            "package main\nimport (\n  \"fmt\"\n  \"github.com/acme/app/internal/db\"\n)\nfunc main() {}\ntype S struct{}\nfunc (s S) Run() {}\n",
        )
        .unwrap();
        assert!(syms(&p).contains(&("main", "function")));
        assert!(syms(&p).contains(&("Run", "method")));
        assert_eq!(p.imports.len(), 2);

        let p = parse(
            Lang::Php,
            "<?php\nnamespace App\\Http;\nuse App\\Models\\User;\nrequire_once 'config.php';\nclass UserController { public function index() {} }\n",
        )
        .unwrap();
        assert!(
            syms(&p).contains(&("UserController", "class")),
            "{:?}",
            syms(&p)
        );
        assert!(
            p.imports
                .contains(&RawImport::Module("App\\Models\\User".into()))
        );
        assert!(
            p.imports
                .contains(&RawImport::Relative("config.php".into()))
        );

        let p = parse(
            Lang::Ruby,
            "require 'json'\nrequire_relative 'lib/x'\nclass A\n  def b; end\nend\n",
        )
        .unwrap();
        assert!(syms(&p).contains(&("A", "class")));
        assert_eq!(
            p.imports,
            [
                RawImport::Module("json".into()),
                RawImport::Relative("lib/x".into())
            ]
        );

        let p = parse(
            Lang::Rust,
            "mod routes;\nuse serde::Serialize;\nuse crate::x;\nfn main() {}\nstruct S;\n",
        )
        .unwrap();
        assert!(syms(&p).contains(&("main", "function")));
        assert!(p.imports.contains(&RawImport::RustMod("routes".into())));
        assert!(
            p.imports
                .contains(&RawImport::Module("serde::Serialize".into()))
        );

        let p = parse(
            Lang::CSharp,
            "using System.Text;\nusing Acme.Data;\nnamespace Acme.Web { public class HomeController { public void Index() {} } }\n",
        )
        .unwrap();
        assert!(syms(&p).contains(&("HomeController", "class")));
        assert!(p.imports.contains(&RawImport::Module("Acme.Data".into())));
    }
}
