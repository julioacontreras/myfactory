//! Workspace: importación de zips, ficheros y rollback.

use axum::Json;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::StatusCode;
use base64::Engine;
use myfactory_proto::memory::v1::{self as mem, import_zip_chunk::Payload};
use serde::Deserialize;
use tokio_stream::wrappers::ReceiverStream;
use utoipa::{IntoParams, ToSchema};

use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::models::{FileContent, FileList, Import, Rollback, RollbackIn};
use crate::state::AppState;

const TAG: &str = "workspace";

/// Formulario de importación (multipart/form-data).
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct ImportForm {
    #[schema(format = Binary, content_media_type = "application/octet-stream")]
    file: Vec<u8>,
}

#[derive(Deserialize, IntoParams)]
pub struct ImportQuery {
    /// Nombre de la importación (minúsculas, números y guiones). Vacío = se
    /// saca del nombre del fichero. El zip queda en legacy/<nombre>.
    #[serde(default)]
    name: String,
}

/// Importa un zip en `legacy/<nombre>/`. Se reenvía a myfactory-memory en trozos según llega, sin
/// guardarlo entero en memoria; myfactory-memory lo valida.
#[utoipa::path(post, path = "/api/projects/{project_id}/import", tag = TAG, params(ImportQuery),
    request_body(content = ImportForm, content_type = "multipart/form-data"),
    responses((status = 201, body = Import), (status = 400, body = ErrorBody)))]
pub async fn import_zip(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<ImportQuery>,
    form: Multipart,
) -> ApiResult<(StatusCode, Json<Import>)> {
    let r = send_zip(
        &s,
        form,
        mem::ImportZipMetadata {
            project_id,
            import_name: q.name,
            ..Default::default()
        },
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(Import {
            commit: r.commit,
            file_count: r.file_count,
            name: r.import_name,
            path: r.path,
        }),
    ))
}

/// Envía el campo `file` del formulario a `ImportZip` de myfactory-memory, en
/// trozos según llega, con `meta` (el nombre del fichero se toma del campo).
pub async fn send_zip(
    s: &AppState,
    mut form: Multipart,
    mut meta: mem::ImportZipMetadata,
) -> ApiResult<mem::ImportZipResponse> {
    let bad = |e: axum::extract::multipart::MultipartError| ApiError::bad_request(e.body_text());
    let mut field = loop {
        match form.next_field().await.map_err(bad)? {
            Some(f) if f.name() == Some("file") => break f,
            Some(_) => continue,
            None => return Err(ApiError::bad_request("falta el campo file")),
        }
    };
    meta.file_name = field.file_name().unwrap_or_default().to_owned();
    let (tx, rx) = tokio::sync::mpsc::channel::<mem::ImportZipChunk>(8);
    tx.send(mem::ImportZipChunk {
        payload: Some(Payload::Metadata(meta)),
    })
    .await
    .map_err(|_| ApiError::from(anyhow::anyhow!("canal cerrado")))?;

    // La llamada gRPC consume los trozos mientras se leen del formulario.
    let mut client = s.workspace.clone();
    let call = tokio::spawn(async move { client.import_zip(ReceiverStream::new(rx)).await });
    let chunk = s.config.upload_chunk_bytes;
    let mut buf = Vec::with_capacity(chunk);
    let mut send_error = None;
    while let Some(bytes) = field.chunk().await.map_err(bad)? {
        buf.extend_from_slice(&bytes);
        if buf.len() >= chunk {
            let data = std::mem::replace(&mut buf, Vec::with_capacity(chunk));
            if tx
                .send(mem::ImportZipChunk {
                    payload: Some(Payload::Data(data)),
                })
                .await
                .is_err()
            {
                // myfactory-memory cortó (por ejemplo, zip demasiado grande).
                send_error = Some(());
                break;
            }
        }
    }
    if send_error.is_none() && !buf.is_empty() {
        let _ = tx
            .send(mem::ImportZipChunk {
                payload: Some(Payload::Data(buf)),
            })
            .await;
    }
    drop(tx);
    Ok(call
        .await
        .map_err(|e| ApiError::from(anyhow::anyhow!(e)))??
        .into_inner())
}

#[derive(Deserialize, IntoParams)]
pub struct FilesQuery {
    /// Commit; vacío = el actual de main.
    #[serde(default)]
    commit: String,
    /// Carpeta; vacía = raíz.
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    recursive: bool,
}

#[utoipa::path(get, path = "/api/projects/{project_id}/files", tag = TAG, params(FilesQuery),
    responses((status = 200, body = FileList), (status = 404, body = ErrorBody)))]
pub async fn list_files(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<FilesQuery>,
) -> ApiResult<Json<FileList>> {
    let r = s
        .workspace
        .clone()
        .list_files(mem::ListFilesRequest {
            project_id,
            commit: q.commit,
            prefix: q.prefix,
            recursive: q.recursive,
        })
        .await?
        .into_inner();
    Ok(Json(r.into()))
}

#[derive(Deserialize, IntoParams)]
pub struct ContentQuery {
    path: String,
    #[serde(default)]
    commit: String,
}

#[utoipa::path(get, path = "/api/projects/{project_id}/files/content", tag = TAG,
    params(ContentQuery),
    responses((status = 200, body = FileContent), (status = 404, body = ErrorBody)))]
pub async fn read_file(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Query(q): Query<ContentQuery>,
) -> ApiResult<Json<FileContent>> {
    if q.path.is_empty() {
        return Err(ApiError::bad_request("path es obligatorio"));
    }
    let r = s
        .workspace
        .clone()
        .read_files(mem::ReadFilesRequest {
            project_id,
            commit: q.commit,
            paths: vec![q.path],
        })
        .await?
        .into_inner();
    let f = r
        .files
        .into_iter()
        .next()
        .ok_or_else(|| ApiError::from(anyhow::anyhow!("respuesta sin ficheros")))?;
    let (encoding, content) = match String::from_utf8(f.content) {
        Ok(text) => ("utf-8", text),
        Err(e) => (
            "base64",
            base64::engine::general_purpose::STANDARD.encode(e.into_bytes()),
        ),
    };
    Ok(Json(FileContent {
        commit: r.commit,
        path: f.path,
        encoding: encoding.to_owned(),
        content,
        truncated: f.truncated,
    }))
}

#[utoipa::path(post, path = "/api/projects/{project_id}/rollback", tag = TAG,
    request_body = RollbackIn,
    responses((status = 200, body = Rollback), (status = 400, body = ErrorBody)))]
pub async fn rollback(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<RollbackIn>,
) -> ApiResult<Json<Rollback>> {
    let r = s
        .workspace
        .clone()
        .rollback(mem::RollbackRequest {
            project_id,
            target_commit: body.target_commit,
            reason: body.reason,
            requested_by: "usuario".into(),
        })
        .await?
        .into_inner();
    Ok(Json(Rollback {
        previous_commit: r.previous_commit,
        head_commit: r.head_commit,
    }))
}
