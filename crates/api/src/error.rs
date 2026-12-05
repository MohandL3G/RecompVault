//! Unified HTTP error mapping for `recompvault-api`.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use recompvault_core::models::ApiErrorResponse;
use recompvault_core::saves::SaveError;
use thiserror::Error;

use crate::s3::S3Error;

/// API error mapped cleanly to HTTP status codes and [`ApiErrorResponse`] JSON bodies.
#[derive(Debug, Error)]
pub enum ApiError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Unauthorized(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    PayloadTooLarge(String),
    #[error("{0}")]
    ServiceUnavailable(String),
    #[error("{0}")]
    Internal(String),
}

impl ApiError {
    fn status_and_code(&self) -> (StatusCode, &'static str) {
        match self {
            Self::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            Self::Unauthorized(_) => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            Self::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            Self::PayloadTooLarge(_) => (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
            Self::ServiceUnavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "service_unavailable"),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = self.status_and_code();
        let message = match &self {
            Self::Internal(detail) => {
                tracing::error!(error = %detail, "internal server error");
                "internal server error".to_string()
            }
            other => other.to_string(),
        };
        let payload = ApiErrorResponse {
            error: message,
            code: Some(code.to_string()),
        };
        (status, Json(payload)).into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        if let sqlx::Error::Database(db_err) = &err {
            if db_err.code().as_deref() == Some("23505") {
                return Self::Conflict("resource already exists".to_string());
            }
        }
        Self::Internal(format!("database error: {err}"))
    }
}

impl From<SaveError> for ApiError {
    fn from(err: SaveError) -> Self {
        Self::BadRequest(format!("invalid save archive: {err}"))
    }
}

impl From<S3Error> for ApiError {
    fn from(err: S3Error) -> Self {
        match err {
            S3Error::NotFound(_) => Self::NotFound("save object not found in storage".to_string()),
            other => {
                tracing::error!(error = %other, "object storage error");
                Self::ServiceUnavailable(format!("object storage error: {other}"))
            }
        }
    }
}
