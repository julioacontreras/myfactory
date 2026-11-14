//! Servicio gRPC `ShipService`.

use std::sync::Arc;

use myfactory_proto::memory::v1::GetProjectRequest;
use myfactory_proto::ship::v1::{
    GetShipRequest, ListShipsRequest, ListShipsResponse, ShipRun, StartShipRequest,
    ship_service_server::ShipService,
};
use myfactory_proto::tracking::v1::StepStatus;
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

use crate::{Ctx, store, tracker};

pub struct Shipper {
    pub ctx: Arc<Ctx>,
}

fn uuid(value: &str, field: &str) -> Result<Uuid, Status> {
    Uuid::parse_str(value)
        .map_err(|_| Status::invalid_argument(format!("{field} no es un UUID válido")))
}

fn db(e: sqlx::Error) -> Status {
    tracing::error!(error = %e, "error de Postgres");
    Status::internal("error de base de datos")
}

#[tonic::async_trait]
impl ShipService for Shipper {
    async fn start_ship(
        &self,
        request: Request<StartShipRequest>,
    ) -> Result<Response<ShipRun>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        self.ctx
            .memory
            .projects
            .clone()
            .get_project(GetProjectRequest {
                project_id: req.project_id.clone(),
            })
            .await
            .map_err(|s| match s.code() {
                Code::NotFound | Code::InvalidArgument => s,
                _ => Status::unavailable("myfactory-memory no responde"),
            })?;
        let requested_by = if req.requested_by.trim().is_empty() {
            "usuario".to_owned()
        } else {
            req.requested_by.chars().take(100).collect()
        };
        let (row, created) = store::enqueue(&self.ctx.pool, project_id, &requested_by)
            .await
            .map_err(db)?;
        if created {
            tracker::record_best_effort(
                &self.ctx.tracker,
                tracker::step(
                    &req.project_id,
                    &row.id.to_string(),
                    "ship.queued",
                    StepStatus::Started,
                    format!("Ficheros de despliegue en cola (pedido por {requested_by})"),
                ),
            )
            .await;
            self.ctx.wake.notify_one();
        }
        Ok(Response::new(row.to_proto()))
    }

    async fn get_ship(
        &self,
        request: Request<GetShipRequest>,
    ) -> Result<Response<ShipRun>, Status> {
        let id = uuid(&request.get_ref().ship_id, "ship_id")?;
        let row = store::get(&self.ctx.pool, id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("la ejecución no existe"))?;
        Ok(Response::new(row.to_proto()))
    }

    async fn list_ships(
        &self,
        request: Request<ListShipsRequest>,
    ) -> Result<Response<ListShipsResponse>, Status> {
        let req = request.into_inner();
        let project_id = uuid(&req.project_id, "project_id")?;
        let limit = match req.page_size {
            n if n <= 0 => 20,
            n => n.min(100),
        };
        let rows = store::list(&self.ctx.pool, project_id, limit.into())
            .await
            .map_err(db)?;
        Ok(Response::new(ListShipsResponse {
            runs: rows.iter().map(store::RunRow::to_proto).collect(),
        }))
    }
}
