// Generado por myfactory-codegen. Si lo editas, borra esta línea para que no se vuelva a generar.
//! order-service: servicio gRPC escrito desde sus reglas (`rules/`).
//! `generated` sale de las reglas sin LLM; `ops` son las operaciones.

pub mod generated;
pub mod ops;
pub mod server;
pub mod state;

/// Código generado desde `proto/order_service.proto`.
pub mod pb {
    tonic::include_proto!("order_service.v1");
}
