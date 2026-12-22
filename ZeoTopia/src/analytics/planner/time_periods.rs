//! Deterministic civil-date arithmetic and relative period resolution.
//!
//! Pure engine logic never reads the system clock implicitly: callers supply an explicit
//! `reference_date` (`YYYY-MM-DD`) so plans remain 100% reproducible across reruns and tests.

use crate::analytics::calculation::dates::{
    days_from_civil, format_civil, format_days, parse_strict_iso_date,
};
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
    parse_strict_iso_date(raw)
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

fn add_months(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = (year * 12) + (i32::try_from(month).unwrap_or(1) - 1) + delta;
    let ny = total.div_euclid(12);
    let nm = u32::try_from(total.rem_euclid(12) + 1).unwrap_or(1);
    (ny, nm)
}
