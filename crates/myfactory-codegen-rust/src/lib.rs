//! Generador de Rust sobre la IR de las reglas (`myfactory-ir`).
//!
//! De las reglas aprobadas de un módulo `service` (gRPC) o `api` (HTTP con
//! axum y su OpenAPI) sale, sin LLM:
//! - `src/generated/`: tipos del dominio, reglas y decisiones compiladas
//!   (FEEL y DMN a Rust), errores de negocio, repositorios (trait y memoria),
//!   conversiones con el .proto y tests de reglas y decisiones. Se regenera
//!   siempre.
//! - El esqueleto del servicio `tonic` (`Cargo.toml`, `build.rs`, `main`,
//!   servidor y estado). Se regenera mientras conserve la marca.
//! - Un fichero por operación en `src/ops/`, con su firma. Solo se crea si no
//!   existe: es lo que escribe el programador (el LLM).
//!
//! La salida es determinista: las mismas reglas dan los mismos ficheros.

pub mod drift;
mod emit;
mod expr;
mod flow;
mod http;
pub mod migration;
pub mod names;
mod pg;
pub mod servicedb;

use myfactory_rules::{Issue, RuleSet};

/// Marca de los ficheros generados.
pub const MARK: &str = "Generado por myfactory-codegen";

/// Cuándo se escribe un fichero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overwrite {
    /// Siempre (lo que sale de las reglas).
    Always,
    /// Si no existe o conserva la marca en su primera línea.
    IfGenerated,
    /// Solo si no existe (lo escribe el programador).
    IfMissing,
    /// `src/state.rs`: como `IfGenerated`, y si se editó a mano, se ponen al
    /// día solo sus repositorios (uno por término del vocabulario): se
    /// quitan los de términos que ya no están y se añaden los nuevos.
    Stores,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// Ruta en el repositorio (`order-service/src/generated/rules.rs`).
    pub path: String,
    pub content: String,
    pub overwrite: Overwrite,
}

impl File {
    /// Si hay que escribirlo, dado lo que hay ahora (`None` si no existe).
    pub fn should_write(&self, current: Option<&str>) -> bool {
        self.output(current).is_some()
    }

    /// Lo que hay que escribir, dado lo que hay ahora (`None` si no existe);
    /// `None` si se deja como está.
    pub fn output(&self, current: Option<&str>) -> Option<String> {
        match (self.overwrite, current) {
            (_, None) | (Overwrite::Always, Some(_)) => Some(self.content.clone()),
            (Overwrite::IfGenerated | Overwrite::Stores, Some(c)) if is_generated(c) => {
                Some(self.content.clone())
            }
            (Overwrite::Stores, Some(c)) => {
                let synced = emit::sync_stores(c, &self.content);
                (synced != c).then_some(synced)
            }
            (Overwrite::IfGenerated | Overwrite::IfMissing, Some(_)) => None,
        }
    }
}

/// El fichero lo generó myfactory-codegen y nadie le quitó la marca.
pub fn is_generated(content: &str) -> bool {
    content.lines().next().is_some_and(|l| l.contains(MARK))
}

#[derive(Debug, thiserror::Error)]
pub enum GenError {
    #[error("las reglas tienen problemas de tipos:\n{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"))]
    Types(Vec<Issue>),
    #[error("no se pudo generar el .proto: {0}")]
    Proto(#[from] myfactory_rules::proto::ProtoError),
}

/// Ficheros del módulo `module` (un `service`) a partir de sus reglas.
/// El `schema.sql` de un servicio (sus tablas en Postgres, desde la IR).
pub fn pg_schema_sql(ir: &myfactory_ir::Ir) -> String {
    pg::schema_sql(ir)
}

pub fn generate(module: &str, set: &RuleSet) -> Result<Vec<File>, GenError> {
    let ir = myfactory_ir::lower(module, set).map_err(GenError::Types)?;
    // Una api no tiene .proto: sus operaciones son públicas (HTTP).
    let proto = if emit::is_api(&ir) {
        String::new()
    } else {
        myfactory_rules::proto::generate(module, set)?
    };
    Ok(emit::files(&ir, &proto))
}

/// Lo mismo desde una IR ya construida y el texto del .proto.
pub fn generate_from_ir(ir: &myfactory_ir::Ir, proto: &str) -> Vec<File> {
    emit::files(ir, proto)
}
