//! Modelos propios (myfactory-distill): la página Models y el entrenador del
//! host (trainer/), que pide sus trabajos por aquí.

use axum::Json;
use axum::extract::{Path, Query, State};
use myfactory_proto::code::v1 as cd;
use myfactory_proto::distill::v1 as pb;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::state::AppState;

const TAG: &str = "distill";

fn ts(t: Option<prost_types::Timestamp>) -> Option<String> {
    let t = t?;
    chrono::DateTime::from_timestamp(t.seconds, t.nanos.max(0) as u32).map(|d| d.to_rfc3339())
}

fn json_or_empty(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or(Value::Object(Default::default()))
}

#[derive(Serialize, ToSchema)]
pub struct DistillCount {
    pub key: String,
    pub count: i64,
}

#[derive(Serialize, ToSchema)]
pub struct DistillExample {
    pub id: String,
    pub project_id: String,
    pub module: String,
    pub module_kind: String,
    pub operation: String,
    pub task_id: String,
    pub base_commit: String,
    pub commit: String,
    /// teacher, student o teacher_correction.
    pub origin: String,
    /// candidate, approved, quarantined o rejected.
    pub status: String,
    pub status_reason: String,
    /// train, valid o benchmark.
    pub split: String,
    /// Vacíos en los listados.
    pub system: String,
    pub input: String,
    pub output: String,
    pub model: String,
    pub cycles: i32,
    pub checks: String,
    pub review: String,
    pub created_at: Option<String>,
}

fn origin(o: i32) -> String {
    match pb::Origin::try_from(o).unwrap_or(pb::Origin::Unspecified) {
        pb::Origin::Teacher => "teacher",
        pb::Origin::Student => "student",
        pb::Origin::TeacherCorrection => "teacher_correction",
        pb::Origin::Unspecified => "",
    }
    .into()
}

fn ex_status(s: i32) -> String {
    match pb::ExampleStatus::try_from(s).unwrap_or(pb::ExampleStatus::Unspecified) {
        pb::ExampleStatus::Candidate => "candidate",
        pb::ExampleStatus::Approved => "approved",
        pb::ExampleStatus::Quarantined => "quarantined",
        pb::ExampleStatus::Rejected => "rejected",
        pb::ExampleStatus::Unspecified => "",
    }
    .into()
}

fn ex_status_pb(s: &str) -> Option<pb::ExampleStatus> {
    Some(match s {
        "candidate" => pb::ExampleStatus::Candidate,
        "approved" => pb::ExampleStatus::Approved,
        "quarantined" => pb::ExampleStatus::Quarantined,
        "rejected" => pb::ExampleStatus::Rejected,
        _ => return None,
    })
}

fn split(s: i32) -> String {
    match pb::Split::try_from(s).unwrap_or(pb::Split::Unspecified) {
        pb::Split::Train => "train",
        pb::Split::Valid => "valid",
        pb::Split::Benchmark => "benchmark",
        pb::Split::Unspecified => "",
    }
    .into()
}

fn split_pb(s: &str) -> Option<pb::Split> {
    Some(match s {
        "train" => pb::Split::Train,
        "valid" => pb::Split::Valid,
        "benchmark" => pb::Split::Benchmark,
        _ => return None,
    })
}

impl From<pb::Example> for DistillExample {
    fn from(e: pb::Example) -> Self {
        Self {
            id: e.id,
            project_id: e.project_id,
            module: e.module,
            module_kind: e.module_kind,
            operation: e.operation,
            task_id: e.task_id,
            base_commit: e.base_commit,
            commit: e.commit,
            origin: origin(e.origin),
            status: ex_status(e.status),
            status_reason: e.status_reason,
            split: split(e.split),
            system: e.system,
            input: e.input,
            output: e.output,
            model: e.model,
            cycles: e.cycles,
            checks: e.checks,
            review: e.review,
            created_at: ts(e.created_at),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct DistillFailure {
    pub id: String,
    pub project_id: String,
    pub module: String,
    pub operation: String,
    pub task_id: String,
    pub model_version_id: String,
    pub output: String,
    pub errors: String,
    /// Ejemplo que lo corrigió (vacío si ninguno).
    pub corrected_by: String,
    pub created_at: Option<String>,
}

impl From<pb::Failure> for DistillFailure {
    fn from(f: pb::Failure) -> Self {
        Self {
            id: f.id,
            project_id: f.project_id,
            module: f.module,
            operation: f.operation,
            task_id: f.task_id,
            model_version_id: f.model_version_id,
            output: f.output,
            errors: f.errors,
            corrected_by: f.corrected_by,
            created_at: ts(f.created_at),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct DistillDataset {
    pub id: String,
    pub version: String,
    pub train: i32,
    pub valid: i32,
    pub benchmark: i32,
    pub hash: String,
    pub projects: Vec<String>,
    pub path: String,
    pub created_at: Option<String>,
    /// `file` o `fn`.
    pub format: String,
}

impl From<pb::Dataset> for DistillDataset {
    fn from(d: pb::Dataset) -> Self {
        Self {
            id: d.id,
            version: d.version,
            train: d.train,
            valid: d.valid,
            benchmark: d.benchmark,
            hash: d.hash,
            projects: d.projects,
            path: d.path,
            created_at: ts(d.created_at),
            format: d.format,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct DistillVersion {
    pub id: String,
    pub version: String,
    pub dataset_id: String,
    pub dataset_version: String,
    /// `file` o `fn`: cómo se le pide el código.
    pub dataset_format: String,
    pub base_model: String,
    /// false: el modelo base sin entrenar (el Checker).
    pub trained: bool,
    #[schema(value_type = Object)]
    pub hyperparams: Value,
    pub seed: i64,
    pub adapter_path: String,
    pub mlx_version: String,
    /// training, evaluating, evaluated, active, retired o failed.
    pub status: String,
    pub error: String,
    /// `train` (pérdidas) y `benchmark` (casos, compiled, tests_passed,
    /// rules_tested, passed, latency_ms_avg).
    #[schema(value_type = Object)]
    pub metrics: Value,
    pub created_at: Option<String>,
    pub activated_at: Option<String>,
}

fn model_status(s: i32) -> String {
    match pb::ModelStatus::try_from(s).unwrap_or(pb::ModelStatus::Unspecified) {
        pb::ModelStatus::Training => "training",
        pb::ModelStatus::Evaluating => "evaluating",
        pb::ModelStatus::Evaluated => "evaluated",
        pb::ModelStatus::Active => "active",
        pb::ModelStatus::Retired => "retired",
        pb::ModelStatus::Failed => "failed",
        pb::ModelStatus::Unspecified => "",
    }
    .into()
}

impl From<pb::ModelVersion> for DistillVersion {
    fn from(m: pb::ModelVersion) -> Self {
        Self {
            id: m.id,
            version: m.version,
            dataset_id: m.dataset_id,
            dataset_version: m.dataset_version,
            dataset_format: m.dataset_format,
            base_model: m.base_model,
            trained: m.trained,
            hyperparams: json_or_empty(&m.hyperparams),
            seed: m.seed,
            adapter_path: m.adapter_path,
            mlx_version: m.mlx_version,
            status: model_status(m.status),
            error: m.error,
            metrics: json_or_empty(&m.metrics),
            created_at: ts(m.created_at),
            activated_at: ts(m.activated_at),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct DistillJob {
    pub id: String,
    /// train, evaluate, serve o teacher.
    pub kind: String,
    /// queued, running, done o failed.
    pub status: String,
    pub model_version_id: String,
    #[schema(value_type = Object)]
    pub payload: Value,
    #[schema(value_type = Object)]
    pub result: Value,
    pub error: String,
    pub worker: String,
    pub created_at: Option<String>,
    pub finished_at: Option<String>,
}

impl DistillJob {
    /// En los listados, sin el payload ni el resultado (pueden ser grandes).
    fn short(j: pb::Job) -> Self {
        Self {
            payload: Value::Null,
            result: Value::Null,
            ..Self::from(j)
        }
    }
}

impl From<pb::Job> for DistillJob {
    fn from(j: pb::Job) -> Self {
        Self {
            id: j.id,
            kind: j.kind,
            status: j.status,
            model_version_id: j.model_version_id,
            payload: json_or_empty(&j.payload),
            result: json_or_empty(&j.result),
            error: j.error,
            worker: j.worker,
            created_at: ts(j.created_at),
            finished_at: ts(j.finished_at),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct DistillOverview {
    pub by_status: Vec<DistillCount>,
    /// Solo los aprobados.
    pub by_split: Vec<DistillCount>,
    pub by_origin: Vec<DistillCount>,
    pub failures: i64,
    pub active: Option<DistillVersion>,
    pub datasets: Vec<DistillDataset>,
    pub versions: Vec<DistillVersion>,
    pub jobs: Vec<DistillJob>,
    pub approved_since_last_dataset: i64,
}

fn counts(v: Vec<pb::Count>) -> Vec<DistillCount> {
    v.into_iter()
        .map(|c| DistillCount {
            key: c.key,
            count: c.count,
        })
        .collect()
}

/// Resumen: ejemplos, la versión activa, datasets, versiones y trabajos.
#[utoipa::path(get, path = "/api/distill", tag = TAG,
    responses((status = 200, body = DistillOverview), (status = 503, body = ErrorBody)))]
pub async fn get_overview(State(s): State<AppState>) -> ApiResult<Json<DistillOverview>> {
    let o = s
        .distill
        .clone()
        .get_overview(pb::GetOverviewRequest {})
        .await?
        .into_inner();
    Ok(Json(DistillOverview {
        by_status: counts(o.by_status),
        by_split: counts(o.by_split),
        by_origin: counts(o.by_origin),
        failures: o.failures,
        active: o.active.map(Into::into),
        datasets: o.datasets.into_iter().map(Into::into).collect(),
        versions: o.versions.into_iter().map(Into::into).collect(),
        jobs: o.jobs.into_iter().map(DistillJob::short).collect(),
        approved_since_last_dataset: o.approved_since_last_dataset,
    }))
}

#[derive(Deserialize, IntoParams)]
pub struct ExamplesQuery {
    #[serde(default)]
    project_id: String,
    /// candidate, approved, quarantined o rejected.
    #[serde(default)]
    status: String,
    /// train, valid o benchmark.
    #[serde(default)]
    split: String,
    #[serde(default)]
    limit: i32,
    #[serde(default)]
    offset: i32,
}

#[derive(Serialize, ToSchema)]
pub struct DistillExampleList {
    pub examples: Vec<DistillExample>,
    pub total: i64,
}

/// Ejemplos, sin su texto.
#[utoipa::path(get, path = "/api/distill/examples", tag = TAG, params(ExamplesQuery),
    responses((status = 200, body = DistillExampleList)))]
pub async fn list_examples(
    State(s): State<AppState>,
    Query(q): Query<ExamplesQuery>,
) -> ApiResult<Json<DistillExampleList>> {
    let r = s
        .distill
        .clone()
        .list_examples(pb::ListExamplesRequest {
            project_id: q.project_id,
            status: ex_status_pb(&q.status).map(|s| s as i32).unwrap_or(0),
            split: split_pb(&q.split).map(|s| s as i32).unwrap_or(0),
            limit: q.limit,
            offset: q.offset,
            with_text: false,
        })
        .await?
        .into_inner();
    Ok(Json(DistillExampleList {
        examples: r.examples.into_iter().map(Into::into).collect(),
        total: r.total,
    }))
}

/// Un ejemplo con su entrada y su salida.
#[utoipa::path(get, path = "/api/distill/examples/{id}", tag = TAG,
    responses((status = 200, body = DistillExample), (status = 404, body = ErrorBody)))]
pub async fn get_example(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<DistillExample>> {
    let e = s
        .distill
        .clone()
        .get_example(pb::GetExampleRequest { id })
        .await?
        .into_inner();
    Ok(Json(e.into()))
}

#[derive(Deserialize, ToSchema)]
pub struct SetExampleStatus {
    /// approved, quarantined o rejected.
    pub status: String,
    #[serde(default)]
    pub reason: String,
}

/// Aprueba, rechaza o pone en cuarentena un ejemplo a mano.
#[utoipa::path(post, path = "/api/distill/examples/{id}/status", tag = TAG,
    request_body = SetExampleStatus,
    responses((status = 200, body = DistillExample), (status = 400, body = ErrorBody)))]
pub async fn set_example_status(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(b): Json<SetExampleStatus>,
) -> ApiResult<Json<DistillExample>> {
    let status = ex_status_pb(&b.status)
        .ok_or_else(|| ApiError::bad_request("status debe ser approved, quarantined o rejected"))?;
    let e = s
        .distill
        .clone()
        .set_example_status(pb::SetExampleStatusRequest {
            id,
            status: status as i32,
            reason: b.reason,
        })
        .await?
        .into_inner();
    Ok(Json(e.into()))
}

#[derive(Deserialize, IntoParams)]
pub struct FailuresQuery {
    #[serde(default)]
    project_id: String,
    #[serde(default)]
    limit: i32,
}

/// Intentos del Student que no pasaron.
#[utoipa::path(get, path = "/api/distill/failures", tag = TAG, params(FailuresQuery),
    responses((status = 200, body = Vec<DistillFailure>)))]
pub async fn list_failures(
    State(s): State<AppState>,
    Query(q): Query<FailuresQuery>,
) -> ApiResult<Json<Vec<DistillFailure>>> {
    let r = s
        .distill
        .clone()
        .list_failures(pb::ListFailuresRequest {
            project_id: q.project_id,
            limit: q.limit,
        })
        .await?
        .into_inner();
    Ok(Json(r.failures.into_iter().map(Into::into).collect()))
}

#[derive(Deserialize, ToSchema, Default)]
pub struct FreezeDataset {
    #[serde(default)]
    pub requested_by: String,
    /// `file` (vacío) o `fn`: una función por ejemplo (Patch Student).
    #[serde(default)]
    pub format: String,
}

/// Congela los ejemplos aprobados en un dataset nuevo.
#[utoipa::path(post, path = "/api/distill/datasets", tag = TAG, request_body = FreezeDataset,
    responses((status = 200, body = DistillDataset)))]
pub async fn freeze_dataset(
    State(s): State<AppState>,
    Json(b): Json<FreezeDataset>,
) -> ApiResult<Json<DistillDataset>> {
    let d = s
        .distill
        .clone()
        .freeze_dataset(pb::FreezeDatasetRequest {
            requested_by: b.requested_by,
            format: b.format,
        })
        .await?
        .into_inner();
    Ok(Json(d.into()))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateVersion {
    /// Vacío = el último dataset.
    #[serde(default)]
    pub dataset_id: String,
    /// Vacío = el de por defecto (DISTILL_BASE_MODEL).
    #[serde(default)]
    pub base_model: String,
    /// false: probar el modelo base sin entrenar (el Checker).
    pub train: bool,
    /// Vacío = los de por defecto.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub hyperparams: Option<Value>,
    #[serde(default)]
    pub seed: i64,
    #[serde(default)]
    pub requested_by: String,
}

/// Versión nueva: entrena un adaptador o prueba un modelo base.
#[utoipa::path(post, path = "/api/distill/versions", tag = TAG, request_body = CreateVersion,
    responses((status = 200, body = DistillVersion), (status = 409, body = ErrorBody)))]
pub async fn create_version(
    State(s): State<AppState>,
    Json(b): Json<CreateVersion>,
) -> ApiResult<Json<DistillVersion>> {
    let m = s
        .distill
        .clone()
        .create_model_version(pb::CreateModelVersionRequest {
            dataset_id: b.dataset_id,
            base_model: b.base_model,
            train: b.train,
            hyperparams: b.hyperparams.map(|h| h.to_string()).unwrap_or_default(),
            seed: b.seed,
            requested_by: b.requested_by,
        })
        .await?
        .into_inner();
    Ok(Json(m.into()))
}

/// Activa una versión evaluada (o vuelve a una anterior).
#[utoipa::path(post, path = "/api/distill/versions/{id}/activate", tag = TAG,
    responses((status = 200, body = DistillVersion), (status = 409, body = ErrorBody)))]
pub async fn activate_version(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<DistillVersion>> {
    let m = s
        .distill
        .clone()
        .activate_model_version(pb::ModelVersionRequest {
            id,
            requested_by: String::new(),
        })
        .await?
        .into_inner();
    Ok(Json(m.into()))
}

/// Retira una versión. Si era la activa, el Student deja de programar.
#[utoipa::path(post, path = "/api/distill/versions/{id}/retire", tag = TAG,
    responses((status = 200, body = DistillVersion)))]
pub async fn retire_version(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<DistillVersion>> {
    let m = s
        .distill
        .clone()
        .retire_model_version(pb::ModelVersionRequest {
            id,
            requested_by: String::new(),
        })
        .await?
        .into_inner();
    Ok(Json(m.into()))
}

#[derive(Serialize, ToSchema)]
pub struct BackfillStarted {
    /// Tareas integradas que se van a mirar.
    pub tasks: i32,
}

/// Guarda como ejemplos las tareas ya integradas del proyecto (en segundo
/// plano; necesita el permiso distill.collect).
#[utoipa::path(post, path = "/api/projects/{project_id}/distill/backfill", tag = TAG,
    responses((status = 200, body = BackfillStarted), (status = 409, body = ErrorBody)))]
pub async fn backfill(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<BackfillStarted>> {
    let r = s
        .code
        .clone()
        .backfill_examples(cd::BackfillExamplesRequest { project_id })
        .await?
        .into_inner();
    Ok(Json(BackfillStarted { tasks: r.tasks }))
}

#[derive(Deserialize, ToSchema)]
pub struct ClaimJob {
    /// train, serve (los del entrenador).
    pub kinds: Vec<String>,
    #[serde(default)]
    pub worker: String,
}

#[derive(Serialize, ToSchema)]
pub struct ClaimedJob {
    pub job: Option<DistillJob>,
}

/// El entrenador pide su siguiente trabajo (`train` o `serve`).
#[utoipa::path(post, path = "/api/distill/jobs/claim", tag = TAG, request_body = ClaimJob,
    responses((status = 200, body = ClaimedJob)))]
pub async fn claim_job(
    State(s): State<AppState>,
    Json(b): Json<ClaimJob>,
) -> ApiResult<Json<ClaimedJob>> {
    // La evaluación la hace myfactory-code; el entrenador no la puede pedir.
    if b.kinds
        .iter()
        .any(|k| !matches!(k.as_str(), "train" | "serve"))
    {
        return Err(ApiError::bad_request(
            "el entrenador solo pide trabajos train y serve",
        ));
    }
    let r = s
        .distill
        .clone()
        .claim_job(pb::ClaimJobRequest {
            kinds: b.kinds,
            worker: b.worker,
        })
        .await?
        .into_inner();
    Ok(Json(ClaimedJob {
        job: r.job.map(Into::into),
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct FinishJob {
    pub ok: bool,
    #[serde(default)]
    pub error: String,
    /// `train`: `{mlx_version, metrics, benchmark: [{example_id, output,
    /// latency_ms}]}`.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub result: Value,
}

/// El entrenador termina un trabajo.
#[utoipa::path(post, path = "/api/distill/jobs/{id}/finish", tag = TAG, request_body = FinishJob,
    responses((status = 200, body = DistillJob), (status = 409, body = ErrorBody)))]
pub async fn finish_job(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(b): Json<FinishJob>,
) -> ApiResult<Json<DistillJob>> {
    let j = s
        .distill
        .clone()
        .finish_job(pb::FinishJobRequest {
            id,
            ok: b.ok,
            error: b.error,
            result: if b.result.is_null() {
                String::new()
            } else {
                b.result.to_string()
            },
        })
        .await?
        .into_inner();
    Ok(Json(DistillJob::short(j)))
}

#[derive(Deserialize, ToSchema)]
pub struct TeacherRequest {
    /// Carpeta del módulo (service o api con reglas aprobadas).
    pub module: String,
    /// Operaciones como mucho (0 = 5).
    #[serde(default)]
    pub limit: i32,
}

/// Más ejemplos: Claude programa operaciones del módulo en un worktree que
/// no se integra. Gasta cuota de la suscripción.
#[utoipa::path(post, path = "/api/projects/{project_id}/distill/teacher", tag = TAG,
    request_body = TeacherRequest,
    responses((status = 200, body = DistillJob), (status = 400, body = ErrorBody)))]
pub async fn request_teacher(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(b): Json<TeacherRequest>,
) -> ApiResult<Json<DistillJob>> {
    let j = s
        .distill
        .clone()
        .request_teacher_examples(pb::RequestTeacherExamplesRequest {
            project_id,
            module: b.module,
            limit: b.limit,
            requested_by: "web".into(),
        })
        .await?
        .into_inner();
    Ok(Json(DistillJob::short(j)))
}
