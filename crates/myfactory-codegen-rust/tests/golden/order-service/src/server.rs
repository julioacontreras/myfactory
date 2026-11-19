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
        crate::generated::grpc::traced("ConfirmOrder", request, |r| crate::generated::grpc::confirm_order(&self.state, r)).await
    }

    async fn get_order(&self, request: Request<pb::GetOrderRequest>) -> Result<Response<pb::GetOrderResponse>, Status> {
        crate::generated::grpc::traced("GetOrder", request, |r| crate::generated::grpc::get_order(&self.state, r)).await
    }

}
