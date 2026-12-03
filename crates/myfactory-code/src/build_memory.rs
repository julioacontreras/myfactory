//! Picos de memoria de los últimos contenedores de build, para ajustar
//! `SANDBOX_MEMORY_MB` con datos: cuánto usan de verdad los builds de cada
//! ecosistema y cuántos mató Docker por pasarse. Solo en memoria: se pierde
//! al reiniciar el servicio.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use myfactory_sandbox::Ecosystem;

/// Cuántos contenedores se recuerdan.
const KEEP: usize = 200;

struct Sample {
    ecosystem: &'static str,
    peak: Option<u64>,
    oom_killed: bool,
}

static SAMPLES: Mutex<VecDeque<Sample>> = Mutex::new(VecDeque::new());

/// Resumen de un ecosistema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub ecosystem: &'static str,
    /// Contenedores de los que hay medida.
    pub builds: usize,
    /// El pico más alto.
    pub peak_max: u64,
    /// Los que Docker mató por memoria.
    pub oom_killed: usize,
}

pub fn name(eco: &Ecosystem) -> &'static str {
    match eco {
        Ecosystem::Node => "Node",
        Ecosystem::Python => "Python",
        Ecosystem::Go => "Go",
        Ecosystem::Rust => "Rust",
    }
}

/// Apunta cómo acabó un contenedor de build.
pub fn record(eco: &Ecosystem, peak: Option<u64>, oom_killed: bool) {
    if peak.is_none() && !oom_killed {
        return;
    }
    if let Ok(mut s) = SAMPLES.lock() {
        if s.len() == KEEP {
            s.pop_front();
        }
        s.push_back(Sample {
            ecosystem: name(eco),
            peak,
            oom_killed,
        });
    }
}

/// Un resumen por ecosistema, en orden alfabético.
pub fn summary() -> Vec<Summary> {
    let Ok(samples) = SAMPLES.lock() else {
        return Vec::new();
    };
    summarize(samples.iter())
}

fn summarize<'a>(samples: impl Iterator<Item = &'a Sample>) -> Vec<Summary> {
    let mut by: BTreeMap<&'static str, Summary> = BTreeMap::new();
    for s in samples {
        let e = by.entry(s.ecosystem).or_insert(Summary {
            ecosystem: s.ecosystem,
            builds: 0,
            peak_max: 0,
            oom_killed: 0,
        });
        e.builds += 1;
        e.peak_max = e.peak_max.max(s.peak.unwrap_or(0));
        e.oom_killed += usize::from(s.oom_killed);
    }
    by.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_by_ecosystem() {
        let s = [
            Sample {
                ecosystem: "Rust",
                peak: Some(2_000),
                oom_killed: false,
            },
            Sample {
                ecosystem: "Node",
                peak: Some(500),
                oom_killed: false,
            },
            Sample {
                ecosystem: "Rust",
                peak: Some(2_600),
                oom_killed: false,
            },
            Sample {
                ecosystem: "Rust",
                peak: None,
                oom_killed: true,
            },
        ];
        assert_eq!(
            summarize(s.iter()),
            vec![
                Summary {
                    ecosystem: "Node",
                    builds: 1,
                    peak_max: 500,
                    oom_killed: 0
                },
                Summary {
                    ecosystem: "Rust",
                    builds: 3,
                    peak_max: 2_600,
                    oom_killed: 1
                },
            ]
        );
    }
}
