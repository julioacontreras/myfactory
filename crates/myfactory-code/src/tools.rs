//! Herramientas del programador. Son la única forma que tiene el agente de
//! tocar el código: no ejecuta órdenes, no usa git y no tiene red.
//!
//! Todas las rutas son relativas al worktree de la tarea; se rechazan las
//! absolutas, las que salen con `..`, las de `.git` y las que pasan por un
//! enlace simbólico, así el agente no puede salir de su worktree. Lee todo el
//! repositorio, pero solo escribe dentro de la carpeta de su módulo.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use myfactory_llm::ToolDef;
use regex::Regex;
use serde_json::{Value, json};

/// Tamaño máximo de un fichero que se lee o se escribe.
pub const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_READ_LINES: usize = 2000;
const MAX_LIST: usize = 500;
const MAX_MATCHES: usize = 100;
/// Carpetas que no se listan ni se buscan.
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    "target",
    "dist",
    ".next",
    "vendor",
];

/// Error de una herramienta: se devuelve al modelo como `is_error`.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ToolError(pub String);

fn err(msg: impl Into<String>) -> ToolError {
    ToolError(msg.into())
}

/// Recorta `s` a como mucho `max` bytes sin partir un carácter (`String::truncate`
/// entra en pánico si el corte cae dentro de una letra con tilde).
pub fn truncate_bytes(s: &mut String, max: usize) {
    if s.len() <= max {
        return;
    }
    let mut cut = max;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s.truncate(cut);
}

/// Valida una ruta relativa y la normaliza (`a/./b` → `a/b`).
pub fn clean_path(path: &str) -> Result<String, ToolError> {
    let p = path.trim();
    if p.is_empty() {
        return Ok(String::new());
    }
    if p.contains('\0') || p.contains('\\') {
        return Err(err(format!("ruta no válida: {p}")));
    }
    let mut parts = Vec::new();
    for c in Path::new(p).components() {
        match c {
            Component::Normal(n) => {
                let n = n.to_str().ok_or_else(|| err("ruta no válida"))?;
                if n == ".git" {
                    return Err(err("no se puede tocar .git"));
                }
                parts.push(n);
            }
            Component::CurDir => {}
            _ => {
                return Err(err(format!(
                    "la ruta debe ser relativa y no salir del proyecto: {p}"
                )));
            }
        }
    }
    Ok(parts.join("/"))
}

/// Ficheros del worktree: lectura y escritura confinadas, y registro de lo
/// que cambia (con el contenido original, para el diff de la revisión).
pub struct Workspace {
    root: PathBuf,
    /// Carpeta del módulo: solo se escribe dentro de ella (`None` = sin límite).
    write_dir: Option<String>,
    /// Carpetas de solo lectura dentro de la del módulo.
    protected: Vec<String>,
    /// Ruta → contenido antes del primer cambio (`None` si no existía).
    originals: BTreeMap<String, Option<String>>,
}

impl Workspace {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            write_dir: None,
            protected: Vec::new(),
            originals: BTreeMap::new(),
        }
    }

    /// Carpetas dentro del módulo que no se pueden tocar (rules/, proto/).
    pub fn protect(mut self, dirs: &[String]) -> Self {
        self.protected = dirs
            .iter()
            .map(|d| d.trim_matches('/').to_owned())
            .collect();
        self
    }

    /// Limita la escritura a la carpeta `dir` (la del módulo de la tarea).
    pub fn writable_in(mut self, dir: &str) -> Self {
        let dir = dir.trim_matches('/');
        self.write_dir = (!dir.is_empty()).then(|| dir.to_owned());
        self
    }

    /// Rechaza escribir fuera de la carpeta del módulo.
    fn check_writable(&self, rel: &str) -> Result<(), ToolError> {
        if let Some(dir) = self
            .protected
            .iter()
            .find(|d| rel == d.as_str() || rel.starts_with(&format!("{d}/")))
        {
            return Err(err(format!(
                "{dir}/ es de solo lectura: sale de las reglas aprobadas del módulo. Si algo está \
                 mal en ellas, dilo en tu resumen"
            )));
        }
        match &self.write_dir {
            Some(dir) if !rel.starts_with(&format!("{dir}/")) => Err(err(format!(
                "solo puedes escribir dentro de {dir}/: {rel} está fuera de tu módulo \
                 (el resto del repositorio es de solo lectura)"
            ))),
            _ => Ok(()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Ruta absoluta comprobando que ningún tramo es un enlace simbólico.
    fn resolve(&self, rel: &str) -> Result<PathBuf, ToolError> {
        let mut cur = self.root.clone();
        for part in rel.split('/').filter(|s| !s.is_empty()) {
            cur.push(part);
            if let Ok(m) = std::fs::symlink_metadata(&cur)
                && m.file_type().is_symlink()
            {
                return Err(err(format!("{rel} pasa por un enlace simbólico")));
            }
        }
        Ok(cur)
    }

    /// Ficheros cambiados, ordenados.
    pub fn changed(&self) -> Vec<String> {
        self.originals
            .iter()
            .filter(|(p, orig)| self.current(p).as_ref() != orig.as_ref())
            .map(|(p, _)| p.clone())
            .collect()
    }

    fn current(&self, rel: &str) -> Option<String> {
        let path = self.root.join(rel);
        std::fs::read(path)
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    /// Diff unificado de todos los cambios (para el verificador).
    pub fn diff(&self, max_bytes: usize) -> String {
        let mut out = String::new();
        for path in self.changed() {
            let old = self.originals[&path].clone().unwrap_or_default();
            let new = self.current(&path).unwrap_or_default();
            let d = similar::TextDiff::from_lines(&old, &new);
            let header_old = if self.originals[&path].is_some() {
                format!("a/{path}")
            } else {
                "/dev/null".into()
            };
            let header_new = if self.current(&path).is_some() {
                format!("b/{path}")
            } else {
                "/dev/null".into()
            };
            out.push_str(
                &d.unified_diff()
                    .context_radius(3)
                    .header(&header_old, &header_new)
                    .to_string(),
            );
            if out.len() > max_bytes {
                truncate_bytes(&mut out, max_bytes);
                out.push_str("\n[diff cortado: demasiado grande]\n");
                break;
            }
        }
        out
    }

    fn remember(&mut self, rel: &str) {
        if !self.originals.contains_key(rel) {
            let orig = self.current(rel);
            self.originals.insert(rel.to_owned(), orig);
        }
    }

    pub fn list(&self, path: &str, recursive: bool) -> Result<String, ToolError> {
        let rel = clean_path(path)?;
        let dir = self.resolve(&rel)?;
        if !dir.is_dir() {
            return Err(err(format!("no existe la carpeta {rel}")));
        }
        let mut out = Vec::new();
        let mut stack = vec![(dir, rel.clone())];
        while let Some((d, r)) = stack.pop() {
            let mut entries: Vec<_> = std::fs::read_dir(&d)
                .map_err(|e| err(e.to_string()))?
                .filter_map(|e| e.ok())
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let name = e.file_name().to_string_lossy().into_owned();
                let ft = match e.file_type() {
                    Ok(t) => t,
                    Err(_) => continue,
                };
                if ft.is_symlink() {
                    continue;
                }
                let p = if r.is_empty() {
                    name.clone()
                } else {
                    format!("{r}/{name}")
                };
                if ft.is_dir() {
                    if SKIP_DIRS.contains(&name.as_str()) {
                        continue;
                    }
                    out.push(format!("{p}/"));
                    if recursive {
                        stack.push((e.path(), p));
                    }
                } else {
                    out.push(p);
                }
                if out.len() >= MAX_LIST {
                    out.push(format!("[lista cortada en {MAX_LIST} entradas]"));
                    return Ok(out.join("\n"));
                }
            }
        }
        if out.is_empty() {
            return Ok("(carpeta vacía)".into());
        }
        out.sort();
        Ok(out.join("\n"))
    }

    pub fn read(&self, path: &str, start_line: i64, end_line: i64) -> Result<String, ToolError> {
        let rel = clean_path(path)?;
        let file = self.resolve(&rel)?;
        let meta = std::fs::metadata(&file).map_err(|_| err(format!("no existe {rel}")))?;
        if !meta.is_file() {
            return Err(err(format!("{rel} no es un fichero")));
        }
        if meta.len() as usize > MAX_FILE_BYTES * 4 {
            return Err(err(format!("{rel} es demasiado grande para leerlo")));
        }
        let bytes = std::fs::read(&file).map_err(|e| err(e.to_string()))?;
        if bytes[..bytes.len().min(8192)].contains(&0) {
            return Err(err(format!("{rel} es binario")));
        }
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let start = if start_line > 0 {
            start_line as usize
        } else {
            1
        };
        let end = if end_line > 0 {
            (end_line as usize).min(lines.len())
        } else {
            lines.len()
        };
        let end = end.min(start + MAX_READ_LINES - 1);
        if lines.is_empty() {
            return Ok("(fichero vacío)".into());
        }
        if start > lines.len() {
            return Err(err(format!("{rel} tiene {} líneas", lines.len())));
        }
        if end < start {
            return Err(err(format!(
                "end_line ({end_line}) es menor que start_line ({start}): pide un rango válido"
            )));
        }
        let mut out: String = lines[start - 1..end]
            .iter()
            .enumerate()
            .map(|(i, l)| format!("{:>5}\t{l}\n", start + i))
            .collect();
        if end < lines.len() {
            out.push_str(&format!(
                "[{} líneas en total: pide start_line={} para seguir]\n",
                lines.len(),
                end + 1
            ));
        }
        Ok(out)
    }

    pub fn search(&self, pattern: &str, path_prefix: &str) -> Result<String, ToolError> {
        let re =
            Regex::new(pattern).map_err(|e| err(format!("expresión regular no válida: {e}")))?;
        let rel = clean_path(path_prefix)?;
        let start = self.resolve(&rel)?;
        let mut out = Vec::new();
        let mut stack = vec![(start, rel)];
        while let Some((d, r)) = stack.pop() {
            if d.is_file() {
                search_file(&re, &d, &r, &mut out);
                continue;
            }
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.filter_map(|e| e.ok()) {
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_symlink() || SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                let p = if r.is_empty() {
                    name
                } else {
                    format!("{r}/{name}")
                };
                if ft.is_dir() {
                    stack.push((e.path(), p));
                } else {
                    search_file(&re, &e.path(), &p, &mut out);
                }
                if out.len() >= MAX_MATCHES {
                    break;
                }
            }
            if out.len() >= MAX_MATCHES {
                out.truncate(MAX_MATCHES);
                out.push(format!("[búsqueda cortada en {MAX_MATCHES} resultados]"));
                break;
            }
        }
        if out.is_empty() {
            return Ok("Sin resultados.".into());
        }
        Ok(out.join("\n"))
    }

    pub fn write(&mut self, path: &str, content: &str) -> Result<String, ToolError> {
        let rel = clean_path(path)?;
        if rel.is_empty() {
            return Err(err("falta la ruta"));
        }
        self.check_writable(&rel)?;
        if content.len() > MAX_FILE_BYTES {
            return Err(err(format!("el contenido supera {MAX_FILE_BYTES} bytes")));
        }
        let file = self.resolve(&rel)?;
        if file.is_dir() {
            return Err(err(format!("{rel} es una carpeta")));
        }
        self.remember(&rel);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| err(e.to_string()))?;
        }
        std::fs::write(&file, content).map_err(|e| err(e.to_string()))?;
        Ok(format!(
            "Escrito {rel} ({} líneas).",
            content.lines().count()
        ))
    }

    pub fn edit(&mut self, path: &str, old: &str, new: &str) -> Result<String, ToolError> {
        let rel = clean_path(path)?;
        self.check_writable(&rel)?;
        let file = self.resolve(&rel)?;
        let text = std::fs::read_to_string(&file).map_err(|_| err(format!("no existe {rel}")))?;
        if old.is_empty() {
            return Err(err("old_text no puede estar vacío"));
        }
        match text.matches(old).count() {
            0 => return Err(err(format!("old_text no aparece en {rel}: léelo otra vez"))),
            1 => {}
            n => {
                return Err(err(format!(
                    "old_text aparece {n} veces en {rel}: añade contexto para que sea único"
                )));
            }
        }
        let updated = text.replacen(old, new, 1);
        if updated.len() > MAX_FILE_BYTES {
            return Err(err(format!("el fichero superaría {MAX_FILE_BYTES} bytes")));
        }
        self.remember(&rel);
        std::fs::write(&file, updated).map_err(|e| err(e.to_string()))?;
        Ok(format!("Editado {rel}."))
    }

    pub fn delete(&mut self, path: &str) -> Result<String, ToolError> {
        let rel = clean_path(path)?;
        self.check_writable(&rel)?;
        let file = self.resolve(&rel)?;
        if !file.is_file() {
            return Err(err(format!("{rel} no es un fichero")));
        }
        self.remember(&rel);
        std::fs::remove_file(&file).map_err(|e| err(e.to_string()))?;
        Ok(format!("Borrado {rel}."))
    }
}

fn search_file(re: &Regex, path: &Path, rel: &str, out: &mut Vec<String>) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() as usize > MAX_FILE_BYTES {
        return;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return;
    }
    let text = String::from_utf8_lossy(&bytes);
    for (i, line) in text.lines().enumerate() {
        if re.is_match(line) {
            let l: String = line.chars().take(200).collect();
            out.push(format!("{rel}:{}: {}", i + 1, l.trim()));
            if out.len() >= MAX_MATCHES {
                return;
            }
        }
    }
}

fn schema(props: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

/// Definiciones que ve el modelo.
pub fn definitions() -> Vec<ToolDef> {
    let path = json!({"type": "string", "description": "Ruta relativa a la raíz del repositorio, por ejemplo api/src/app.ts"});
    vec![
        ToolDef {
            name: "list_files".into(),
            description: "Lista ficheros y carpetas. Úsala para orientarte antes de leer. \
                Las carpetas acaban en /. No muestra dependencias ni builds."
                .into(),
            input_schema: schema(
                json!({
                    "path": {"type": "string", "description": "Carpeta relativa; vacía = raíz"},
                    "recursive": {"type": "boolean", "description": "Incluir subcarpetas"}
                }),
                &["path", "recursive"],
            ),
        },
        ToolDef {
            name: "read_file".into(),
            description: "Lee un fichero con números de línea. Léelo siempre antes de editarlo. \
                start_line y end_line 0 = todo (máximo 2000 líneas por llamada)."
                .into(),
            input_schema: schema(
                json!({
                    "path": path,
                    "start_line": {"type": "integer", "description": "Primera línea (1 = principio; 0 = principio)"},
                    "end_line": {"type": "integer", "description": "Última línea (0 = final)"}
                }),
                &["path", "start_line", "end_line"],
            ),
        },
        ToolDef {
            name: "search_code".into(),
            description: "Busca una expresión regular en el código, línea a línea. Devuelve \
                fichero:línea: texto. Úsala para encontrar usos, definiciones o textos concretos."
                .into(),
            input_schema: schema(
                json!({
                    "pattern": {"type": "string", "description": "Expresión regular (sintaxis de Rust regex)"},
                    "path_prefix": {"type": "string", "description": "Carpeta o fichero donde buscar; vacío = todo"}
                }),
                &["pattern", "path_prefix"],
            ),
        },
        ToolDef {
            name: "find_symbols".into(),
            description: "Busca funciones, clases, métodos y endpoints por nombre en el grafo \
                del código analizado (el de tu módulo y el importado en legacy/), con los ficheros que importan cada uno. Úsala \
                para saber dónde está algo y qué más puede romperse al cambiarlo. Refleja el \
                último análisis, no tus cambios. También encuentra las tablas de las bases de \
                datos del legacy (por nombre de tabla o de servicio): de qué servicio es cada \
                una y sus FKs, marcando las que apuntan a otro servicio (esas no se pueden \
                seguir por SQL: pide el dato a ese servicio por su contrato)."
                .into(),
            input_schema: schema(
                json!({"query": {"type": "string", "description": "Parte del nombre, de la ruta del endpoint o de la tabla"}}),
                &["query"],
            ),
        },
        ToolDef {
            name: "write_file".into(),
            description: "Crea o sustituye un fichero entero. Para cambios pequeños en un \
                fichero existente usa edit_file."
                .into(),
            input_schema: schema(
                json!({
                    "path": path,
                    "content": {"type": "string", "description": "Contenido completo"}
                }),
                &["path", "content"],
            ),
        },
        ToolDef {
            name: "edit_file".into(),
            description: "Sustituye un fragmento exacto de un fichero. old_text debe aparecer \
                exactamente una vez: copia el texto del fichero tal cual, con su sangría."
                .into(),
            input_schema: schema(
                json!({
                    "path": path,
                    "old_text": {"type": "string"},
                    "new_text": {"type": "string"}
                }),
                &["path", "old_text", "new_text"],
            ),
        },
        ToolDef {
            name: "delete_file".into(),
            description: "Borra un fichero.".into(),
            input_schema: schema(json!({"path": path}), &["path"]),
        },
        ToolDef {
            name: "run_checks".into(),
            description: "Instala las dependencias y ejecuta el build, los tests y el lint de \
                los módulos que has cambiado, en un contenedor aislado sin red. Úsala antes de \
                terminar para comprobar tu trabajo; el verificador ejecutará lo mismo."
                .into(),
            input_schema: schema(json!({}), &[]),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_without_splitting_letters() {
        let mut s = "acción".to_owned(); // la ó ocupa los bytes 4 y 5
        truncate_bytes(&mut s, 5);
        assert_eq!(s, "acci");
        let mut s = "abc".to_owned();
        truncate_bytes(&mut s, 10);
        assert_eq!(s, "abc");
    }

    fn ws() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("legacy/src")).unwrap();
        std::fs::write(
            d.path().join("legacy/src/a.ts"),
            "export const a = 1;\nexport const b = 2;\n",
        )
        .unwrap();
        std::fs::create_dir_all(d.path().join("legacy/node_modules/x")).unwrap();
        let w = Workspace::new(d.path());
        (d, w)
    }

    #[test]
    fn writes_only_inside_the_module() {
        let (d, w) = ws();
        std::fs::create_dir_all(d.path().join("web/src")).unwrap();
        std::fs::write(d.path().join("web/src/a.ts"), "x\n").unwrap();
        let mut w = w.writable_in("web/");
        // Lee todo el repositorio.
        assert!(w.read("legacy/src/a.ts", 0, 0).is_ok());
        // Solo escribe en su módulo.
        w.write("web/src/b.ts", "y\n").unwrap();
        w.edit("web/src/a.ts", "x", "z").unwrap();
        w.delete("web/src/b.ts").unwrap();
        for bad in ["legacy/src/a.ts", "webx/a.ts", "otro/a.ts", "a.ts", "web"] {
            let e = w.write(bad, "no").unwrap_err().0;
            assert!(
                e.contains("solo puedes escribir dentro de web/"),
                "{bad}: {e}"
            );
        }
        assert!(w.edit("legacy/src/a.ts", "a = 1", "a = 3").is_err());
        assert!(w.delete("legacy/src/a.ts").is_err());
        assert_eq!(w.changed(), ["web/src/a.ts"]);
        assert!(d.path().join("legacy/src/a.ts").exists());
    }

    #[test]
    fn paths_stay_inside() {
        assert!(
            clean_path("./legacy//src/../src/a.ts")
                .unwrap_err()
                .0
                .contains("relativa")
        );
        assert_eq!(clean_path("legacy/./src/a.ts").unwrap(), "legacy/src/a.ts");
        for bad in [
            "/etc/passwd",
            "../x",
            "legacy/../../x",
            ".git/config",
            "a/.git/HEAD",
            "a\\b",
        ] {
            assert!(clean_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn refuses_symlinks() {
        let (d, mut w) = ws();
        std::os::unix::fs::symlink("/etc", d.path().join("legacy/out")).unwrap();
        assert!(
            w.read("legacy/out/passwd", 0, 0)
                .unwrap_err()
                .0
                .contains("enlace")
        );
        assert!(
            w.write("legacy/out/x", "y")
                .unwrap_err()
                .0
                .contains("enlace")
        );
        assert!(!w.list("legacy", false).unwrap().contains("out"));
    }

    #[test]
    fn read_edit_write_and_diff() {
        let (_d, mut w) = ws();
        assert!(
            w.read("legacy/src/a.ts", 0, 0)
                .unwrap()
                .contains("    2\texport const b = 2;")
        );
        // Un rango al revés es un error para el modelo, no un pánico.
        assert!(
            w.read("legacy/src/a.ts", 2, 1)
                .unwrap_err()
                .0
                .contains("menor que start_line")
        );
        assert!(
            w.edit("legacy/src/a.ts", "export const", "x")
                .unwrap_err()
                .0
                .contains("2 veces")
        );
        w.edit("legacy/src/a.ts", "a = 1", "a = 10").unwrap();
        w.write("legacy/src/new.ts", "export {}\n").unwrap();
        w.write("legacy/src/tmp.ts", "x").unwrap();
        w.delete("legacy/src/tmp.ts").unwrap();
        assert_eq!(
            w.changed(),
            ["legacy/src/a.ts", "legacy/src/new.ts"],
            "crear y borrar no cuenta"
        );
        let diff = w.diff(100_000);
        assert!(diff.contains("-export const a = 1;"));
        assert!(diff.contains("+export const a = 10;"));
        assert!(diff.contains("--- /dev/null"));
        // Volver al contenido original deja el fichero sin cambios.
        w.edit("legacy/src/a.ts", "a = 10", "a = 1").unwrap();
        assert_eq!(w.changed(), ["legacy/src/new.ts"]);
    }

    #[test]
    fn list_and_search_skip_dependencies() {
        let (_d, w) = ws();
        let l = w.list("", true).unwrap();
        assert!(l.contains("legacy/src/a.ts"));
        assert!(!l.contains("node_modules"));
        let s = w.search(r"const b", "legacy").unwrap();
        assert_eq!(s, "legacy/src/a.ts:2: export const b = 2;");
        assert!(w.search("(", "").is_err());
    }

    #[test]
    fn definitions_are_strict_objects() {
        for t in definitions() {
            assert_eq!(t.input_schema["additionalProperties"], false, "{}", t.name);
            let props = t.input_schema["properties"].as_object().unwrap();
            let req = t.input_schema["required"].as_array().unwrap();
            assert_eq!(
                props.len(),
                req.len(),
                "{}: todo requerido (modo strict)",
                t.name
            );
        }
    }
}
