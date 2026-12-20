//! Deterministic civil-date arithmetic and relative period resolution.
//!
//! Pure engine logic never reads the system clock implicitly: callers supply an explicit
//! `reference_date` (`YYYY-MM-DD`) so plans remain 100% reproducible across reruns and tests.

use crate::analytics::{FilterOp, FilterSpec, FilterValue};

/// Inclusive-start / exclusive-end ISO-8601 date range resolved from a relative period phrase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPeriod {
    pub start_inclusive: String,
    pub end_exclusive: String,
    pub label: String,
}

impl ResolvedPeriod {
    /// Convert this half-open date interval into two safe bound `FilterSpec` predicates.
    #[must_use]
    pub fn to_filter_specs(&self, date_col_id: &str) -> Vec<FilterSpec> {
        vec![
            FilterSpec {
                column: date_col_id.to_owned(),
                op: FilterOp::Gte,
                value: Some(FilterValue::Text(self.start_inclusive.clone())),
            },
            FilterSpec {
                column: date_col_id.to_owned(),
                op: FilterOp::Lt,
                value: Some(FilterValue::Text(self.end_exclusive.clone())),
            },
        ]
    }
}

/// Parse a strict `YYYY-MM-DD` calendar date validating month and day bounds (including leap years).
#[must_use]
pub fn parse_iso_date(raw: &str) -> Option<(i32, u32, u32)> {
    let b = raw.trim().as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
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

/// Extract and resolve a supported relative period phrase from `lower_question`
/// relative to `reference_date` (`YYYY-MM-DD`), returning the period and residual text.
#[must_use]
pub fn resolve_relative_period(
    lower_question: &str,
    reference_date: &str,
) -> Option<(ResolvedPeriod, String)> {
    let (year, month, day) = parse_iso_date(reference_date)?;
    let today_days = days_from_civil(year, month, day);

    // Fixed multi-word phrases checked longest-first so shorter tokens don't steal matches.
    let fixed: &[(&str, &str)] = &[
        ("year to date", "ytd"),
        ("previous quarter", "last_quarter"),
        ("last quarter", "last_quarter"),
        ("this quarter", "this_quarter"),
        ("previous month", "last_month"),
        ("last month", "last_month"),
        ("this month", "this_month"),
        ("previous year", "last_year"),
        ("last year", "last_year"),
        ("this year", "this_year"),
        ("yesterday", "yesterday"),
        ("today", "today"),
        ("ytd", "ytd"),
    ];

    for (phrase, kind) in fixed {
        if let Some(residual) = strip_phrase(lower_question, phrase) {
            let period = match *kind {
                "today" => ResolvedPeriod {
                    start_inclusive: format_civil(year, month, day),
                    end_exclusive: format_days(today_days + 1),
                    label: format!("today ({})", format_civil(year, month, day)),
                },
                "yesterday" => {
                    let start = format_days(today_days - 1);
                    let end = format_civil(year, month, day);
                    ResolvedPeriod {
                        label: format!("yesterday ({start})"),
                        start_inclusive: start,
                        end_exclusive: end,
                    }
                }
                "this_month" => {
                    let (ny, nm) = add_months(year, month, 1);
                    ResolvedPeriod {
                        start_inclusive: format_civil(year, month, 1),
                        end_exclusive: format_civil(ny, nm, 1),
                        label: format!("this month ({year:04}-{month:02})"),
                    }
                }
                "last_month" => {
                    let (py, pm) = add_months(year, month, -1);
                    ResolvedPeriod {
                        start_inclusive: format_civil(py, pm, 1),
                        end_exclusive: format_civil(year, month, 1),
                        label: format!("last month ({py:04}-{pm:02})"),
                    }
                }
                "this_quarter" => {
                    let q_start_m = ((month - 1) / 3) * 3 + 1;
                    let (ny, nm) = add_months(year, q_start_m, 3);
                    let q = ((month - 1) / 3) + 1;
                    ResolvedPeriod {
                        start_inclusive: format_civil(year, q_start_m, 1),
                        end_exclusive: format_civil(ny, nm, 1),
                        label: format!("this quarter ({year:04}-Q{q})"),
                    }
                }
                "last_quarter" => {
                    let cur_q_start_m = ((month - 1) / 3) * 3 + 1;
                    let (py, pm) = add_months(year, cur_q_start_m, -3);
                    let q = ((pm - 1) / 3) + 1;
                    ResolvedPeriod {
                        start_inclusive: format_civil(py, pm, 1),
                        end_exclusive: format_civil(year, cur_q_start_m, 1),
                        label: format!("last quarter ({py:04}-Q{q})"),
                    }
                }
                "this_year" => ResolvedPeriod {
                    start_inclusive: format_civil(year, 1, 1),
                    end_exclusive: format_civil(year + 1, 1, 1),
                    label: format!("calendar year {year:04}"),
                },
                "last_year" => ResolvedPeriod {
                    start_inclusive: format_civil(year - 1, 1, 1),
                    end_exclusive: format_civil(year, 1, 1),
                    label: format!("calendar year {:04}", year - 1),
                },
                "ytd" => ResolvedPeriod {
                    start_inclusive: format_civil(year, 1, 1),
                    end_exclusive: format_days(today_days + 1),
                    label: format!("year-to-date through {}", format_civil(year, month, day)),
                },
                _ => continue,
            };
            return Some((period, residual));
        }
    }

    // Match "last N days" (bounded 1..=3650).
    let words: Vec<&str> = lower_question.split_whitespace().collect();
    for idx in 0..words.len().saturating_sub(2) {
        if matches!(words[idx], "last" | "past")
            && words[idx + 2].trim_end_matches(['?', '.', ',']) == "days"
            && let Ok(n) = words[idx + 1].parse::<i64>()
            && (1..=3_650).contains(&n)
        {
            let start = format_days(today_days - (n - 1));
            let end = format_days(today_days + 1);
            let mut residual_parts = Vec::with_capacity(words.len() - 3);
            for (w_idx, w) in words.iter().enumerate() {
                if w_idx < idx || w_idx > idx + 2 {
                    residual_parts.push(*w);
                }
            }
            return Some((
                ResolvedPeriod {
                    start_inclusive: start,
                    end_exclusive: end,
                    label: format!("last {n} days through {}", format_civil(year, month, day)),
                },
                residual_parts.join(" "),
            ));
        }
    }

    None
}

fn strip_phrase(haystack: &str, phrase: &str) -> Option<String> {
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(phrase) {
        let pos = start + rel;
        let end = pos + phrase.len();
        let before_ok = pos == 0
            || haystack[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric());
        let after_ok = end == haystack.len()
            || haystack[end..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            let mut out = String::with_capacity(haystack.len());
            out.push_str(&haystack[..pos]);
            out.push(' ');
            out.push_str(&haystack[end..]);
            return Some(out);
        }
        start = pos + phrase.len();
    }
    None
}

const fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

const fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 30,
    }
}

fn add_months(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = (year * 12) + (i32::try_from(month).unwrap_or(1) - 1) + delta;
    let ny = total.div_euclid(12);
    let nm = u32::try_from(total.rem_euclid(12) + 1).unwrap_or(1);
    (ny, nm)
}

fn format_civil(y: i32, m: u32, d: u32) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

fn format_days(z: i64) -> String {
    let (y, m, d) = civil_from_days(z);
    format_civil(y, m, d)
}

// Howard Hinnant's exact proleptic Gregorian civil/days conversions.
const fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m_i = m as i64;
    let doy = (153 * (m_i + if m_i > 2 { -3 } else { 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

const fn civil_from_days(z: i64) -> (i32, u32, u32) {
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
