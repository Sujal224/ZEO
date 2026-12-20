//! Owner-scoped SQLite operational repositories.
//!
//! Architectural invariant:
//! - Every private query filters explicitly on `owner_id` (defense in depth on top
//!   of composite foreign keys).
//! - SQL rows never leak into `zeo-engine` or HTTP responses directly; repositories
//!   return typed domain structs.

pub mod auth_repo;
pub mod conversations_repo;
pub mod documents_repo;
pub mod jobs_repo;
pub mod persistence_repo;
pub mod runs_repo;

use thiserror::Error;

/// Shared repository error vocabulary mapped to `AppError` by thin HTTP handlers.
#[derive(Debug, Error)]
pub enum RepoError {
    #[error("resource not found")]
    NotFound,

    #[error("source is not ready")]
    SourceNotReady,

    #[error("idempotency key conflict")]
    KeyConflict,

    #[error("stale document revision")]
    StaleRevision,

    #[error("invalid pagination cursor or input: {0}")]
    InvalidInput(&'static str),

    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

/// Clamp pagination limit to `1..=100` (default `25`).
#[must_use]
pub fn normalize_limit(raw: Option<u32>) -> i64 {
    i64::from(raw.unwrap_or(25).clamp(1, 100))
}

/// Parse an integer offset cursor safely (`>= 0`).
pub fn decode_offset_cursor(cursor: Option<&str>) -> Result<i64, RepoError> {
    match cursor.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(0),
        Some(raw) => {
            let parsed = raw
                .parse::<i64>()
                .map_err(|_| RepoError::InvalidInput("cursor must be a non-negative integer"))?;
            if parsed < 0 {
                return Err(RepoError::InvalidInput("cursor must be non-negative"));
            }
            Ok(parsed)
        }
    }
}

/// Encode the next offset cursor when a full page was returned.
#[must_use]
pub fn next_offset_cursor(offset: i64, limit: i64, fetched_len: usize) -> Option<String> {
    let fetched = i64::try_from(fetched_len).unwrap_or(0);
    if fetched >= limit {
        Some((offset.saturating_add(fetched)).to_string())
    } else {
        None
    }
}
