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

/// Convert Unix epoch seconds to RFC-3339 / ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
///
/// Uses Howard Hinnant's civil-from-days algorithm.
#[must_use]
pub fn format_unix_secs(epoch_secs: u64) -> String {
    let days = i64::try_from(epoch_secs / 86_400).unwrap_or(0);
    let secs_of_day = epoch_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}
