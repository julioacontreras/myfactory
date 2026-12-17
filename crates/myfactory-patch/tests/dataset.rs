//! Ida y vuelta sobre los ejemplos reales de un dataset ya congelado: de
//! cada función que el Teacher implementó sale un ejemplo derivado, y
//! aplicar su respuesta al fichero actual da el fichero del Teacher.
//!
//! Lee `models/datasets/<PATCH_DATASET o d0002>/{train,valid}.jsonl`; sin
//! ellos se salta.

use std::path::PathBuf;

use serde_json::Value;

#[test]
fn real_examples_round_trip() {
    let name = std::env::var("PATCH_DATASET").unwrap_or_else(|_| "d0002".into());
    let dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../models/datasets/{name}"));
    let mut lines = Vec::new();
    for split in ["train", "valid"] {
        let Ok(text) = std::fs::read_to_string(dir.join(format!("{split}.jsonl"))) else {
            eprintln!("sin {}: prueba saltada", dir.display());
            return;
        };
        lines.extend(text.lines().map(str::to_owned));
    }

    let (mut examples, mut targets, mut derived, mut no_stub) = (0, 0, 0, 0);
    let (mut in_before, mut in_after) = (0usize, 0usize);
    let mut biggest = 0usize;
    let mut eligible = 0usize;
    let mut not_eligible: std::collections::BTreeMap<String, usize> = Default::default();
    let mut by_section: std::collections::BTreeMap<String, usize> = Default::default();
    let mut errors: Vec<String> = Vec::new();
    for line in &lines {
        let v: Value = serde_json::from_str(line).unwrap();
        let input = v["messages"][1]["content"].as_str().unwrap();
        let teacher = v["messages"][2]["content"].as_str().unwrap();
        examples += 1;
        let Some(stub) = myfactory_patch::stub_from_input(input) else {
            no_stub += 1;
            continue;
        };
        match myfactory_patch::eligible(input, &stub) {
            Ok(_) => eligible += 1,
            Err(why) => {
                *not_eligible
                    .entry(why.split(" (").next().unwrap_or("").to_owned())
                    .or_default() += 1
            }
        }
        let ts = match myfactory_patch::targets(&stub, teacher) {
            Ok(t) => t,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        for t in ts {
            targets += 1;
            match myfactory_patch::derive(&stub, teacher, &t) {
                Ok(d) => {
                    derived += 1;
                    let fi = myfactory_patch::fn_input(input, &d.current, &t).unwrap();
                    if let Ok(path) = std::env::var("PATCH_DUMP") {
                        let types = fi
                            .split("\n# ")
                            .find(|c| c.starts_with("Tipos"))
                            .map_or(0, str::len);
                        if types > biggest {
                            biggest = types;
                            std::fs::write(&path, &fi).unwrap();
                        }
                    }
                    in_before += input.len();
                    in_after += fi.len();
                    for chunk in fi.split("\n# ") {
                        let head = chunk.trim_start_matches("# ").lines().next().unwrap_or("");
                        let head: String = head.chars().take(30).collect();
                        *by_section.entry(head).or_default() += chunk.len();
                    }
                }
                Err(e) => errors.push(format!("{t}: {e}")),
            }
        }
    }
    eprintln!(
        "{examples} ejemplos, {no_stub} sin stub, {targets} funciones, {derived} derivadas; \
         entrada media {} → {} caracteres",
        in_before / derived.max(1),
        in_after / derived.max(1)
    );
    eprintln!("elegibles para el Patch Student: {eligible} de {examples}");
    for (why, n) in &not_eligible {
        eprintln!("  no: {why}: {n}");
    }
    for (h, n) in &by_section {
        eprintln!("  {h:30} {:>6} de media", n / derived.max(1));
    }
    for e in errors.iter().take(15) {
        eprintln!("  ✗ {e}");
    }
    assert!(
        derived * 10 >= targets * 9,
        "menos del 90 % de las funciones se pueden derivar: {derived} de {targets}"
    );
}
