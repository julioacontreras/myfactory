//! Métricas del benchmark y cuándo una versión mejora a otra.
//!
//! La evaluación no usa IA: cada caso implementa o no lo que el Teacher
//! implementó (no deja el `NotImplemented`), compila o no, pasa sus tests o
//! no y tiene o no el test de cada regla que cita (myfactory-code lo
//! comprueba en el sandbox). Una versión solo mejora a otra si, en los casos que las dos
//! evaluaron, pasa más tests (o los mismos y compila más). Que baje la
//! pérdida de entrenamiento no cuenta.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Resultado de un caso del benchmark.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Case {
    pub example_id: String,
    /// No deja el `NotImplemented` que el Teacher quitó. Sin él, el stub
    /// tal cual compila y pasa los tests sin hacer nada.
    #[serde(default)]
    pub implemented: bool,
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
    /// Pasa del todo: implementa la tarea, compila, sus tests pasan y cada
    /// regla tiene su test.
    pub fn passed(&self) -> bool {
        self.implemented && self.compiled && self.tests_passed && self.rules_tested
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
        "implemented": count(|c| c.implemented),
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
/// actual, mejora si pasa algún caso. Sin casos en común (un dataset `fn`
/// frente a uno `file`: sus casos son `<id>#<función>`), compara la
/// proporción de aprobados.
pub fn improves(new: &Value, current: Option<&Value>) -> bool {
    let n = by_case(new);
    let Some(current) = current else {
        return n.values().any(Case::passed);
    };
    let c = by_case(current);
    let (mut np, mut cp, mut nc, mut cc, mut common) = (0, 0, 0, 0, 0);
    for (id, case) in &n {
        let Some(old) = c.get(id) else { continue };
        common += 1;
        np += case.passed() as u32;
        cp += old.passed() as u32;
        nc += case.compiled as u32;
        cc += old.compiled as u32;
    }
    if common == 0 {
        let rate = |m: &BTreeMap<String, Case>| {
            m.values().filter(|c| c.passed()).count() as f64 / m.len().max(1) as f64
        };
        return rate(&n) > rate(&c);
    }
    np > cp || (np == cp && nc > cc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(id: &str, compiled: bool, passed: bool) -> Case {
        Case {
            example_id: id.into(),
            implemented: true,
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

    #[test]
    fn without_common_cases_compares_the_rate() {
        let file = metrics(&[
            case("a", true, true),
            case("b", true, false),
            case("c", false, false),
        ]);
        let fn_better = metrics(&[case("a#f", true, true), case("a#g", true, false)]);
        let fn_worse = metrics(&[
            case("a#f", true, true),
            case("a#g", true, false),
            case("b#h", false, false),
            case("b#i", false, false),
        ]);
        assert!(improves(&fn_better, Some(&file)), "1 de 2 frente a 1 de 3");
        assert!(!improves(&fn_worse, Some(&file)), "1 de 4 frente a 1 de 3");
    }

    #[test]
    fn a_stub_that_passes_does_not_count() {
        let mut stub = case("a", true, true);
        stub.implemented = false;
        assert!(!stub.passed());
        let real = metrics(&[case("a", true, true)]);
        let lazy = metrics(&[stub]);
        assert!(improves(&real, Some(&lazy)));
        assert!(!improves(&lazy, None));
    }
}
