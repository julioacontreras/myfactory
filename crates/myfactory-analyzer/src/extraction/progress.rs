//! Progreso de una extracción para el frontend: en qué fase va, cuántas hay
//! y cuánto queda, en los `details` de cada paso `rules.progress`.
//!
//! Lo que queda sale de las extracciones anteriores que terminaron bien: la
//! mediana de lo que tardó cada pasada (`passes[].seconds` del informe) o,
//! si aún no hay esos datos, la de lo que tardaron enteras. Sin historial
//! no se estima: solo se dice el tiempo que lleva.

use serde_json::{Value, json};

use super::agent::Kind;

/// Una fase: el mensaje de progreso que la abre (sin `Reglas: `) y la pasada
/// del informe que mide lo que tarda (ninguna si apenas tarda).
struct Phase {
    message: &'static str,
    label: &'static str,
    pass: Option<&'static str>,
}

const fn phase(message: &'static str, label: &'static str, pass: Option<&'static str>) -> Phase {
    Phase {
        message,
        label,
        pass,
    }
}

const VOCABULARY: Phase = phase("vocabulario", "Vocabulario", Some("vocabulario"));
const OPERATIONS: Phase = phase("operaciones", "Operaciones", Some("operaciones"));
const RULES: Phase = phase(
    "reglas y decisiones",
    "Reglas y decisiones",
    Some("reglas y decisiones"),
);
const FLOWS: Phase = phase(
    "flujos de las operaciones",
    "Flujos de las operaciones",
    Some("flujos"),
);
const SCREENS: Phase = phase("pantallas", "Pantallas", Some("pantallas"));
const VALIDATION: Phase = phase(
    "validación",
    "Validación y reparación",
    Some("validación y reparación"),
);
const COVERAGE: Phase = phase("cobertura", "Cobertura", None);

/// Las fases de un módulo, en orden (las mismas que recorre el agente).
fn phases(kind: Kind) -> &'static [Phase] {
    const BACKEND: [Phase; 6] = [VOCABULARY, OPERATIONS, RULES, FLOWS, VALIDATION, COVERAGE];
    const FRONTEND: [Phase; 5] = [VOCABULARY, RULES, SCREENS, VALIDATION, COVERAGE];
    if kind == Kind::Frontend {
        &FRONTEND
    } else {
        &BACKEND
    }
}

/// Lo que tardaron las extracciones anteriores.
#[derive(Debug, Default, Clone)]
pub struct History {
    /// Segundos de cada extracción entera.
    totals: Vec<f64>,
    /// Informes (con `passes`).
    reports: Vec<Value>,
}

impl History {
    /// `(segundos, informe)` de las extracciones que terminaron bien.
    pub fn new(runs: Vec<(f64, Value)>) -> Self {
        let (totals, reports) = runs.into_iter().unzip();
        Self { totals, reports }
    }
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    Some(if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    })
}

/// Mediana de lo que tardó una pasada en las extracciones que la midieron.
fn pass_median(history: &History, pass: &str) -> Option<f64> {
    median(
        history
            .reports
            .iter()
            .filter_map(|r| r["passes"].as_array())
            .flatten()
            .filter(|p| p["pass"] == pass)
            .filter_map(|p| p["seconds"].as_f64())
            .collect(),
    )
}

/// Lo que queda, en segundos, al abrir la fase `idx` con `elapsed` segundos
/// ya pasados.
fn remaining(history: &History, phases: &[Phase], idx: usize, elapsed: f64) -> Option<f64> {
    let by_pass: Option<Vec<f64>> = phases[idx..]
        .iter()
        .filter_map(|p| p.pass)
        .map(|pass| pass_median(history, pass))
        .collect();
    match by_pass {
        Some(v) => Some(v.iter().sum()),
        // Sin datos de cada pasada: la duración típica menos lo que lleva.
        None => median(history.totals.clone()).map(|t| (t - elapsed).max(0.0)),
    }
}

/// Los `details` del paso de progreso `message` (`Reglas: flujos de las
/// operaciones`). Un mensaje que no es de una fase solo lleva el tiempo.
pub fn details(kind: Kind, message: &str, elapsed: f64, history: &History) -> Value {
    let phases = phases(kind);
    let name = message.strip_prefix("Reglas: ").unwrap_or(message);
    let mut d = json!({"elapsed_seconds": elapsed.round()});
    if let Some(idx) = phases.iter().position(|p| p.message == name) {
        d["phase"] = json!(idx + 1);
        d["phases"] = json!(phases.len());
        d["label"] = json!(phases[idx].label);
        if let Some(r) = remaining(history, phases, idx, elapsed) {
            d["remaining_seconds"] = json!(r.round());
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(passes: &[(&str, f64)]) -> Value {
        json!({"passes": passes.iter().map(|(p, s)| json!({"pass": p, "seconds": s})).collect::<Vec<_>>()})
    }

    #[test]
    fn says_the_phase_and_what_is_left_by_pass() {
        let full = |v: f64| {
            report(&[
                ("vocabulario", v),
                ("operaciones", v),
                ("reglas y decisiones", v),
                ("flujos", 100.0),
                ("validación y reparación", 200.0),
            ])
        };
        let h = History::new(vec![
            (600.0, full(60.0)),
            (700.0, full(80.0)),
            (800.0, full(100.0)),
        ]);
        let d = details(
            Kind::Service,
            "Reglas: flujos de las operaciones",
            240.0,
            &h,
        );
        assert_eq!(d["phase"], 4);
        assert_eq!(d["phases"], 6);
        assert_eq!(d["label"], "Flujos de las operaciones");
        assert_eq!(d["elapsed_seconds"], 240.0);
        // Flujos y validación (cobertura no se mide).
        assert_eq!(d["remaining_seconds"], 300.0);
    }

    #[test]
    fn without_pass_times_uses_the_whole_run() {
        // Informes de antes de medir cada pasada: solo la duración total.
        let h = History::new(vec![(500.0, json!({})), (700.0, json!({}))]);
        let d = details(Kind::Service, "Reglas: operaciones", 100.0, &h);
        assert_eq!(d["remaining_seconds"], 500.0);
        // Pasada la duración típica, no se dice un tiempo negativo.
        let d = details(Kind::Service, "Reglas: validación", 900.0, &h);
        assert_eq!(d["remaining_seconds"], 0.0);
    }

    #[test]
    fn without_history_there_is_no_estimate() {
        let d = details(
            Kind::Frontend,
            "Reglas: pantallas",
            30.0,
            &History::default(),
        );
        assert_eq!(d["phase"], 3);
        assert_eq!(d["phases"], 5);
        assert!(d.get("remaining_seconds").is_none());
        // Un mensaje que no es una fase lleva solo el tiempo.
        let d = details(
            Kind::Service,
            "Reglas: algo nuevo",
            30.0,
            &History::default(),
        );
        assert!(d.get("phase").is_none());
        assert_eq!(d["elapsed_seconds"], 30.0);
    }
}
