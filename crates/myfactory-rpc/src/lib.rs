//! Utilidades comunes de los servicios de MyFactory:
//! servidor y cliente gRPC sobre Unix Domain Sockets, logs y conversión
//! entre `google.protobuf.Struct` y JSON.

pub mod json;
pub mod uds;

/// Inicia los logs. El nivel se controla con `RUST_LOG` (por defecto `info`);
/// con `LOG_FORMAT=json` se escriben en JSON, para Docker.
pub fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if std::env::var("LOG_FORMAT").as_deref() == Ok("json") {
        builder.json().init();
    } else {
        builder.init();
    }
}
