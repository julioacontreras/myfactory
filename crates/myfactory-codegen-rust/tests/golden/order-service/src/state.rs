// Generado por myfactory-codegen. Si lo editas, borra esta línea para que no se vuelva a generar.
//! Estado del servicio: un repositorio por término (en memoria).

use crate::generated::store::InMemory;
use crate::generated::types::*;

#[derive(Default)]
pub struct AppState {
    pub customer: InMemory<Customer>,
    pub order: InMemory<Order>,
    pub order_line: InMemory<OrderLine>,
    pub settings: InMemory<Settings>,
}
