//! Validación y extracción de los zips importados.
//!
//! Primero se revisan todas las entradas (sin escribir nada) y después se
//! extraen con límites reales de tamaño, porque el tamaño declarado en el
//! zip puede mentir. Se rechazan:
//! - rutas que salen de la carpeta (zip-slip) o absolutas;
//! - zips con demasiados ficheros o demasiado grandes.
//!
//! Se descartan, sin error, los enlaces simbólicos (nunca se crean en disco)
//! y todo lo que no es código del proyecto (ver [`junk`]): control de
//! versiones, dependencias instaladas, cachés, temporales, restos del sistema
//! y salidas de compilación. Lo descartado no se extrae ni cuenta para los
//! límites. Si todo el contenido cuelga de una única carpeta raíz (lo normal
//! en los zips de GitHub), se quita esa carpeta.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::config::ZipLimits;
use crate::error::{Error, Result, invalid};

/// Resultado de una extracción.
#[derive(Debug)]
pub struct Extracted {
    pub file_count: usize,
    pub total_bytes: u64,
    /// Ficheros del zip descartados por no ser código del proyecto.
    pub skipped_files: usize,
    /// Carpetas descartadas enteras (rutas finales, sin la raíz común).
    pub skipped_dirs: Vec<String>,
}

/// Entrada aceptada: índice dentro del zip y ruta de destino relativa.
struct Planned {
    index: usize,
    target: PathBuf,
}

/// Reglas de lo que no es código del proyecto.
pub mod junk {
    /// Carpetas que se descartan siempre, estén donde estén.
    pub const ALWAYS_DIRS: &[&str] = &[
        // Control de versiones y restos del sistema.
        ".git",
        ".svn",
        ".hg",
        "__MACOSX",
        // Dependencias instaladas.
        "node_modules",
        "bower_components",
        "jspm_packages",
        ".venv",
        ".pnpm-store",
        ".yarn",
        // Cachés y salidas de herramientas.
        "__pycache__",
        ".pytest_cache",
        ".mypy_cache",
        ".ruff_cache",
        ".tox",
        ".nox",
        ".gradle",
        ".next",
        ".nuxt",
        ".svelte-kit",
        ".angular",
        ".turbo",
        ".parcel-cache",
        ".cache",
        ".sass-cache",
        ".dart_tool",
        ".terraform",
        ".idea",
        // Temporales.
        "tmp",
        "temp",
        ".tmp",
    ];
    /// Sufijos de carpeta que se descartan siempre (`mi_paquete.egg-info`).
    pub const ALWAYS_DIR_SUFFIXES: &[&str] = &[".egg-info"];
    /// Ficheros que se descartan siempre.
    pub const ALWAYS_FILES: &[&str] = &[".DS_Store", "Thumbs.db", "desktop.ini"];
    /// Extensiones de fichero compilado que se descartan siempre.
    pub const ALWAYS_EXTS: &[&str] = &["pyc", "pyo", "class"];

    /// Fichero que delata el lenguaje de una carpeta.
    pub enum Marker {
        Name(&'static str),
        Ext(&'static str),
    }

    /// Carpeta de salida de un lenguaje: se descarta solo si, en la carpeta
    /// donde está, hay un marcador del lenguaje. Así `build/` se borra en un
    /// proyecto Gradle pero no en uno donde `build/` tiene scripts.
    pub struct Rule {
        pub language: &'static str,
        pub markers: &'static [Marker],
        /// Ruta relativa a la carpeta del marcador (`vendor/bundle`).
        pub dirs: &'static [&'static str],
        /// Si no está vacío, la carpeta solo se descarta si tiene en su raíz
        /// alguno de estos ficheros (para nombres que a veces son código).
        pub requires: &'static [&'static str],
    }

    use Marker::{Ext, Name};

    pub const RULES: &[Rule] = &[
        Rule {
            language: "JavaScript/TypeScript",
            markers: &[Name("package.json")],
            dirs: &["dist", "coverage", ".output", "storybook-static"],
            requires: &[],
        },
        // En JS, `build/` y `out/` son a veces scripts de build (Vue CLI 2):
        // solo se descartan si parecen una web compilada.
        Rule {
            language: "JavaScript/TypeScript",
            markers: &[Name("package.json")],
            dirs: &["build", "out"],
            requires: &["index.html", "asset-manifest.json"],
        },
        Rule {
            language: "Python",
            markers: &[
                Name("pyproject.toml"),
                Name("setup.py"),
                Name("setup.cfg"),
                Name("requirements.txt"),
                Name("Pipfile"),
            ],
            dirs: &["build", "dist", "htmlcov", "venv", "env"],
            requires: &[],
        },
        Rule {
            language: "Rust",
            markers: &[Name("Cargo.toml")],
            dirs: &["target"],
            requires: &[],
        },
        Rule {
            language: "Java (Maven)",
            markers: &[Name("pom.xml")],
            dirs: &["target"],
            requires: &[],
        },
        Rule {
            language: "Java/Kotlin (Gradle)",
            markers: &[
                Name("build.gradle"),
                Name("build.gradle.kts"),
                Name("settings.gradle"),
                Name("settings.gradle.kts"),
            ],
            dirs: &["build", "out"],
            requires: &[],
        },
        Rule {
            language: ".NET",
            markers: &[Ext("csproj"), Ext("fsproj"), Ext("vbproj"), Ext("sln")],
            dirs: &["bin", "obj"],
            requires: &[],
        },
        Rule {
            language: "PHP",
            markers: &[Name("composer.json")],
            dirs: &["vendor"],
            requires: &[],
        },
        Rule {
            language: "Go",
            markers: &[Name("go.mod")],
            dirs: &["vendor"],
            requires: &[],
        },
        Rule {
            language: "Ruby",
            markers: &[Name("Gemfile")],
            dirs: &["vendor/bundle", ".bundle", "log"],
            requires: &[],
        },
        Rule {
            language: "Dart/Flutter",
            markers: &[Name("pubspec.yaml")],
            dirs: &["build"],
            requires: &[],
        },
        Rule {
            language: "Elixir",
            markers: &[Name("mix.exs")],
            dirs: &["_build", "deps"],
            requires: &[],
        },
        Rule {
            language: "Swift",
            markers: &[Name("Package.swift")],
            dirs: &[".build"],
            requires: &[],
        },
    ];

    impl Marker {
        pub fn matches(&self, file_name: &str) -> bool {
            match self {
                Name(n) => file_name == *n,
                Ext(e) => file_name
                    .rsplit_once('.')
                    .is_some_and(|(stem, ext)| !stem.is_empty() && ext == *e),
            }
        }
    }
}

fn name_of(c: Component<'_>) -> Option<&str> {
    match c {
        Component::Normal(n) => n.to_str(),
        _ => None,
    }
}

/// Índice de la primera carpeta de `path` que se descarta siempre, o `Some(len)`
/// si el propio fichero se descarta siempre.
fn always_junk(path: &Path) -> Option<usize> {
    let comps: Vec<&str> = path.components().filter_map(name_of).collect();
    let (file, dirs) = comps.split_last()?;
    for (i, d) in dirs.iter().enumerate() {
        if junk::ALWAYS_DIRS.contains(d) || junk::ALWAYS_DIR_SUFFIXES.iter().any(|s| d.ends_with(s))
        {
            return Some(i + 1);
        }
    }
    let ext = file.rsplit_once('.').map(|(_, e)| e);
    if junk::ALWAYS_FILES.contains(file) || ext.is_some_and(|e| junk::ALWAYS_EXTS.contains(&e)) {
        return Some(comps.len());
    }
    None
}

/// Carpetas que se descartan por el lenguaje (o por ser un entorno virtual de
/// Python, que tiene `pyvenv.cfg`), calculadas con todas las rutas del zip.
fn language_junk(paths: &[PathBuf]) -> BTreeSet<PathBuf> {
    // Ficheros que hay directamente en cada carpeta.
    let mut files_in: HashMap<PathBuf, Vec<&str>> = HashMap::new();
    for p in paths {
        if let (Some(parent), Some(name)) = (p.parent(), p.file_name().and_then(|n| n.to_str())) {
            files_in.entry(parent.to_path_buf()).or_default().push(name);
        }
    }
    let has = |dir: &Path, names: &[&str]| {
        files_in
            .get(dir)
            .is_some_and(|fs| fs.iter().any(|f| names.contains(f)))
    };
    let mut out = BTreeSet::new();
    for (dir, files) in &files_in {
        if files.contains(&"pyvenv.cfg") {
            out.insert(dir.clone());
        }
        for rule in junk::RULES {
            if !files
                .iter()
                .any(|f| rule.markers.iter().any(|m| m.matches(f)))
            {
                continue;
            }
            for d in rule.dirs {
                let candidate = dir.join(d);
                if rule.requires.is_empty() || has(&candidate, rule.requires) {
                    out.insert(candidate);
                }
            }
        }
    }
    // Solo las que existen en el zip y no están dentro de otra descartada.
    let present: BTreeSet<PathBuf> = out
        .into_iter()
        .filter(|d| paths.iter().any(|p| p.starts_with(d) && p != d))
        .collect();
    present
        .iter()
        .filter(|d| !present.iter().any(|o| o != *d && d.starts_with(o)))
        .cloned()
        .collect()
}

/// Revisa el zip y extrae su contenido en `dest` (que debe existir y estar vacía).
pub fn extract(zip_path: &Path, dest: &Path, limits: ZipLimits) -> Result<Extracted> {
    let file = File::open(zip_path).map_err(|e| Error::Internal(e.into()))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| invalid(format!("el zip no es válido: {e}")))?;

    // 1. Revisión de todas las entradas, sin escribir nada: rutas válidas y
    //    descarte de lo que no es código del proyecto.
    let mut candidates: Vec<(usize, PathBuf, u64, String)> = Vec::new();
    let mut skipped_files = 0usize;
    let mut skipped_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|e| invalid(format!("entrada {index} del zip no válida: {e}")))?;
        let name = entry
            .name()
            .map(|n| n.into_owned())
            .unwrap_or_else(|_| format!("entrada {index}"));
        let Some(path) = entry.enclosed_name() else {
            return Err(invalid(format!("ruta no permitida en el zip: {name}")));
        };
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }
        if let Some(depth) = always_junk(&path) {
            skipped_files += 1;
            let dir: PathBuf = path.components().take(depth).collect();
            if dir != path
                && !matches!(name_of(path.components().next().unwrap()), Some("__MACOSX"))
            {
                skipped_dirs.insert(dir);
            }
            continue;
        }
        candidates.push((index, path, entry.size(), name));
    }
    let paths: Vec<PathBuf> = candidates.iter().map(|c| c.1.clone()).collect();
    let by_language = language_junk(&paths);

    let mut planned = Vec::new();
    let mut declared_total: u64 = 0;
    for (index, path, size, name) in candidates {
        if let Some(d) = by_language.iter().find(|d| path.starts_with(d)) {
            skipped_files += 1;
            skipped_dirs.insert(d.clone());
            continue;
        }
        if size > limits.max_file_bytes {
            return Err(invalid(format!(
                "{name} supera el tamaño máximo por fichero ({} bytes)",
                limits.max_file_bytes
            )));
        }
        declared_total = declared_total.saturating_add(size);
        if declared_total > limits.max_total_bytes {
            return Err(invalid(format!(
                "el contenido del zip supera {} bytes",
                limits.max_total_bytes
            )));
        }
        planned.push(Planned {
            index,
            target: path,
        });
        if planned.len() > limits.max_files {
            return Err(invalid(format!(
                "el zip tiene más de {} ficheros",
                limits.max_files
            )));
        }
    }
    if planned.is_empty() {
        return Err(invalid("el zip no tiene ficheros"));
    }
    let root = strip_common_root(&mut planned);
    // Las carpetas anidadas en otra descartada no aportan nada al informe.
    let skipped_dirs: Vec<String> = skipped_dirs
        .iter()
        .filter(|d| !skipped_dirs.iter().any(|o| o != *d && d.starts_with(o)))
        .map(|d| {
            let d = root
                .as_deref()
                .and_then(|r| d.strip_prefix(r).ok())
                .unwrap_or(d);
            d.to_string_lossy().replace('\\', "/")
        })
        .collect();

    // 2. Extracción con límites reales.
    let mut total: u64 = 0;
    for p in &planned {
        let mut entry = archive
            .by_index(p.index)
            .map_err(|e| invalid(format!("no se pudo leer {}: {e}", p.target.display())))?;
        let out_path = dest.join(&p.target);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::Internal(e.into()))?;
        }
        let mut out = File::create(&out_path).map_err(|e| Error::Internal(e.into()))?;
        let remaining_total = limits.max_total_bytes - total;
        let cap = limits.max_file_bytes.min(remaining_total);
        let mut limited = (&mut entry).take(cap + 1);
        let mut buf = [0u8; 64 * 1024];
        let mut written: u64 = 0;
        loop {
            let n = limited.read(&mut buf).map_err(|e| {
                invalid(format!(
                    "no se pudo descomprimir {}: {e}",
                    p.target.display()
                ))
            })?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > cap {
                return Err(invalid(format!(
                    "{} es más grande de lo que declara el zip o supera los límites",
                    p.target.display()
                )));
            }
            out.write_all(&buf[..n])
                .map_err(|e| Error::Internal(e.into()))?;
        }
        total += written;
    }
    Ok(Extracted {
        file_count: planned.len(),
        total_bytes: total,
        skipped_files,
        skipped_dirs,
    })
}

/// Mueve a `dest` (que debe existir y estar vacía) los ficheros de la
/// carpeta `src` (por ejemplo, un clon de git) que son código del proyecto,
/// con las mismas reglas y límites que un zip. Los enlaces simbólicos no se
/// siguen ni se copian. `src` y `dest` deben estar en el mismo volumen.
pub fn collect_dir(src: &Path, dest: &Path, limits: ZipLimits) -> Result<Extracted> {
    // 1. Todos los ficheros, con su tamaño real.
    let mut found: Vec<(PathBuf, u64)> = Vec::new();
    let mut pending = vec![PathBuf::new()];
    let mut skipped_files = 0usize;
    let mut skipped_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    while let Some(rel) = pending.pop() {
        let entries = std::fs::read_dir(src.join(&rel)).map_err(|e| Error::Internal(e.into()))?;
        for entry in entries {
            let entry = entry.map_err(|e| Error::Internal(e.into()))?;
            let meta = entry.file_type().map_err(|e| Error::Internal(e.into()))?;
            let path = rel.join(entry.file_name());
            if meta.is_symlink() {
                continue;
            }
            if meta.is_dir() {
                // Las carpetas que se descartan siempre no se recorren.
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if junk::ALWAYS_DIRS.contains(&name.as_ref())
                    || junk::ALWAYS_DIR_SUFFIXES.iter().any(|s| name.ends_with(s))
                {
                    skipped_files += 1;
                    if name != ".git" {
                        skipped_dirs.insert(path);
                    }
                    continue;
                }
                pending.push(path);
            } else if meta.is_file() {
                if always_junk(&path).is_some() {
                    skipped_files += 1;
                    continue;
                }
                let size = entry
                    .metadata()
                    .map_err(|e| Error::Internal(e.into()))?
                    .len();
                found.push((path, size));
            }
        }
    }
    found.sort();
    let paths: Vec<PathBuf> = found.iter().map(|f| f.0.clone()).collect();
    let by_language = language_junk(&paths);

    // 2. Límites, sobre lo que se queda.
    let mut keep = Vec::new();
    let mut total: u64 = 0;
    for (path, size) in found {
        if let Some(d) = by_language.iter().find(|d| path.starts_with(d)) {
            skipped_files += 1;
            skipped_dirs.insert(d.clone());
            continue;
        }
        if size > limits.max_file_bytes {
            return Err(invalid(format!(
                "{} supera el tamaño máximo por fichero ({} bytes)",
                path.display(),
                limits.max_file_bytes
            )));
        }
        total = total.saturating_add(size);
        if total > limits.max_total_bytes {
            return Err(invalid(format!(
                "el contenido del repositorio supera {} bytes",
                limits.max_total_bytes
            )));
        }
        keep.push(path);
        if keep.len() > limits.max_files {
            return Err(invalid(format!(
                "el repositorio tiene más de {} ficheros",
                limits.max_files
            )));
        }
    }
    if keep.is_empty() {
        return Err(invalid("el repositorio no tiene ficheros"));
    }

    // 3. Se mueven (mismo volumen: sin copiar).
    for path in &keep {
        let to = dest.join(path);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::Internal(e.into()))?;
        }
        std::fs::rename(src.join(path), &to).map_err(|e| Error::Internal(e.into()))?;
    }
    let skipped_dirs = skipped_dirs
        .iter()
        .filter(|d| !skipped_dirs.iter().any(|o| o != *d && d.starts_with(o)))
        .map(|d| d.to_string_lossy().replace('\\', "/"))
        .collect();
    Ok(Extracted {
        file_count: keep.len(),
        total_bytes: total,
        skipped_files,
        skipped_dirs,
    })
}

/// Si todas las rutas empiezan por la misma carpeta, la quita y la devuelve.
fn strip_common_root(planned: &mut [Planned]) -> Option<PathBuf> {
    let first_root = |p: &Path| -> Option<PathBuf> {
        let mut comps = p.components();
        let root = comps.next()?;
        // Solo si hay algo debajo (un fichero en la raíz no es carpeta común).
        comps.next()?;
        Some(PathBuf::from(root.as_os_str()))
    };
    let root = planned.first().and_then(|p| first_root(&p.target))?;
    if planned
        .iter()
        .all(|p| first_root(&p.target).as_deref() == Some(root.as_path()))
    {
        for p in planned.iter_mut() {
            p.target = p
                .target
                .strip_prefix(&root)
                .expect("comparten la raíz")
                .to_path_buf();
        }
        Some(root)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;

    fn make_zip(entries: &[(&str, &[u8])]) -> tempfile::NamedTempFile {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            for (name, data) in entries {
                if name.ends_with('/') {
                    w.add_directory(*name, SimpleFileOptions::default())
                        .unwrap();
                } else {
                    w.start_file(*name, SimpleFileOptions::default()).unwrap();
                    w.write_all(data).unwrap();
                }
            }
            w.finish().unwrap();
        }
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(buf.get_ref()).unwrap();
        f
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(base, &p, out);
                } else {
                    out.push(p.strip_prefix(base).unwrap().to_string_lossy().into_owned());
                }
            }
        }
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    #[test]
    fn strips_github_root_and_ignores_junk() {
        let z = make_zip(&[
            ("repo-main/", b""),
            ("repo-main/src/main.rs", b"fn main() {}"),
            ("repo-main/README.md", b"# hola"),
            ("repo-main/.git/config", b"[core]"),
            ("__MACOSX/repo-main/._README.md", b"x"),
            ("repo-main/.DS_Store", b"x"),
        ]);
        let dest = tempfile::tempdir().unwrap();
        let r = extract(z.path(), dest.path(), ZipLimits::default()).unwrap();
        assert_eq!(r.file_count, 2);
        assert_eq!(files(dest.path()), ["README.md", "src/main.rs"]);
    }

    #[test]
    fn skips_symlinks_and_node_modules() {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let o = SimpleFileOptions::default();
            w.start_file("app/package.json", o).unwrap();
            w.write_all(b"{}").unwrap();
            w.start_file("app/node_modules/jsesc/bin/jsesc", o).unwrap();
            w.write_all(b"#!/usr/bin/env node").unwrap();
            w.add_symlink("app/node_modules/.bin/jsesc", "../jsesc/bin/jsesc", o)
                .unwrap();
            w.add_symlink("app/link", "/etc/passwd", o).unwrap();
            w.finish().unwrap();
        }
        let mut z = tempfile::NamedTempFile::new().unwrap();
        z.write_all(buf.get_ref()).unwrap();
        let dest = tempfile::tempdir().unwrap();
        let r = extract(z.path(), dest.path(), ZipLimits::default()).unwrap();
        assert_eq!(r.file_count, 1);
        assert_eq!(files(dest.path()), ["package.json"]);
    }

    #[test]
    fn drops_build_output_by_language() {
        let z = make_zip(&[
            // Monorepo: cada carpeta con su lenguaje.
            ("repo/web/package.json", b"{}"),
            ("repo/web/src/app.ts", b"x"),
            ("repo/web/dist/app.js", b"x"),
            ("repo/web/coverage/lcov.info", b"x"),
            ("repo/web/.next/cache/x", b"x"),
            ("repo/api/Cargo.toml", b"x"),
            ("repo/api/src/main.rs", b"x"),
            ("repo/api/target/debug/api", b"x"),
            ("repo/svc/Svc.csproj", b"x"),
            ("repo/svc/Program.cs", b"x"),
            ("repo/svc/bin/Debug/svc.dll", b"x"),
            ("repo/svc/obj/project.assets.json", b"x"),
            ("repo/py/pyproject.toml", b"x"),
            ("repo/py/pkg/__init__.py", b"x"),
            ("repo/py/pkg/__pycache__/m.cpython-312.pyc", b"x"),
            ("repo/py/pkg.egg-info/PKG-INFO", b"x"),
            ("repo/py/dist/pkg-1.0.tar.gz", b"x"),
            ("repo/env1/pyvenv.cfg", b"x"),
            ("repo/env1/lib/site.py", b"x"),
            ("repo/tmp/upload.bin", b"x"),
            // Sin marcador de su lenguaje: `target/` y `bin/` son código.
            ("repo/scripts/bin/deploy.sh", b"x"),
            ("repo/docs/target/index.md", b"x"),
        ]);
        let dest = tempfile::tempdir().unwrap();
        let r = extract(z.path(), dest.path(), ZipLimits::default()).unwrap();
        assert_eq!(
            files(dest.path()),
            [
                "api/Cargo.toml",
                "api/src/main.rs",
                "docs/target/index.md",
                "py/pkg/__init__.py",
                "py/pyproject.toml",
                "scripts/bin/deploy.sh",
                "svc/Program.cs",
                "svc/Svc.csproj",
                "web/package.json",
                "web/src/app.ts",
            ]
        );
        assert_eq!(r.file_count, 10);
        assert_eq!(r.skipped_files, 12);
        assert_eq!(
            r.skipped_dirs,
            [
                "api/target",
                "env1",
                "py/dist",
                "py/pkg/__pycache__",
                "py/pkg.egg-info",
                "svc/bin",
                "svc/obj",
                "tmp",
                "web/.next",
                "web/coverage",
                "web/dist",
            ]
        );
    }

    #[test]
    fn js_build_dir_only_when_compiled() {
        let z = make_zip(&[
            ("a/package.json", b"{}"),
            ("a/build/webpack.config.js", b"x"),
            ("b/package.json", b"{}"),
            ("b/build/index.html", b"x"),
            ("b/build/static/main.js", b"x"),
        ]);
        let dest = tempfile::tempdir().unwrap();
        extract(z.path(), dest.path(), ZipLimits::default()).unwrap();
        assert_eq!(
            files(dest.path()),
            [
                "a/build/webpack.config.js",
                "a/package.json",
                "b/package.json"
            ]
        );
    }

    #[test]
    fn junk_does_not_count_for_limits() {
        let limits = ZipLimits {
            max_files: 2,
            ..ZipLimits::default()
        };
        let z = make_zip(&[
            ("package.json", b"{}"),
            ("index.js", b"x"),
            ("node_modules/a/i.js", b"x"),
            ("node_modules/b/i.js", b"x"),
            ("dist/i.js", b"x"),
        ]);
        let dest = tempfile::tempdir().unwrap();
        let r = extract(z.path(), dest.path(), limits).unwrap();
        assert_eq!(r.file_count, 2);
        assert_eq!(r.skipped_dirs, ["dist", "node_modules"]);
    }

    #[test]
    fn keeps_root_when_not_common() {
        let z = make_zip(&[("a/x.txt", b"1"), ("b/y.txt", b"2"), ("z.txt", b"3")]);
        let dest = tempfile::tempdir().unwrap();
        extract(z.path(), dest.path(), ZipLimits::default()).unwrap();
        assert_eq!(files(dest.path()), ["a/x.txt", "b/y.txt", "z.txt"]);
    }

    #[test]
    fn rejects_zip_slip() {
        let z = make_zip(&[("../../etc/passwd", b"root")]);
        let dest = tempfile::tempdir().unwrap();
        let err = extract(z.path(), dest.path(), ZipLimits::default()).unwrap_err();
        assert!(err.to_string().contains("ruta no permitida"), "{err}");
        assert!(files(dest.path()).is_empty());
    }

    #[test]
    fn rejects_too_many_or_too_big() {
        let limits = ZipLimits {
            max_files: 2,
            ..ZipLimits::default()
        };
        let z = make_zip(&[("a", b"1"), ("b", b"2"), ("c", b"3")]);
        let dest = tempfile::tempdir().unwrap();
        assert!(extract(z.path(), dest.path(), limits).is_err());

        let limits = ZipLimits {
            max_file_bytes: 4,
            ..ZipLimits::default()
        };
        let z = make_zip(&[("big.bin", b"12345")]);
        let dest = tempfile::tempdir().unwrap();
        let err = extract(z.path(), dest.path(), limits).unwrap_err();
        assert!(err.to_string().contains("tamaño máximo"), "{err}");

        let limits = ZipLimits {
            max_total_bytes: 5,
            ..ZipLimits::default()
        };
        let z = make_zip(&[("a", b"123"), ("b", b"456")]);
        let dest = tempfile::tempdir().unwrap();
        assert!(extract(z.path(), dest.path(), limits).is_err());
    }

    #[test]
    fn rejects_empty_and_garbage() {
        let z = make_zip(&[("vacia/", b"")]);
        let dest = tempfile::tempdir().unwrap();
        assert!(extract(z.path(), dest.path(), ZipLimits::default()).is_err());

        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(b"esto no es un zip").unwrap();
        let err = extract(f.path(), dest.path(), ZipLimits::default()).unwrap_err();
        assert!(err.to_string().contains("no es válido"), "{err}");
    }
}
