//! Recorrido de la carpeta analizada y detección de lenguajes.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

/// Ficheros más grandes no se leen (se cuentan, pero no se analizan).
pub const MAX_TEXT_BYTES: u64 = 1024 * 1024;

/// Carpetas que no son código del proyecto: dependencias, builds y cachés.
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "bower_components",
    "vendor",
    "dist",
    "build",
    "out",
    "target",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".angular",
    "coverage",
    "__pycache__",
    ".venv",
    "venv",
    ".tox",
    ".gradle",
    ".idea",
    ".mvn",
    "obj",
];

/// Un fichero de la carpeta analizada.
#[derive(Clone)]
pub struct SourceFile {
    /// Ruta relativa a la carpeta analizada, con `/`.
    pub path: String,
    pub language: Option<&'static str>,
    pub size: u64,
    pub lines: usize,
    /// Contenido, si es texto y no supera [`MAX_TEXT_BYTES`].
    pub text: Option<String>,
}

impl SourceFile {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    pub fn dir(&self) -> &str {
        self.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
    }

    /// Fichero de pruebas (sus llamadas HTTP no son endpoints).
    pub fn is_test(&self) -> bool {
        let p = self.path.to_lowercase();
        let name = self.name().to_lowercase();
        p.split('/').any(|c| {
            matches!(
                c,
                "test" | "tests" | "__tests__" | "spec" | "specs" | "e2e" | "cypress" | "__mocks__"
            )
        }) || name.contains(".test.")
            || name.contains(".spec.")
            || name.ends_with("_test.go")
            || name.starts_with("test_")
            || name.ends_with("_test.py")
            || name.ends_with("test.java")
    }

    /// Fichero minificado o generado: no cuenta para el código duplicado.
    pub fn is_generated(&self) -> bool {
        let name = self.name();
        if name.contains(".min.") || name.ends_with(".map") || name.ends_with(".lock") {
            return true;
        }
        if matches!(
            name,
            "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" | "composer.lock" | "Gemfile.lock"
        ) {
            return true;
        }
        match &self.text {
            Some(t) if self.lines > 0 => t.len() / self.lines > 300,
            _ => false,
        }
    }
}

/// Lenguaje por extensión o nombre de fichero.
pub fn language_of(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    match lower.as_str() {
        "dockerfile" => return Some("Dockerfile"),
        "makefile" => return Some("Makefile"),
        "gemfile" | "rakefile" => return Some("Ruby"),
        _ => {}
    }
    if lower.starts_with("dockerfile.") || lower.ends_with(".dockerfile") {
        return Some("Dockerfile");
    }
    let ext = lower.rsplit_once('.')?.1;
    Some(match ext {
        "js" | "mjs" | "cjs" => "JavaScript",
        "jsx" => "JavaScript (JSX)",
        "ts" | "mts" | "cts" => "TypeScript",
        "tsx" => "TypeScript (TSX)",
        "vue" => "Vue",
        "svelte" => "Svelte",
        "py" => "Python",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "scala" => "Scala",
        "go" => "Go",
        "rs" => "Rust",
        "php" => "PHP",
        "cs" => "C#",
        "rb" | "erb" => "Ruby",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "C++",
        "swift" => "Swift",
        "m" | "mm" => "Objective-C",
        "dart" => "Dart",
        "ex" | "exs" => "Elixir",
        "html" | "htm" => "HTML",
        "css" => "CSS",
        "scss" | "sass" => "SCSS",
        "less" => "Less",
        "sql" => "SQL",
        "sh" | "bash" | "zsh" => "Shell",
        "ps1" => "PowerShell",
        "json" => "JSON",
        "yml" | "yaml" => "YAML",
        "toml" => "TOML",
        "xml" => "XML",
        "md" | "mdx" => "Markdown",
        "graphql" | "gql" => "GraphQL",
        "proto" => "Protocol Buffers",
        "tf" | "hcl" => "HCL",
        "twig" => "Twig",
        "blade" => "Blade",
        _ => return None,
    })
}

/// Lenguajes de programación (no datos, configuración ni documentación).
pub fn is_programming(language: &str) -> bool {
    !matches!(
        language,
        "JSON" | "YAML" | "TOML" | "XML" | "Markdown" | "Makefile" | "Dockerfile" | "HCL"
    )
}

/// Recorre `root` sin seguir enlaces simbólicos y sin las carpetas de
/// [`SKIP_DIRS`]. Devuelve los ficheros ordenados por ruta.
pub fn walk(root: &Path) -> std::io::Result<Vec<SourceFile>> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let ft = entry.file_type()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push((entry.path(), path));
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let size = entry.metadata()?.len();
            let text = if size <= MAX_TEXT_BYTES {
                std::fs::read(entry.path())
                    .ok()
                    .filter(|b| !b[..b.len().min(8192)].contains(&0))
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
            } else {
                None
            };
            let lines = text.as_deref().map(count_lines).unwrap_or(0);
            out.push(SourceFile {
                language: language_of(&name),
                path,
                size,
                lines,
                text,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn count_lines(t: &str) -> usize {
    if t.is_empty() { 0 } else { t.lines().count() }
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct LanguageStat {
    pub name: String,
    pub files: usize,
    pub lines: usize,
    /// Porcentaje de las líneas de código de programación.
    pub percent: f64,
    pub programming: bool,
}

/// Ficheros y líneas por lenguaje, de más a menos líneas.
pub fn language_stats<'a>(files: impl IntoIterator<Item = &'a SourceFile>) -> Vec<LanguageStat> {
    let mut by: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for f in files {
        if let Some(l) = f.language {
            let e = by.entry(l).or_default();
            e.0 += 1;
            e.1 += f.lines;
        }
    }
    let code_lines: usize = by
        .iter()
        .filter(|(l, _)| is_programming(l))
        .map(|(_, (_, n))| n)
        .sum();
    let mut stats: Vec<_> = by
        .into_iter()
        .map(|(name, (files, lines))| {
            let programming = is_programming(name);
            LanguageStat {
                name: name.to_owned(),
                files,
                lines,
                percent: if programming && code_lines > 0 {
                    (lines as f64 * 1000.0 / code_lines as f64).round() / 10.0
                } else {
                    0.0
                },
                programming,
            }
        })
        .collect();
    stats.sort_by(|a, b| {
        b.programming
            .cmp(&a.programming)
            .then(b.lines.cmp(&a.lines))
            .then(a.name.cmp(&b.name))
    });
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages() {
        assert_eq!(language_of("a.tsx"), Some("TypeScript (TSX)"));
        assert_eq!(language_of("Dockerfile"), Some("Dockerfile"));
        assert_eq!(language_of("x.unknown"), None);
        assert_eq!(language_of("README"), None);
    }

    #[test]
    fn walk_skips_dependencies_and_binaries() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &[u8]| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w("src/a.ts", b"let a = 1;\nlet b = 2;\n");
        w("node_modules/x/index.js", b"x");
        w("img.png", b"\x89PNG\0\0");
        let files = walk(d.path()).unwrap();
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["img.png", "src/a.ts"]);
        assert!(files[0].text.is_none());
        assert_eq!(files[1].lines, 2);
        let stats = language_stats(&files);
        assert_eq!(stats[0].name, "TypeScript");
        assert_eq!(stats[0].percent, 100.0);
    }

    #[test]
    fn tests_and_generated() {
        let f = |path: &str| SourceFile {
            path: path.into(),
            language: None,
            size: 0,
            lines: 1,
            text: Some("x".into()),
        };
        assert!(f("src/__tests__/a.ts").is_test());
        assert!(f("src/a.spec.ts").is_test());
        assert!(!f("src/latest.ts").is_test());
        assert!(f("public/app.min.js").is_generated());
    }
}
