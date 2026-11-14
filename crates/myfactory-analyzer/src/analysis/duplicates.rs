//! Código duplicado.
//!
//! Cada fichero se reduce a sus líneas significativas (sin espacios repetidos,
//! líneas vacías, comentarios de línea, imports ni líneas de solo llaves). Se
//! calcula un hash por cada ventana de [`WINDOW`] líneas seguidas; cuando una
//! ventana ya apareció antes, se alarga mientras las siguientes coincidan y se
//! anota el bloque duplicado.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use serde::Serialize;

/// Líneas significativas mínimas de un bloque duplicado.
pub const WINDOW: usize = 6;
/// Bloques que se guardan en el informe (los más largos).
pub const MAX_CLONES: usize = 100;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub file: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Clone {
    /// Líneas significativas repetidas.
    pub lines: usize,
    pub first: Location,
    pub second: Location,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct Duplication {
    /// Líneas significativas analizadas.
    pub total_lines: usize,
    /// Líneas significativas que repiten código anterior.
    pub duplicated_lines: usize,
    pub percent: f64,
    pub clone_count: usize,
    /// Los [`MAX_CLONES`] bloques más largos.
    pub clones: Vec<Clone>,
    /// Ficheros con más líneas duplicadas.
    pub top_files: Vec<FileDuplication>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct FileDuplication {
    pub file: String,
    pub duplicated_lines: usize,
}

/// Línea normalizada, o `None` si no es significativa.
fn significant(line: &str) -> Option<String> {
    let t = line.trim();
    if t.is_empty()
        || t.chars().all(|c| "{}[]();,".contains(c))
        || t.starts_with("//")
        || t.starts_with('#') && !t.starts_with("#[")
        || t.starts_with("/*")
        || t.starts_with('*')
        || t.starts_with("import ")
        || t.starts_with("from ")
        || t.starts_with("using ")
        || t.starts_with("use ")
        || t.starts_with("package ")
        || t.starts_with("require")
    {
        return None;
    }
    Some(t.split_whitespace().collect::<Vec<_>>().join(" "))
}

struct Prepared<'a> {
    file: &'a str,
    /// Número de línea real de cada línea significativa.
    line_no: Vec<usize>,
    /// Hash de la ventana que empieza en cada línea significativa.
    windows: Vec<u64>,
}

fn prepare<'a>(file: &'a str, text: &str) -> Prepared<'a> {
    let mut line_no = Vec::new();
    let mut hashes = Vec::new();
    for (i, l) in text.lines().enumerate() {
        if let Some(n) = significant(l) {
            let mut h = DefaultHasher::new();
            n.hash(&mut h);
            hashes.push(h.finish());
            line_no.push(i + 1);
        }
    }
    let windows = if hashes.len() >= WINDOW {
        hashes
            .windows(WINDOW)
            .map(|w| {
                let mut h = DefaultHasher::new();
                w.hash(&mut h);
                h.finish()
            })
            .collect()
    } else {
        Vec::new()
    };
    Prepared {
        file,
        line_no,
        windows,
    }
}

/// Busca código duplicado en `files` (ruta y contenido).
pub fn find<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> Duplication {
    let prepared: Vec<Prepared> = files.into_iter().map(|(p, t)| prepare(p, t)).collect();
    // Primera aparición de cada ventana: (fichero, posición).
    let mut first: HashMap<u64, (usize, usize)> = HashMap::new();
    let mut clones = Vec::new();
    let mut per_file: Vec<usize> = vec![0; prepared.len()];
    let mut total = 0;

    for (fi, f) in prepared.iter().enumerate() {
        total += f.line_no.len();
        // Líneas significativas de este fichero ya contadas como duplicadas.
        let mut covered = vec![false; f.line_no.len()];
        let mut i = 0;
        while i < f.windows.len() {
            let h = f.windows[i];
            match first.get(&h).copied() {
                // Solo cuenta si la aparición anterior no se solapa con esta.
                Some((gj, j)) if gj != fi || j + WINDOW <= i => {
                    let g = &prepared[gj];
                    let mut k = 1;
                    while i + k < f.windows.len()
                        && j + k < g.windows.len()
                        && f.windows[i + k] == g.windows[j + k]
                        && (gj != fi || j + k + WINDOW <= i)
                    {
                        k += 1;
                    }
                    let len = k + WINDOW - 1;
                    for c in covered.iter_mut().skip(i).take(len) {
                        *c = true;
                    }
                    clones.push(Clone {
                        lines: len,
                        first: Location {
                            file: g.file.to_owned(),
                            start_line: g.line_no[j],
                            end_line: g.line_no[j + len - 1],
                        },
                        second: Location {
                            file: f.file.to_owned(),
                            start_line: f.line_no[i],
                            end_line: f.line_no[i + len - 1],
                        },
                    });
                    // Las ventanas del bloque también quedan registradas.
                    for x in i..i + k {
                        first.entry(f.windows[x]).or_insert((fi, x));
                    }
                    i += k;
                }
                _ => {
                    first.entry(h).or_insert((fi, i));
                    i += 1;
                }
            }
        }
        per_file[fi] = covered.iter().filter(|c| **c).count();
    }

    let duplicated: usize = per_file.iter().sum();
    let clone_count = clones.len();
    clones.sort_by_key(|c| std::cmp::Reverse(c.lines));
    clones.truncate(MAX_CLONES);
    let mut top_files: Vec<FileDuplication> = prepared
        .iter()
        .zip(&per_file)
        .filter(|(_, n)| **n > 0)
        .map(|(f, n)| FileDuplication {
            file: f.file.to_owned(),
            duplicated_lines: *n,
        })
        .collect();
    top_files.sort_by_key(|f| std::cmp::Reverse(f.duplicated_lines));
    top_files.truncate(20);
    Duplication {
        total_lines: total,
        duplicated_lines: duplicated,
        percent: if total > 0 {
            (duplicated as f64 * 1000.0 / total as f64).round() / 10.0
        } else {
            0.0
        },
        clone_count,
        clones,
        top_files,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(prefix: &str, n: usize) -> String {
        (0..n)
            .map(|i| format!("let {prefix}{i} = compute({i});\n"))
            .collect()
    }

    #[test]
    fn finds_block_across_files() {
        let shared = block("x", 10);
        let a = format!("{}\n{shared}", block("a", 3));
        let b = format!("// otro\n\n{shared}{}", block("b", 4));
        let d = find([("a.js", a.as_str()), ("b.js", b.as_str())]);
        assert_eq!(d.clone_count, 1);
        let c = &d.clones[0];
        assert_eq!(c.lines, 10);
        assert_eq!((c.first.file.as_str(), c.first.start_line), ("a.js", 5));
        assert_eq!((c.second.file.as_str(), c.second.start_line), ("b.js", 3));
        assert_eq!(d.duplicated_lines, 10);
        assert_eq!(d.top_files[0].file, "b.js");
    }

    #[test]
    fn ignores_short_and_trivial() {
        let a = "}\n}\n}\n}\n}\n}\n}\nimport x from 'y';\n".repeat(3);
        let d = find([("a.js", a.as_str()), ("b.js", a.as_str())]);
        assert_eq!(d.clone_count, 0);
        let short = block("s", WINDOW - 1);
        let d = find([("a.js", short.as_str()), ("b.js", short.as_str())]);
        assert_eq!(d.clone_count, 0);
    }

    #[test]
    fn repeated_inside_one_file() {
        let shared = block("x", 7);
        let a = format!("{shared}{}{shared}", block("m", 2));
        let d = find([("a.py", a.as_str())]);
        assert_eq!(d.clone_count, 1);
        assert_eq!(d.clones[0].lines, 7);
        assert_eq!(d.clones[0].second.start_line, 10);
    }
}
