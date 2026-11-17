//! Representación intermedia (IR) de las reglas de un módulo.
//!
//! Capa entre las reglas genéricas (rules/v1, `myfactory-rules`) y los
//! generadores de código: tipos del dominio resueltos, expresiones FEEL con
//! sus tipos, tablas de decisión, operaciones, errores de negocio y casos de
//! prueba con valores concretos. No depende de ningún lenguaje de destino:
//! el generador de Rust (`myfactory-codegen-rust`) es el primero que la
//! usa.
//!
//! ```text
//! rules/v1 ──lower──▶ Ir ──generador──▶ código
//! ```

pub mod cases;
pub mod lower;
pub mod model;
pub mod view;

pub use lower::{enum_name, fn_name, lower, snake, type_issues};
pub use model::*;
