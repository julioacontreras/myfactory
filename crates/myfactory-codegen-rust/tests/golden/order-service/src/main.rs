// Generado por myfactory-codegen. Si lo editas, borra esta línea para que no se vuelva a generar.
//! Servidor gRPC de order-service. Escucha en `PORT` (por defecto 50051).

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Logs en JSON con el trackingId de cada petición.
    order_service::generated::tracking::init_logs("order-service");
    let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(50051);
    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], port));
    // Con DATABASE_URL, en Postgres (crea o pone al día sus tablas); sin ella, en memoria.
    let state = std::sync::Arc::new(order_service::state::AppState::from_env().await?);
    tracing::info!(%addr, store = state.store_name(), "order-service escuchando");
    tonic::transport::Server::builder()
        .add_service(order_service::server::service(state))
        .serve(addr)
        .await?;
    Ok(())
}
