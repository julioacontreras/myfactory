//! Errores de la API: los de gRPC se traducen a HTTP con `{detail, code}`.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tonic::Code;
use utoipa::ToSchema;

/// Cuerpo de los errores.
#[derive(Serialize, ToSchema)]
pub struct ErrorBody {
    pub detail: String,
    pub code: String,
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub detail: String,
    pub code: String,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            code: status
                .canonical_reason()
                .unwrap_or("ERROR")
                .to_uppercase()
                .replace(' ', "_"),
            detail: detail.into(),
        }
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }
}

impl From<tonic::Status> for ApiError {
    fn from(s: tonic::Status) -> Self {
        let status = match s.code() {
            Code::InvalidArgument => StatusCode::BAD_REQUEST,
            Code::NotFound => StatusCode::NOT_FOUND,
            Code::AlreadyExists | Code::FailedPrecondition => StatusCode::CONFLICT,
            Code::ResourceExhausted => StatusCode::PAYLOAD_TOO_LARGE,
            Code::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            Code::DeadlineExceeded => StatusCode::GATEWAY_TIMEOUT,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        // Los mensajes de los servicios ya están pensados para el usuario,
        // salvo los errores internos o de conexión, que no se exponen.
        let service_message = !s.message().is_empty()
            && !matches!(s.code(), Code::Internal | Code::Unknown | Code::Unavailable)
            || s.message().contains("auditoría");
        let detail = if service_message {
            s.message().to_owned()
        } else {
            tracing::error!(code = ?s.code(), message = s.message(), "error gRPC");
            "servicio interno no disponible".to_owned()
        };
        Self {
            status,
            detail,
            code: format!("{:?}", s.code()).to_uppercase(),
        }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!(error = format!("{e:#}"), "error interno");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "error interno")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                detail: self.detail,
                code: self.code,
            }),
        )
            .into_response()
    }
}
