//! Lo que le falta a la base de datos de un servicio respecto a su
//! vocabulario: se compara el schema leído de la base de datos (en develop,
//! la de la última validación) con las tablas que salen del vocabulario
//! ([`servicedb::to_schema`], las mismas que crea `src/generated/schema.sql`).
//!
//! Es determinista y no cambia nada: solo dice qué falta. El servicio crea
//! lo que falta al arrancar con su `schema.sql` (que solo añade tablas y
//! columnas); un tipo distinto no lo arregla nadie solo y se dice aparte.

use serde::{Deserialize, Serialize};

use myfactory_dbschema::Schema;
use myfactory_rules::Vocabulary;

use crate::servicedb;

/// Una columna que el vocabulario dice y la base de datos no tiene.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingColumn {
    /// `booking.doctor`.
    pub table: String,
    pub column: String,
    /// El tipo con el que la crearía `schema.sql`.
    pub data_type: String,
}

/// Una columna que está, pero con otro tipo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeMismatch {
    pub table: String,
    pub column: String,
    pub expected: String,
    pub actual: String,
}

/// Lo que le falta a la base de datos respecto al vocabulario.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drift {
    /// Tablas que no están (`booking.doctor`).
    pub missing_tables: Vec<String>,
    pub missing_columns: Vec<MissingColumn>,
    /// No se arreglan regenerando: `schema.sql` nunca cambia un tipo.
    pub type_mismatches: Vec<TypeMismatch>,
}

impl Drift {
    /// Le faltan tablas o columnas: un script que las use fallaría.
    pub fn behind(&self) -> bool {
        !self.missing_tables.is_empty() || !self.missing_columns.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// El tipo como lo escribe Postgres al leerlo, para comparar: sin comillas,
/// en minúsculas y con los nombres cortos.
fn normalize(t: &str) -> String {
    let t = t.trim().replace('"', "").to_ascii_lowercase();
    let (base, list) = match t.strip_suffix("[]") {
        Some(b) => (b.trim().to_owned(), "[]"),
        None => (t.clone(), ""),
    };
    let base = match base.as_str() {
        "timestamp with time zone" => "timestamptz".to_owned(),
        "timestamp without time zone" => "timestamp".to_owned(),
        "int8" => "bigint".to_owned(),
        "bool" => "boolean".to_owned(),
        "character varying" => "varchar".to_owned(),
        _ if base.starts_with("numeric") => "numeric".to_owned(),
        _ => base,
    };
    format!("{base}{list}")
}

/// Compara `live` (lo que hay en la base de datos) con las tablas que salen
/// del vocabulario `vocabulary` del módulo `module`.
pub fn drift(module: &str, vocabulary: &Vocabulary, live: &Schema) -> Drift {
    let expected = servicedb::to_schema(module, vocabulary);
    // En la base de datos un enum es `text` con un CHECK (ver pg.rs).
    let enums: Vec<String> = expected
        .enums
        .iter()
        .map(|e| format!("{}.{}", e.schema, e.name))
        .collect();
    let as_stored = |t: &str| -> String {
        let plain = t.trim().replace('"', "");
        let (base, list) = match plain.strip_suffix("[]") {
            Some(b) => (b.to_owned(), "[]"),
            None => (plain.clone(), ""),
        };
        if enums.contains(&base) {
            format!("text{list}")
        } else {
            normalize(&plain)
        }
    };
    let mut d = Drift::default();
    for t in &expected.tables {
        let id = t.id();
        let Some(lt) = live
            .tables
            .iter()
            .find(|l| l.schema == t.schema && l.name == t.name)
        else {
            d.missing_tables.push(id);
            continue;
        };
        for c in &t.columns {
            let want = as_stored(&c.data_type);
            match lt.column(&c.name) {
                None => d.missing_columns.push(MissingColumn {
                    table: id.clone(),
                    column: c.name.clone(),
                    data_type: want,
                }),
                Some(have) => {
                    let got = normalize(&have.data_type);
                    if got != want {
                        d.type_mismatches.push(TypeMismatch {
                            table: id.clone(),
                            column: c.name.clone(),
                            expected: want,
                            actual: got,
                        });
                    }
                }
            }
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocabulary() -> Vocabulary {
        serde_json::from_value(serde_json::json!({
            "version": "rules/v1",
            "terms": [
                {"id": "doctor", "name": "Médico", "attributes": [
                    {"id": "id", "type": "string", "required": true},
                    {"id": "personal_info_id", "type": "string"}
                ], "trace": [], "confidence": "high", "status": "edited"},
                {"id": "booking", "name": "Cita", "attributes": [
                    {"id": "status", "type": "enum", "values": ["open", "done"], "required": true},
                    {"id": "start_at", "type": "datetime"},
                    {"id": "doctor", "type": "ref", "ref": "doctor"}
                ], "trace": [], "confidence": "high", "status": "edited"}
            ]
        }))
        .unwrap()
    }

    /// Lo que deja en Postgres un `schema.sql` (leído como lo da la
    /// introspección): enums como text, timestamptz con su nombre largo.
    fn live(doctor_columns: &str) -> Schema {
        myfactory_dbschema::parse(&format!(
            "CREATE TABLE booking.doctor (_key text PRIMARY KEY{doctor_columns});
             CREATE TABLE booking.booking (_key text PRIMARY KEY, status text NOT NULL,
               start_at timestamp with time zone, doctor_key text);
             CREATE TABLE legacy__maia.doctors (id int PRIMARY KEY);"
        ))
        .schema
    }

    #[test]
    fn up_to_date_is_empty() {
        let d = drift(
            "booking",
            &vocabulary(),
            &live(", id text NOT NULL, personal_info_id text"),
        );
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn a_new_attribute_is_a_missing_column() {
        let d = drift("booking", &vocabulary(), &live(", id text NOT NULL"));
        assert!(d.behind());
        assert_eq!(
            d.missing_columns,
            vec![MissingColumn {
                table: "booking.doctor".into(),
                column: "personal_info_id".into(),
                data_type: "text".into(),
            }]
        );
        assert!(d.type_mismatches.is_empty(), "{d:?}");
    }

    #[test]
    fn a_new_term_is_a_missing_table() {
        let mut v = vocabulary();
        let mut t = v.terms[0].clone();
        t.id = "patient".into();
        v.terms.push(t);
        let d = drift(
            "booking",
            &v,
            &live(", id text NOT NULL, personal_info_id text"),
        );
        assert_eq!(d.missing_tables, vec!["booking.patient"]);
    }

    #[test]
    fn another_type_is_a_mismatch_not_a_missing_column() {
        let d = drift(
            "booking",
            &vocabulary(),
            &live(", id text NOT NULL, personal_info_id bigint"),
        );
        assert!(!d.behind());
        assert_eq!(
            d.type_mismatches,
            vec![TypeMismatch {
                table: "booking.doctor".into(),
                column: "personal_info_id".into(),
                expected: "text".into(),
                actual: "bigint".into(),
            }]
        );
    }
}
