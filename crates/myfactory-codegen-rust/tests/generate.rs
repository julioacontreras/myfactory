//! El generador sobre el ejemplo de la tienda (y, si se pide, sobre otras
//! reglas): la salida es estable (golden) y compila con sus tests.
//!
//! - `UPDATE_GOLDEN=1` reescribe `tests/golden/`.
//! - `TEST_CARGO_BUILD=1` escribe el crate en un directorio temporal y pasa
//!   `cargo test` (tarda: descarga y compila tonic).
//! - `TEST_RULES_DIR=<dir>` (con `TEST_CARGO_BUILD`) hace lo mismo con otras
//!   reglas, p. ej. las de un módulo real.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use myfactory_codegen_rust::{File, Overwrite, generate, is_generated};
use myfactory_rules::RuleSet;

fn read_rules(dir: &Path) -> BTreeMap<String, String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect()
}

fn shop_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../myfactory-rules/tests/fixtures/shop/rules")
}

fn gen_from(module: &str, dir: &Path) -> Vec<File> {
    let (set, issues) = RuleSet::parse(&read_rules(dir));
    assert!(
        issues
            .iter()
            .all(|i| i.severity != myfactory_rules::Severity::Error),
        "{issues:?}"
    );
    generate(module, &set).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn shop_golden() {
    let files = gen_from("order-service", &shop_dir());
    let golden = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/order-service");
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        let _ = std::fs::remove_dir_all(&golden);
        for f in &files {
            let p = golden.join(f.path.strip_prefix("order-service/").unwrap());
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, &f.content).unwrap();
        }
    }
    for f in &files {
        let p = golden.join(f.path.strip_prefix("order-service/").unwrap());
        let want = std::fs::read_to_string(&p)
            .unwrap_or_else(|_| panic!("falta {} (UPDATE_GOLDEN=1)", p.display()));
        assert_eq!(
            f.content, want,
            "{} cambió (UPDATE_GOLDEN=1 si es a propósito)",
            f.path
        );
    }
}

#[test]
fn deterministic_and_marked() {
    let a = gen_from("order-service", &shop_dir());
    let b = gen_from("order-service", &shop_dir());
    assert_eq!(a, b);
    for f in &a {
        match f.overwrite {
            Overwrite::Always | Overwrite::IfGenerated if !f.path.ends_with(".proto") => {
                assert!(is_generated(&f.content), "{} sin marca", f.path)
            }
            Overwrite::IfMissing => {
                assert!(f.path.contains("/src/ops/"));
                assert!(!f.should_write(Some("// mío")));
            }
            _ => {}
        }
    }
    let lib = a.iter().find(|f| f.path.ends_with("src/lib.rs")).unwrap();
    assert!(lib.should_write(Some(&lib.content)));
    assert!(!lib.should_write(Some("//! editado a mano\n")));
    assert!(
        a.iter()
            .any(|f| f.path == "order-service/src/generated/rules.rs")
    );
}

fn cargo_test(module: &str, files: &[File]) {
    let tmp = tempfile::tempdir().unwrap();
    for f in files {
        let p = tmp.path().join(&f.path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, &f.content).unwrap();
    }
    let dir = tmp.path().join(module);
    // Fuera del workspace: un workspace propio.
    let toml = dir.join("Cargo.toml");
    let mut s = std::fs::read_to_string(&toml).unwrap();
    s.push_str("\n[workspace]\n");
    std::fs::write(&toml, s).unwrap();
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/codegen-check");
    let out = Command::new(env!("CARGO"))
        .args(["test", "--quiet"])
        .current_dir(&dir)
        .env("CARGO_TARGET_DIR", target)
        .env("RUSTFLAGS", "-D warnings")
        .output()
        .unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "cargo test falló en {module}:\n{text}"
    );
    println!("{text}");
}

#[test]
fn compiles_and_tests_pass() {
    if std::env::var("TEST_CARGO_BUILD").is_err() {
        eprintln!("sin TEST_CARGO_BUILD: no se compila");
        return;
    }
    cargo_test("order-service", &gen_from("order-service", &shop_dir()));
    if let Ok(dir) = std::env::var("TEST_RULES_DIR") {
        let module = std::env::var("TEST_RULES_MODULE").unwrap_or_else(|_| "real-service".into());
        cargo_test(&module, &gen_from(&module, Path::new(&dir)));
    }
}
