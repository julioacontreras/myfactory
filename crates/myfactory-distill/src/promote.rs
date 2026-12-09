//! Métricas del benchmark y cuándo una versión mejora a otra.
//!
//! La evaluación no usa IA: cada caso compila o no, pasa sus tests o no y
//! tiene o no el test de cada regla que cita (myfactory-code lo comprueba en
//! el sandbox). Una versión solo mejora a otra si, en los casos que las dos
//! evaluaron, pasa más tests (o los mismos y compila más). Que baje la
//! pérdida de entrenamiento no cuenta.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Resultado de un caso del benchmark.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Case {
    pub example_id: String,
    #[serde(default)]
    pub compiled: bool,
    #[serde(default)]
    pub tests_passed: bool,
    #[serde(default)]
    pub rules_tested: bool,
    #[serde(default)]
    pub latency_ms: u64,
    #[serde(default)]
    pub error: String,
}

impl Case {
    /// Pasa del todo: compila, sus tests pasan y cada regla tiene su test.
    pub fn passed(&self) -> bool {
        self.compiled && self.tests_passed && self.rules_tested
    }
}

/// Resumen para `metrics.benchmark`, con los casos.
pub fn summary(cases: &[Case]) -> Value {
    let n = cases.len() as u64;
    let count = |f: fn(&Case) -> bool| cases.iter().filter(|c| f(c)).count();
    let latency = cases
        .iter()
        .map(|c| c.latency_ms)
        .sum::<u64>()
        .checked_div(n)
        .unwrap_or(0);
    json!({
        "cases": n,
        "compiled": count(|c| c.compiled),
        "tests_passed": count(|c| c.compiled && c.tests_passed),
        "rules_tested": count(|c| c.rules_tested),
        "passed": count(Case::passed),
        "latency_ms_avg": latency,
        "by_case": cases.iter().map(|c| (c.example_id.clone(), json!(c))).collect::<serde_json::Map<_, _>>(),
    })
}

fn by_case(metrics: &Value) -> BTreeMap<String, Case> {
    metrics["benchmark"]["by_case"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.clone(), serde_json::from_value(v.clone()).ok()?)))
                .collect()
        })
        .unwrap_or_default()
}

/// ¿Mejora `new` a `current` (las métricas de dos versiones)? Sin versión
/// actual, mejora si pasa algún caso.
pub fn improves(new: &Value, current: Option<&Value>) -> bool {
    let n = by_case(new);
    let Some(current) = current else {
        return n.values().any(Case::passed);
    };
    let c = by_case(current);
    let (mut np, mut cp, mut nc, mut cc) = (0, 0, 0, 0);
    for (id, case) in &n {
        let Some(old) = c.get(id) else { continue };
        np += case.passed() as u32;
        cp += old.passed() as u32;
        nc += case.compiled as u32;
        cc += old.compiled as u32;
    }
    np > cp || (np == cp && nc > cc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(id: &str, compiled: bool, passed: bool) -> Case {
        Case {
            example_id: id.into(),
            compiled,
            tests_passed: passed,
            rules_tested: passed,
            latency_ms: 100,
            error: String::new(),
        }
    }

    fn metrics(cases: &[Case]) -> Value {
        json!({"benchmark": summary(cases)})
    }

    #[test]
    fn compares_on_common_cases() {
        let old = metrics(&[case("a", true, true), case("b", true, false)]);
        let better = metrics(&[case("a", true, true), case("b", true, true)]);
        let same = metrics(&[
            case("a", true, true),
            case("b", true, false),
            case("c", true, true),
        ]);
        let worse = metrics(&[case("a", false, false), case("b", true, true)]);
        assert!(improves(&better, Some(&old)));
        assert!(!improves(&same, Some(&old)), "un caso nuevo no cuenta");
        assert!(!improves(&worse, Some(&old)));
        assert!(improves(&old, None));
        assert!(!improves(&metrics(&[case("a", true, false)]), None));
        let s = summary(&[case("a", true, true), case("b", true, false)]);
        assert_eq!(
            (s["passed"].as_u64(), s["compiled"].as_u64()),
            (Some(1), Some(2))
        );
    }
}
