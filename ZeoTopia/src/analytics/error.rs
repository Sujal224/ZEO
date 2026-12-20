use super::sql_validator;
use thiserror::Error;

/// Typed errors emitted by spreadsheet import, plan compilation, and execution.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AnalyticsError {
    #[error("unsupported or malformed spreadsheet: {reason}")]
    MalformedSpreadsheet { reason: String },

    #[error("spreadsheet exceeds limit: {reason}")]
    LimitExceeded { reason: String },

    #[error("ambiguous schema or mixed data: {reason}")]
    AmbiguousSchema { reason: String },

    #[error("unsupported formula cell: {reason}")]
    UnsupportedFormula { reason: String },

    #[error("invalid analytics plan: {reason}")]
    InvalidPlan { reason: String },

    #[error("SQL validation rejected query: {0}")]
    SqlValidation(#[from] sql_validator::SqlValidationError),

    #[error("analytics execution timed out")]
    DeadlineExceeded,

    #[error("analytics execution cancelled")]
    Cancelled,

    #[error("analytics snapshot execution error: {reason}")]
    ExecutionFailed { reason: String },
}

impl AnalyticsError {
    /// Safe machine-readable code matching `Agent.md` §6.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::MalformedSpreadsheet { .. } => "MALFORMED_DOCUMENT",
            Self::LimitExceeded { .. } => "LIMIT_EXCEEDED",
            Self::AmbiguousSchema { .. } => "AMBIGUOUS_SCHEMA",
            Self::UnsupportedFormula { .. } => "UNSUPPORTED_FORMULA",
            Self::InvalidPlan { .. } | Self::SqlValidation(_) => "INVALID_REQUEST",
            Self::DeadlineExceeded => "DEADLINE_EXCEEDED",
            Self::Cancelled => "CANCELLED_BY_USER",
            Self::ExecutionFailed { .. } => "INTERNAL_ERROR",
        }
    }
}
