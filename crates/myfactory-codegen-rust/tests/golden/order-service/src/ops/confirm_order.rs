//! ConfirmOrder: Confirma un pedido en borrador y calcula su importe final.
//!
//! Reglas: R-001, R-002, R-003. Decisiones: D-001. Errores: ORDER_BELOW_MINIMUM, ORDER_WITHOUT_LINES.
//! Usa `crate::generated`: tipos, reglas y decisiones compiladas, `BusinessError`,
//! repositorios (`state`) y conversiones con el .proto.

use tonic::Status;

use crate::pb;
use crate::state::AppState;

pub async fn handle(state: &AppState, request: pb::ConfirmOrderRequest) -> Result<pb::ConfirmOrderResponse, Status> {
    let _ = (state, request);
    Err(Status::unimplemented("ConfirmOrder todavía no está implementada"))
}
