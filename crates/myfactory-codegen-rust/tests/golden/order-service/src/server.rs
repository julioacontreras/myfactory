// Generado por myfactory-codegen. Si lo editas, borra esta línea para que no se vuelva a generar.
//! El servicio gRPC: cada `rpc` llama a su operación en `crate::ops`.

use std::sync::Arc;

use tonic::{Request, Response, Status};

use crate::pb;
use crate::pb::order_service_server::{OrderService, OrderServiceServer};
use crate::state::AppState;

pub struct Server {
    state: Arc<AppState>,
}

pub fn service(state: Arc<AppState>) -> OrderServiceServer<Server> {
    OrderServiceServer::new(Server { state })
}

#[tonic::async_trait]
impl OrderService for Server {
    async fn confirm_order(&self, request: Request<pb::ConfirmOrderRequest>) -> Result<Response<pb::ConfirmOrderResponse>, Status> {
        crate::generated::flows::confirm_order(&self.state, request.into_inner()).await.map(Response::new)
    }

    async fn get_order(&self, request: Request<pb::GetOrderRequest>) -> Result<Response<pb::GetOrderResponse>, Status> {
        crate::generated::flows::get_order(&self.state, request.into_inner()).await.map(Response::new)
    }

}
