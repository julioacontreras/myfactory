//! Implementación del servicio gRPC `DistillService`.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use myfactory_proto::distill::v1::{self as pb, distill_service_server::DistillService};
use serde_json::{Value, json};
use tonic::{Request, Response, Status};
use uuid::Uuid;

use crate::promote::{self, Case};
use crate::store::{
    DatasetRow, ExampleFilter, ExampleRow, FailureRow, JobRow, ModelRow, NewExample,
};
use crate::{Ctx, secrets, split, tracker};

pub struct Distill {
    pub ctx: Arc<Ctx>,
}

fn ts(t: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: t.timestamp(),
        nanos: t.timestamp_subsec_nanos() as i32,
    }
}

fn db(e: sqlx::Error) -> Status {
    tracing::error!(error = %e, "error de Postgres");
    Status::internal("error de base de datos")
}

fn uuid(v: &str, field: &str) -> Result<Uuid, Status> {
    Uuid::parse_str(v)
        .map_err(|_| Status::invalid_argument(format!("{field} no es un UUID válido")))
}

fn opt_uuid(v: &str, field: &str) -> Result<Option<Uuid>, Status> {
    if v.is_empty() {
        Ok(None)
    } else {
        uuid(v, field).map(Some)
    }
}

fn origin_db(o: i32) -> Option<&'static str> {
    match pb::Origin::try_from(o).ok()? {
        pb::Origin::Teacher => Some("teacher"),
        pb::Origin::Student => Some("student"),
        pb::Origin::TeacherCorrection => Some("teacher_correction"),
        pb::Origin::Unspecified => None,
    }
}

fn origin_pb(o: &str) -> pb::Origin {
    match o {
        "teacher" => pb::Origin::Teacher,
        "student" => pb::Origin::Student,
        "teacher_correction" => pb::Origin::TeacherCorrection,
        _ => pb::Origin::Unspecified,
    }
}

fn status_db(s: i32) -> Option<&'static str> {
    match pb::ExampleStatus::try_from(s).ok()? {
        pb::ExampleStatus::Candidate => Some("candidate"),
        pb::ExampleStatus::Approved => Some("approved"),
        pb::ExampleStatus::Quarantined => Some("quarantined"),
        pb::ExampleStatus::Rejected => Some("rejected"),
        pb::ExampleStatus::Unspecified => None,
    }
}

fn status_pb(s: &str) -> pb::ExampleStatus {
    match s {
        "candidate" => pb::ExampleStatus::Candidate,
        "approved" => pb::ExampleStatus::Approved,
        "quarantined" => pb::ExampleStatus::Quarantined,
        "rejected" => pb::ExampleStatus::Rejected,
        _ => pb::ExampleStatus::Unspecified,
    }
}

fn split_db(s: i32) -> Option<&'static str> {
    match pb::Split::try_from(s).ok()? {
        pb::Split::Train => Some("train"),
        pb::Split::Valid => Some("valid"),
        pb::Split::Benchmark => Some("benchmark"),
        pb::Split::Unspecified => None,
    }
}

fn split_pb(s: &str) -> pb::Split {
    match s {
        "train" => pb::Split::Train,
        "valid" => pb::Split::Valid,
        "benchmark" => pb::Split::Benchmark,
        _ => pb::Split::Unspecified,
    }
}

fn model_status_pb(s: &str) -> pb::ModelStatus {
    match s {
        "training" => pb::ModelStatus::Training,
        "evaluating" => pb::ModelStatus::Evaluating,
        "evaluated" => pb::ModelStatus::Evaluated,
        "active" => pb::ModelStatus::Active,
        "retired" => pb::ModelStatus::Retired,
        "failed" => pb::ModelStatus::Failed,
        _ => pb::ModelStatus::Unspecified,
    }
}

pub fn example_pb(e: ExampleRow, duplicate: bool) -> pb::Example {
    pb::Example {
        id: e.id.to_string(),
        project_id: e.project_id.to_string(),
        module: e.module,
        module_kind: e.module_kind,
        operation: e.operation,
        task_id: e.task_id,
        base_commit: e.base_commit,
        commit: e.commit,
        origin: origin_pb(&e.origin) as i32,
        status: status_pb(&e.status) as i32,
        status_reason: e.status_reason,
        split: split_pb(&e.split) as i32,
        system: e.system,
        input: e.input,
        output: e.output,
        model: e.model,
        cycles: e.cycles,
        checks: e.checks,
        review: e.review,
        content_hash: e.content_hash,
        created_at: Some(ts(e.created_at)),
        duplicate,
    }
}

fn failure_pb(f: FailureRow) -> pb::Failure {
    pb::Failure {
        id: f.id.to_string(),
        project_id: f.project_id.to_string(),
        module: f.module,
        operation: f.operation,
        task_id: f.task_id,
        base_commit: f.base_commit,
        model_version_id: f
            .model_version_id
            .map(|i| i.to_string())
            .unwrap_or_default(),
        input: f.input,
        output: f.output,
        errors: f.errors,
        corrected_by: f.corrected_by.map(|i| i.to_string()).unwrap_or_default(),
        created_at: Some(ts(f.created_at)),
    }
}

fn dataset_pb(d: DatasetRow) -> pb::Dataset {
    pb::Dataset {
        id: d.id.to_string(),
        version: d.version(),
        train: d.train,
        valid: d.valid,
        benchmark: d.benchmark,
        hash: d.hash.clone(),
        projects: d.projects.iter().map(Uuid::to_string).collect(),
        path: format!("datasets/{}", d.version()),
        created_at: Some(ts(d.created_at)),
        format: d.format,
    }
}

pub fn model_pb(m: ModelRow) -> pb::ModelVersion {
    // Los casos uno a uno no salen en la API: solo el resumen.
    let mut metrics = m.metrics.clone();
    if let Some(b) = metrics.get_mut("benchmark").and_then(Value::as_object_mut) {
        b.remove("by_case");
    }
    pb::ModelVersion {
        id: m.id.to_string(),
        version: m.version(),
        dataset_id: m.dataset_id.to_string(),
        dataset_version: format!("d{:04}", m.dataset_seq),
        dataset_format: m.dataset_format,
        base_model: m.base_model,
        trained: m.trained,
        hyperparams: m.hyperparams.to_string(),
        seed: m.seed,
        adapter_path: m.adapter_path,
        mlx_version: m.mlx_version,
        status: model_status_pb(&m.status) as i32,
        error: m.error,
        metrics: metrics.to_string(),
        created_at: Some(ts(m.created_at)),
        activated_at: m.activated_at.map(ts),
    }
}

fn job_pb(j: JobRow) -> pb::Job {
    pb::Job {
        id: j.id.to_string(),
        kind: j.kind,
        status: j.status,
        model_version_id: j
            .model_version_id
            .map(|i| i.to_string())
            .unwrap_or_default(),
        payload: j.payload.to_string(),
        result: j.result.to_string(),
        error: j.error,
        worker: j.worker,
        created_at: Some(ts(j.created_at)),
        finished_at: j.finished_at.map(ts),
    }
}

/// Lo que se manda al entrenador para servir una versión.
pub fn serve_payload(m: &ModelRow) -> Value {
    json!({
        "version": m.version(),
        "base_model": m.base_model,
        "adapter_path": m.adapter_path,
    })
}

impl Distill {
    /// Valida un ejemplo, le pone estado (filtro de secretos) y reparto.
    pub fn new_example(req: &pb::RecordExampleRequest) -> Result<NewExample, Status> {
        let project_id = uuid(&req.project_id, "project_id")?;
        for (v, f) in [
            (&req.module, "module"),
            (&req.operation, "operation"),
            (&req.input, "input"),
            (&req.output, "output"),
        ] {
            if v.trim().is_empty() {
                return Err(Status::invalid_argument(format!("{f} es obligatorio")));
            }
        }
        let origin =
            origin_db(req.origin).ok_or_else(|| Status::invalid_argument("origin no válido"))?;
        let content_hash = split::content_hash(&req.system, &req.input, &req.output);
        let (status, reason) =
            match secrets::find(&format!("{}\n{}\n{}", req.system, req.input, req.output)) {
                Some(why) => ("quarantined", why),
                None => ("approved", String::new()),
            };
        Ok(NewExample {
            project_id,
            module: req.module.clone(),
            module_kind: req.module_kind.clone(),
            operation: req.operation.clone(),
            task_id: req.task_id.clone(),
            base_commit: req.base_commit.clone(),
            commit: req.commit.clone(),
            origin: origin.to_owned(),
            status: status.to_owned(),
            status_reason: reason,
            split: split::assign(&req.project_id, &req.module, &req.operation, &content_hash)
                .to_owned(),
            system: req.system.clone(),
            input: req.input.clone(),
            output: req.output.clone(),
            model: req.model.clone(),
            cycles: req.cycles,
            checks: req.checks.clone(),
            review: req.review.clone(),
            content_hash,
        })
    }

    /// Un `train` terminado: guarda sus métricas y encola la evaluación con
    /// las salidas del benchmark.
    async fn finish_train(&self, model: &ModelRow, result: &Value) -> Result<(), Status> {
        let store = &self.ctx.store;
        if let Some(v) = result["mlx_version"].as_str() {
            store.set_mlx_version(model.id, v).await.map_err(db)?;
        }
        store
            .merge_metrics(model.id, &json!({"train": result["metrics"].clone()}))
            .await
            .map_err(db)?;
        let outputs = result["benchmark"].as_array().cloned().unwrap_or_default();
        let mut cases = Vec::new();
        for o in outputs {
            // Con `fn`, el caso es `<example_id>#<función>`.
            let case_id = o["example_id"].as_str().unwrap_or("");
            let (example, target) = case_id.split_once('#').unwrap_or((case_id, ""));
            let Ok(id) = Uuid::parse_str(example) else {
                continue;
            };
            let Some(e) = store.get_example(id).await.map_err(db)? else {
                continue;
            };
            cases.push(json!({
                "example_id": case_id,
                "target": target,
                "project_id": e.project_id,
                "module": e.module,
                "module_kind": e.module_kind,
                "operation": e.operation,
                "base_commit": e.base_commit,
                "task_id": e.task_id,
                "output": o["output"],
                "latency_ms": o["latency_ms"],
            }));
        }
        if cases.is_empty() {
            store
                .merge_metrics(model.id, &json!({"benchmark": promote::summary(&[])}))
                .await
                .map_err(db)?;
            store
                .set_model_status(model.id, "evaluated", "")
                .await
                .map_err(db)?;
            return Ok(());
        }
        store
            .set_model_status(model.id, "evaluating", "")
            .await
            .map_err(db)?;
        store
            .enqueue(
                "evaluate",
                Some(model.id),
                &json!({"model_version_id": model.id, "version": model.version(), "cases": cases}),
            )
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Una evaluación terminada: el resumen del benchmark y, si toca, la
    /// promoción automática.
    async fn finish_evaluate(
        &self,
        model: &ModelRow,
        job: &JobRow,
        result: &Value,
    ) -> Result<(), Status> {
        let store = &self.ctx.store;
        // La latencia la midió el entrenador al generar.
        let latency: std::collections::HashMap<String, u64> = job.payload["cases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                Some((
                    c["example_id"].as_str()?.to_owned(),
                    c["latency_ms"].as_u64().unwrap_or(0),
                ))
            })
            .collect();
        let cases: Vec<Case> = result["cases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| serde_json::from_value::<Case>(c.clone()).ok())
            .map(|mut c| {
                if c.latency_ms == 0 {
                    c.latency_ms = latency.get(&c.example_id).copied().unwrap_or(0);
                }
                c
            })
            .collect();
        let summary = promote::summary(&cases);
        store
            .merge_metrics(model.id, &json!({"benchmark": summary}))
            .await
            .map_err(db)?;
        store
            .set_model_status(model.id, "evaluated", "")
            .await
            .map_err(db)?;
        tracker::record(
            &self.ctx,
            "distill.evaluated",
            true,
            format!(
                "Versión {} evaluada: {} de {} casos pasan",
                model.version(),
                summary["passed"],
                summary["cases"]
            ),
        )
        .await;
        if self.ctx.config.auto_promote {
            let fresh = store.get_model(model.id).await.map_err(db)?;
            let active = store.active_model().await.map_err(db)?;
            if let Some(fresh) = fresh
                && promote::improves(&fresh.metrics, active.as_ref().map(|a| &a.metrics))
            {
                self.activate(&fresh, "promoción automática").await?;
            }
        }
        Ok(())
    }

    pub async fn activate(&self, m: &ModelRow, who: &str) -> Result<(), Status> {
        self.ctx
            .store
            .activate(m.id, &serve_payload(m))
            .await
            .map_err(db)?;
        tracker::record(
            &self.ctx,
            "distill.activate",
            true,
            format!("Versión {} activa ({who})", m.version()),
        )
        .await;
        Ok(())
    }
}

#[tonic::async_trait]
impl DistillService for Distill {
    async fn record_example(
        &self,
        request: Request<pb::RecordExampleRequest>,
    ) -> Result<Response<pb::Example>, Status> {
        let req = request.into_inner();
        let new = Self::new_example(&req)?;
        let (row, duplicate) = self.ctx.store.insert_example(&new).await.map_err(db)?;
        let corrects: Vec<Uuid> = req
            .corrects_failure_ids
            .iter()
            .filter_map(|i| Uuid::parse_str(i).ok())
            .collect();
        if !corrects.is_empty() {
            self.ctx
                .store
                .link_failures(&corrects, row.id)
                .await
                .map_err(db)?;
        }
        if !duplicate {
            tracker::record_project(
                &self.ctx,
                &req.project_id,
                &req.task_id,
                "distill.example",
                true,
                format!(
                    "Ejemplo {} de {}/{} ({}, {})",
                    row.origin, row.module, row.operation, row.status, row.split
                ),
            )
            .await;
        }
        Ok(Response::new(example_pb(row, duplicate)))
    }

    async fn record_failure(
        &self,
        request: Request<pb::RecordFailureRequest>,
    ) -> Result<Response<pb::Failure>, Status> {
        let r = request.into_inner();
        let row = FailureRow {
            id: Uuid::now_v7(),
            project_id: uuid(&r.project_id, "project_id")?,
            module: r.module,
            operation: r.operation,
            task_id: r.task_id,
            base_commit: r.base_commit,
            model_version_id: opt_uuid(&r.model_version_id, "model_version_id")?,
            input: r.input,
            output: r.output,
            errors: r.errors,
            corrected_by: None,
            created_at: Utc::now(),
        };
        let row = self.ctx.store.insert_failure(&row).await.map_err(db)?;
        Ok(Response::new(failure_pb(row)))
    }

    async fn list_examples(
        &self,
        request: Request<pb::ListExamplesRequest>,
    ) -> Result<Response<pb::ListExamplesResponse>, Status> {
        let r = request.into_inner();
        let filter = ExampleFilter {
            project_id: opt_uuid(&r.project_id, "project_id")?,
            status: status_db(r.status).map(String::from),
            split: split_db(r.split).map(String::from),
        };
        let limit = if r.limit <= 0 { 100 } else { r.limit.min(1000) };
        let (rows, total) = self
            .ctx
            .store
            .list_examples(&filter, limit.into(), r.offset.max(0).into(), r.with_text)
            .await
            .map_err(db)?;
        Ok(Response::new(pb::ListExamplesResponse {
            examples: rows.into_iter().map(|e| example_pb(e, false)).collect(),
            total,
        }))
    }

    async fn get_example(
        &self,
        request: Request<pb::GetExampleRequest>,
    ) -> Result<Response<pb::Example>, Status> {
        let id = uuid(&request.into_inner().id, "id")?;
        let row = self
            .ctx
            .store
            .get_example(id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("el ejemplo no existe"))?;
        Ok(Response::new(example_pb(row, false)))
    }

    async fn set_example_status(
        &self,
        request: Request<pb::SetExampleStatusRequest>,
    ) -> Result<Response<pb::Example>, Status> {
        let r = request.into_inner();
        let id = uuid(&r.id, "id")?;
        let status =
            status_db(r.status).ok_or_else(|| Status::invalid_argument("status no válido"))?;
        let row = self
            .ctx
            .store
            .set_example_status(id, status, &r.reason)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("el ejemplo no existe"))?;
        Ok(Response::new(example_pb(row, false)))
    }

    async fn list_failures(
        &self,
        request: Request<pb::ListFailuresRequest>,
    ) -> Result<Response<pb::ListFailuresResponse>, Status> {
        let r = request.into_inner();
        let limit = if r.limit <= 0 { 100 } else { r.limit.min(1000) };
        let rows = self
            .ctx
            .store
            .list_failures(opt_uuid(&r.project_id, "project_id")?, limit.into())
            .await
            .map_err(db)?;
        Ok(Response::new(pb::ListFailuresResponse {
            failures: rows.into_iter().map(failure_pb).collect(),
        }))
    }

    async fn get_overview(
        &self,
        _request: Request<pb::GetOverviewRequest>,
    ) -> Result<Response<pb::Overview>, Status> {
        let s = &self.ctx.store;
        let counts = |v: Vec<(String, i64)>| {
            v.into_iter()
                .map(|(key, count)| pb::Count { key, count })
                .collect()
        };
        Ok(Response::new(pb::Overview {
            by_status: counts(s.counts("status").await.map_err(db)?),
            by_split: counts(s.counts("split").await.map_err(db)?),
            by_origin: counts(s.counts("origin").await.map_err(db)?),
            failures: s.failures_count().await.map_err(db)?,
            active: s.active_model().await.map_err(db)?.map(model_pb),
            datasets: s
                .list_datasets(10)
                .await
                .map_err(db)?
                .into_iter()
                .map(dataset_pb)
                .collect(),
            versions: s
                .list_models(30)
                .await
                .map_err(db)?
                .into_iter()
                .map(model_pb)
                .collect(),
            jobs: s
                .list_jobs(20)
                .await
                .map_err(db)?
                .into_iter()
                .map(job_pb)
                .collect(),
            approved_since_last_dataset: s.approved_since_last_dataset().await.map_err(db)?,
        }))
    }

    async fn freeze_dataset(
        &self,
        request: Request<pb::FreezeDatasetRequest>,
    ) -> Result<Response<pb::Dataset>, Status> {
        let r = request.into_inner();
        let d = crate::freeze(&self.ctx, &r.requested_by, &r.format).await?;
        Ok(Response::new(dataset_pb(d)))
    }

    async fn create_model_version(
        &self,
        request: Request<pb::CreateModelVersionRequest>,
    ) -> Result<Response<pb::ModelVersion>, Status> {
        let r = request.into_inner();
        let dataset = self
            .ctx
            .store
            .get_dataset(opt_uuid(&r.dataset_id, "dataset_id")?)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::failed_precondition("no hay ningún dataset: congela uno"))?;
        if r.train && dataset.train == 0 {
            return Err(Status::failed_precondition(format!(
                "el dataset {} no tiene ejemplos de entrenamiento",
                dataset.version()
            )));
        }
        let hyperparams: Value = if r.hyperparams.trim().is_empty() {
            self.ctx.config.hyperparams.clone()
        } else {
            serde_json::from_str(&r.hyperparams)
                .map_err(|e| Status::invalid_argument(format!("hyperparams no es JSON: {e}")))?
        };
        let base = if r.base_model.trim().is_empty() {
            self.ctx.config.base_model.clone()
        } else {
            r.base_model.trim().to_owned()
        };
        let m = crate::start_version(
            &self.ctx,
            &dataset,
            &base,
            r.train,
            &hyperparams,
            r.seed,
            &r.requested_by,
        )
        .await?;
        Ok(Response::new(model_pb(m)))
    }

    async fn activate_model_version(
        &self,
        request: Request<pb::ModelVersionRequest>,
    ) -> Result<Response<pb::ModelVersion>, Status> {
        let r = request.into_inner();
        let id = uuid(&r.id, "id")?;
        let m = self
            .ctx
            .store
            .get_model(id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("la versión no existe"))?;
        if !matches!(m.status.as_str(), "evaluated" | "retired") {
            return Err(Status::failed_precondition(format!(
                "solo se activa una versión evaluada; {} está {}",
                m.version(),
                m.status
            )));
        }
        let who = if r.requested_by.is_empty() {
            "a mano".to_owned()
        } else {
            r.requested_by
        };
        self.activate(&m, &who).await?;
        let m = self
            .ctx
            .store
            .get_model(id)
            .await
            .map_err(db)?
            .expect("existe");
        Ok(Response::new(model_pb(m)))
    }

    async fn retire_model_version(
        &self,
        request: Request<pb::ModelVersionRequest>,
    ) -> Result<Response<pb::ModelVersion>, Status> {
        let id = uuid(&request.into_inner().id, "id")?;
        let m = self
            .ctx
            .store
            .get_model(id)
            .await
            .map_err(db)?
            .ok_or_else(|| Status::not_found("la versión no existe"))?;
        if m.status == "active" {
            // Sin versión activa el Student deja de programar.
            self.ctx
                .store
                .enqueue(
                    "serve",
                    None,
                    &json!({"version": "", "base_model": "", "adapter_path": ""}),
                )
                .await
                .map_err(db)?;
        }
        self.ctx
            .store
            .set_model_status(id, "retired", "")
            .await
            .map_err(db)?;
        let m = self
            .ctx
            .store
            .get_model(id)
            .await
            .map_err(db)?
            .expect("existe");
        Ok(Response::new(model_pb(m)))
    }

    async fn get_active_model(
        &self,
        _request: Request<pb::GetActiveModelRequest>,
    ) -> Result<Response<pb::ActiveModel>, Status> {
        let m = self.ctx.store.active_model().await.map_err(db)?;
        Ok(Response::new(pb::ActiveModel {
            active: m.is_some(),
            version: m.map(model_pb),
        }))
    }

    async fn request_teacher_examples(
        &self,
        request: Request<pb::RequestTeacherExamplesRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        let r = request.into_inner();
        uuid(&r.project_id, "project_id")?;
        if r.module.trim().is_empty() {
            return Err(Status::invalid_argument("module es obligatorio"));
        }
        let limit = if r.limit <= 0 { 5 } else { r.limit.min(50) };
        let id = self
            .ctx
            .store
            .enqueue(
                "teacher",
                None,
                &json!({"project_id": r.project_id, "module": r.module.trim(), "limit": limit,
                        "requested_by": r.requested_by}),
            )
            .await
            .map_err(db)?;
        tracker::record_project(
            &self.ctx,
            &r.project_id,
            "",
            "distill.teacher",
            true,
            format!(
                "Encolado: Claude programa hasta {limit} operaciones de {} para tener ejemplos",
                r.module.trim()
            ),
        )
        .await;
        let job = self
            .ctx
            .store
            .list_jobs(50)
            .await
            .map_err(db)?
            .into_iter()
            .find(|j| j.id == id)
            .ok_or_else(|| Status::internal("el trabajo no aparece"))?;
        Ok(Response::new(job_pb(job)))
    }

    async fn claim_job(
        &self,
        request: Request<pb::ClaimJobRequest>,
    ) -> Result<Response<pb::ClaimJobResponse>, Status> {
        let r = request.into_inner();
        if r.kinds.is_empty() {
            return Err(Status::invalid_argument("kinds es obligatorio"));
        }
        let job = self
            .ctx
            .store
            .claim_job(&r.kinds, &r.worker)
            .await
            .map_err(db)?;
        Ok(Response::new(pb::ClaimJobResponse {
            job: job.map(job_pb),
        }))
    }

    async fn finish_job(
        &self,
        request: Request<pb::FinishJobRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        let r = request.into_inner();
        let id = uuid(&r.id, "id")?;
        let result: Value = if r.result.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&r.result)
                .map_err(|e| Status::invalid_argument(format!("result no es JSON: {e}")))?
        };
        let job = self
            .ctx
            .store
            .finish_job(id, r.ok, &r.error, &result)
            .await
            .map_err(db)?
            .ok_or_else(|| {
                Status::failed_precondition("el trabajo no existe o no está en marcha")
            })?;
        let model = match job.model_version_id {
            Some(m) => self.ctx.store.get_model(m).await.map_err(db)?,
            None => None,
        };
        match (job.kind.as_str(), model) {
            (_, Some(m)) if !r.ok && job.kind != "serve" => {
                self.ctx
                    .store
                    .set_model_status(m.id, "failed", &r.error)
                    .await
                    .map_err(db)?;
                tracker::record(
                    &self.ctx,
                    &format!("distill.{}", job.kind),
                    false,
                    format!("Versión {}: {} falló: {}", m.version(), job.kind, r.error),
                )
                .await;
            }
            ("train", Some(m)) => self.finish_train(&m, &result).await?,
            ("evaluate", Some(m)) => self.finish_evaluate(&m, &job, &result).await?,
            ("teacher", _) => {
                tracker::record_project(
                    &self.ctx,
                    job.payload["project_id"].as_str().unwrap_or(""),
                    "",
                    "distill.teacher",
                    r.ok,
                    if r.ok {
                        format!(
                            "Ejemplos del Teacher en {}: {} de {} operaciones pasaron todo",
                            job.payload["module"].as_str().unwrap_or(""),
                            result["saved"],
                            result["tried"]
                        )
                    } else {
                        format!("Ejemplos del Teacher: falló: {}", r.error)
                    },
                )
                .await;
            }
            ("serve", m) => {
                tracker::record(
                    &self.ctx,
                    "distill.serve",
                    r.ok,
                    match (&m, r.ok) {
                        (Some(m), true) => format!("El Student sirve la versión {}", m.version()),
                        (None, true) => "El Student está parado: no hay versión activa".to_owned(),
                        (_, false) => format!("No se pudo servir la versión: {}", r.error),
                    },
                )
                .await;
            }
            _ => {}
        }
        Ok(Response::new(job_pb(job)))
    }
}
