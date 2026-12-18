//! Análisis estático de una carpeta de código.
//!
//! [`analyze`] recorre la carpeta y produce el informe ([`Report`], que se
//! guarda como JSON) y la información de cada fichero para el grafo
//! ([`CodeFileInfo`]). No usa la red ni el LLM, y no ejecuta nada del código.

pub mod a11y;
pub mod config;
pub mod domains;
pub mod duplicates;
pub mod endpoints;
pub mod facts;
pub mod files;
pub mod modules;
pub mod parse;
pub mod resolve;

use std::path::Path;

use serde::Serialize;

use endpoints::Endpoint;

pub mod grpc;
use files::{LanguageStat, SourceFile};
use parse::Lang;

/// Endpoints que se guardan en el informe (todos van al grafo).
pub const MAX_REPORT_ENDPOINTS: usize = 1000;

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct Totals {
    pub files: usize,
    pub lines: usize,
    pub bytes: u64,
    /// Ficheros con gramática que se analizaron con tree-sitter.
    pub parsed_files: usize,
    /// De ellos, con errores de sintaxis.
    pub files_with_syntax_errors: usize,
    pub symbols: usize,
    /// Relaciones entre ficheros del proyecto.
    pub internal_imports: usize,
    /// Dependencias externas distintas que usa el código.
    pub external_packages: usize,
    pub endpoints: usize,
    /// Hechos (`facts/v1`) extraídos, de todos los tipos.
    pub facts: usize,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Report {
    pub totals: Totals,
    pub languages: Vec<LanguageStat>,
    pub architecture: modules::Architecture,
    pub modules: Vec<modules::Module>,
    pub dependencies: Vec<modules::Dependency>,
    /// Cómo se podría dividir cada backend en dominios (solo los que tienen
    /// dos o más).
    pub domains: Vec<domains::Split>,
    pub endpoints: Vec<Endpoint>,
    pub duplication: duplicates::Duplication,
    pub accessibility: a11y::Accessibility,
    /// Ficheros con más dependencias internas (entrantes): los más acoplados.
    pub most_imported: Vec<Hotspot>,
    /// Hechos por tipo (`branch`, `validation`...).
    pub facts: std::collections::BTreeMap<&'static str, usize>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Hotspot {
    pub file: String,
    pub imported_by: usize,
}

/// Información de un fichero para el grafo. Las rutas son relativas a la
/// carpeta analizada.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CodeFileInfo {
    pub path: String,
    pub language: String,
    pub lines: usize,
    pub symbols: Vec<parse::Symbol>,
    pub imports: Vec<String>,
    pub packages: Vec<String>,
    pub endpoints: Vec<Endpoint>,
}

pub struct Output {
    pub report: Report,
    pub files: Vec<CodeFileInfo>,
    /// Hechos de toda la carpeta, con `file` relativo a ella y sus ids.
    pub facts: Vec<facts::Fact>,
}

/// Un fichero con gramática: su lenguaje y lo que dio tree-sitter (`None`
/// si no se pudo analizar).
#[derive(Clone)]
struct Code {
    lang: Lang,
    parsed: Option<parse::Parsed>,
}

/// Carpeta leída y analizada con tree-sitter: la parte cara del análisis.
/// [`build`] saca de ella el informe, y [`Scan::part`] da el de cada
/// subcarpeta sin volver a leer ni a parsear sus ficheros.
pub struct Scan {
    files: Vec<SourceFile>,
    /// Uno por fichero: `None` si no tiene gramática, no es texto o es generado.
    code: Vec<Option<Code>>,
}

impl Scan {
    /// Los ficheros de la subcarpeta `dir`, con las rutas relativas a ella:
    /// lo mismo que daría [`scan`] sobre esa carpeta. Con `dir` vacío, todos.
    pub fn part(&self, dir: &str) -> Scan {
        let dir = dir.trim_matches('/');
        let prefix = format!("{dir}/");
        let (files, code) = self
            .files
            .iter()
            .zip(&self.code)
            .filter_map(|(f, c)| {
                let path = if dir.is_empty() {
                    f.path.as_str()
                } else {
                    f.path.strip_prefix(&prefix)?
                };
                let file = SourceFile {
                    path: path.to_owned(),
                    ..f.clone()
                };
                Some((file, c.clone()))
            })
            .unzip();
        Scan { files, code }
    }
}

/// Analiza los ficheros con gramática en varios hilos.
fn parse_all(files: &[SourceFile]) -> Vec<Option<Code>> {
    let work: Vec<(usize, Lang, &str)> = files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let lang = Lang::from_path(&f.path)?;
            let text = f.text.as_deref()?;
            (!f.is_generated()).then_some((i, lang, text))
        })
        .collect();
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .min(8);
    let chunk = work.len().div_ceil(threads).max(1);
    let parsed: Vec<(usize, Code)> = std::thread::scope(|s| {
        let handles: Vec<_> = work
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || {
                    part.iter()
                        .map(|&(i, lang, text)| {
                            let parsed = parse::parse(lang, text);
                            (i, Code { lang, parsed })
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("the analysis thread does not fail"))
            .collect()
    });
    let mut code = vec![None; files.len()];
    for (i, c) in parsed {
        code[i] = Some(c);
    }
    code
}

/// Lee `root` y analiza sus ficheros con tree-sitter. `progress` recibe un
/// texto al empezar cada etapa.
pub fn scan(root: &Path, mut progress: impl FnMut(&str)) -> std::io::Result<Scan> {
    progress("Reading files");
    let files = files::walk(root)?;
    progress("Symbols and imports (tree-sitter)");
    let code = parse_all(&files);
    Ok(Scan { files, code })
}

/// Analiza `root`: [`scan`] y [`build`]. `progress` recibe un texto al
/// empezar cada etapa.
pub fn analyze(root: &Path, mut progress: impl FnMut(&str)) -> std::io::Result<Output> {
    let scan = scan(root, &mut progress)?;
    Ok(build(&scan, progress))
}

/// Informe de una carpeta ya leída: resuelve los imports entre sus ficheros
/// y saca endpoints, hechos, módulos, código duplicado y accesibilidad.
pub fn build(scan: &Scan, mut progress: impl FnMut(&str)) -> Output {
    let files = &scan.files;
    let mut totals = Totals {
        files: files.len(),
        lines: files.iter().map(|f| f.lines).sum(),
        bytes: files.iter().map(|f| f.size).sum(),
        ..Default::default()
    };
    let languages = files::language_stats(files);
    // Los imports se resuelven contra los ficheros de esta carpeta: los que
    // salen de ella no son relaciones internas.
    let index = resolve::Index::new(files.iter().map(|f| (f.path.as_str(), f.text.as_deref())));

    progress("Endpoints");
    let mut all_endpoints = Vec::new();
    let mut per_file_endpoints: Vec<Vec<Endpoint>> = vec![Vec::new(); files.len()];
    // Clientes gRPC: llamadas a otros servicios (internos).
    let mut grpc_clients: Vec<(String, grpc::GrpcClient)> = Vec::new();
    for (i, f) in files.iter().enumerate() {
        if let Some(t) = &f.text
            && !f.is_test()
            && !f.is_generated()
        {
            let calls = scan.code[i]
                .as_ref()
                .and_then(|c| c.parsed.as_ref())
                .map(|p| p.route_calls.as_slice())
                .unwrap_or_default();
            let found = endpoints::find(&f.path, t, calls);
            all_endpoints.extend(found.iter().cloned());
            per_file_endpoints[i] = found;
            for c in grpc::find(t) {
                grpc_clients.push((f.path.clone(), c));
            }
        }
    }

    // Información de cada fichero para el grafo.
    let mut infos: Vec<CodeFileInfo> = files
        .iter()
        .map(|f| CodeFileInfo {
            path: f.path.clone(),
            language: f.language.unwrap_or("").to_owned(),
            lines: f.lines,
            ..Default::default()
        })
        .collect();
    let mut packages = std::collections::BTreeSet::new();
    let mut all_facts: Vec<facts::Fact> = Vec::new();
    // Llamadas con nombres en MAYÚSCULAS, por fichero (configuración).
    let mut all_calls: Vec<(String, facts::CallSite)> = Vec::new();
    for (i, c) in scan.code.iter().enumerate() {
        let Some(c) = c else { continue };
        let info = &mut infos[i];
        totals.parsed_files += 1;
        let resolved = match &c.parsed {
            Some(p) => {
                if p.has_errors {
                    totals.files_with_syntax_errors += 1;
                }
                // Los ficheros de pruebas no describen lo que hace el sistema.
                if !files[i].is_test() {
                    all_facts.extend(p.facts.iter().map(|f| facts::Fact {
                        file: info.path.clone(),
                        ..f.clone()
                    }));
                    all_calls.extend(p.calls.iter().map(|c| (info.path.clone(), c.clone())));
                }
                totals.symbols += p.symbols.len();
                info.symbols = p.symbols.clone();
                index.resolve(c.lang, &info.path, &p.imports)
            }
            None => resolve::Resolved::default(),
        };
        totals.internal_imports += resolved.files.len();
        packages.extend(resolved.packages.iter().cloned());
        info.imports = resolved.files.into_iter().collect();
        info.packages = resolved.packages.into_iter().collect();
    }
    // JS/TS: la ruta completa, con los prefijos de los routers montados.
    let prefixes = mount_prefixes(scan, &index);
    let prefixed = |file: &str, line: usize, route: &mut String| {
        if let Some(p) = prefixes.get(&(file.to_owned(), line)) {
            *route = endpoints::join_route(p, route);
        }
    };
    for e in all_endpoints
        .iter_mut()
        .chain(per_file_endpoints.iter_mut().flatten())
    {
        prefixed(&e.file.clone(), e.line, &mut e.route);
    }
    for f in all_facts.iter_mut() {
        if let facts::FactData::Operation { http: Some(h), .. } = &mut f.data {
            prefixed(&f.file, f.line, &mut h.route);
        }
    }
    // Rutas que ya salieron del AST (JS/TS, con su handler): no se repiten.
    let from_ast: std::collections::HashSet<(String, usize)> = all_facts
        .iter()
        .filter(|f| matches!(f.data, facts::FactData::Operation { http: Some(_), .. }))
        .map(|f| (f.file.clone(), f.line))
        .collect();
    // Los endpoints también son operaciones, en cualquier lenguaje, con la
    // función que los atiende si se ve: la que empieza justo debajo (un
    // decorador o una anotación sobre el método: Nest, Flask, FastAPI, Spring).
    let mut endpoint_facts = Vec::new();
    for e in &all_endpoints {
        if from_ast.contains(&(e.file.clone(), e.line)) {
            continue;
        }
        let handler = all_facts
            .iter()
            .filter(|f| f.file == e.file && f.line >= e.line && f.line <= e.line + 6)
            .filter_map(|f| match &f.data {
                facts::FactData::Operation {
                    name,
                    params,
                    returns,
                    http: None,
                    io,
                    ..
                } if !name.is_empty() => Some((f.line, f.scope.clone(), name, params, returns, io)),
                _ => None,
            })
            .min_by_key(|h| h.0);
        let (scope, name, params, returns, io) = match handler {
            Some((_, scope, name, params, returns, io)) => (
                scope,
                name.clone(),
                params.clone(),
                returns.clone(),
                io.clone(),
            ),
            None => Default::default(),
        };
        endpoint_facts.push(facts::Fact {
            id: String::new(),
            file: e.file.clone(),
            line: e.line,
            scope,
            data: facts::FactData::Operation {
                name,
                params,
                returns,
                exported: true,
                http: Some(facts::Http {
                    method: e.method.clone(),
                    route: e.route.clone(),
                }),
                io,
            },
        });
    }
    all_facts.extend(endpoint_facts);
    resolve_handlers(&mut all_facts, &infos);
    // Un cliente gRPC es una llamada de fuera, a un servicio.
    for (file, c) in grpc_clients {
        all_facts.push(facts::Fact {
            id: String::new(),
            file,
            line: c.line,
            scope: String::new(),
            data: facts::FactData::ExternalCall {
                target: c.service,
                method: String::new(),
                via: "grpc".into(),
            },
        });
    }
    // La configuración, con el módulo entero (funciones auxiliares,
    // ficheros de configuración y `.env*`).
    config::resolve(&mut all_facts, &all_calls, files);
    all_facts.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    facts::assign_ids(&mut all_facts);
    totals.facts = all_facts.len();
    for (info, eps) in infos.iter_mut().zip(per_file_endpoints) {
        info.endpoints = eps;
    }
    totals.external_packages = packages.len();
    totals.endpoints = all_endpoints.len();

    let mut imported_by: std::collections::HashMap<&str, usize> = Default::default();
    for i in &infos {
        for target in &i.imports {
            *imported_by.entry(target.as_str()).or_default() += 1;
        }
    }
    let mut most_imported: Vec<Hotspot> = imported_by
        .into_iter()
        .map(|(f, n)| Hotspot {
            file: f.to_owned(),
            imported_by: n,
        })
        .collect();
    most_imported.sort_by(|a, b| b.imported_by.cmp(&a.imported_by).then(a.file.cmp(&b.file)));
    most_imported.truncate(15);

    progress("Modules and architecture");
    let mods = modules::analyze(files, &all_endpoints);
    let code_files: Vec<domains::FileInput> = files
        .iter()
        .zip(&infos)
        .filter(|(f, _)| {
            !f.is_test() && !f.is_generated() && f.language.is_some_and(files::is_programming)
        })
        .map(|(f, i)| domains::FileInput {
            path: &i.path,
            lines: f.lines,
            imports: &i.imports,
            endpoints: &i.endpoints,
        })
        .collect();
    let domains = domains::analyze(&mods.modules, &code_files, &all_facts);

    progress("Duplicated code");
    let duplication = duplicates::find(
        files
            .iter()
            .filter(|f| !f.is_generated() && f.language.is_some_and(files::is_programming))
            .filter_map(|f| Some((f.path.as_str(), f.text.as_deref()?))),
    );

    progress("Accessibility");
    let accessibility = a11y::summarize(
        files
            .iter()
            .filter(|f| !f.is_generated() && !f.is_test())
            .filter_map(|f| a11y::check(&f.path, f.text.as_deref()?))
            .collect(),
    );

    let mut report_endpoints = all_endpoints;
    report_endpoints.truncate(MAX_REPORT_ENDPOINTS);
    Output {
        report: Report {
            totals,
            languages,
            architecture: mods.architecture,
            modules: mods.modules,
            dependencies: mods.dependencies,
            domains,
            endpoints: report_endpoints,
            duplication,
            accessibility,
            most_imported,
            facts: facts::counts(&all_facts),
        },
        files: infos,
        facts: all_facts,
    }
}

/// JS/TS: el prefijo de cada llamada que declara una ruta, por (fichero,
/// línea): el de los ficheros que montan su router (`app.use('/api', api)`
/// → `router.use('/orders', orders)` → `/api/orders`) y el de un router del
/// mismo fichero montado bajo un prefijo.
fn mount_prefixes(
    scan: &Scan,
    index: &resolve::Index,
) -> std::collections::HashMap<(String, usize), String> {
    use std::collections::HashMap;
    let mut parent: HashMap<String, (String, String)> = HashMap::new();
    let mut local: HashMap<(String, String), String> = HashMap::new();
    for (f, c) in scan.files.iter().zip(&scan.code) {
        let Some(c) = c else { continue };
        let Some(p) = &c.parsed else { continue };
        for m in &p.mounts {
            let spec = if m.is_module {
                Some(m.target.clone())
            } else {
                p.bindings
                    .iter()
                    .find(|(n, _)| *n == m.target)
                    .map(|(_, s)| s.clone())
            };
            match spec {
                Some(spec) => {
                    let target = index
                        .resolve(c.lang, &f.path, &[parse::RawImport::Module(spec)])
                        .files
                        .into_iter()
                        .next();
                    if let Some(t) = target.filter(|t| *t != f.path) {
                        parent
                            .entry(t)
                            .or_insert_with(|| (f.path.clone(), m.prefix.clone()));
                    }
                }
                None => {
                    local
                        .entry((f.path.clone(), m.target.clone()))
                        .or_insert_with(|| m.prefix.clone());
                }
            }
        }
    }
    let file_prefix = |file: &str| -> String {
        let mut parts = Vec::new();
        let mut cur = file.to_owned();
        for _ in 0..8 {
            match parent.get(&cur) {
                Some((p, pre)) => {
                    parts.push(pre.clone());
                    cur = p.clone();
                }
                None => break,
            }
        }
        parts
            .iter()
            .rev()
            .fold(String::new(), |acc, p| endpoints::join_route(&acc, p))
    };
    let mut out = HashMap::new();
    for (f, c) in scan.files.iter().zip(&scan.code) {
        let Some(p) = c.as_ref().and_then(|c| c.parsed.as_ref()) else {
            continue;
        };
        if p.route_calls.is_empty() {
            continue;
        }
        let fp = file_prefix(&f.path);
        for rc in &p.route_calls {
            let lp = local
                .get(&(f.path.clone(), rc.object.clone()))
                .cloned()
                .unwrap_or_default();
            let full = endpoints::join_route(&fp, &lp);
            if full != "/" {
                out.insert((f.path.clone(), rc.line), full);
            }
        }
    }
    out
}

/// Las rutas cuyo handler está en otro sitio (`router.post('/', ctrl.create)`)
/// toman su nombre, parámetros y entrada de esa función: en el mismo fichero,
/// en uno que importa o, si no hay duda, en cualquiera.
fn resolve_handlers(all: &mut [facts::Fact], infos: &[CodeFileInfo]) {
    use facts::FactData::Operation;
    let imports: std::collections::HashMap<&str, &[String]> = infos
        .iter()
        .map(|i| (i.path.as_str(), i.imports.as_slice()))
        .collect();
    let mut found = Vec::new();
    for (i, f) in all.iter().enumerate() {
        let Operation {
            name,
            http: Some(_),
            io: Some(io),
            ..
        } = &f.data
        else {
            continue;
        };
        if !name.is_empty() || io.handler.is_empty() {
            continue;
        }
        let (object, short) = match io.handler.rsplit_once('.') {
            Some((o, s)) => (o.rsplit('.').next().unwrap_or(o).to_ascii_lowercase(), s),
            None => (String::new(), io.handler.as_str()),
        };
        let imported = imports.get(f.file.as_str()).copied().unwrap_or_default();
        let candidates: Vec<(usize, usize)> = all
            .iter()
            .enumerate()
            .filter(|(_, g)| matches!(&g.data, Operation { name, http: None, .. } if name == short))
            .map(|(j, g)| {
                let mut score = 0;
                if g.file == f.file {
                    score += 3;
                }
                if imported.contains(&g.file) {
                    score += 2;
                }
                let class = g.scope.rsplit_once('.').map_or("", |(c, _)| c);
                if !object.is_empty() && !class.is_empty() && class.to_ascii_lowercase() == object {
                    score += 1;
                }
                (j, score)
            })
            .collect();
        let best = candidates.iter().map(|c| c.1).max().unwrap_or(0);
        let top: Vec<usize> = candidates
            .iter()
            .filter(|c| c.1 == best)
            .map(|c| c.0)
            .collect();
        if let [j] = top.as_slice()
            && (best > 0 || candidates.len() == 1)
        {
            found.push((i, *j));
        }
    }
    for (i, j) in found {
        let Operation {
            name,
            params,
            returns,
            io,
            ..
        } = all[j].data.clone()
        else {
            continue;
        };
        let scope = all[j].scope.clone();
        let f = &mut all[i];
        f.scope = scope;
        if let Operation {
            name: n,
            params: p,
            returns: r,
            io: Some(route_io),
            ..
        } = &mut f.data
        {
            *n = name;
            *p = params;
            *r = returns;
            if let Some(h) = io {
                merge_io(route_io, h);
            }
        }
    }
}

/// Lo que ve el handler se suma a lo que ve la ruta.
fn merge_io(into: &mut facts::Io, from: facts::Io) {
    for (dst, src) in [
        (&mut into.body, from.body),
        (&mut into.query, from.query),
        (&mut into.path, from.path),
    ] {
        for f in src {
            if !dst.iter().any(|x| x.name == f.name) {
                dst.push(f);
            }
        }
    }
    if into.body_type.is_empty() {
        into.body_type = from.body_type;
    }
    if into.query_type.is_empty() {
        into.query_type = from.query_type;
    }
    for r in from.replies {
        if !into.replies.contains(&r) {
            into.replies.push(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyzes_a_small_project() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w(
            "package.json",
            r#"{"name":"auth","dependencies":{"express":"^4.17.1","jsonwebtoken":"8.5.1"}}"#,
        );
        w(
            "src/app.js",
            "const express = require('express');\nconst users = require('./routes/users');\nconst app = express();\napp.use('/users', users);\nmodule.exports = app;\n",
        );
        w(
            "src/routes/users.js",
            "const router = require('express').Router();\nconst jwt = require('jsonwebtoken');\nconst { find } = require('../db');\nrouter.get('/:id', async (req, res) => res.json(await find(req.params.id)));\nrouter.post('/login', login);\nfunction login(req, res) {}\nmodule.exports = router;\n",
        );
        w(
            "src/db.js",
            "function find(id) { return null; }\nmodule.exports = { find };\n",
        );
        w("node_modules/express/index.js", "module.exports = {}\n");
        w("public/index.html", "<html><img src=\"x.png\"></html>\n");

        let mut stages = Vec::new();
        let out = analyze(d.path(), |s| stages.push(s.to_owned())).unwrap();
        assert_eq!(stages.len(), 6);
        let r = &out.report;
        assert_eq!(r.totals.files, 5, "sin node_modules");
        assert_eq!(r.languages[0].name, "JavaScript");
        assert_eq!(r.totals.endpoints, 2);
        assert_eq!(r.architecture.style, "monolith");
        assert_eq!(r.modules[0].frameworks, ["Express"]);
        assert_eq!(r.accessibility.total, 2, "{:?}", r.accessibility);
        assert_eq!(r.most_imported[0].imported_by, 1);

        let users = out
            .files
            .iter()
            .find(|f| f.path == "src/routes/users.js")
            .unwrap();
        assert_eq!(users.imports, ["src/db.js"]);
        assert_eq!(users.packages, ["express", "jsonwebtoken"]);
        assert_eq!(users.endpoints.len(), 2);
        assert!(users.symbols.iter().any(|s| s.name == "login"));
        let app = out.files.iter().find(|f| f.path == "src/app.js").unwrap();
        assert_eq!(app.imports, ["src/routes/users.js"]);
    }

    /// Una parte sacada del `Scan` da lo mismo que analizar su carpeta.
    #[test]
    fn a_part_matches_analyzing_its_folder() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w(
            "api/package.json",
            r#"{"name":"api","dependencies":{"express":"4"}}"#,
        );
        w(
            "api/src/app.js",
            "const express = require('express');\nconst db = require('./db');\nconst shared = require('../../shared/util');\nconst app = express();\napp.get('/orders', (req, res) => { if (!req.query.id) { throw new Error('falta id'); } res.json(db.find()); });\n",
        );
        w(
            "api/src/db.js",
            "function find() { return []; }\nmodule.exports = { find };\n",
        );
        w(
            "api/tests/app.test.js",
            "test('x', () => { if (1) { throw 1; } });\n",
        );
        w(
            "api-admin/package.json",
            r#"{"name":"admin","dependencies":{"express":"4"}}"#,
        );
        w(
            "api-admin/index.js",
            "const app = require('express')();\napp.post('/login', h);\n",
        );
        w(
            "shared/util.js",
            "function f() {}\nmodule.exports = { f };\n",
        );
        w(
            "web/src/cart.ts",
            "export function total(lines: number[]): number { if (!lines.length) { throw new Error('vacío'); } return 1; }\n",
        );

        let scan = scan(d.path(), |_| {}).unwrap();
        for dir in ["api", "api-admin", "web", "shared"] {
            let part = build(&scan.part(dir), |_| {});
            let alone = analyze(&d.path().join(dir), |_| {}).unwrap();
            assert_eq!(part.report, alone.report, "{dir}");
            assert_eq!(part.files, alone.files, "{dir}");
            assert_eq!(part.facts, alone.facts, "{dir}");
        }
        let api = build(&scan.part("api"), |_| {});
        assert_eq!(api.report.totals.files, 4, "sin los de api-admin");
        let app = api.files.iter().find(|f| f.path == "src/app.js").unwrap();
        assert_eq!(
            app.imports,
            ["src/db.js"],
            "shared/ queda fuera de la parte"
        );

        let whole = build(&scan.part(""), |_| {});
        assert_eq!(whole.report, analyze(d.path(), |_| {}).unwrap().report);
    }
}
