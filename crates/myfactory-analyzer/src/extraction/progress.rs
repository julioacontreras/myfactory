//! Progreso de una extracción para el frontend: en qué fase va, cuántas hay
//! y cuánto queda, en los `details` de cada paso `rules.progress`.
//!
//! Lo que queda sale de las extracciones anteriores que terminaron bien: la
//! mediana de lo que tardó cada pasada (`passes[].seconds` del informe) o,
//! si aún no hay esos datos, la de lo que tardaron enteras. Sin historial
//! no se estima: solo se dice el tiempo que lleva.
//!
//! Esa mediana es la de un módulo de tamaño típico, y lo que tarda crece con
//! lo que el modelo tiene que escribir. Por eso se escala:
//! - Al empezar, por el tamaño: los trozos del vocabulario de este módulo
//!   frente a los que tuvieron las extracciones anteriores.
//! - Después, por lo que va de esta: lo que tardaron las fases ya hechas
//!   frente a lo que se esperaba de ellas.
//!
//! Mejor pasarse que quedarse corto: el factor nunca baja de [`MIN_FACTOR`].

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

/// Factores entre los que se mueve la escala.
const MIN_FACTOR: f64 = 0.75;
const MAX_FACTOR: f64 = 50.0;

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

/// Mediana de las llamadas del vocabulario en las extracciones anteriores.
fn vocabulary_calls(history: &History) -> Option<f64> {
    median(
        history
            .reports
            .iter()
            .filter_map(|r| r["passes"].as_array())
            .flatten()
            .filter(|p| p["pass"] == "vocabulario")
            .filter_map(|p| p["calls"].as_f64())
            .filter(|c| *c > 0.0)
            .collect(),
    )
}

/// Suma de las medianas de las pasadas de `phases`; `None` si falta alguna.
fn expected(history: &History, phases: &[Phase]) -> Option<f64> {
    phases
        .iter()
        .filter_map(|p| p.pass)
        .map(|pass| pass_median(history, pass))
        .sum()
}

/// Cuánto más (o menos) tarda esta extracción que una típica, al abrir la
/// fase `idx` con `elapsed` segundos pasados.
fn factor(history: &History, phases: &[Phase], idx: usize, elapsed: f64, size: Size) -> f64 {
    // Lo que va de esta, si ya hay fases hechas con las que comparar.
    let observed = expected(history, &phases[..idx])
        .filter(|e| idx > 0 && *e > 0.0 && elapsed > 0.0)
        .map(|e| elapsed / e);
    // Si no, por el tamaño.
    let by_size = || {
        vocabulary_calls(history)
            .filter(|_| size.vocabulary_chunks > 0)
            .map(|typical| size.vocabulary_chunks as f64 / typical)
    };
    observed
        .or_else(by_size)
        .unwrap_or(1.0)
        .clamp(MIN_FACTOR, MAX_FACTOR)
}

/// Lo que queda, en segundos, al abrir la fase `idx` con `elapsed` segundos
/// ya pasados.
fn remaining(
    history: &History,
    phases: &[Phase],
    idx: usize,
    elapsed: f64,
    size: Size,
) -> Option<f64> {
    let f = factor(history, phases, idx, elapsed, size);
    match expected(history, &phases[idx..]) {
        Some(left) => Some(left * f),
        // Sin datos de cada pasada: la duración típica (escalada por el
        // tamaño) menos lo que lleva.
        None => median(history.totals.clone()).map(|t| (t * f - elapsed).max(0.0)),
    }
}

/// El tamaño de la extracción en curso.
#[derive(Debug, Default, Clone, Copy)]
pub struct Size {
    /// Trozos (llamadas) de su vocabulario; 0 si no se sabe.
    pub vocabulary_chunks: usize,
}

/// Los `details` del paso de progreso `message` (`Reglas: flujos de las
/// operaciones`). Un mensaje que no es de una fase solo lleva el tiempo.
pub fn details(kind: Kind, message: &str, elapsed: f64, history: &History, size: Size) -> Value {
    let phases = phases(kind);
    let name = message.strip_prefix("Reglas: ").unwrap_or(message);
    let mut d = json!({"elapsed_seconds": elapsed.round()});
    if let Some(idx) = phases.iter().position(|p| p.message == name) {
        d["phase"] = json!(idx + 1);
        d["phases"] = json!(phases.len());
        d["label"] = json!(phases[idx].label);
        if let Some(r) = remaining(history, phases, idx, elapsed, size) {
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
            Size::default(),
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
        let d = details(
            Kind::Service,
            "Reglas: operaciones",
            100.0,
            &h,
            Size::default(),
        );
        assert_eq!(d["remaining_seconds"], 500.0);
        // Pasada la duración típica, no se dice un tiempo negativo.
        let d = details(
            Kind::Service,
            "Reglas: validación",
            900.0,
            &h,
            Size::default(),
        );
        assert_eq!(d["remaining_seconds"], 0.0);
    }

    /// Historial de un módulo pequeño (como `auth`): una llamada por fase.
    fn small() -> History {
        let run = report(&[
            ("vocabulario", 40.0),
            ("operaciones", 45.0),
            ("reglas y decisiones", 90.0),
            ("flujos", 150.0),
            ("validación y reparación", 220.0),
        ]);
        let mut run = run;
        for p in run["passes"].as_array_mut().unwrap() {
            p["calls"] = json!(1);
        }
        History::new(vec![(545.0, run.clone()), (545.0, run)])
    }

    #[test]
    fn a_bigger_module_is_estimated_longer_from_the_start() {
        let h = small();
        // Igual que el historial: lo de siempre.
        let typical = Size {
            vocabulary_chunks: 1,
        };
        let d = details(Kind::Api, "Reglas: vocabulario", 0.0, &h, typical);
        assert_eq!(d["remaining_seconds"], 545.0);
        // Cuatro veces más grande (4 trozos de vocabulario): cuatro veces más.
        let big = Size {
            vocabulary_chunks: 4,
        };
        let d = details(Kind::Api, "Reglas: vocabulario", 0.0, &h, big);
        assert_eq!(d["remaining_seconds"], 2180.0);
    }

    #[test]
    fn later_phases_follow_the_real_pace() {
        let h = small();
        let big = Size {
            vocabulary_chunks: 4,
        };
        // El vocabulario tardó 233 s (se esperaban 40): esta va 5,8 veces más
        // lenta, y lo que queda (505 s típicos) también.
        let d = details(Kind::Api, "Reglas: operaciones", 233.0, &h, big);
        assert_eq!(d["remaining_seconds"], (505.0 * 233.0 / 40.0_f64).round());
        // Si después va más rápido de lo esperado, la estimación baja, pero
        // nunca por debajo de 3/4 de lo típico.
        let d = details(
            Kind::Api,
            "Reglas: flujos de las operaciones",
            10.0,
            &h,
            big,
        );
        assert_eq!(d["remaining_seconds"], (370.0 * MIN_FACTOR).round());
    }

    #[test]
    fn without_history_there_is_no_estimate() {
        let d = details(
            Kind::Frontend,
            "Reglas: pantallas",
            30.0,
            &History::default(),
            Size::default(),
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
            Size::default(),
        );
        assert!(d.get("phase").is_none());
        assert_eq!(d["elapsed_seconds"], 30.0);
    }
}
