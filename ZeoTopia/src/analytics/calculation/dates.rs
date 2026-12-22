//! Shared checked Gregorian civil-date math and Excel 1900/1904 serial conversions.
//!
//! Pure deterministic logic with zero system-clock access and zero external date crates.

use thiserror::Error;

/// Errors emitted while validating or converting Excel date serial numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ExcelDateError {
    #[error("Excel date serial is non-finite or out of range")]
    InvalidSerial,

    #[error("Excel 1900 phantom leap date (serial 60 / 1900-02-29) does not exist")]
    Phantom1900LeapDay,
}

/// True when `y` is a proleptic Gregorian leap year.
#[must_use]
pub const fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

/// Number of calendar days in `(y, m)` for `1 <= m <= 12`.
#[must_use]
pub const fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Exact proleptic Gregorian conversion from `(year, month, day)` to Unix epoch days
/// (`1970-01-01` = `0`, pre-1970 dates are negative).
///
/// Uses Howard Hinnant's branch-free civil-from-days / days-from-civil algorithm.
#[must_use]
pub const fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m_i = m as i64;
    let doy = (153 * (m_i + if m_i > 2 { -3 } else { 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`]: Unix epoch days to `(year, month, day)`.
#[must_use]
pub const fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let final_y = y + if m <= 2 { 1 } else { 0 };
    (final_y as i32, m as u32, d as u32)
}

/// Format `(year, month, day)` as strict ASCII `YYYY-MM-DD`.
#[must_use]
pub fn format_civil(y: i32, m: u32, d: u32) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

/// Format Unix epoch day count as strict ASCII `YYYY-MM-DD`.
#[must_use]
pub fn format_days(z: i64) -> String {
    let (y, m, d) = civil_from_days(z);
    format_civil(y, m, d)
}

/// Parse an exact 10-byte ASCII `YYYY-MM-DD` date with strict month, day, and leap-year validation.
#[must_use]
pub fn parse_strict_iso_date(raw: &str) -> Option<(i32, u32, u32)> {
    let b = raw.trim().as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    if !b[0..4].iter().all(u8::is_ascii_digit)
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let year: i32 = std::str::from_utf8(&b[0..4]).ok()?.parse().ok()?;
    let month: u32 = std::str::from_utf8(&b[5..7]).ok()?.parse().ok()?;
    let day: u32 = std::str::from_utf8(&b[8..10]).ok()?.parse().ok()?;
    if !(1000..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let max_day = days_in_month(year, month);
    (1..=max_day).contains(&day).then_some((year, month, day))
}

/// Parse a strict `YYYY-MM-DD` string directly into Unix epoch days.
#[must_use]
pub fn parse_iso_date_days(raw: &str) -> Option<i64> {
    let (y, m, d) = parse_strict_iso_date(raw)?;
    Some(days_from_civil(y, m, d))
}

/// Parse an ISO date or `YYYY-MM-DDTHH:MM:...` timestamp's date portion into Unix epoch days.
///
/// Use [`parse_strict_iso_date`] / [`parse_iso_date_days`] for date-only columns so unexpected
/// time suffixes require explicit day-boundary handling.
#[must_use]
pub fn parse_iso_datetime_days(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let date_part = trimmed.split('T').next().unwrap_or(trimmed);
    parse_iso_date_days(date_part)
}

/// Convert an Excel 1900 or 1904 serial number into exact Unix epoch days (supports pre-1970).
///
/// - **1900 system:** serial `1` = `1900-01-01`, serial `59` = `1900-02-28`,
///   serial `60` returns [`ExcelDateError::Phantom1900LeapDay`] (nonexistent `1900-02-29`),
///   serial `61` = `1900-03-01`, serial `25569` = `1970-01-01`.
/// - **1904 system:** serial `0` = `1904-01-01`, serial `24107` = `1970-01-01`.
pub fn excel_serial_to_civil_days(serial: f64, is_1904: bool) -> Result<i64, ExcelDateError> {
    if !serial.is_finite() {
        return Err(ExcelDateError::InvalidSerial);
    }
    let floored = serial.floor();
    // Bound to valid Excel calendar range (~1900..=9999).
    if !(-1.0..=2_958_465.0).contains(&floored) {
        return Err(ExcelDateError::InvalidSerial);
    }
    #[allow(clippy::cast_possible_truncation)]
    let whole_days = floored as i64;

    if is_1904 {
        if whole_days < 0 {
            return Err(ExcelDateError::InvalidSerial);
        }
        Ok(whole_days - 24_107)
    } else {
        if whole_days < 1 {
            return Err(ExcelDateError::InvalidSerial);
        }
        if whole_days == 60 {
            return Err(ExcelDateError::Phantom1900LeapDay);
        }
        // Serials 1..=59 precede the fictitious 1900-02-29 leap day, so offset is 25,568.
        let epoch_offset = if whole_days < 60 { 25_568 } else { 25_569 };
        Ok(whole_days - epoch_offset)
    }
}

/// Convert an Excel 1900 or 1904 serial number into strict `YYYY-MM-DD`, preserving pre-1970 dates.
pub fn excel_serial_to_iso_date_checked(
    serial: f64,
    is_1904: bool,
) -> Result<String, ExcelDateError> {
    let days = excel_serial_to_civil_days(serial, is_1904)?;
    let (y, m, d) = civil_from_days(days);
    if !(1000..=9999).contains(&y) {
        return Err(ExcelDateError::InvalidSerial);
    }
    Ok(format_civil(y, m, d))
}
