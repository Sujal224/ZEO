//! Typed failure vocabulary for engine boundary calls.

use thiserror::Error;

/// Failure returned across the `EnginePort` boundary.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EngineError {
    /// Intelligence engine is not configured or temporarily unreachable.
    #[error("intelligence engine is unavailable: {reason}")]
    Unavailable { reason: String },

    /// Caller cancelled execution before completion.
    #[error("execution cancelled")]
    Cancelled,

    /// Run exceeded its configured interactive deadline.
    #[error("execution deadline exceeded")]
    DeadlineExceeded,

    /// Request failed domain-level validation.
    #[error("invalid execution request: {message}")]
    InvalidInput { message: String },

    /// Execution exceeded its tool or chat budget.
    #[error("execution budget exceeded")]
    BudgetExceeded,

    /// Requested action is forbidden by the pinned `ToolPolicy` or scope.
    #[error("execution denied by security policy")]
    PolicyDenied,
}

impl EngineError {
    /// Whether retrying the exact action could succeed later without changing inputs.
    ///
    /// Note: callers must never blindly replay paid external calls after ambiguous timeouts.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(self, Self::Unavailable { .. })
    }
}
