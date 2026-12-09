//! Ficheros de un dataset en `MODELS_DIR/datasets/<versión>/`:
//! `train.jsonl` y `valid.jsonl` en el formato que lee `mlx_lm.lora`
//! (`{"messages": [...]}`), `benchmark.jsonl` con los casos de la
//! evaluación (los mensajes sin la respuesta y lo que hace falta para
//! comprobarla) y `manifest.json`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::store::{DatasetRow, ExampleRow};

/// Una línea de entrenamiento.
pub fn chat_line(e: &ExampleRow) -> Value {
    json!({"messages": [
        {"role": "system", "content": e.system},
        {"role": "user", "content": e.input},
        {"role": "assistant", "content": e.output},
    ]})
}

/// Un caso del benchmark: la entrada y dónde comprobar la salida.
pub fn benchmark_line(e: &ExampleRow) -> Value {
    json!({
        "example_id": e.id,
        "project_id": e.project_id,
        "module": e.module,
        "module_kind": e.module_kind,
        "operation": e.operation,
        "base_commit": e.base_commit,
        "messages": [
            {"role": "system", "content": e.system},
            {"role": "user", "content": e.input},
        ],
    })
}

fn write_jsonl(path: &Path, lines: impl Iterator<Item = Value>) -> std::io::Result<()> {
    let mut out = String::new();
    for l in lines {
        out.push_str(&l.to_string());
        out.push('\n');
    }
    std::fs::write(path, out)
}

/// Escribe el dataset. Devuelve su carpeta relativa a `models_dir`.
pub fn write(
    models_dir: &Path,
    dataset: &DatasetRow,
    examples: &[ExampleRow],
) -> std::io::Result<String> {
    let rel = format!("datasets/{}", dataset.version());
    let dir: PathBuf = models_dir.join(&rel);
    std::fs::create_dir_all(&dir)?;
    let of = |split: &'static str| examples.iter().filter(move |e| e.split == split);
    write_jsonl(&dir.join("train.jsonl"), of("train").map(chat_line))?;
    // mlx_lm.lora necesita valid.jsonl; con pocos ejemplos puede ir vacío.
    write_jsonl(&dir.join("valid.jsonl"), of("valid").map(chat_line))?;
    write_jsonl(
        &dir.join("benchmark.jsonl"),
        of("benchmark").map(benchmark_line),
    )?;
    let manifest = json!({
        "version": dataset.version(),
        "id": dataset.id,
        "hash": dataset.hash,
        "train": dataset.train,
        "valid": dataset.valid,
        "benchmark": dataset.benchmark,
        "projects": dataset.projects,
        "created_at": dataset.created_at,
    });
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap_or_default(),
    )?;
    Ok(rel)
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
        };
        let rel = write(
            dir.path(),
            &ds,
            &[example("train", "a"), example("benchmark", "b")],
        )
        .unwrap();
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
}
