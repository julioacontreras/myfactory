//! Servicio `GraphService`: escritura del análisis de código en el grafo y
//! lectura del grafo para el frontend.

use std::sync::Arc;

use myfactory_proto::memory::v1::{
    FindSymbolsRequest, FindSymbolsResponse, GetGraphRequest, GetGraphResponse,
    WriteCodeGraphRequest, WriteCodeGraphResponse, graph_service_server::GraphService,
};
use myfactory_proto::tracking::v1::StepStatus;
use tonic::{Request, Response, Status};

use crate::error::{Error, invalid, parse_uuid};
use crate::projects::load;
use crate::{Ctx, tracker};

/// Nodos por defecto y máximo en una lectura.
const DEFAULT_MAX_NODES: usize = 500;
const LIMIT_MAX_NODES: usize = 5000;

pub struct Graphs {
    pub ctx: Arc<Ctx>,
}

/// Comprueba que una carpeta es relativa y no sale del repositorio.
fn validate_prefix(prefix: &str) -> Result<String, Error> {
    let p = prefix.trim_matches('/');
    if p.split('/').any(|c| c == ".." || c == ".") || p.contains('\\') {
        return Err(invalid("prefix is not a valid folder"));
    }
    Ok(p.to_owned())
}

#[tonic::async_trait]
impl GraphService for Graphs {
    async fn write_code_graph(
        &self,
        request: Request<WriteCodeGraphRequest>,
    ) -> Result<Response<WriteCodeGraphResponse>, Status> {
        let req = request.into_inner();
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let prefix = validate_prefix(&req.prefix)?;
        let project = load(&self.ctx.pool, project_id).await?;
        let files = req.files.len();
        let r = self
            .ctx
            .graph
            .write_code(&project.graph_database, &prefix, &req.commit, req.files)
            .await
            .map_err(|e| Error::Unavailable(format!("could not write to the graph: {e:#}")))?;
        let mut step = tracker::step(
            &req.project_id,
            "graph.code",
            StepStatus::Succeeded,
            format!(
                "Graph of {}: {} files, {} symbols, {} imports, {} endpoints",
                if prefix.is_empty() { "/" } else { &prefix },
                files,
                r.symbols,
                r.imports,
                r.endpoints
            ),
        );
        step.commit = req.commit.clone();
        tracker::record_best_effort(&self.ctx.tracker, step).await;
        Ok(Response::new(r))
    }

    async fn get_graph(
        &self,
        request: Request<GetGraphRequest>,
    ) -> Result<Response<GetGraphResponse>, Status> {
        let req = request.into_inner();
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let prefix = validate_prefix(&req.prefix)?;
        let max = match req.max_nodes {
            n if n <= 0 => DEFAULT_MAX_NODES,
            n => (n as usize).min(LIMIT_MAX_NODES),
        };
        let project = load(&self.ctx.pool, project_id).await?;
        let r = self
            .ctx
            .graph
            .read(&project.graph_database, &prefix, req.include_symbols, max)
            .await
            .map_err(|e| Error::Unavailable(format!("could not read the graph: {e:#}")))?;
        Ok(Response::new(r))
    }

    async fn find_symbols(
        &self,
        request: Request<FindSymbolsRequest>,
    ) -> Result<Response<FindSymbolsResponse>, Status> {
        let req = request.into_inner();
        let project_id = parse_uuid(&req.project_id, "project_id")?;
        let query = req.query.trim();
        if query.is_empty() || query.chars().count() > 200 {
            return Err(invalid("query must have between 1 and 200 characters").into());
        }
        let limit = match req.limit {
            n if n <= 0 => 50,
            n => (n as usize).min(200),
        };
        let project = load(&self.ctx.pool, project_id).await?;
        let hits = self
            .ctx
            .graph
            .find(&project.graph_database, query, limit)
            .await
            .map_err(|e| Error::Unavailable(format!("could not search the graph: {e:#}")))?;
        Ok(Response::new(FindSymbolsResponse { hits }))
    }
}
