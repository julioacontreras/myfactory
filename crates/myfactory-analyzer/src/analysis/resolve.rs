//! Convierte los imports escritos en el código en ficheros del repositorio
//! (relaciones IMPORTS del grafo) o en paquetes externos (USES).
//!
//! Es una aproximación: no ejecuta el resolvedor de cada herramienta
//! (tsconfig, PYTHONPATH, classpath...), sino que prueba las rutas habituales.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::parse::{Lang, RawImport};

/// Índice de los ficheros de la carpeta analizada.
pub struct Index {
    files: HashSet<String>,
    /// Ficheros por nombre (para buscar por sufijo de ruta).
    by_name: HashMap<String, Vec<String>>,
    /// Ficheros por carpeta.
    by_dir: HashMap<String, Vec<String>>,
    /// Carpetas con package.json (raíces de los módulos JS/TS).
    js_roots: Vec<String>,
    /// Nombre del módulo de cada go.mod (`module x`) y su carpeta.
    go_modules: Vec<(String, String)>,
    /// Espacios de nombres de C# declarados en el proyecto.
    cs_namespaces: Vec<String>,
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

fn join(dir: &str, rel: &str) -> String {
    if dir.is_empty() {
        rel.to_owned()
    } else {
        format!("{dir}/{rel}")
    }
}

/// Normaliza `a/./b/../c` → `a/c`. `None` si sale de la raíz.
pub fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for c in path.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            c => parts.push(c),
        }
    }
    Some(parts.join("/"))
}

impl Index {
    /// `files`: ruta y contenido (si es texto) de cada fichero.
    pub fn new<'a>(files: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) -> Self {
        let mut idx = Index {
            files: HashSet::new(),
            by_name: HashMap::new(),
            by_dir: HashMap::new(),
            js_roots: Vec::new(),
            go_modules: Vec::new(),
            cs_namespaces: Vec::new(),
        };
        let ns_re =
            regex::Regex::new(r"(?m)^\s*namespace\s+([A-Za-z_][\w.]*)").expect("regex válida");
        let go_re = regex::Regex::new(r"(?m)^module\s+(\S+)").expect("regex válida");
        for (path, text) in files {
            let name = path.rsplit('/').next().unwrap_or(path);
            idx.files.insert(path.to_owned());
            idx.by_name
                .entry(name.to_owned())
                .or_default()
                .push(path.to_owned());
            idx.by_dir
                .entry(dir_of(path).to_owned())
                .or_default()
                .push(path.to_owned());
            match name {
                "package.json" => idx.js_roots.push(dir_of(path).to_owned()),
                "go.mod" => {
                    if let Some(m) = text.and_then(|t| go_re.captures(t)) {
                        idx.go_modules
                            .push((m[1].to_owned(), dir_of(path).to_owned()));
                    }
                }
                _ => {}
            }
            if path.ends_with(".cs")
                && let Some(t) = text
            {
                for c in ns_re.captures_iter(t) {
                    idx.cs_namespaces.push(c[1].to_owned());
                }
            }
        }
        // Las raíces más profundas primero: gana la más cercana al fichero.
        idx.js_roots.sort_by_key(|r| std::cmp::Reverse(r.len()));
        idx.cs_namespaces.sort();
        idx.cs_namespaces.dedup();
        idx
    }

    fn exists(&self, path: &str) -> bool {
        self.files.contains(path)
    }

    fn first_existing(&self, candidates: impl IntoIterator<Item = String>) -> Option<String> {
        candidates.into_iter().find(|c| self.exists(c))
    }

    /// Fichero cuya ruta acaba en `suffix` (`a/b.py`). Si hay varios, el que
    /// comparte más carpetas con `from`.
    fn by_suffix(&self, suffix: &str, from: &str) -> Option<String> {
        let name = suffix.rsplit('/').next()?;
        let candidates = self.by_name.get(name)?;
        candidates
            .iter()
            .filter(|p| *p == suffix || p.ends_with(&format!("/{suffix}")))
            .max_by_key(|p| common_prefix(p, from))
            .cloned()
    }
}

fn common_prefix(a: &str, b: &str) -> usize {
    a.split('/')
        .zip(b.split('/'))
        .take_while(|(x, y)| x == y)
        .count()
}

/// Resultado de resolver los imports de un fichero.
#[derive(Debug, Default, PartialEq)]
pub struct Resolved {
    pub files: BTreeSet<String>,
    pub packages: BTreeSet<String>,
}

const JS_EXTS: &[&str] = &[
    ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".vue", ".svelte", ".json",
];

const NODE_BUILTINS: &[&str] = &[
    "assert",
    "buffer",
    "child_process",
    "cluster",
    "crypto",
    "dgram",
    "dns",
    "events",
    "fs",
    "http",
    "http2",
    "https",
    "module",
    "net",
    "os",
    "path",
    "perf_hooks",
    "process",
    "querystring",
    "readline",
    "stream",
    "string_decoder",
    "timers",
    "tls",
    "tty",
    "url",
    "util",
    "v8",
    "vm",
    "worker_threads",
    "zlib",
    "async_hooks",
    "inspector",
    "constants",
];

const PY_STDLIB: &[&str] = &[
    "__future__",
    "abc",
    "argparse",
    "array",
    "ast",
    "asyncio",
    "base64",
    "bisect",
    "builtins",
    "calendar",
    "collections",
    "concurrent",
    "configparser",
    "contextlib",
    "copy",
    "csv",
    "ctypes",
    "dataclasses",
    "datetime",
    "decimal",
    "difflib",
    "email",
    "enum",
    "errno",
    "functools",
    "gc",
    "getpass",
    "glob",
    "gzip",
    "hashlib",
    "heapq",
    "hmac",
    "html",
    "http",
    "importlib",
    "inspect",
    "io",
    "ipaddress",
    "itertools",
    "json",
    "logging",
    "math",
    "mimetypes",
    "multiprocessing",
    "operator",
    "os",
    "pathlib",
    "pickle",
    "platform",
    "pprint",
    "queue",
    "random",
    "re",
    "secrets",
    "select",
    "shlex",
    "shutil",
    "signal",
    "smtplib",
    "socket",
    "sqlite3",
    "ssl",
    "stat",
    "statistics",
    "string",
    "struct",
    "subprocess",
    "sys",
    "tempfile",
    "textwrap",
    "threading",
    "time",
    "timeit",
    "traceback",
    "types",
    "typing",
    "unicodedata",
    "unittest",
    "urllib",
    "uuid",
    "warnings",
    "weakref",
    "xml",
    "zipfile",
    "zlib",
];

const RUBY_STDLIB: &[&str] = &[
    "json",
    "set",
    "date",
    "time",
    "yaml",
    "erb",
    "net/http",
    "uri",
    "securerandom",
    "digest",
    "fileutils",
    "logger",
    "open-uri",
    "csv",
    "ostruct",
    "pathname",
    "benchmark",
    "optparse",
];

/// Nombre del paquete npm de un especificador (`@scope/pkg/sub` → `@scope/pkg`).
/// Devuelve `None` para los módulos de Node, las rutas y los alias sin resolver.
fn npm_package(spec: &str) -> Option<String> {
    if spec.is_empty()
        || spec.starts_with("node:")
        || spec.starts_with(['.', '/', '~', '#'])
        || spec.starts_with("@/")
    {
        return None;
    }
    let mut parts = spec.split('/');
    let first = parts.next()?;
    let name = if first.starts_with('@') {
        format!("{first}/{}", parts.next()?)
    } else {
        first.to_owned()
    };
    (!NODE_BUILTINS.contains(&name.as_str())).then_some(name)
}

impl Index {
    fn resolve_js(&self, from: &str, spec: &str, out: &mut Resolved) {
        let dir = dir_of(from);
        let try_base = |base: &str| -> Option<String> {
            let mut c = vec![base.to_owned()];
            // `import "./x.js"` en TypeScript apunta a x.ts.
            for js in [".js", ".jsx", ".mjs", ".cjs"] {
                if let Some(stem) = base.strip_suffix(js) {
                    c.extend([".ts", ".tsx", ".mts", ".cts"].map(|e| format!("{stem}{e}")));
                }
            }
            c.extend(JS_EXTS.iter().map(|e| format!("{base}{e}")));
            c.extend(JS_EXTS.iter().map(|e| format!("{base}/index{e}")));
            self.first_existing(c)
        };
        if spec.starts_with('.') {
            if let Some(f) = normalize(&join(dir, spec)).and_then(|b| try_base(&b)) {
                out.files.insert(f);
            }
            return;
        }
        // Alias habituales (`@/x`, `~/x`, `src/x`) desde la raíz del módulo.
        let root = self
            .js_roots
            .iter()
            .find(|r| r.is_empty() || from.starts_with(&format!("{r}/")))
            .cloned()
            .unwrap_or_default();
        let rest = spec
            .strip_prefix("@/")
            .or_else(|| spec.strip_prefix("~/"))
            .map(|r| format!("src/{r}"))
            .unwrap_or_else(|| spec.to_owned());
        for base in [join(&root, &rest), join(&root, &format!("src/{rest}"))] {
            if let Some(f) = normalize(&base).and_then(|b| try_base(&b)) {
                out.files.insert(f);
                return;
            }
        }
        if let Some(p) = npm_package(spec) {
            out.packages.insert(p);
        }
    }

    fn resolve_python_module(&self, from: &str, module: &str) -> Option<String> {
        let dots = module.chars().take_while(|c| *c == '.').count();
        let rest = module[dots..].replace('.', "/");
        if dots > 0 {
            let mut base = dir_of(from).to_owned();
            for _ in 1..dots {
                base = dir_of(&base).to_owned();
            }
            let base = if rest.is_empty() {
                base
            } else {
                join(&base, &rest)
            };
            return self.first_existing([format!("{base}.py"), format!("{base}/__init__.py")]);
        }
        self.by_suffix(&format!("{rest}.py"), from)
            .or_else(|| self.by_suffix(&format!("{rest}/__init__.py"), from))
    }

    fn resolve_python(&self, from: &str, imp: &RawImport, out: &mut Resolved) {
        let (module, names): (&str, &[String]) = match imp {
            RawImport::Module(m) => (m, &[]),
            RawImport::PythonFrom { module, names } => (module, names),
            _ => return,
        };
        let mut found = false;
        // `from x import y`: y puede ser un submódulo.
        for n in names {
            let sub = if module.ends_with('.') {
                format!("{module}{n}")
            } else {
                format!("{module}.{n}")
            };
            if let Some(f) = self.resolve_python_module(from, &sub) {
                out.files.insert(f);
                found = true;
            }
        }
        if !found && let Some(f) = self.resolve_python_module(from, module) {
            out.files.insert(f);
            found = true;
        }
        if !found && !module.starts_with('.') {
            let top = module.split('.').next().unwrap_or(module);
            if !top.is_empty() && !PY_STDLIB.contains(&top) {
                out.packages.insert(top.to_owned());
            }
        }
    }

    fn resolve_java(&self, from: &str, spec: &str, out: &mut Resolved) {
        let parts: Vec<&str> = spec.split('.').collect();
        // `a.b.C` o `a.b.C.metodo` (import static).
        for n in (2..=parts.len()).rev() {
            if parts[n - 1] == "*" {
                continue;
            }
            if let Some(f) = self.by_suffix(&format!("{}.java", parts[..n].join("/")), from) {
                out.files.insert(f);
                return;
            }
        }
        if matches!(parts.first(), Some(&"java" | &"javax")) || parts.len() < 2 {
            return;
        }
        out.packages.insert(parts[..2].join("."));
    }

    fn resolve_go(&self, spec: &str, out: &mut Resolved) {
        for (module, dir) in &self.go_modules {
            if let Some(rest) = spec.strip_prefix(module.as_str()) {
                let target = join(dir, rest.trim_start_matches('/'));
                if let Some(files) = self.by_dir.get(&target) {
                    out.files.extend(
                        files
                            .iter()
                            .filter(|f| f.ends_with(".go") && !f.ends_with("_test.go"))
                            .cloned(),
                    );
                }
                return;
            }
        }
        let first = spec.split('/').next().unwrap_or(spec);
        if first.contains('.') {
            let n = if matches!(first, "github.com" | "gitlab.com" | "bitbucket.org") {
                3
            } else {
                2
            };
            out.packages
                .insert(spec.split('/').take(n).collect::<Vec<_>>().join("/"));
        }
    }

    fn resolve_rust(&self, from: &str, imp: &RawImport, out: &mut Resolved) {
        match imp {
            RawImport::RustMod(name) => {
                let file = from.rsplit('/').next().unwrap_or(from);
                let dir = dir_of(from);
                let base = if matches!(file, "mod.rs" | "lib.rs" | "main.rs") {
                    dir.to_owned()
                } else {
                    join(dir, file.trim_end_matches(".rs"))
                };
                if let Some(f) = self.first_existing([
                    join(&base, &format!("{name}.rs")),
                    join(&base, &format!("{name}/mod.rs")),
                ]) {
                    out.files.insert(f);
                }
            }
            RawImport::Module(path) => {
                let first = path
                    .trim_start_matches("::")
                    .split("::")
                    .next()
                    .unwrap_or("")
                    .trim_matches(|c: char| c == '{' || c.is_whitespace());
                if !first.is_empty()
                    && !matches!(first, "crate" | "self" | "super" | "std" | "core" | "alloc")
                    && first.chars().all(|c| c.is_alphanumeric() || c == '_')
                {
                    out.packages.insert(first.to_owned());
                }
            }
            _ => {}
        }
    }

    fn resolve_php(&self, from: &str, imp: &RawImport, out: &mut Resolved) {
        match imp {
            RawImport::Relative(spec) => {
                let spec = spec
                    .trim_start_matches("__DIR__")
                    .trim_start_matches(['.', '/']);
                if let Some(f) = normalize(&join(dir_of(from), spec))
                    .filter(|p| self.exists(p))
                    .or_else(|| self.by_suffix(spec, from))
                {
                    out.files.insert(f);
                }
            }
            RawImport::Module(name) => {
                let parts: Vec<&str> = name.split('\\').filter(|p| !p.is_empty()).collect();
                // PSR-4: App\Models\User → .../Models/User.php
                for skip in 0..parts.len().saturating_sub(1) {
                    if let Some(f) =
                        self.by_suffix(&format!("{}.php", parts[skip..].join("/")), from)
                    {
                        out.files.insert(f);
                        return;
                    }
                }
                if let Some(first) = parts.first()
                    && parts.len() > 1
                    && !matches!(*first, "App" | "Tests" | "Database")
                {
                    out.packages.insert(first.to_string());
                }
            }
            _ => {}
        }
    }

    fn resolve_csharp(&self, spec: &str, out: &mut Resolved) {
        let internal = self.cs_namespaces.iter().any(|n| {
            n == spec || n.starts_with(&format!("{spec}.")) || spec.starts_with(&format!("{n}."))
        });
        let first = spec.split('.').next().unwrap_or(spec);
        if !internal && !matches!(first, "System" | "Microsoft") && !spec.contains('=') {
            out.packages
                .insert(spec.split('.').take(2).collect::<Vec<_>>().join("."));
        }
    }

    fn resolve_ruby(&self, from: &str, imp: &RawImport, out: &mut Resolved) {
        match imp {
            RawImport::Relative(spec) => {
                let base = normalize(&join(dir_of(from), spec));
                if let Some(f) =
                    base.and_then(|b| self.first_existing([format!("{b}.rb"), b.clone()]))
                {
                    out.files.insert(f);
                }
            }
            RawImport::Module(spec) => {
                if let Some(f) = self.by_suffix(&format!("lib/{spec}.rb"), from) {
                    out.files.insert(f);
                } else if !RUBY_STDLIB.contains(&spec.as_str()) {
                    out.packages
                        .insert(spec.split('/').next().unwrap_or(spec).to_owned());
                }
            }
            _ => {}
        }
    }

    /// Resuelve los imports de `from`.
    pub fn resolve(&self, lang: Lang, from: &str, imports: &[RawImport]) -> Resolved {
        let mut out = Resolved::default();
        for imp in imports {
            match (lang, imp) {
                (Lang::JavaScript | Lang::TypeScript | Lang::Tsx, RawImport::Module(s)) => {
                    self.resolve_js(from, s, &mut out)
                }
                (Lang::Python, _) => self.resolve_python(from, imp, &mut out),
                (Lang::Java, RawImport::Module(s)) => self.resolve_java(from, s, &mut out),
                (Lang::Go, RawImport::Module(s)) => self.resolve_go(s, &mut out),
                (Lang::Rust, _) => self.resolve_rust(from, imp, &mut out),
                (Lang::Php, _) => self.resolve_php(from, imp, &mut out),
                (Lang::CSharp, RawImport::Module(s)) => self.resolve_csharp(s, &mut out),
                (Lang::Ruby, _) => self.resolve_ruby(from, imp, &mut out),
                _ => {}
            }
        }
        out.files.remove(from);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(files: &[(&str, &str)]) -> Index {
        Index::new(files.iter().map(|(p, t)| (*p, Some(*t))))
    }

    fn m(s: &str) -> RawImport {
        RawImport::Module(s.into())
    }

    #[test]
    fn normalizes() {
        assert_eq!(normalize("a/./b/../c").as_deref(), Some("a/c"));
        assert_eq!(normalize("../x"), None);
    }

    #[test]
    fn javascript() {
        let idx = index(&[
            ("web/package.json", "{}"),
            ("web/src/app.ts", ""),
            ("web/src/db.ts", ""),
            ("web/src/util/index.js", ""),
            ("web/src/components/Button.tsx", ""),
        ]);
        let r = idx.resolve(
            Lang::TypeScript,
            "web/src/app.ts",
            &[
                m("./db.js"),
                m("./util"),
                m("@/components/Button"),
                m("express"),
                m("@nestjs/core/x"),
                m("node:fs"),
                m("path"),
                m("./missing"),
            ],
        );
        assert_eq!(
            r.files.into_iter().collect::<Vec<_>>(),
            [
                "web/src/components/Button.tsx",
                "web/src/db.ts",
                "web/src/util/index.js"
            ]
        );
        assert_eq!(
            r.packages.into_iter().collect::<Vec<_>>(),
            ["@nestjs/core", "express"]
        );
    }

    #[test]
    fn python() {
        let idx = index(&[
            ("api/app/__init__.py", ""),
            ("api/app/views.py", ""),
            ("api/app/models.py", ""),
            ("api/core/db.py", ""),
        ]);
        let r = idx.resolve(
            Lang::Python,
            "api/app/views.py",
            &[
                RawImport::PythonFrom {
                    module: ".".into(),
                    names: vec!["models".into()],
                },
                RawImport::PythonFrom {
                    module: "..core.db".into(),
                    names: vec!["Session".into()],
                },
                m("app.models"),
                m("os"),
                m("flask"),
            ],
        );
        assert_eq!(
            r.files.into_iter().collect::<Vec<_>>(),
            ["api/app/models.py", "api/core/db.py"]
        );
        assert_eq!(r.packages.into_iter().collect::<Vec<_>>(), ["flask"]);
    }

    #[test]
    fn java_go_rust() {
        let idx = index(&[
            ("src/main/java/com/acme/users/UserRepo.java", ""),
            ("go.mod", "module github.com/acme/app\n"),
            ("internal/db/db.go", ""),
            ("internal/db/db_test.go", ""),
            ("src/main.rs", ""),
            ("src/routes.rs", ""),
        ]);
        let r = idx.resolve(
            Lang::Java,
            "src/main/java/com/acme/App.java",
            &[
                m("com.acme.users.UserRepo"),
                m("org.springframework.boot.SpringApplication"),
                m("java.util.List"),
            ],
        );
        assert_eq!(r.files.len(), 1);
        assert_eq!(
            r.packages.into_iter().collect::<Vec<_>>(),
            ["org.springframework"]
        );

        let r = idx.resolve(
            Lang::Go,
            "cmd/main.go",
            &[
                m("github.com/acme/app/internal/db"),
                m("github.com/gin-gonic/gin/binding"),
                m("fmt"),
            ],
        );
        assert_eq!(
            r.files.into_iter().collect::<Vec<_>>(),
            ["internal/db/db.go"]
        );
        assert_eq!(
            r.packages.into_iter().collect::<Vec<_>>(),
            ["github.com/gin-gonic/gin"]
        );

        let r = idx.resolve(
            Lang::Rust,
            "src/main.rs",
            &[
                RawImport::RustMod("routes".into()),
                m("serde::Serialize"),
                m("crate::x"),
                m("std::fmt"),
            ],
        );
        assert_eq!(r.files.into_iter().collect::<Vec<_>>(), ["src/routes.rs"]);
        assert_eq!(r.packages.into_iter().collect::<Vec<_>>(), ["serde"]);
    }
}
