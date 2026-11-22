//! Configuración que lee el código JavaScript o TypeScript.
//!
//! - `process.env.X`, `process.env['X']` e `import.meta.env.X`, con su valor
//!   por defecto si va detrás de `||` o `??`.
//! - `const { A, B = 'x' } = process.env`.
//! - `process.env[name]`: si `name` es un parámetro de la función que lo
//!   contiene, queda como `helper:<función>:<parámetro>` y se resuelve con
//!   las llamadas a esa función (`resolve_config`); si no, sin resolver.
//! - Ficheros de configuración que se leen (`readFileSync(...'env.json')`):
//!   una marca con el fichero; sus claves salen del propio fichero o de su
//!   tipo (`TenantConfig`) en `resolve_config`.
//!
//! También recoge las llamadas con algún texto en MAYÚSCULAS (para resolver
//! las funciones auxiliares).

use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Node;

use super::super::{CallSite, Cx, FactData, is_screaming};
use super::{last_name, literal, named, node_args};

/// Variables del entorno de ejecución, no configuración del sistema.
const IGNORED: &[&str] = &["NODE_ENV", "MODE", "DEV", "PROD", "SSR", "BASE_URL"];

/// Ficheros JSON que no son configuración del sistema.
const NOT_CONFIG_FILES: &[&str] = &["package.json", "package-lock.json", "composer.json"];

/// `process.env` o `import.meta.env`: cómo se llama esa raíz.
fn env_root(cx: &Cx, n: Node) -> Option<&'static str> {
    if n.kind() != "member_expression" {
        return None;
    }
    let prop = n.child_by_field_name("property")?;
    if cx.text(prop) != "env" {
        return None;
    }
    let obj = n.child_by_field_name("object")?;
    match cx.text(obj) {
        "process" => Some("process.env"),
        "import.meta" => Some("import.meta.env"),
        _ => None,
    }
}

/// `process.env.X = ...`: se escribe, no se lee.
fn is_assigned(n: Node) -> bool {
    n.parent().is_some_and(|p| {
        p.kind() == "assignment_expression"
            && p.child_by_field_name("left")
                .is_some_and(|l| l.id() == n.id())
    })
}

/// Valor por defecto: `X || 'a'`, `X ?? 3` (saltando paréntesis, `!` y `as`).
/// Devuelve si tiene alternativa y su literal, si lo es.
fn fallback(cx: &Cx, n: Node) -> (bool, Option<String>) {
    let mut cur = n;
    while let Some(p) = cur.parent() {
        match p.kind() {
            "parenthesized_expression" | "non_null_expression" | "as_expression" => cur = p,
            "binary_expression" => {
                let op = p.child_by_field_name("operator").map(|o| cx.text(o));
                let left = p
                    .child_by_field_name("left")
                    .is_some_and(|l| l.id() == cur.id());
                if left && matches!(op, Some("||") | Some("??")) {
                    let right = p.child_by_field_name("right");
                    return (
                        true,
                        right.and_then(|r| literal(cx, r)).and_then(clean_default),
                    );
                }
                return (false, None);
            }
            _ => return (false, None),
        }
    }
    (false, None)
}

/// Valor por defecto tal como se muestra: sin el separador de los números
/// (`60_000` → `60000`); `''` no es un valor (la variable sigue siendo
/// opcional).
fn clean_default(v: String) -> Option<String> {
    if v.is_empty() {
        return None;
    }
    let digits = v.replace('_', "");
    if v.contains('_') && digits.parse::<f64>().is_ok() {
        return Some(digits);
    }
    Some(v)
}

fn push_env(cx: &mut Cx, node: Node, scope: &str, name: String, via: &str) {
    if IGNORED.contains(&name.as_str()) {
        return;
    }
    let (optional, default) = fallback(cx, node);
    cx.push(
        node,
        scope,
        FactData::Config {
            name,
            source: "env".into(),
            via: via.into(),
            file_path: String::new(),
            default,
            optional,
            resolved: true,
            detail: String::new(),
        },
    );
}

fn push_unresolved(cx: &mut Cx, node: Node, scope: &str, via: String) {
    let detail = cx.snippet(node);
    cx.push(
        node,
        scope,
        FactData::Config {
            name: String::new(),
            source: "env".into(),
            via,
            file_path: String::new(),
            default: None,
            optional: false,
            resolved: false,
            detail,
        },
    );
}

/// `process.env.X` / `import.meta.env.X`.
pub(super) fn member(cx: &mut Cx, node: Node, scope: &str) {
    let Some(via) = node
        .child_by_field_name("object")
        .and_then(|o| env_root(cx, o))
    else {
        return;
    };
    let Some(prop) = node.child_by_field_name("property") else {
        return;
    };
    if is_assigned(node) {
        return;
    }
    let name = cx.text(prop).to_owned();
    push_env(cx, node, scope, name, via);
}

/// `process.env['X']` / `process.env[name]`.
pub(super) fn subscript(cx: &mut Cx, node: Node, scope: &str) {
    let Some(via) = node
        .child_by_field_name("object")
        .and_then(|o| env_root(cx, o))
    else {
        return;
    };
    let Some(index) = node.child_by_field_name("index") else {
        return;
    };
    if is_assigned(node) {
        return;
    }
    if let Some(name) =
        literal(cx, index).filter(|_| matches!(index.kind(), "string" | "template_string"))
    {
        push_env(cx, node, scope, name, via);
        return;
    }
    if index.kind() == "identifier" {
        let var = cx.text(index).to_owned();
        if let Some((func, i)) = parameter_of(cx, node, &var) {
            push_unresolved(cx, node, scope, format!("helper:{func}:{i}"));
            return;
        }
    }
    push_unresolved(cx, node, scope, format!("{via}[]"));
}

/// Si `var` es el parámetro `i` de la función que contiene `node`: su
/// nombre y la posición.
fn parameter_of(cx: &Cx, node: Node, var: &str) -> Option<(String, usize)> {
    let mut cur = node.parent();
    while let Some(f) = cur {
        if matches!(
            f.kind(),
            "function_declaration"
                | "generator_function_declaration"
                | "function_expression"
                | "function"
                | "arrow_function"
                | "method_definition"
        ) {
            let index = match f.child_by_field_name("parameters") {
                Some(ps) => named(ps)
                    .filter(|p| p.kind() != "comment")
                    .position(|p| param_name(cx, p) == var)?,
                None => {
                    let p = f.child_by_field_name("parameter")?;
                    (cx.text(p) == var).then_some(0)?
                }
            };
            return Some((function_name(cx, f)?, index));
        }
        cur = f.parent();
    }
    None
}

fn param_name<'a>(cx: &'a Cx, p: Node) -> &'a str {
    match p.kind() {
        "identifier" => cx.text(p),
        "required_parameter" | "optional_parameter" => p
            .child_by_field_name("pattern")
            .map_or("", |x| param_name(cx, x)),
        "assignment_pattern" => p
            .child_by_field_name("left")
            .map_or("", |x| param_name(cx, x)),
        _ => "",
    }
}

/// Nombre de una función: el suyo o el de la variable, propiedad o campo al
/// que se asigna.
fn function_name(cx: &Cx, f: Node) -> Option<String> {
    if let Some(n) = f.child_by_field_name("name") {
        return Some(cx.text(n).to_owned());
    }
    let p = f.parent()?;
    let n = match p.kind() {
        "variable_declarator" | "public_field_definition" | "field_definition" => {
            p.child_by_field_name("name")
        }
        "pair" => p.child_by_field_name("key"),
        "assignment_expression" => p.child_by_field_name("left"),
        _ => None,
    }?;
    let text = match n.kind() {
        "member_expression" => last_name(cx, n),
        _ => cx.text(n),
    };
    Some(text.to_owned()).filter(|t| !t.is_empty())
}

/// `const { A, B = 'x', C: c } = process.env`.
pub(super) fn destructuring(cx: &mut Cx, node: Node, scope: &str) {
    let (Some(pattern), Some(value)) = (
        node.child_by_field_name("name"),
        node.child_by_field_name("value"),
    ) else {
        return;
    };
    if pattern.kind() != "object_pattern" || env_root(cx, value).is_none() {
        return;
    }
    let via = "destructuring";
    for p in named(pattern) {
        let (name_node, default) = match p.kind() {
            "shorthand_property_identifier_pattern" => (Some(p), None),
            "object_assignment_pattern" => (
                p.child_by_field_name("left"),
                p.child_by_field_name("right")
                    .and_then(|r| literal(cx, r))
                    .and_then(clean_default),
            ),
            "pair_pattern" => {
                let d = p
                    .child_by_field_name("value")
                    .filter(|v| v.kind() == "assignment_pattern")
                    .and_then(|v| v.child_by_field_name("right"))
                    .and_then(|r| literal(cx, r))
                    .and_then(clean_default);
                (p.child_by_field_name("key"), d)
            }
            "rest_pattern" => {
                push_unresolved(cx, p, scope, "destructuring".into());
                continue;
            }
            _ => continue,
        };
        let Some(n) = name_node else { continue };
        let name = cx.text(n).to_owned();
        if IGNORED.contains(&name.as_str()) {
            continue;
        }
        // Con `= valor` (aunque sea `''`), tiene alternativa.
        let optional = p.kind() == "object_assignment_pattern"
            || p.child_by_field_name("value")
                .is_some_and(|v| v.kind() == "assignment_pattern");
        cx.push(
            p,
            scope,
            FactData::Config {
                name,
                source: "env".into(),
                via: via.into(),
                file_path: String::new(),
                default,
                optional,
                resolved: true,
                detail: String::new(),
            },
        );
    }
}

/// Llamada con algún texto en MAYÚSCULAS: se guarda para resolver las
/// funciones auxiliares.
pub(super) fn call_site(cx: &mut Cx, node: Node) {
    let Some(f) = node.child_by_field_name("function") else {
        return;
    };
    let callee = last_name(cx, f);
    if callee.is_empty() {
        return;
    }
    let args: Vec<Option<String>> = node_args(node)
        .into_iter()
        .map(|a| {
            matches!(a.kind(), "string" | "template_string")
                .then(|| literal(cx, a))
                .flatten()
        })
        .collect();
    if args.iter().flatten().any(|a| is_screaming(a)) {
        let callee = callee.to_owned();
        cx.calls.push(CallSite {
            callee,
            args,
            line: node.start_position().row + 1,
        });
    }
}

/// `readFileSync(path.join(cwd, 'env.json'))`, `require('./config.json')`:
/// marca del fichero de configuración que se lee.
pub(super) fn file_read(cx: &mut Cx, node: Node, scope: &str) {
    static FILE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"['"`]([^'"`]*?([A-Za-z0-9_.-]+\.(?:json|ya?ml)))['"`]"#).unwrap()
    });
    let Some(f) = node.child_by_field_name("function") else {
        return;
    };
    let callee = last_name(cx, f);
    if !matches!(callee, "readFileSync" | "readFile" | "require") {
        return;
    }
    let Some(arg) = node_args(node).into_iter().next() else {
        return;
    };
    // La ruta: el argumento o, si es una variable, su valor.
    let text = if arg.kind() == "identifier" {
        declared_value(cx, node, cx.text(arg)).unwrap_or_default()
    } else {
        cx.text(arg).to_owned()
    };
    let Some(c) = FILE.captures(&text) else {
        return;
    };
    let file = c[2].to_owned();
    if NOT_CONFIG_FILES.contains(&file.as_str()) || file.starts_with("tsconfig") {
        return;
    }
    // Un `require` de JSON suele ser datos: solo si parece configuración.
    let lower = file.to_lowercase();
    if callee == "require"
        && !["env", "config", "setting", "secret"]
            .iter()
            .any(|k| lower.contains(k))
    {
        return;
    }
    let detail = cx.snippet(node);
    cx.push(
        node,
        scope,
        FactData::Config {
            name: String::new(),
            source: "file".into(),
            via: callee.to_owned(),
            file_path: file,
            default: None,
            optional: false,
            resolved: false,
            detail,
        },
    );
}

/// Valor (texto) de la variable `name` declarada en el fichero.
fn declared_value(cx: &Cx, from: Node, name: &str) -> Option<String> {
    let mut root = from;
    while let Some(p) = root.parent() {
        root = p;
    }
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "variable_declarator"
            && n.child_by_field_name("name")
                .is_some_and(|x| cx.text(x) == name)
        {
            return n
                .child_by_field_name("value")
                .map(|v| cx.text(v).to_owned());
        }
        stack.extend(named(n));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::super::{FactData, extract_all};
    use crate::analysis::parse::Lang;

    /// (nombre, via, por defecto, opcional, resuelto, fichero)
    type Row = (String, String, Option<String>, bool, bool, String);

    fn run(lang: Lang, src: &str) -> (Vec<Row>, Vec<super::CallSite>) {
        let mut p = tree_sitter::Parser::new();
        let language: tree_sitter::Language = match lang {
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            _ => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        };
        p.set_language(&language).unwrap();
        let tree = p.parse(src, None).unwrap();
        let e = extract_all(lang, tree.root_node(), src.as_bytes());
        let rows = e
            .facts
            .into_iter()
            .filter_map(|f| match f.data {
                FactData::Config {
                    name,
                    via,
                    default,
                    optional,
                    resolved,
                    file_path,
                    ..
                } => Some((name, via, default, optional, resolved, file_path)),
                _ => None,
            })
            .collect();
        (rows, e.calls)
    }

    fn row(name: &str, via: &str, default: Option<&str>, optional: bool) -> Row {
        (
            name.into(),
            via.into(),
            default.map(Into::into),
            optional,
            true,
            String::new(),
        )
    }

    const TS: &str = r#"
const LIMIT = process.env.DB_CONNECTION_LIMIT || '2';
const TTL = Number(process.env.DB_IDLE_TTL_MS ?? 10 * 60_000);
const key = process.env.MFA_ENCRYPTION_KEY!;
const secret = process.env['TRUSTED_PROXY_SECRET'];
const mode = process.env.NODE_ENV;
const url = import.meta.env.VITE_API_URL;
const { SMTP_HOST, SMTP_PORT = '25', MAIL_FROM: from } = process.env;
process.env.WRITTEN_IN_TESTS = 'x';

function readInt(name: string, fallback: number): number {
  const raw = process.env[name];
  return raw ? parseInt(raw, 10) : fallback;
}
const readBool = (name: string) => process.env[name] === 'true';
function anything(prefix: string) { return process.env[`${prefix}_KEY`]; }

export const policy = {
  max: readInt('RATE_LIMIT_MAX', 100),
  lock: readBool('LOGIN_LOCK_ENFORCE'),
};

export class TenantManager {
  load() {
    const envPath = path.join(process.cwd(), 'env.json');
    const config = JSON.parse(fs.readFileSync(envPath, 'utf8'));
    const pkg = JSON.parse(fs.readFileSync('package.json', 'utf8'));
  }
}
"#;

    #[test]
    fn env_vars_helpers_and_config_files() {
        let (rows, calls) = run(Lang::TypeScript, TS);
        let resolved: Vec<&Row> = rows.iter().filter(|r| r.4).collect();
        assert_eq!(
            resolved,
            [
                &row("DB_CONNECTION_LIMIT", "process.env", Some("2"), true),
                &row("DB_IDLE_TTL_MS", "process.env", None, true),
                &row("MFA_ENCRYPTION_KEY", "process.env", None, false),
                &row("TRUSTED_PROXY_SECRET", "process.env", None, false),
                &row("VITE_API_URL", "import.meta.env", None, false),
                &row("SMTP_HOST", "destructuring", None, false),
                &row("SMTP_PORT", "destructuring", Some("25"), true),
                &row("MAIL_FROM", "destructuring", None, false),
            ]
        );
        let pending: Vec<(&str, &str)> = rows
            .iter()
            .filter(|r| !r.4)
            .map(|r| (r.1.as_str(), r.5.as_str()))
            .collect();
        assert_eq!(
            pending,
            [
                ("helper:readInt:0", ""),
                ("helper:readBool:0", ""),
                // El nombre se arma al ejecutar: sin resolver.
                ("process.env[]", ""),
                ("readFileSync", "env.json"),
            ],
            "{rows:#?}"
        );
        let callees: Vec<(&str, Vec<Option<String>>)> = calls
            .iter()
            .map(|c| (c.callee.as_str(), c.args.clone()))
            .collect();
        assert_eq!(
            callees,
            [
                ("readInt", vec![Some("RATE_LIMIT_MAX".into()), None]),
                ("readBool", vec![Some("LOGIN_LOCK_ENFORCE".into())]),
            ]
        );
    }

    #[test]
    fn plain_javascript_and_require() {
        let src = r#"
const port = process.env.PORT || 3000;
const cfg = require('./config/settings.json');
const data = require('./data/countries.json');
module.exports = { secret: process.env.SESSION_SECRET };
"#;
        let (rows, _) = run(Lang::JavaScript, src);
        let names: Vec<(&str, &str, &str)> = rows
            .iter()
            .map(|r| (r.0.as_str(), r.1.as_str(), r.5.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("PORT", "process.env", ""),
                ("", "require", "settings.json"),
                ("SESSION_SECRET", "process.env", ""),
            ]
        );
        assert_eq!(rows[0].2.as_deref(), Some("3000"));
    }
}
