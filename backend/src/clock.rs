//! Dependency-free UTC ISO-8601 timestamp helpers (`YYYY-MM-DDTHH:MM:SSZ`).
//!
//! Fixed-width UTC formatting ensures SQLite lexicographical comparisons match
//! chronological ordering for session expiry, idempotency TTL, and audit logs.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Return current UTC time formatted as `YYYY-MM-DDTHH:MM:SSZ`.
#[must_use]
pub fn utc_now_iso8601() -> String {
    format_unix_secs(current_unix_secs())
}

/// Return current UTC time shifted by `offset_secs` seconds.
#[must_use]
pub fn utc_offset_iso8601(offset_secs: i64) -> String {
    let now = i64::try_from(current_unix_secs()).unwrap_or(i64::MAX);
    let target = now.saturating_add(offset_secs).max(0);
    format_unix_secs(u64::try_from(target).unwrap_or(0))
}

/// Return current Unix epoch timestamp in whole seconds.
#[must_use]
pub fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

/// Convert Unix epoch seconds to RFC-3339 / ISO-8601 UTC (re-exported from `zeo_engine::util`).
pub use zeo_engine::util::format_unix_secs;
