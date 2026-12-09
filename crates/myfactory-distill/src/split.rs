//! Reparto de los ejemplos y hashes.
//!
//! El benchmark se aparta por operación: todas las versiones de una misma
//! operación (proyecto, módulo y operación) van juntas, así una operación
//! nunca está a la vez en `train` y en `benchmark`. El reparto sale de un
//! hash, no del azar: una operación cae siempre en el mismo sitio y el
//! benchmark no cambia entre versiones (solo crece con operaciones nuevas).

use sha2::{Digest, Sha256};

/// Operaciones de cada 100 que van al benchmark.
pub const BENCHMARK_PER_100: u64 = 15;
/// Ejemplos de cada 100 (de los que no son benchmark) que van a `valid`.
pub const VALID_PER_100: u64 = 10;

pub fn sha256_hex(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    h.finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

fn bucket(parts: &[&str]) -> u64 {
    let hex = sha256_hex(parts);
    u64::from_str_radix(&hex[..15], 16).unwrap_or(0) % 100
}

/// Hash del contenido de un ejemplo, para los duplicados.
pub fn content_hash(system: &str, input: &str, output: &str) -> String {
    sha256_hex(&[system, input, output])
}

/// `train`, `valid` o `benchmark`.
pub fn assign(project_id: &str, module: &str, operation: &str, content_hash: &str) -> &'static str {
    if bucket(&[project_id, module, operation]) < BENCHMARK_PER_100 {
        "benchmark"
    } else if bucket(&[content_hash]) < VALID_PER_100 {
        "valid"
    } else {
        "train"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_operation_same_side() {
        let mut bench = 0;
        for i in 0..400 {
            let op = format!("op_{i}");
            let a = assign("p", "m", &op, &content_hash("", "a", &op));
            let b = assign("p", "m", &op, &content_hash("", "b", &op));
            assert_eq!(a == "benchmark", b == "benchmark", "{op}");
            if a == "benchmark" {
                bench += 1;
            }
        }
        // ~15 % de las operaciones.
        assert!((30..100).contains(&bench), "{bench}");
    }

    #[test]
    fn hash_separates_fields() {
        assert_ne!(content_hash("a", "bc", ""), content_hash("ab", "c", ""));
    }
}
