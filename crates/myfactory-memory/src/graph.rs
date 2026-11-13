//! Base de datos de grafos de cada proyecto.
//!
//! La implementación con MyGraph llega en la parte 4. Mientras tanto,
//! `NoGraph` no hace nada, y las pruebas lo usan para no depender de MyGraph.

/// Operaciones de myfactory-memory sobre el grafo de un proyecto.
#[tonic::async_trait]
pub trait Graph: Send + Sync + 'static {
    /// Crea la base de datos del proyecto (si no existe).
    async fn create_database(&self, database: &str) -> anyhow::Result<()>;
    /// Borra la base de datos del proyecto (si existe).
    async fn drop_database(&self, database: &str) -> anyhow::Result<()>;
    /// Lleva el grafo al estado del commit `commit`: reindexa los ficheros
    /// `changed` (los que ya no existen en ese commit se borran del grafo).
    async fn sync(
        &self,
        database: &str,
        repo: &std::path::Path,
        commit: &str,
        changed: &[String],
    ) -> anyhow::Result<()>;
}

/// Grafo desactivado.
pub struct NoGraph;

#[tonic::async_trait]
impl Graph for NoGraph {
    async fn create_database(&self, _database: &str) -> anyhow::Result<()> {
        Ok(())
    }

    async fn drop_database(&self, _database: &str) -> anyhow::Result<()> {
        Ok(())
    }

    async fn sync(
        &self,
        _database: &str,
        _repo: &std::path::Path,
        _commit: &str,
        _changed: &[String],
    ) -> anyhow::Result<()> {
        Ok(())
    }
}
