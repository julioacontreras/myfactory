// Generado por myfactory-codegen desde rules/. No se edita: se cambian las reglas y se vuelve a generar.
//! Semántica de FEEL (el lenguaje de expresiones de las reglas) en Rust.
//!
//! `None` es null: comparar, sumar o comparar con null da null, y una
//! condición solo se cumple con `Some(true)`. Dividir por cero da null.
#![allow(dead_code, clippy::all)]

use std::ops::{Add, Mul, Sub};

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeDelta, Utc};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Número decimal escrito en las reglas (`"12.50"`).
pub fn dec(s: &str) -> Option<Decimal> {
    Decimal::from_str_exact(s)
        .or_else(|_| Decimal::from_scientific(s))
        .ok()
}

/// Fecha ISO 8601 (`2024-01-31`).
pub fn date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// Fecha y hora ISO 8601 (`2024-01-31T10:00:00Z`; sin zona, UTC).
pub fn datetime(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
                .ok()
                .map(|n| n.and_utc())
        })
}

/// Duración ISO 8601 (`P1D`, `PT1H30M`, `P2W`, `P1DT2H`). Sin años ni
/// meses, que no tienen una duración fija.
pub fn duration(s: &str) -> Option<TimeDelta> {
    let (neg, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let s = s.strip_prefix('P')?;
    let (date_part, time_part) = match s.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let mut total = TimeDelta::zero();
    let mut take = |part: &str, units: &[(char, i64)]| -> Option<()> {
        let mut num = String::new();
        for c in part.chars() {
            if c.is_ascii_digit() || c == '.' {
                num.push(c);
                continue;
            }
            let secs = units.iter().find(|(u, _)| *u == c)?.1;
            let n: f64 = num.parse().ok()?;
            total = total.checked_add(&TimeDelta::try_milliseconds((n * secs as f64 * 1000.0) as i64)?)?;
            num.clear();
        }
        num.is_empty().then_some(())
    };
    take(date_part, &[('W', 7 * 86_400), ('D', 86_400)])?;
    if let Some(t) = time_part {
        take(t, &[('H', 3_600), ('M', 60), ('S', 1)])?;
    }
    Some(if neg { -total } else { total })
}

pub fn cmp<T: PartialOrd>(a: Option<T>, b: Option<T>, op: Cmp) -> Option<bool> {
    let (a, b) = (a?, b?);
    Some(match op {
        Cmp::Eq => a == b,
        Cmp::Ne => a != b,
        Cmp::Lt => a < b,
        Cmp::Le => a <= b,
        Cmp::Gt => a > b,
        Cmp::Ge => a >= b,
    })
}

/// `and` de FEEL: falso si alguno es falso, aunque el otro sea null.
pub fn and(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

/// `or` de FEEL: verdadero si alguno es verdadero, aunque el otro sea null.
pub fn or(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

pub fn not(a: Option<bool>) -> Option<bool> {
    a.map(|x| !x)
}

/// La condición se cumple (null no se cumple).
pub fn is_true(a: Option<bool>) -> bool {
    a == Some(true)
}

pub fn add<A: Add<B, Output = C>, B, C>(a: Option<A>, b: Option<B>) -> Option<C> {
    Some(a? + b?)
}

pub fn sub<A: Sub<B, Output = C>, B, C>(a: Option<A>, b: Option<B>) -> Option<C> {
    Some(a? - b?)
}

pub fn mul<A: Mul<B, Output = C>, B, C>(a: Option<A>, b: Option<B>) -> Option<C> {
    Some(a? * b?)
}

/// División decimal; entre cero da null.
pub fn div(a: Option<Decimal>, b: Option<Decimal>) -> Option<Decimal> {
    a?.checked_div(b?)
}

/// Duración por un número.
pub fn scale(d: Option<TimeDelta>, n: Option<Decimal>) -> Option<TimeDelta> {
    let ms = (Decimal::from(d?.num_milliseconds()) * n?).round().to_i64()?;
    TimeDelta::try_milliseconds(ms)
}

/// Duración entre un número; entre cero da null.
pub fn shrink(d: Option<TimeDelta>, n: Option<Decimal>) -> Option<TimeDelta> {
    let ms = Decimal::from(d?.num_milliseconds()).checked_div(n?)?.round().to_i64()?;
    TimeDelta::try_milliseconds(ms)
}

/// Media de una lista; de una lista vacía, null.
pub fn mean(xs: Vec<Decimal>) -> Option<Decimal> {
    if xs.is_empty() {
        return None;
    }
    let n = Decimal::from(xs.len() as i64);
    xs.into_iter().sum::<Decimal>().checked_div(n)
}

/// Mínimo de varios valores; null si alguno es null.
pub fn min_of<T: PartialOrd>(xs: Vec<Option<T>>) -> Option<T> {
    let mut it = xs.into_iter();
    let mut best = it.next()??;
    for x in it {
        let x = x?;
        if x < best {
            best = x;
        }
    }
    Some(best)
}

/// Máximo de varios valores; null si alguno es null.
pub fn max_of<T: PartialOrd>(xs: Vec<Option<T>>) -> Option<T> {
    let mut it = xs.into_iter();
    let mut best = it.next()??;
    for x in it {
        let x = x?;
        if x > best {
            best = x;
        }
    }
    Some(best)
}

/// `decimal(x, escala)`: redondeo a `escala` decimales.
pub fn round(x: Option<Decimal>, scale: Option<i64>) -> Option<Decimal> {
    Some(x?.round_dp(u32::try_from(scale?).ok()?))
}

/// `x in [a, b]`.
pub fn in_list<T: PartialEq>(x: Option<T>, xs: Vec<Option<T>>) -> Option<bool> {
    let x = x?;
    Some(xs.into_iter().flatten().any(|y| y == x))
}

/// `x in lista` (un atributo con varios valores).
pub fn contains<T: PartialEq>(x: Option<T>, xs: Vec<T>) -> Option<bool> {
    let x = x?;
    Some(xs.contains(&x))
}

/// `x in [lo..hi]`, con los extremos incluidos o no.
pub fn in_range<T: PartialOrd>(
    x: Option<T>,
    lo: Option<T>,
    lo_inclusive: bool,
    hi: Option<T>,
    hi_inclusive: bool,
) -> Option<bool> {
    let (x, lo, hi) = (x?, lo?, hi?);
    let above = if lo_inclusive { x >= lo } else { x > lo };
    let below = if hi_inclusive { x <= hi } else { x < hi };
    Some(above && below)
}

/// Identificador nuevo para una entidad: único en el proceso y ordenado por
/// tiempo (32 caracteres hexadecimales).
pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = Utc::now().timestamp_nanos_opt().unwrap_or_default() as u64;
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:016x}{n:016x}")
}

/// Dos entidades son la misma: por la clave con la que están guardadas o,
/// si alguna aún no la tiene, por sus valores.
pub fn same<T: PartialEq + super::store::Keyed>(a: Option<&T>, b: Option<&T>) -> Option<bool> {
    let (a, b) = (a?, b?);
    Some(match (a.stored_key(), b.stored_key()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    })
}
