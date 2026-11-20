//! Información de código en el grafo (la envía myfactory-analyzer) y lectura
//! del grafo para dibujarlo.
//!
//! Modelo, además de carpetas y ficheros (ver [`crate::graph`]):
//! - `(:File)` gana `language` y `lines`.
//! - `(:Symbol {id, name, kind, line, path})`, con `(:File)-[:DEFINES]->(:Symbol)`.
//! - `(:File)-[:IMPORTS]->(:File)` entre ficheros del repositorio.
//! - `(:Package {name})`, con `(:File)-[:USES]->(:Package)` (dependencias externas).
//! - `(:Endpoint {id, method, route, line, framework, path})`, con
//!   `(:File)-[:EXPOSES]->(:Endpoint)`.
//! - `(:Meta {key: 'code', commit})`: commit del último análisis de código.
//!
//! Los símbolos y endpoints guardan `path` para poder borrarlos por carpeta o
//! por fichero sin recorrer relaciones.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Context;
use myfactory_proto::memory::v1::{
    CodeFile, GetGraphResponse, GraphEdge, GraphNode, WriteCodeGraphResponse,
};
use mygraph_client::{Client, PropertyMap, Value};

/// Filas por sentencia en las escrituras por lotes.
const BATCH: usize = 500;

/// Restricciones e índices del grafo de un proyecto. Se aplican al crear la
/// base de datos y antes de cada escritura de código (los proyectos creados
/// antes de existir el análisis no los tienen).
pub const SCHEMA: &[&str] = &[
    "CREATE CONSTRAINT IF NOT EXISTS FOR (f:File) REQUIRE f.path IS UNIQUE",
    "CREATE CONSTRAINT IF NOT EXISTS FOR (d:Dir) REQUIRE d.path IS UNIQUE",
    "CREATE CONSTRAINT IF NOT EXISTS FOR (s:Symbol) REQUIRE s.id IS UNIQUE",
    "CREATE CONSTRAINT IF NOT EXISTS FOR (e:Endpoint) REQUIRE e.id IS UNIQUE",
    "CREATE CONSTRAINT IF NOT EXISTS FOR (p:Package) REQUIRE p.name IS UNIQUE",
    "CREATE INDEX IF NOT EXISTS FOR (f:File) ON (f.path)",
    "CREATE INDEX IF NOT EXISTS FOR (d:Dir) ON (d.path)",
    "CREATE INDEX IF NOT EXISTS FOR (m:Meta) ON (m.key)",
    "CREATE INDEX IF NOT EXISTS FOR (s:Symbol) ON (s.id)",
    "CREATE INDEX IF NOT EXISTS FOR (s:Symbol) ON (s.path)",
    "CREATE INDEX IF NOT EXISTS FOR (e:Endpoint) ON (e.id)",
    "CREATE INDEX IF NOT EXISTS FOR (e:Endpoint) ON (e.path)",
    "CREATE INDEX IF NOT EXISTS FOR (p:Package) ON (p.name)",
];

pub fn ensure_schema(c: &mut Client) -> anyhow::Result<()> {
    for stmt in SCHEMA {
        c.run(stmt).with_context(|| format!("falló: {stmt}"))?;
    }
    Ok(())
}

pub(crate) fn s(v: impl Into<String>) -> Value {
    Value::String(v.into())
}

pub(crate) fn map(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Map(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect::<BTreeMap<_, _>>(),
    )
}

pub(crate) fn params(entries: impl IntoIterator<Item = (&'static str, Value)>) -> PropertyMap {
    let mut p = PropertyMap::new();
    for (k, v) in entries {
        p.insert(k.into(), v);
    }
    p
}

/// `legacy` → `legacy/`; vacío se queda vacío (todo el grafo).
fn dir_prefix(prefix: &str) -> String {
    let p = prefix.trim_matches('/');
    if p.is_empty() {
        String::new()
    } else {
        format!("{p}/")
    }
}

pub(crate) fn run_batches(c: &mut Client, query: &str, rows: &[Value]) -> anyhow::Result<()> {
    for chunk in rows.chunks(BATCH) {
        c.run_with(query, params([("rows", Value::List(chunk.to_vec()))]))
            .with_context(|| format!("falló: {query}"))?;
    }
    Ok(())
}

/// Filas de cada tipo, calculadas antes de conectar.
#[derive(Default)]
pub struct CodePlan {
    files: Vec<Value>,
    symbols: Vec<Value>,
    imports: Vec<Value>,
    packages: Vec<Value>,
    endpoints: Vec<Value>,
}

impl CodePlan {
    /// Prepara las filas. Descarta lo que queda fuera de `prefix`.
    pub fn new(prefix: &str, files: &[CodeFile]) -> Self {
        let pp = dir_prefix(prefix);
        let inside = |p: &str| pp.is_empty() || p.starts_with(&pp);
        let mut plan = Self::default();
        for f in files.iter().filter(|f| inside(&f.path)) {
            plan.files.push(map([
                ("path", s(&f.path)),
                ("language", s(&f.language)),
                ("lines", Value::Integer(f.lines.into())),
            ]));
            let mut seen = HashSet::new();
            for sym in &f.symbols {
                let id = format!("{}#{}:{}", f.path, sym.name, sym.line);
                if !seen.insert(id.clone()) {
                    continue;
                }
                plan.symbols.push(map([
                    ("id", s(id)),
                    ("path", s(&f.path)),
                    ("name", s(&sym.name)),
                    ("kind", s(&sym.kind)),
                    ("line", Value::Integer(sym.line.into())),
                ]));
            }
            let imports: HashSet<&String> = f.imports.iter().filter(|p| *p != &f.path).collect();
            for target in imports {
                plan.imports
                    .push(map([("from", s(&f.path)), ("to", s(target))]));
            }
            let packages: HashSet<&String> = f.packages.iter().collect();
            for name in packages {
                plan.packages
                    .push(map([("from", s(&f.path)), ("name", s(name))]));
            }
            let mut seen = HashSet::new();
            for e in &f.endpoints {
                let id = format!("{}#{} {}:{}", f.path, e.method, e.route, e.line);
                if !seen.insert(id.clone()) {
                    continue;
                }
                plan.endpoints.push(map([
                    ("id", s(id)),
                    ("path", s(&f.path)),
                    ("method", s(&e.method)),
                    ("route", s(&e.route)),
                    ("framework", s(&e.framework)),
                    ("line", Value::Integer(e.line.into())),
                ]));
            }
        }
        plan
    }

    /// Sustituye la información de código bajo `prefix` por la del plan.
    pub fn apply(
        self,
        c: &mut Client,
        database: &str,
        prefix: &str,
        commit: &str,
    ) -> anyhow::Result<WriteCodeGraphResponse> {
        c.use_database(database)?;
        ensure_schema(c)?;
        let pp = dir_prefix(prefix);
        let p = || params([("p", s(&pp))]);

        // 1. Se borra lo anterior bajo la carpeta.
        for q in [
            "MATCH (x:Symbol) WHERE x.path STARTS WITH $p DETACH DELETE x",
            "MATCH (x:Endpoint) WHERE x.path STARTS WITH $p DETACH DELETE x",
            "MATCH (f:File)-[r:IMPORTS]->() WHERE f.path STARTS WITH $p DELETE r",
            "MATCH (f:File)-[r:USES]->() WHERE f.path STARTS WITH $p DELETE r",
        ] {
            c.run_with(q, p()).with_context(|| format!("falló: {q}"))?;
        }

        // 2. Se escribe lo nuevo. Solo se enlaza a ficheros que ya están en el
        // grafo (los indexa la sincronización de cada commit).
        run_batches(
            c,
            "UNWIND $rows AS r MATCH (f:File {path: r.path}) \
             SET f.language = r.language, f.lines = r.lines",
            &self.files,
        )?;
        run_batches(
            c,
            "UNWIND $rows AS r MATCH (f:File {path: r.path}) \
             MERGE (x:Symbol {id: r.id}) \
             SET x.path = r.path, x.name = r.name, x.kind = r.kind, x.line = r.line \
             MERGE (f)-[:DEFINES]->(x)",
            &self.symbols,
        )?;
        run_batches(
            c,
            "UNWIND $rows AS r MATCH (a:File {path: r.from}) MATCH (b:File {path: r.to}) \
             MERGE (a)-[:IMPORTS]->(b)",
            &self.imports,
        )?;
        run_batches(
            c,
            "UNWIND $rows AS r MATCH (f:File {path: r.from}) \
             MERGE (x:Package {name: r.name}) MERGE (f)-[:USES]->(x)",
            &self.packages,
        )?;
        run_batches(
            c,
            "UNWIND $rows AS r MATCH (f:File {path: r.path}) \
             MERGE (x:Endpoint {id: r.id}) \
             SET x.path = r.path, x.method = r.method, x.route = r.route, \
                 x.framework = r.framework, x.line = r.line \
             MERGE (f)-[:EXPOSES]->(x)",
            &self.endpoints,
        )?;

        // 3. Paquetes que ya no usa nadie.
        c.run(
            "MATCH (x:Package) OPTIONAL MATCH (f:File)-[u:USES]->(x) \
             WITH x, count(u) AS n WHERE n = 0 DETACH DELETE x",
        )
        .context("falló el borrado de paquetes sin uso")?;
        c.run_with(
            "MERGE (m:Meta {key: 'code'}) SET m.commit = $commit",
            params([("commit", s(commit))]),
        )?;

        Ok(WriteCodeGraphResponse {
            symbols: self.symbols.len() as i32,
            imports: self.imports.len() as i32,
            packages: self.packages.len() as i32,
            endpoints: self.endpoints.len() as i32,
        })
    }
}

/// Borra los símbolos y endpoints de ficheros que ya no existen (lo llama la
/// sincronización de cada commit).
pub fn delete_for_files(c: &mut Client, paths: &[Value]) -> anyhow::Result<()> {
    run_batches(
        c,
        "UNWIND $rows AS p MATCH (x:Symbol {path: p}) DETACH DELETE x",
        paths,
    )?;
    run_batches(
        c,
        "UNWIND $rows AS p MATCH (x:Endpoint {path: p}) DETACH DELETE x",
        paths,
    )
}

pub(crate) fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Integer(i)) => i.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn int(v: Option<&Value>) -> i32 {
    match v {
        Some(Value::Integer(i)) => *i as i32,
        _ => 0,
    }
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

fn name(path: &str) -> &str {
    path.rsplit_once('/').map(|(_, n)| n).unwrap_or(path)
}

/// Lee el grafo bajo `prefix`: carpetas y ficheros primero, después
/// endpoints, paquetes y (si se piden) símbolos, hasta `max_nodes`.
pub fn read(
    c: &mut Client,
    database: &str,
    prefix: &str,
    include_symbols: bool,
    max_nodes: usize,
) -> anyhow::Result<GetGraphResponse> {
    c.use_database(database)?;
    let root = prefix.trim_matches('/').to_owned();
    let pp = dir_prefix(&root);
    let p = || params([("p", s(&pp)), ("root", s(&root))]);
    let rows = |c: &mut Client, q: &str| -> anyhow::Result<Vec<Vec<String>>> {
        let r = c.run_with(q, p()).with_context(|| format!("falló: {q}"))?;
        Ok(r.records()
            .map(|rec| rec.iter().map(|(_, v)| text(Some(v))).collect())
            .collect())
    };

    let meta = |c: &mut Client, key: &str| -> anyhow::Result<String> {
        let r = c.run_with(
            "MATCH (m:Meta {key: $k}) RETURN m.commit AS c",
            params([("k", s(key))]),
        )?;
        Ok(text(r.single()))
    };
    let mut out = GetGraphResponse {
        commit: meta(c, "head")?,
        analyzed_commit: meta(c, "code")?,
        ..Default::default()
    };
    let mut ids: HashMap<String, ()> = HashMap::new();
    let mut push = |out: &mut GetGraphResponse, node: GraphNode| -> bool {
        if out.nodes.len() >= max_nodes {
            out.truncated = true;
            return false;
        }
        if ids.insert(node.id.clone(), ()).is_none() {
            out.nodes.push(node);
        }
        true
    };

    // Carpetas (la propia carpeta incluida) y ficheros.
    let dirs = rows(
        c,
        "MATCH (d:Dir) WHERE d.path = $root OR d.path STARTS WITH $p \
         RETURN d.path AS path ORDER BY path",
    )?;
    for d in &dirs {
        let path = &d[0];
        let label = if path.is_empty() { "/" } else { name(path) };
        if !push(
            &mut out,
            GraphNode {
                id: format!("dir:{path}"),
                kind: "dir".into(),
                label: label.into(),
                path: path.clone(),
                ..Default::default()
            },
        ) {
            break;
        }
    }
    let files = rows(
        c,
        "MATCH (f:File) WHERE f.path STARTS WITH $p \
         RETURN f.path AS path, f.language AS language, f.lines AS lines ORDER BY path",
    )?;
    for f in &files {
        if !push(
            &mut out,
            GraphNode {
                id: format!("file:{}", f[0]),
                kind: "file".into(),
                label: name(&f[0]).into(),
                path: f[0].clone(),
                detail: f[1].clone(),
                line: f[2].parse().unwrap_or(0),
            },
        ) {
            break;
        }
    }

    // Endpoints, paquetes y símbolos.
    let endpoints = c
        .run_with(
            "MATCH (f:File)-[:EXPOSES]->(e:Endpoint) WHERE f.path STARTS WITH $p \
             RETURN e.id AS id, e.method AS method, e.route AS route, e.line AS line, \
                    f.path AS path ORDER BY path, line",
            p(),
        )
        .context("falló la lectura de endpoints")?;
    for rec in endpoints.records() {
        let get = |k: &str| rec.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
        let (method, route) = (text(get("method")), text(get("route")));
        push(
            &mut out,
            GraphNode {
                id: format!("endpoint:{}", text(get("id"))),
                kind: "endpoint".into(),
                label: format!("{method} {route}"),
                path: text(get("path")),
                detail: method,
                line: int(get("line")),
            },
        );
    }
    let packages = rows(
        c,
        "MATCH (f:File)-[:USES]->(x:Package) WHERE f.path STARTS WITH $p \
         RETURN DISTINCT x.name AS name ORDER BY name",
    )?;
    for pk in &packages {
        push(
            &mut out,
            GraphNode {
                id: format!("package:{}", pk[0]),
                kind: "package".into(),
                label: pk[0].clone(),
                ..Default::default()
            },
        );
    }
    if include_symbols {
        let symbols = c
            .run_with(
                "MATCH (x:Symbol) WHERE x.path STARTS WITH $p \
                 RETURN x.id AS id, x.name AS name, x.kind AS kind, x.line AS line, \
                        x.path AS path ORDER BY path, line",
                p(),
            )
            .context("falló la lectura de símbolos")?;
        for rec in symbols.records() {
            let get = |k: &str| rec.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
            if !push(
                &mut out,
                GraphNode {
                    id: format!("symbol:{}", text(get("id"))),
                    kind: "symbol".into(),
                    label: text(get("name")),
                    path: text(get("path")),
                    detail: text(get("kind")),
                    line: int(get("line")),
                },
            ) {
                break;
            }
        }
    }

    // Relaciones entre los nodos incluidos.
    let included: HashSet<&str> = out.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut edges = Vec::new();
    let mut edge = |source: String, target: String, kind: &str| {
        if included.contains(source.as_str()) && included.contains(target.as_str()) {
            edges.push(GraphEdge {
                source,
                target,
                kind: kind.into(),
            });
        }
    };
    for n in &out.nodes {
        match n.kind.as_str() {
            "dir" if !n.path.is_empty() => {
                edge(format!("dir:{}", parent(&n.path)), n.id.clone(), "CONTAINS")
            }
            "file" => edge(format!("dir:{}", parent(&n.path)), n.id.clone(), "CONTAINS"),
            "endpoint" => edge(format!("file:{}", n.path), n.id.clone(), "EXPOSES"),
            "symbol" => edge(format!("file:{}", n.path), n.id.clone(), "DEFINES"),
            _ => {}
        }
    }
    for r in rows(
        c,
        "MATCH (a:File)-[:IMPORTS]->(b:File) WHERE a.path STARTS WITH $p \
         RETURN a.path AS a, b.path AS b",
    )? {
        edge(
            format!("file:{}", r[0]),
            format!("file:{}", r[1]),
            "IMPORTS",
        );
    }
    for r in rows(
        c,
        "MATCH (f:File)-[:USES]->(x:Package) WHERE f.path STARTS WITH $p \
         RETURN f.path AS f, x.name AS x",
    )? {
        edge(
            format!("file:{}", r[0]),
            format!("package:{}", r[1]),
            "USES",
        );
    }
    out.edges = edges;
    Ok(out)
}

/// Busca símbolos y endpoints cuyo nombre (o ruta, en los endpoints) contiene
/// `query`, sin distinguir mayúsculas.
pub fn find(
    c: &mut Client,
    database: &str,
    query: &str,
    limit: usize,
) -> anyhow::Result<Vec<myfactory_proto::memory::v1::SymbolHit>> {
    use myfactory_proto::memory::v1::SymbolHit;
    c.use_database(database)?;
    // Expresión regular sin metacaracteres del usuario: (?i).*<texto>.*
    let pattern = format!("(?i).*{}.*", regex_escape(query));
    let p = || params([("re", s(&pattern)), ("limit", Value::Integer(limit as i64))]);
    let mut hits = Vec::new();
    let r = c
        .run_with(
            "MATCH (x:Symbol) WHERE x.name =~ $re \
             RETURN x.name AS name, x.kind AS kind, x.path AS path, x.line AS line \
             ORDER BY path, line LIMIT $limit",
            p(),
        )
        .context("falló la búsqueda de símbolos")?;
    for rec in r.records() {
        let get = |k: &str| rec.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
        hits.push(SymbolHit {
            kind: text(get("kind")),
            name: text(get("name")),
            path: text(get("path")),
            line: int(get("line")),
            imported_by: Vec::new(),
        });
    }
    let r = c
        .run_with(
            "MATCH (e:Endpoint) WHERE e.route =~ $re \
             RETURN e.method AS method, e.route AS route, e.path AS path, e.line AS line \
             ORDER BY path, line LIMIT $limit",
            p(),
        )
        .context("falló la búsqueda de endpoints")?;
    for rec in r.records() {
        let get = |k: &str| rec.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
        hits.push(SymbolHit {
            kind: "endpoint".into(),
            name: format!("{} {}", text(get("method")), text(get("route"))),
            path: text(get("path")),
            line: int(get("line")),
            imported_by: Vec::new(),
        });
    }
    // Reglas de los módulos (ver crate::rulesgraph): por id (R-014,
    // ConfirmOrder) o por su texto.
    for (label, kind) in [
        ("Rule", "rule"),
        ("Decision", "decision"),
        ("Operation", "operation"),
        ("Term", "term"),
    ] {
        // Las operaciones también por su ruta HTTP (`POST /orders/{id}`).
        let q = if label == "Operation" {
            "MATCH (x:Operation) WHERE x.key =~ $re OR x.name =~ $re OR x.route =~ $re \
             RETURN x.key AS key, x.name AS name, x.path AS path, x.route AS route \
             ORDER BY path, key LIMIT $limit"
                .to_owned()
        } else {
            format!(
                "MATCH (x:{label}) WHERE x.key =~ $re OR x.name =~ $re \
                 RETURN x.key AS key, x.name AS name, x.path AS path ORDER BY path, key LIMIT $limit"
            )
        };
        let r = c
            .run_with(&q, p())
            .with_context(|| format!("falló la búsqueda de {kind}"))?;
        for rec in r.records() {
            let get = |k: &str| rec.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
            let route = text(get("route"));
            let route = if route.is_empty() {
                String::new()
            } else {
                format!(" ({route})")
            };
            hits.push(SymbolHit {
                kind: kind.into(),
                name: format!("{}{route}: {}", text(get("key")), text(get("name"))),
                path: text(get("path")),
                line: 0,
                imported_by: Vec::new(),
            });
        }
    }
    // Tablas de las bases de datos del legacy (ver crate::dbgraph): por
    // nombre (`orders`, `public.orders`) o por el servicio que la posee.
    let r = c
        .run_with(
            "MATCH (x:Table) WHERE x.key =~ $re OR x.owner =~ $re \
             RETURN x.key AS key, x.owner AS owner, x.status AS status, \
                    x.references AS refs, x.path AS path ORDER BY path, key LIMIT $limit",
            p(),
        )
        .context("falló la búsqueda de tablas")?;
    for rec in r.records() {
        let get = |k: &str| rec.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
        let refs: Vec<String> = match get("refs") {
            Some(Value::List(l)) => l.iter().map(|v| text(Some(v))).collect(),
            _ => Vec::new(),
        };
        hits.push(SymbolHit {
            kind: "table".into(),
            name: format!(
                "{}: {}",
                text(get("key")),
                crate::dbgraph::describe(&text(get("owner")), &text(get("status")), &refs)
            ),
            path: text(get("path")),
            line: 0,
            imported_by: Vec::new(),
        });
    }
    hits.truncate(limit);
    // Quién importa cada fichero (para saber qué más puede romperse).
    let mut files: Vec<String> = hits.iter().map(|h| h.path.clone()).collect();
    files.sort();
    files.dedup();
    let r = c.run_with(
        "UNWIND $rows AS p MATCH (a:File)-[:IMPORTS]->(b:File {path: p}) \
         RETURN b.path AS target, a.path AS source ORDER BY source",
        params([(
            "rows",
            Value::List(files.into_iter().map(Value::String).collect()),
        )]),
    )?;
    let mut by_target: HashMap<String, Vec<String>> = HashMap::new();
    for rec in r.records() {
        let get = |k: &str| rec.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
        by_target
            .entry(text(get("target")))
            .or_default()
            .push(text(get("source")));
    }
    for h in &mut hits {
        if let Some(v) = by_target.get(&h.path) {
            h.imported_by = v.iter().take(10).cloned().collect();
        }
    }
    Ok(hits)
}

/// Escapa los metacaracteres de una expresión regular.
fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use myfactory_proto::memory::v1::{CodeEndpoint, CodeSymbol};

    #[test]
    fn plan_keeps_only_prefix_and_dedups() {
        let files = vec![
            CodeFile {
                path: "legacy/a.ts".into(),
                language: "TypeScript".into(),
                lines: 10,
                symbols: vec![
                    CodeSymbol {
                        name: "f".into(),
                        kind: "function".into(),
                        line: 1,
                    },
                    CodeSymbol {
                        name: "f".into(),
                        kind: "function".into(),
                        line: 1,
                    },
                ],
                imports: vec![
                    "legacy/b.ts".into(),
                    "legacy/b.ts".into(),
                    "legacy/a.ts".into(),
                ],
                packages: vec!["express".into()],
                endpoints: vec![CodeEndpoint {
                    method: "GET".into(),
                    route: "/x".into(),
                    line: 3,
                    framework: "express".into(),
                }],
            },
            CodeFile {
                path: "otro/c.ts".into(),
                ..Default::default()
            },
        ];
        let plan = CodePlan::new("legacy", &files);
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.symbols.len(), 1);
        assert_eq!(plan.imports.len(), 1, "sin duplicados ni autoimport");
        assert_eq!(plan.packages.len(), 1);
        assert_eq!(plan.endpoints.len(), 1);
    }

    #[test]
    fn prefixes() {
        assert_eq!(dir_prefix("legacy"), "legacy/");
        assert_eq!(dir_prefix("/legacy/"), "legacy/");
        assert_eq!(dir_prefix(""), "");
    }
}
