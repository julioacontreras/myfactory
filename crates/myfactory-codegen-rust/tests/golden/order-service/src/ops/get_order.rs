//! GetOrder: Devuelve un pedido.
//!
//! Reglas: ninguna. Decisiones: ninguna. Errores: ninguna.
//! Usa `crate::generated`: tipos, reglas y decisiones compiladas, `BusinessError`,
//! repositorios (`state`) y conversiones con el .proto.

use tonic::Status;

use crate::pb;
use crate::state::AppState;

pub async fn handle(state: &AppState, request: pb::GetOrderRequest) -> Result<pb::GetOrderResponse, Status> {
    let _ = (state, request);
    Err(Status::unimplemented("GetOrder todavía no está implementada"))
}
