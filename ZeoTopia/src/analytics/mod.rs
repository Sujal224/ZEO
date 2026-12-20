//! Spreadsheet ingestion and typed, safe SQL analytics compiler (`Agent.md` §10).
//!
//! Security invariants:
//! - Unrestricted model-authored SQL is strictly disabled.
//! - Callers submit typed `AnalyticsPlan` values over opaque `s1`/`c1` identifiers.
//! - Queries compile into fixed parameterized SQLite templates with bound values only.
//! - Snapshots open read-only with `PRAGMA query_only = ON` and bounded timeouts.

pub mod compiler;
pub mod executor;
pub mod importer;
pub mod planner;
pub mod sql_validator;

mod error;
mod finance;
mod limits;
pub mod result;
mod types;

pub use error::AnalyticsError;
pub use limits::AnalyticsLimits;
pub use types::*;
