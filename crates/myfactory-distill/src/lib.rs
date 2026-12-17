//! myfactory-distill: los modelos propios de la fábrica (docs/llm-plan.md).
//!
//! Un modelo pequeño y local (el Student) aprende de Claude (el Teacher) con
//! ejemplos que la fábrica ya validó: el verificador decide qué es correcto.
//! Este servicio guarda los ejemplos (esquema `distill`, solo suyo), congela
//! datasets en `MODELS_DIR`, lleva las versiones del modelo y su cola de
//! trabajos:
//! - `train`: el entrenador del host (trainer/, por myfactory-api) entrena el
//!   adaptador LoRA y genera las salidas del benchmark;
//! - `evaluate`: myfactory-code las comprueba en el sandbox (sin IA);
//! - `serve`: el entrenador reinicia `mlx_lm.server` con la versión activa;
//! - `teacher`: myfactory-code hace que Claude programe operaciones para
//!   tener más ejemplos (opcional: gasta cuota de la suscripción).
//!
//! Y el bucle de aprendizaje continuo ([`learning_loop`]).

pub mod dataset;
pub mod promote;
pub mod secrets;
pub mod service;
pub mod split;
pub mod store;
pub mod tracker;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use myfactory_proto::distill::v1::distill_service_server::DistillServiceServer;
use myfactory_proto::tracking::v1::tracking_service_client::TrackingServiceClient;
use serde_json::{Value, json};
use tonic::Status;
use tonic::transport::{Channel, Server};

use crate::store::{DatasetRow, ModelRow, Store};

/// Migraciones del esquema `distill`, incluidas en el binario.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Modelo base por defecto: Qwen2.5-Coder 1.5B, cuantizado a 4 bits para MLX.
pub const DEFAULT_BASE_MODEL: &str = "mlx-community/Qwen2.5-Coder-1.5B-Instruct-4bit";

#[derive(Clone, Debug)]
pub struct Config {
    /// Carpeta de los modelos (la del host, montada): datasets y adaptadores.
    pub models_dir: PathBuf,
    pub base_model: String,
    /// Hiperparámetros por defecto del entrenamiento (QLoRA con mlx-lm).
    pub hyperparams: Value,
    /// Cada cuánto mira el bucle de aprendizaje continuo.
    pub check_interval: Duration,
    /// Ejemplos aprobados nuevos que hacen falta para entrenar otra versión.
    /// 0 = el bucle no entrena solo.
    pub min_new_examples: i64,
    /// Activar sola la versión que mejora a la activa en el benchmark.
    pub auto_promote: bool,
    /// Un trabajo en marcha más de esto se da por perdido y vuelve a la cola.
    pub stale_job_minutes: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            models_dir: PathBuf::from("/models"),
            base_model: DEFAULT_BASE_MODEL.to_owned(),
            hyperparams: default_hyperparams(),
            check_interval: Duration::from_secs(60 * 60),
            min_new_examples: 0,
            auto_promote: false,
            stale_job_minutes: 12 * 60,
        }
    }
}

/// Pensados para un Mac de 16-18 GB (los mismos que `trainer/trainer.py`):
/// de uno en uno, con gradient checkpointing y la pérdida solo sobre la
/// respuesta. Los ejemplos más largos que `max_seq_length` los quita el
/// entrenador (cortarlos dejaría fuera la respuesta).
pub fn default_hyperparams() -> Value {
    json!({
        "iters": 600,
        "batch_size": 1,
        "num_layers": 16,
        "learning_rate": 1e-4,
        "max_seq_length": 12288,
        "lora_rank": 8,
        "lora_scale": 20.0,
        "lora_dropout": 0.0,
        "grad_checkpoint": true,
        "mask_prompt": true,
    })
}

pub struct Ctx {
    pub store: Store,
    pub config: Config,
    pub tracking: Option<TrackingServiceClient<Channel>>,
}

/// Formatos de dataset: el fichero entero o una función por ejemplo
/// (docs/patch-student.md).
pub const FORMATS: [&str; 2] = ["file", "fn"];

/// Congela los ejemplos aprobados en un dataset de `format` (vacío =
/// `file`) y escribe sus ficheros.
pub async fn freeze(ctx: &Ctx, requested_by: &str, format: &str) -> Result<DatasetRow, Status> {
    let format = if format.is_empty() { "file" } else { format };
    if !FORMATS.contains(&format) {
        return Err(Status::invalid_argument(format!(
            "formato de dataset desconocido: {format} (file o fn)"
        )));
    }
    let (mut d, examples) = ctx
        .store
        .freeze_dataset(requested_by, format)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "no se pudo congelar el dataset");
            Status::internal("error de base de datos")
        })?;
    let w = write_dataset(&ctx.config.models_dir, &d, &examples)?;
    (d.train, d.valid, d.benchmark) = (w.train, w.valid, w.benchmark);
    ctx.store
        .set_dataset_counts(d.id, w.train, w.valid, w.benchmark)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "no se pudo guardar el tamaño del dataset");
            Status::internal("error de base de datos")
        })?;
    tracker::record(
        ctx,
        "distill.dataset",
        true,
        format!(
            "Dataset {} ({format}): {} de entrenamiento, {} de validación y {} de benchmark{}",
            d.version(),
            d.train,
            d.valid,
            d.benchmark,
            if w.skipped > 0 {
                format!("; {} ejemplos sin función que derivar", w.skipped)
            } else {
                String::new()
            }
        ),
    )
    .await;
    Ok(d)
}

fn write_dataset(
    dir: &Path,
    d: &DatasetRow,
    examples: &[store::ExampleRow],
) -> Result<dataset::Written, Status> {
    dataset::write(dir, d, examples).map_err(|e| {
        tracing::error!(error = %e, dir = %dir.display(), "no se pudo escribir el dataset");
        Status::internal(format!("no se pudo escribir el dataset en MODELS_DIR: {e}"))
    })
}

/// Versión nueva del modelo y su trabajo `train` (entrenar o, sin
/// `trained`, solo generar el benchmark con el modelo base).
pub async fn start_version(
    ctx: &Ctx,
    dataset: &DatasetRow,
    base_model: &str,
    trained: bool,
    hyperparams: &Value,
    seed: i64,
    requested_by: &str,
) -> Result<ModelRow, Status> {
    // Los ficheros del dataset pueden faltar (otra carpeta de modelos):
    // se vuelven a escribir, son los mismos.
    if !ctx
        .config
        .models_dir
        .join(format!("datasets/{}/manifest.json", dataset.version()))
        .exists()
    {
        let mut all = Vec::new();
        for s in ["train", "valid", "benchmark"] {
            all.extend(
                ctx.store
                    .dataset_examples(dataset, s)
                    .await
                    .map_err(|_| Status::internal("error de base de datos"))?,
            );
        }
        write_dataset(&ctx.config.models_dir, dataset, &all)?;
    }
    let dataset_dir = format!("datasets/{}", dataset.version());
    let m = ctx
        .store
        .create_model(
            dataset,
            base_model,
            trained,
            hyperparams,
            seed,
            requested_by,
            |version| {
                json!({
                    "version": version,
                    "base_model": base_model,
                    "train": trained,
                    "dataset_dir": dataset_dir,
                    "adapter_path": if trained { format!("adapters/{version}") } else { String::new() },
                    "hyperparams": hyperparams,
                    "seed": seed,
                })
            },
        )
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "no se pudo crear la versión");
            Status::internal("error de base de datos")
        })?;
    tracker::record(
        ctx,
        "distill.train",
        true,
        format!(
            "Versión {} encolada: {} sobre {}{}",
            m.version(),
            if trained {
                "entrenar"
            } else {
                "probar sin entrenar"
            },
            base_model,
            if trained {
                format!(" con el dataset {}", dataset.version())
            } else {
                String::new()
            }
        ),
    )
    .await;
    Ok(m)
}

/// Una vuelta del aprendizaje continuo:
/// 1. quita los duplicados;
/// 2. pasa el filtro de secretos a los candidatos;
/// 3. devuelve a la cola los trabajos perdidos;
/// 4. con `min_new_examples` aprobados nuevos y nada entrenando, congela un
///    dataset y encola un entrenamiento.
///
/// La evaluación y la promoción automática siguen solas al terminar cada
/// trabajo (ver `service`).
pub async fn learning_round(ctx: &Ctx) -> anyhow::Result<()> {
    let s = &ctx.store;
    let dup = s.reject_same_output().await?;
    if dup > 0 {
        tracing::info!(dup, "ejemplos duplicados rechazados");
    }
    for e in s.candidates(500).await? {
        let text = format!("{}\n{}\n{}", e.system, e.input, e.output);
        match secrets::find(&text) {
            Some(why) => s.set_example_status(e.id, "quarantined", &why).await?,
            None => s.set_example_status(e.id, "approved", "").await?,
        };
    }
    let stale = s.requeue_stale(ctx.config.stale_job_minutes).await?;
    if stale > 0 {
        tracing::warn!(stale, "trabajos perdidos vuelven a la cola");
    }
    if ctx.config.min_new_examples <= 0 || s.busy(&["train", "evaluate"]).await? {
        return Ok(());
    }
    let new = s.approved_since_last_dataset().await?;
    if new < ctx.config.min_new_examples {
        return Ok(());
    }
    // El formato de la versión activa: si ya es Patch Student, sigue.
    let format = s
        .active_model()
        .await?
        .map_or_else(|| "file".to_owned(), |m| m.dataset_format);
    let d = freeze(ctx, "aprendizaje continuo", &format).await?;
    if d.train == 0 {
        return Ok(());
    }
    start_version(
        ctx,
        &d,
        &ctx.config.base_model,
        true,
        &ctx.config.hyperparams,
        0,
        "aprendizaje continuo",
    )
    .await?;
    Ok(())
}

/// Bucle periódico, con el patrón de `hygiene_loop` de myfactory-code.
pub async fn learning_loop(ctx: Arc<Ctx>, mut stop: tokio::sync::watch::Receiver<bool>) {
    loop {
        if let Err(e) = learning_round(&ctx).await {
            tracing::error!(error = %e, "falló la vuelta del aprendizaje continuo");
        }
        tokio::select! {
            _ = tokio::time::sleep(ctx.config.check_interval) => {}
            _ = stop.changed() => return,
        }
    }
}

/// Arranca el servidor gRPC en `socket` y el bucle hasta que `shutdown` termine.
pub async fn serve(
    ctx: Arc<Ctx>,
    socket: &Path,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    let (health_reporter, health_service) = tonic_health::server::health_reporter();
    health_reporter
        .set_serving::<DistillServiceServer<service::Distill>>()
        .await;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let looper = tokio::spawn(learning_loop(ctx.clone(), stop_rx));
    let incoming = myfactory_rpc::uds::bind(socket)?;
    tracing::info!(socket = %socket.display(), "myfactory-distill escuchando");
    let shutdown = async move {
        shutdown.await;
        let _ = stop_tx.send(true);
    };
    Server::builder()
        .add_service(health_service)
        .add_service(DistillServiceServer::new(service::Distill { ctx }))
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await?;
    let _ = looper.await;
    let _ = std::fs::remove_file(socket);
    tracing::info!("myfactory-distill parado");
    Ok(())
}
