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
}
