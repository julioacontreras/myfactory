//! Análisis estático de una carpeta de código.
//!
//! [`analyze`] recorre la carpeta y produce el informe ([`Report`], que se
//! guarda como JSON) y la información de cada fichero para el grafo
//! ([`CodeFileInfo`]). No usa la red ni el LLM, y no ejecuta nada del código.

pub mod a11y;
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

/// Resultado de analizar un fichero con gramática.
struct FileCode {
    index: usize,
    parsed: Option<parse::Parsed>,
    resolved: resolve::Resolved,
}

/// Analiza los ficheros con gramática en varios hilos.
fn parse_all(files: &[SourceFile], index: &resolve::Index) -> Vec<FileCode> {
    let work: Vec<(usize, Lang, &str, &str)> = files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let lang = Lang::from_path(&f.path)?;
            let text = f.text.as_deref()?;
            (!f.is_generated()).then_some((i, lang, f.path.as_str(), text))
        })
        .collect();
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .min(8);
    let chunk = work.len().div_ceil(threads).max(1);
    let mut out: Vec<FileCode> = std::thread::scope(|s| {
        let handles: Vec<_> = work
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || {
                    part.iter()
                        .map(|&(i, lang, path, text)| {
                            let parsed = parse::parse(lang, text);
                            let resolved = parsed
                                .as_ref()
                                .map(|p| index.resolve(lang, path, &p.imports))
                                .unwrap_or_default();
                            FileCode {
                                index: i,
                                parsed,
                                resolved,
                            }
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("el hilo de análisis no falla"))
            .collect()
    });
    out.sort_by_key(|c| c.index);
    out
}

/// Analiza `root`. `progress` recibe un texto al empezar cada etapa.
pub fn analyze(root: &Path, mut progress: impl FnMut(&str)) -> std::io::Result<Output> {
    progress("Leyendo ficheros");
    let files = files::walk(root)?;
    let mut totals = Totals {
        files: files.len(),
        lines: files.iter().map(|f| f.lines).sum(),
        bytes: files.iter().map(|f| f.size).sum(),
        ..Default::default()
    };
    let languages = files::language_stats(&files);

    progress("Símbolos e imports (tree-sitter)");
    let index = resolve::Index::new(files.iter().map(|f| (f.path.as_str(), f.text.as_deref())));
    let code = parse_all(&files, &index);

    progress("Endpoints");
    let mut calls: Vec<Vec<parse::RouteCall>> = vec![Vec::new(); files.len()];
    for c in &code {
        if let Some(p) = &c.parsed {
            calls[c.index] = p.route_calls.clone();
        }
    }
    let mut all_endpoints = Vec::new();
    let mut per_file_endpoints: Vec<Vec<Endpoint>> = vec![Vec::new(); files.len()];
    for (i, f) in files.iter().enumerate() {
        if let Some(t) = &f.text
            && !f.is_test()
            && !f.is_generated()
        {
            let found = endpoints::find(&f.path, t, &calls[i]);
            all_endpoints.extend(found.iter().cloned());
            per_file_endpoints[i] = found;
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
    for c in code {
        let info = &mut infos[c.index];
        totals.parsed_files += 1;
        if let Some(mut p) = c.parsed {
            if p.has_errors {
                totals.files_with_syntax_errors += 1;
            }
            // Los ficheros de pruebas no describen lo que hace el sistema.
            if !files[c.index].is_test() {
                for mut f in p.facts.drain(..) {
                    f.file = info.path.clone();
                    all_facts.push(f);
                }
            }
            totals.symbols += p.symbols.len();
            info.symbols = p.symbols;
        }
        totals.internal_imports += c.resolved.files.len();
        packages.extend(c.resolved.packages.iter().cloned());
        info.imports = c.resolved.files.into_iter().collect();
        info.packages = c.resolved.packages.into_iter().collect();
    }
    // Los endpoints también son operaciones, en cualquier lenguaje.
    for e in &all_endpoints {
        all_facts.push(facts::Fact {
            id: String::new(),
            file: e.file.clone(),
            line: e.line,
            scope: String::new(),
            data: facts::FactData::Operation {
                name: String::new(),
                params: Vec::new(),
                returns: String::new(),
                exported: true,
                http: Some(facts::Http {
                    method: e.method.clone(),
                    route: e.route.clone(),
                }),
            },
        });
    }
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

    progress("Módulos y arquitectura");
    let mods = modules::analyze(&files, &all_endpoints);

    progress("Código duplicado");
    let duplication = duplicates::find(
        files
            .iter()
            .filter(|f| !f.is_generated() && f.language.is_some_and(files::is_programming))
            .filter_map(|f| Some((f.path.as_str(), f.text.as_deref()?))),
    );

    progress("Accesibilidad");
    let accessibility = a11y::summarize(
        files
            .iter()
            .filter(|f| !f.is_generated() && !f.is_test())
            .filter_map(|f| a11y::check(&f.path, f.text.as_deref()?))
            .collect(),
    );

    let mut report_endpoints = all_endpoints;
    report_endpoints.truncate(MAX_REPORT_ENDPOINTS);
    Ok(Output {
        report: Report {
            totals,
            languages,
            architecture: mods.architecture,
            modules: mods.modules,
            dependencies: mods.dependencies,
            endpoints: report_endpoints,
            duplication,
            accessibility,
            most_imported,
            facts: facts::counts(&all_facts),
        },
        files: infos,
        facts: all_facts,
    })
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
}
