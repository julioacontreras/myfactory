//! myfactory-dbschema: el schema de una base de datos (`dbschema/v1`).
//!
//! - [`parse()`]: DDL de PostgreSQL (`pg_dump --schema-only`) → [`Schema`].
//! - [`split()`]: qué tablas van a cada servicio, desde el código que las usa
//!   y las claves foráneas, sin IA. La persona lo revisa y lo aprueba.
//! - [`seed`] y [`link::check`]: el enlace de las tablas y columnas legacy con
//!   los términos y atributos de cada módulo (`link.json`).
//! - [`ddl_for`]: el DDL de cada servicio con su parte del reparto.
//! - [`migrate`]: pasar los datos de una copia legacy a la base de datos de
//!   un servicio, con el script de migración.
//! - [`diff()`] y [`migration_sql`]: qué cambia de un schema a otro y el SQL
//!   para pasar del primero al segundo.
//! - [`editor`] y [`validate()`]: lo que usa el editor visual del schema.
//!
//! Lo usa myfactory-analyzer (análisis de una base de datos) y memory (para
//! validar el reparto al guardarlo).

pub mod ddl;
pub mod diff;
pub mod editor;
#[cfg(feature = "connect")]
pub mod introspect;
pub mod link;
#[cfg(feature = "connect")]
pub mod live;
pub mod migrate;
pub mod model;
pub mod parse;
pub mod prisma;
pub mod schema;
pub mod split;
pub mod validate;

pub use ddl::{ddl_for, schema_ddl};
pub use diff::{ColumnChange, EnumDiff, KeyChange, SchemaDiff, TableDiff, diff, migration_sql};
pub use editor::{ColumnRename, Plan, Rename, Renames, apply_renames, editor_ddl, plan};
pub use link::{
    ColumnLink, Link, TableLink, Target, TargetAttribute, TargetTerm, Unlinked, check_multi,
    needs_ai, seed, seed_columns,
};
pub use model::*;
pub use parse::{Ignored, Parsed, parse};
pub use prisma::from_prisma;
pub use split::{
    Access, Confidence, Counts, CrossFk, ModuleUsage, Split, Status, Suggestion, TableSplit, check,
    cross_fks, dependency_order, entity_key, split,
};
pub use validate::{Issue, Level, has_errors, validate};
