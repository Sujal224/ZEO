//! Structured HTTP error vocabulary aligned with `Agent.md` Section 6.
//!
//! Raw provider responses, SQL strings, internal filesystem paths, and stack
//! traces are never emitted in client-facing error payloads.

use axum::Json;
use axum::response::{IntoResponse, Response};
use http::StatusCode;
use serde::Serialize;
use thiserror::Error;
use zeo_security::RequestId;

/// Stable machine-readable error codes matching `Agent.md` Section 6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidRequest,
    NotFound,
    PayloadTooLarge,
    DeadlineExceeded,
    DependencyUnavailable,
    InternalError,
}

/// Wire body inside `{ "error": ... }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub retryable: bool,
    pub request_id: String,
}

/// Canonical JSON error envelope returned by all non-streaming API error responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

/// Application-layer error converted into a redacted HTTP JSON response.
#[derive(Debug, Error)]
pub enum AppError {
    #[error("invalid request")]
    InvalidRequest { request_id: RequestId },

    #[error("resource not found")]
    NotFound { request_id: RequestId },

    #[error("request payload too large")]
    PayloadTooLarge { request_id: RequestId },

    #[error("request deadline exceeded")]
    DeadlineExceeded { request_id: RequestId },

    #[error("required dependency unavailable")]
    DependencyUnavailable { request_id: RequestId },

    #[error("internal server error")]
    Internal {
        request_id: RequestId,
        reason: String,
    },
}

impl AppError {
    /// HTTP status code associated with this error variant.
    #[must_use]
    pub const fn status_code(&self) -> StatusCode {
        match self {
            Self::InvalidRequest { .. } => StatusCode::BAD_REQUEST,
            Self::NotFound { .. } => StatusCode::NOT_FOUND,
            Self::PayloadTooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::DeadlineExceeded { .. } => StatusCode::GATEWAY_TIMEOUT,
            Self::DependencyUnavailable { .. } => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal { .. } => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Stable machine-readable code emitted in JSON.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::InvalidRequest { .. } => ErrorCode::InvalidRequest,
            Self::NotFound { .. } => ErrorCode::NotFound,
            Self::PayloadTooLarge { .. } => ErrorCode::PayloadTooLarge,
            Self::DeadlineExceeded { .. } => ErrorCode::DeadlineExceeded,
            Self::DependencyUnavailable { .. } => ErrorCode::DependencyUnavailable,
            Self::Internal { .. } => ErrorCode::InternalError,
        }
    }

    /// Whether the caller may safely retry the exact request later.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::DeadlineExceeded { .. } | Self::DependencyUnavailable { .. }
        )
    }

    /// Correlation ID carried on this error.
    #[must_use]
    pub fn request_id(&self) -> &RequestId {
        match self {
            Self::InvalidRequest { request_id }
            | Self::NotFound { request_id }
            | Self::PayloadTooLarge { request_id }
            | Self::DeadlineExceeded { request_id }
            | Self::DependencyUnavailable { request_id }
            | Self::Internal { request_id, .. } => request_id,
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if let Self::Internal {
            ref request_id,
            ref reason,
        } = self
        {
            tracing::error!(request_id = %request_id, reason = %reason, "internal request error");
        }

        json_error_response(
            self.status_code(),
            self.code(),
            self.is_retryable(),
            self.request_id(),
        )
    }
}

/// Build a canonical JSON error response with the given status, code, and request ID.
#[must_use]
pub fn json_error_response(
    status: StatusCode,
    code: ErrorCode,
    retryable: bool,
    request_id: &RequestId,
) -> Response {
    let envelope = ErrorEnvelope {
        error: ErrorBody {
            code,
            retryable,
            request_id: request_id.to_string(),
        },
    };
    (status, Json(envelope)).into_response()
}
