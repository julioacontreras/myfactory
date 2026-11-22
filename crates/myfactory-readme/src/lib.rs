//! Lo que se sabe de un módulo leyendo su carpeta, sin compilarlo:
//! - [`code_env`]: las variables de entorno que lee su código (las usa el
//!   Verifier para los secretos de prueba).
//! - [`readme`]: su `README.md`, que escriben myfactory-code (al terminar un
//!   plan) y myfactory-analyzer (al extraer las reglas).

pub mod code_env;
pub mod readme;

pub use readme::{generate, marker, write};
