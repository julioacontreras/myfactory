//! myfactory-dbschema: el schema de una base de datos (`dbschema/v1`).
//!
//! - [`parse()`]: DDL de PostgreSQL (`pg_dump --schema-only`) → [`Schema`].
//! - [`split()`]: qué tablas van a cada servicio, desde el código que las usa
//!   y las claves foráneas, sin IA. La persona lo revisa y lo aprueba.
//! - [`ddl_for`]: el DDL de cada servicio con su parte del reparto.
//!
//! Lo usa myfactory-analyzer (análisis de una base de datos) y memory (para
//! validar el reparto al guardarlo).

pub mod ddl;
#[cfg(feature = "connect")]
pub mod introspect;
pub mod model;
pub mod parse;
pub mod prisma;
pub mod schema;
pub mod split;

pub use ddl::{ddl_for, schema_ddl};
pub use model::*;
pub use parse::{Ignored, Parsed, parse};
pub use prisma::from_prisma;
pub use split::{
    Access, Confidence, Counts, CrossFk, ModuleUsage, Split, Status, TableSplit, check, cross_fks,
    dependency_order, entity_key, split,
};
