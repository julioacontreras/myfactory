//! Validación y extracción de los zips importados.
//!
//! Primero se revisan todas las entradas (sin escribir nada) y después se
//! extraen con límites reales de tamaño, porque el tamaño declarado en el
//! zip puede mentir. Se rechazan:
//! - rutas que salen de la carpeta (zip-slip) o absolutas;
//! - zips con demasiados ficheros o demasiado grandes.
//!
//! Se descartan, sin error, los enlaces simbólicos (nunca se crean en disco),
//! las carpetas `.git`, las de dependencias y cachés (`node_modules`, `.venv`,
//! `__pycache__`) y los restos de macOS (`__MACOSX`, `.DS_Store`). Si todo el contenido cuelga de una única carpeta raíz
//! (lo normal en los zips de GitHub), se quita esa carpeta.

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
}

/// Entrada aceptada: índice dentro del zip y ruta de destino relativa.
struct Planned {
    index: usize,
    target: PathBuf,
}

fn ignored(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(n) => matches!(
            n.to_str(),
            Some(".git" | "node_modules" | ".venv" | "__pycache__" | "__MACOSX" | ".DS_Store")
        ),
        _ => false,
    })
}

/// Revisa el zip y extrae su contenido en `dest` (que debe existir y estar vacía).
pub fn extract(zip_path: &Path, dest: &Path, limits: ZipLimits) -> Result<Extracted> {
    let file = File::open(zip_path).map_err(|e| Error::Internal(e.into()))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| invalid(format!("el zip no es válido: {e}")))?;

    // 1. Revisión de todas las entradas, sin escribir nada.
    let mut planned = Vec::new();
    let mut declared_total: u64 = 0;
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
        if entry.is_dir() || entry.is_symlink() || ignored(&path) {
            continue;
        }
        if entry.size() > limits.max_file_bytes {
            return Err(invalid(format!(
                "{name} supera el tamaño máximo por fichero ({} bytes)",
                limits.max_file_bytes
            )));
        }
        declared_total = declared_total.saturating_add(entry.size());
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
    strip_common_root(&mut planned);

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
    })
}

/// Si todas las rutas empiezan por la misma carpeta, la quita.
fn strip_common_root(planned: &mut [Planned]) {
    let first_root = |p: &Path| -> Option<PathBuf> {
        let mut comps = p.components();
        let root = comps.next()?;
        // Solo si hay algo debajo (un fichero en la raíz no es carpeta común).
        comps.next()?;
        Some(PathBuf::from(root.as_os_str()))
    };
    let Some(root) = planned.first().and_then(|p| first_root(&p.target)) else {
        return;
    };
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
