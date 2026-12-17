//! Ficheros de un dataset en `MODELS_DIR/datasets/<versión>/`:
//! `train.jsonl` y `valid.jsonl` en el formato que lee `mlx_lm.lora`
//! (`{"messages": [...]}`), `benchmark.jsonl` con los casos de la
//! evaluación (los mensajes sin la respuesta y lo que hace falta para
//! comprobarla) y `manifest.json`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::store::{DatasetRow, ExampleRow};

/// Tope de generación del benchmark con `fn`: una función, no un fichero.
pub const FN_MAX_TOKENS: u32 = 1_500;

/// Un ejemplo tal como entra en el dataset. Con `file`, el de origen; con
/// `fn`, uno por cada función que el Teacher implementó
/// (docs/patch-student.md), con el reparto de su ejemplo de origen para que
/// no se cuele en el benchmark lo que se entrenó.
#[derive(Clone, Debug)]
pub struct Line<'a> {
    pub example: &'a ExampleRow,
    /// `<example_id>` o, con `fn`, `<example_id>#<función>`.
    pub id: String,
    /// La función, con `fn`.
    pub target: String,
    pub system: String,
    pub input: String,
    pub output: String,
}

/// Las líneas de un formato y cuántos ejemplos de origen no dieron ninguna.
pub fn lines<'a>(format: &str, examples: &'a [ExampleRow]) -> (Vec<Line<'a>>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    for e in examples {
        if format != "fn" {
            out.push(Line {
                example: e,
                id: e.id.to_string(),
                target: String::new(),
                system: e.system.clone(),
                input: e.input.clone(),
                output: e.output.clone(),
            });
            continue;
        }
        let before = out.len();
        let targets = myfactory_patch::stub_from_input(&e.input)
            .and_then(|stub| Some((myfactory_patch::targets(&stub, &e.output).ok()?, stub)));
        if let Some((targets, stub)) = targets {
            for t in targets {
                let Ok(d) = myfactory_patch::derive(&stub, &e.output, &t) else {
                    continue;
                };
                let Ok(input) = myfactory_patch::fn_input(&e.input, &d.current, &t) else {
                    continue;
                };
                out.push(Line {
                    example: e,
                    id: format!("{}#{t}", e.id),
                    target: t,
                    system: myfactory_patch::SYSTEM_FN.to_owned(),
                    input,
                    output: d.answer,
                });
            }
        }
        if out.len() == before {
            skipped += 1;
        }
    }
    (out, skipped)
}

/// Una línea de entrenamiento.
pub fn chat_line(l: &Line) -> Value {
    json!({"messages": [
        {"role": "system", "content": l.system},
        {"role": "user", "content": l.input},
        {"role": "assistant", "content": l.output},
    ]})
}

/// Un caso del benchmark: la entrada y dónde comprobar la salida.
pub fn benchmark_line(l: &Line) -> Value {
    let e = l.example;
    let mut v = json!({
        "example_id": l.id,
        "project_id": e.project_id,
        "module": e.module,
        "module_kind": e.module_kind,
        "operation": e.operation,
        "base_commit": e.base_commit,
        "messages": [
            {"role": "system", "content": l.system},
            {"role": "user", "content": l.input},
        ],
    });
    if !l.target.is_empty() {
        v["target"] = json!(l.target);
        v["max_tokens"] = json!(FN_MAX_TOKENS);
    }
    v
}

fn write_jsonl<'a>(
    path: &Path,
    lines: impl Iterator<Item = &'a Line<'a>>,
    f: fn(&Line) -> Value,
) -> std::io::Result<()> {
    let mut out = String::new();
    for l in lines {
        out.push_str(&f(l).to_string());
        out.push('\n');
    }
    std::fs::write(path, out)
}

/// Lo que escribió un dataset.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Written {
    /// Su carpeta, relativa a `models_dir`.
    pub dir: String,
    pub train: i32,
    pub valid: i32,
    pub benchmark: i32,
    /// Ejemplos de origen que no dieron ninguna línea.
    pub skipped: usize,
}

/// Escribe el dataset en su formato.
pub fn write(
    models_dir: &Path,
    dataset: &DatasetRow,
    examples: &[ExampleRow],
) -> std::io::Result<Written> {
    let rel = format!("datasets/{}", dataset.version());
    let dir: PathBuf = models_dir.join(&rel);
    std::fs::create_dir_all(&dir)?;
    let (all, skipped) = lines(&dataset.format, examples);
    let of = |split: &'static str| all.iter().filter(move |l| l.example.split == split);
    let count = |split: &'static str| of(split).count() as i32;
    write_jsonl(&dir.join("train.jsonl"), of("train"), chat_line)?;
    // mlx_lm.lora necesita valid.jsonl; con pocos ejemplos puede ir vacío.
    write_jsonl(&dir.join("valid.jsonl"), of("valid"), chat_line)?;
    write_jsonl(
        &dir.join("benchmark.jsonl"),
        of("benchmark"),
        benchmark_line,
    )?;
    let written = Written {
        dir: rel.clone(),
        train: count("train"),
        valid: count("valid"),
        benchmark: count("benchmark"),
        skipped,
    };
    let manifest = json!({
        "version": dataset.version(),
        "id": dataset.id,
        "format": dataset.format,
        "hash": dataset.hash,
        "train": written.train,
        "valid": written.valid,
        "benchmark": written.benchmark,
        "skipped": skipped,
        "projects": dataset.projects,
        "created_at": dataset.created_at,
    });
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap_or_default(),
    )?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use uuid::Uuid;

    fn example(split: &str, out: &str) -> ExampleRow {
        ExampleRow {
            id: Uuid::now_v7(),
            project_id: Uuid::nil(),
            module: "pedidos".into(),
            module_kind: "service".into(),
            operation: "crear".into(),
            task_id: String::new(),
            base_commit: "abc".into(),
            commit: "def".into(),
            origin: "teacher".into(),
            status: "approved".into(),
            status_reason: String::new(),
            split: split.into(),
            system: "sys".into(),
            input: "in".into(),
            output: out.into(),
            model: String::new(),
            cycles: 1,
            checks: String::new(),
            review: String::new(),
            content_hash: out.into(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn writes_the_three_files() {
        let dir = tempfile::tempdir().unwrap();
        let ds = DatasetRow {
            id: Uuid::nil(),
            seq: 3,
            example_ids: vec![],
            train: 1,
            valid: 0,
            benchmark: 1,
            hash: "h".into(),
            projects: vec![],
            created_at: Utc::now(),
            format: "file".into(),
        };
        let rel = write(
            dir.path(),
            &ds,
            &[example("train", "a"), example("benchmark", "b")],
        )
        .unwrap()
        .dir;
        assert_eq!(rel, "datasets/d0003");
        let train = std::fs::read_to_string(dir.path().join(&rel).join("train.jsonl")).unwrap();
        let line: Value = serde_json::from_str(train.trim()).unwrap();
        assert_eq!(line["messages"][2]["content"], "a");
        let bench = std::fs::read_to_string(dir.path().join(&rel).join("benchmark.jsonl")).unwrap();
        assert!(
            !bench.contains("\"assistant\""),
            "el benchmark no lleva la respuesta"
        );
        assert!(dir.path().join(&rel).join("valid.jsonl").exists());
    }

    const STUB: &str = "use crate::generated::errors::OpError;\n\n/// Suma.\npub async fn total(x: u8) -> Result<(), OpError> {\n    let _ = x;\n    Err(OpError::NotImplemented(String::new()))\n}\n";
    const TEACHER: &str = "use crate::generated::errors::OpError;\n\n/// Suma.\npub async fn total(x: u8) -> Result<(), OpError> {\n    tracing::info!(x, \"total\");\n    Ok(())\n}\n";

    #[test]
    fn fn_format_gives_one_line_per_function() {
        let mut e = example("benchmark", TEACHER);
        e.input = format!(
            "# Tarea\nImplementa total.\n\n# Fichero\n`p/src/ops/t.rs`\n\n# Firma generada\n```rust\n{STUB}```\n"
        );
        let mut bad = example("train", "no es Rust {");
        bad.input = e.input.clone();
        let (ls, skipped) = lines("fn", std::slice::from_ref(&e));
        assert_eq!((ls.len(), skipped), (1, 0));
        assert_eq!(ls[0].id, format!("{}#total", e.id));
        assert!(
            ls[0].output.starts_with("pub async fn total("),
            "{}",
            ls[0].output
        );
        assert!(ls[0].input.contains("# Función a implementar"));
        assert_eq!(ls[0].system, myfactory_patch::SYSTEM_FN);
        let b = benchmark_line(&ls[0]);
        assert_eq!(
            (b["target"].as_str(), b["max_tokens"].as_u64()),
            (Some("total"), Some(1_500))
        );
        assert_eq!(
            lines("fn", &[bad]).1,
            1,
            "sin función derivable no da línea"
        );
    }
}
