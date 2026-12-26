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
    AuthRequired,
    CsrfFailed,
    NotFound,
    SourceNotReady,
    KeyConflict,
    StaleRevision,
    FileTooLarge,
    UnsupportedFormat,
    PayloadTooLarge,
    InvalidProviderOutput,
    DeadlineExceeded,
    RateLimited,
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

    #[error("authentication required")]
    AuthRequired { request_id: RequestId },

    #[error("csrf or origin validation failed")]
    CsrfFailed { request_id: RequestId },

    #[error("resource not found")]
    NotFound { request_id: RequestId },

    #[error("source is not ready")]
    SourceNotReady { request_id: RequestId },

    #[error("idempotency key conflict")]
    KeyConflict { request_id: RequestId },

    #[error("stale document revision")]
    StaleRevision { request_id: RequestId },

    #[error("uploaded file exceeds size limit")]
    FileTooLarge { request_id: RequestId },

    #[error("unsupported document format")]
    UnsupportedFormat { request_id: RequestId },

    #[error("request payload too large")]
    PayloadTooLarge { request_id: RequestId },

    #[error("invalid provider output")]
    InvalidProviderOutput { request_id: RequestId },

    #[error("request deadline exceeded")]
    DeadlineExceeded { request_id: RequestId },

    #[error("too many requests")]
    RateLimited { request_id: RequestId },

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
            Self::AuthRequired { .. } => StatusCode::UNAUTHORIZED,
            Self::CsrfFailed { .. } => StatusCode::FORBIDDEN,
            Self::NotFound { .. } => StatusCode::NOT_FOUND,
            Self::SourceNotReady { .. } | Self::KeyConflict { .. } | Self::StaleRevision { .. } => {
                StatusCode::CONFLICT
            }
            Self::FileTooLarge { .. } | Self::PayloadTooLarge { .. } => {
                StatusCode::PAYLOAD_TOO_LARGE
            }
            Self::UnsupportedFormat { .. } => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::InvalidProviderOutput { .. } => StatusCode::BAD_GATEWAY,
            Self::DeadlineExceeded { .. } => StatusCode::GATEWAY_TIMEOUT,
            Self::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            Self::DependencyUnavailable { .. } => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal { .. } => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Stable machine-readable code emitted in JSON.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::InvalidRequest { .. } => ErrorCode::InvalidRequest,
            Self::AuthRequired { .. } => ErrorCode::AuthRequired,
            Self::CsrfFailed { .. } => ErrorCode::CsrfFailed,
            Self::NotFound { .. } => ErrorCode::NotFound,
            Self::SourceNotReady { .. } => ErrorCode::SourceNotReady,
            Self::KeyConflict { .. } => ErrorCode::KeyConflict,
            Self::StaleRevision { .. } => ErrorCode::StaleRevision,
            Self::FileTooLarge { .. } => ErrorCode::FileTooLarge,
            Self::UnsupportedFormat { .. } => ErrorCode::UnsupportedFormat,
            Self::PayloadTooLarge { .. } => ErrorCode::PayloadTooLarge,
            Self::InvalidProviderOutput { .. } => ErrorCode::InvalidProviderOutput,
            Self::DeadlineExceeded { .. } => ErrorCode::DeadlineExceeded,
            Self::RateLimited { .. } => ErrorCode::RateLimited,
            Self::DependencyUnavailable { .. } => ErrorCode::DependencyUnavailable,
            Self::Internal { .. } => ErrorCode::InternalError,
        }
    }

    /// Whether the caller may safely retry the exact request later.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::SourceNotReady { .. }
                | Self::DeadlineExceeded { .. }
                | Self::RateLimited { .. }
                | Self::DependencyUnavailable { .. }
        )
    }

    /// Correlation ID carried on this error.
    #[must_use]
    pub fn request_id(&self) -> &RequestId {
        match self {
            Self::InvalidRequest { request_id }
            | Self::AuthRequired { request_id }
            | Self::CsrfFailed { request_id }
            | Self::NotFound { request_id }
            | Self::SourceNotReady { request_id }
            | Self::KeyConflict { request_id }
            | Self::StaleRevision { request_id }
            | Self::FileTooLarge { request_id }
            | Self::UnsupportedFormat { request_id }
            | Self::PayloadTooLarge { request_id }
            | Self::InvalidProviderOutput { request_id }
            | Self::DeadlineExceeded { request_id }
            | Self::RateLimited { request_id }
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
