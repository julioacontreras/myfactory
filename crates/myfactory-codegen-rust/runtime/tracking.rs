// Generado por myfactory-codegen. No lo edites: se regenera desde las reglas.
//! trackingId: un id por flujo para seguir una petición por todos los módulos.
//!
//! - Lo crea el primero que recibe la petición si no llega en la cabecera
//!   `x-tracking-id` (HTTP) o en los metadatos gRPC del mismo nombre.
//! - Viaja en cada llamada a otro módulo: [`header`] da el par que hay que
//!   poner en la petición saliente.
//! - Cada línea de log de la petición lo lleva (`tracking_id`, en el span de
//!   la petición), también las que escribe el programador con `tracing`.
//! - La respuesta lo devuelve en `x-tracking-id`.
#![allow(dead_code)]

use std::future::Future;

/// Cabecera HTTP y clave de los metadatos gRPC.
pub const HEADER: &str = "x-tracking-id";

tokio::task_local! {
    static CURRENT: String;
}

/// Un trackingId nuevo (UUID v7: ordenable por tiempo).
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// El que llega, si es válido (hasta 128 caracteres de `[A-Za-z0-9_.:-]`), o
/// uno nuevo.
pub fn accept(incoming: Option<&str>) -> String {
    match incoming.map(str::trim) {
        Some(id)
            if !id.is_empty()
                && id.len() <= 128
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')) =>
        {
            id.to_owned()
        }
        _ => new_id(),
    }
}

/// El trackingId de la petición en curso (fuera de una petición, `None`).
pub fn current() -> Option<String> {
    CURRENT.try_with(Clone::clone).ok()
}

/// El par cabecera–valor para una llamada saliente a otro módulo, con el
/// trackingId de la petición en curso (o uno nuevo si no hay):
///
/// ```ignore
/// let (k, v) = crate::generated::tracking::header();
/// request.metadata_mut().insert(k, v.parse().unwrap());
/// ```
pub fn header() -> (&'static str, String) {
    (HEADER, current().unwrap_or_else(new_id))
}

/// Ejecuta `fut` con `id` como trackingId de la petición.
pub async fn scope<F: Future>(id: String, fut: F) -> F::Output {
    CURRENT.scope(id, fut).await
}

/// Logs en JSON por stdout, una línea por evento, con el módulo en cada una.
/// Nivel con `RUST_LOG` (por defecto `info`).
///
/// Con `LOGS_GRPC_ADDR` (el myfactory-logs del proyecto, en el servidor),
/// además los envía allí por lotes, firmados con `MYFACTORY_PROJECT_ID` y
/// `MYFACTORY_MODULE_ID` (los pone Ship al desplegar). Enviar nunca frena al
/// módulo: si myfactory-logs no responde, guarda unas pocas y descarta las
/// más antiguas.
pub fn init_logs(module: &'static str) {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let sink = sink::start(module);
    let mut filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    if sink.is_some() {
        // Lo que escribe el propio envío (gRPC) no se envía.
        for d in ["h2=warn", "hyper=warn", "tower=warn", "tonic=warn"] {
            if let Ok(d) = d.parse() {
                filter = filter.add_directive(d);
            }
        }
    }
    let fmt = tracing_subscriber::fmt::layer()
        .json()
        .flatten_event(true)
        .with_current_span(true)
        .with_span_list(false)
        .with_target(false)
        .with_writer(move || sink::Writer(sink.clone()));
    let _ = tracing_subscriber::registry().with(filter).with(fmt).try_init();
    tracing::info!(module, "logs en JSON");
}

/// Envío de los logs a myfactory-logs (`Ingest`), sin su .proto: los
/// mensajes que usa están aquí escritos a mano.
mod sink {
    use std::io::Write;
    use std::time::Duration;

    use tokio::sync::mpsc;

    /// Líneas en espera como mucho (si se llena, se descartan las nuevas).
    const QUEUE: usize = 10_000;
    /// Líneas por envío como mucho.
    const BATCH: usize = 500;
    /// Cada cuánto se envía lo que haya.
    const EVERY: Duration = Duration::from_secs(1);
    /// Líneas guardadas mientras myfactory-logs no responde.
    const KEEP: usize = 5_000;
    const INGEST: &str = "/myfactory.logs.v1.LogsService/Ingest";
    /// `LogSource::LOG_SOURCE_DEPLOY`.
    const SOURCE_DEPLOY: i32 = 2;

    #[derive(Clone, PartialEq, prost::Message)]
    struct IngestRequest {
        #[prost(message, repeated, tag = "1")]
        batches: Vec<RawLogs>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct RawLogs {
        #[prost(string, tag = "1")]
        project_id: String,
        #[prost(string, tag = "2")]
        module_id: String,
        #[prost(string, tag = "3")]
        module: String,
        #[prost(int32, tag = "4")]
        source: i32,
        #[prost(string, tag = "5")]
        source_id: String,
        #[prost(string, tag = "6")]
        container: String,
        #[prost(string, repeated, tag = "7")]
        lines: Vec<String>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct IngestResponse {}

    /// Escribe cada evento en stdout y, si hay envío, lo pone en la cola.
    pub struct Writer(pub Option<mpsc::Sender<String>>);

    impl Write for Writer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let n = std::io::stdout().write(buf)?;
            if let Some(tx) = &self.0 {
                let text = String::from_utf8_lossy(&buf[..n]);
                for line in text.lines().filter(|l| !l.trim().is_empty()) {
                    // Como `docker logs --timestamps`: `<ts RFC 3339> <texto>`.
                    let ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
                    let _ = tx.try_send(format!("{ts} {line}"));
                }
            }
            Ok(n)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            std::io::stdout().flush()
        }
    }

    fn var(name: &str) -> Option<String> {
        std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
    }

    /// Arranca el envío si hay `LOGS_GRPC_ADDR` y un runtime de tokio.
    pub fn start(module: &'static str) -> Option<mpsc::Sender<String>> {
        let addr = var("LOGS_GRPC_ADDR")?;
        let Some(project_id) = var("MYFACTORY_PROJECT_ID") else {
            eprintln!("LOGS_GRPC_ADDR sin MYFACTORY_PROJECT_ID: los logs no se envían");
            return None;
        };
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let channel = match tonic::transport::Endpoint::from_shared(addr) {
            Ok(e) => e.connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(10)).connect_lazy(),
            Err(e) => {
                eprintln!("LOGS_GRPC_ADDR no válida ({e}): los logs no se envían");
                return None;
            }
        };
        let base = RawLogs {
            project_id,
            module_id: var("MYFACTORY_MODULE_ID").unwrap_or_default(),
            module: module.to_owned(),
            source: SOURCE_DEPLOY,
            source_id: String::new(),
            container: module.to_owned(),
            lines: Vec::new(),
        };
        let (tx, rx) = mpsc::channel(QUEUE);
        runtime.spawn(run(channel, base, rx));
        Some(tx)
    }

    async fn run(channel: tonic::transport::Channel, base: RawLogs, mut rx: mpsc::Receiver<String>) {
        let mut pending: Vec<String> = Vec::new();
        let mut failing = false;
        let mut tick = tokio::time::interval(EVERY);
        loop {
            tokio::select! {
                got = rx.recv() => match got {
                    Some(line) => {
                        pending.push(line);
                        if pending.len() < BATCH {
                            continue;
                        }
                    }
                    None => {
                        let _ = send(&channel, &base, &mut pending).await;
                        return;
                    }
                },
                _ = tick.tick() => {}
            }
            if pending.is_empty() {
                continue;
            }
            match send(&channel, &base, &mut pending).await {
                Ok(()) => {
                    if failing {
                        eprintln!("myfactory-logs vuelve a responder");
                    }
                    failing = false;
                }
                Err(e) => {
                    if !failing {
                        eprintln!("no se pudieron enviar los logs a myfactory-logs: {e}");
                    }
                    failing = true;
                    if pending.len() > KEEP {
                        let extra = pending.len() - KEEP;
                        pending.drain(..extra);
                    }
                }
            }
        }
    }

    /// Envía lo pendiente en lotes; lo enviado sale de `pending`.
    async fn send(
        channel: &tonic::transport::Channel,
        base: &RawLogs,
        pending: &mut Vec<String>,
    ) -> Result<(), String> {
        while !pending.is_empty() {
            let n = pending.len().min(BATCH);
            let request = IngestRequest {
                batches: vec![RawLogs { lines: pending[..n].to_vec(), ..base.clone() }],
            };
            let mut grpc = tonic::client::Grpc::new(channel.clone());
            grpc.ready().await.map_err(|e| e.to_string())?;
            let codec = tonic_prost::ProstCodec::<IngestRequest, IngestResponse>::default();
            grpc.unary(
                tonic::Request::new(request),
                tonic::codegen::http::uri::PathAndQuery::from_static(INGEST),
                codec,
            )
            .await
            .map_err(|s| s.message().to_owned())?;
            pending.drain(..n);
        }
        Ok(())
    }
}
