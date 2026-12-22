//! Dense civil-day series, rolling windows, running totals, and preceding-period growth
//! for calculation graph v1 (`Astra.md` §4 & Phase 5).
//!
//! Enforces strict calendar budgets BEFORE allocation so oversized ranges (e.g. 1900–2100)
//! fail immediately with `LimitExceeded`. Zero floating-point math is used.

use std::collections::{BTreeMap, BTreeSet};

use tokio_util::sync::CancellationToken;

use crate::analytics::calculation::dates::{format_days, parse_iso_date_days};
use crate::analytics::calculation::values::{ExactRational, ExactValue, UndefinedReason};
use crate::analytics::error::AnalyticsError;
use crate::analytics::limits::GraphLimits;

/// One dated additive event row feeding a dense calendar partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarEvent {
    pub partition_key: String,
    pub day: i64,
    pub revenue: ExactRational,
    pub cost: ExactRational,
    pub order_count: u64,
}

/// One dense calendar-day bucket for one partition key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyBucket {
    pub partition_key: String,
    pub day: i64,
    pub has_activity: bool,
    pub order_count: u64,
    pub revenue: ExactRational,
    pub cost: ExactRational,
    pub profit: ExactRational,
}

/// Complete rolling window aggregate spanning `[start_day, end_day_inclusive]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollingWindow {
    pub partition_key: String,
    pub start_day: i64,
    pub end_day_inclusive: i64,
    pub width_days: u32,
    pub order_count: u64,
    pub revenue: ExactRational,
    pub cost: ExactRational,
    pub profit: ExactRational,
    pub is_empty: bool,
    pub active_days: u32,
    pub empty_days: u32,
}

/// Running cumulative totals aligned to a partition's dense calendar days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningPoint {
    pub partition_key: String,
    pub day: i64,
    pub cumulative_orders: u64,
    pub cumulative_revenue: ExactRational,
    pub cumulative_cost: ExactRational,
    pub cumulative_profit: ExactRational,
}

/// Comparison of a winning window against its immediately preceding same-partition window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecedingComparison {
    pub winner: RollingWindow,
    pub preceding: Option<RollingWindow>,
    pub abs_profit_change: Option<ExactRational>,
    pub growth: ExactValue,
}

/// Verified dense calendar series covering `[start_day, end_day_excl)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarSeries {
    pub start_day: i64,
    pub end_day_excl: i64,
    pub total_days: u32,
    pub partitions: Vec<String>,
    pub buckets: BTreeMap<String, Vec<DailyBucket>>,
}

/// Parse an inclusive `[start_iso, end_inclusive_iso]` range into half-open `(start_day, end_excl)`.
pub fn parse_inclusive_range(
    start_iso: &str,
    end_inclusive_iso: &str,
) -> Result<(i64, i64), AnalyticsError> {
    let start = parse_iso_date_days(start_iso).ok_or_else(|| AnalyticsError::InvalidPlan {
        reason: format!("invalid start ISO date '{start_iso}'"),
    })?;
    let end_inc =
        parse_iso_date_days(end_inclusive_iso).ok_or_else(|| AnalyticsError::InvalidPlan {
            reason: format!("invalid end ISO date '{end_inclusive_iso}'"),
        })?;
    if end_inc < start {
        return Err(AnalyticsError::InvalidPlan {
            reason: "calendar end date precedes start date".to_owned(),
        });
    }
    let end_excl = end_inc
        .checked_add(1)
        .ok_or_else(|| AnalyticsError::InvalidPlan {
            reason: "calendar end date overflow".to_owned(),
        })?;
    Ok((start, end_excl))
}

/// Validate calendar dimensions strictly BEFORE allocating dense buckets.
pub fn check_calendar_budgets(
    group_count: usize,
    total_days: u32,
    measure_count: usize,
    width_days: Option<u32>,
    limits: &GraphLimits,
) -> Result<(), AnalyticsError> {
    if total_days == 0 || total_days > limits.max_calendar_days {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "calendar range ({total_days} days) exceeds max_calendar_days ({})",
                limits.max_calendar_days
            ),
        });
    }
    if let Some(w) = width_days
        && (w == 0 || w > limits.max_rolling_width)
    {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "rolling width ({w}) must be within 1..={}",
                limits.max_rolling_width
            ),
        });
    }
    let group_days = group_count
        .checked_mul(usize::try_from(total_days).unwrap_or(usize::MAX))
        .ok_or_else(|| AnalyticsError::LimitExceeded {
            reason: "group_days multiplication overflow".to_owned(),
        })?;
    if group_days > limits.max_group_days {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "calendar requires {group_days} group-days, exceeding max_group_days ({})",
                limits.max_group_days
            ),
        });
    }
    let slots = group_days
        .checked_mul(measure_count.max(1))
        .ok_or_else(|| AnalyticsError::LimitExceeded {
            reason: "group_day_measure_slots overflow".to_owned(),
        })?;
    if slots > limits.max_group_day_measure_slots {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "calendar requires {slots} slots, exceeding max_group_day_measure_slots ({})",
                limits.max_group_day_measure_slots
            ),
        });
    }
    Ok(())
}

/// Build dense civil-day buckets for every partition with eligible activity in `[start_day, end_excl)`.
///
/// Only fills zero activity on absent days within the explicitly covered interval.
pub fn build_dense_series(
    events: &[CalendarEvent],
    start_day: i64,
    end_day_excl: i64,
    limits: &GraphLimits,
    cancel: &CancellationToken,
) -> Result<CalendarSeries, AnalyticsError> {
    if end_day_excl <= start_day {
        return Err(AnalyticsError::InvalidPlan {
            reason: "calendar range must be non-empty".to_owned(),
        });
    }
    let span_i64 = end_day_excl - start_day;
    let total_days = u32::try_from(span_i64).map_err(|_| AnalyticsError::LimitExceeded {
        reason: "calendar range exceeds supported day count".to_owned(),
    })?;

    // Discover eligible partitions inside the range (ignoring out-of-range events).
    let mut part_set: BTreeSet<String> = BTreeSet::new();
    for ev in events {
        if ev.day >= start_day && ev.day < end_day_excl {
            part_set.insert(ev.partition_key.clone());
        }
    }

    // Check budgets BEFORE allocating dense vectors!
    check_calendar_budgets(part_set.len(), total_days, 3, None, limits)?;

    let partitions: Vec<String> = part_set.into_iter().collect();
    let n_days = usize::try_from(total_days).unwrap_or(0);
    let mut buckets: BTreeMap<String, Vec<DailyBucket>> = BTreeMap::new();

    for p in &partitions {
        if cancel.is_cancelled() {
            return Err(AnalyticsError::Cancelled);
        }
        let mut days = Vec::with_capacity(n_days);
        for offset in 0..span_i64 {
            days.push(DailyBucket {
                partition_key: p.clone(),
                day: start_day + offset,
                has_activity: false,
                order_count: 0,
                revenue: ExactRational::ZERO,
                cost: ExactRational::ZERO,
                profit: ExactRational::ZERO,
            });
        }
        buckets.insert(p.clone(), days);
    }

    for (idx, ev) in events.iter().enumerate() {
        if idx % limits.poll_cancel_interval.max(1) == 0 && cancel.is_cancelled() {
            return Err(AnalyticsError::Cancelled);
        }
        if ev.day < start_day || ev.day >= end_day_excl {
            continue;
        }
        let Some(days) = buckets.get_mut(&ev.partition_key) else {
            continue;
        };
        let d_idx =
            usize::try_from(ev.day - start_day).map_err(|_| AnalyticsError::InvalidPlan {
                reason: "invalid day offset".to_owned(),
            })?;
        let b = &mut days[d_idx];
        b.has_activity = true;
        b.order_count = b.order_count.checked_add(ev.order_count).ok_or_else(|| {
            AnalyticsError::LimitExceeded {
                reason: format!("order count overflow on {}", format_days(ev.day)),
            }
        })?;
        b.revenue =
            b.revenue
                .checked_add(ev.revenue)
                .map_err(|e| AnalyticsError::LimitExceeded {
                    reason: format!(
                        "overflow summing daily revenue on {}: {e}",
                        format_days(ev.day)
                    ),
                })?;
        b.cost = b
            .cost
            .checked_add(ev.cost)
            .map_err(|e| AnalyticsError::LimitExceeded {
                reason: format!(
                    "overflow summing daily cost on {}: {e}",
                    format_days(ev.day)
                ),
            })?;
    }

    // Compute daily profit once per active bucket after all events accumulate.
    for days in buckets.values_mut() {
        for b in days.iter_mut().filter(|b| b.has_activity) {
            b.profit =
                b.revenue
                    .checked_sub(b.cost)
                    .map_err(|e| AnalyticsError::LimitExceeded {
                        reason: format!(
                            "overflow computing daily profit on {}: {e}",
                            format_days(b.day)
                        ),
                    })?;
        }
    }

    Ok(CalendarSeries {
        start_day,
        end_day_excl,
        total_days,
        partitions,
        buckets,
    })
}

/// Compute all complete rolling windows of length `width_days` across every partition.
///
/// Incomplete windows are excluded. Empty complete windows are retained with exact zero totals.
pub fn compute_rolling_windows(
    series: &CalendarSeries,
    width_days: u32,
    limits: &GraphLimits,
    cancel: &CancellationToken,
) -> Result<Vec<RollingWindow>, AnalyticsError> {
    check_calendar_budgets(
        series.partitions.len(),
        series.total_days,
        3,
        Some(width_days),
        limits,
    )?;

    if series.total_days < width_days {
        return Ok(Vec::new());
    }

    let w = usize::try_from(width_days).unwrap_or(0);
    let starts = usize::try_from(series.total_days - width_days + 1).unwrap_or(0);
    let mut out = Vec::with_capacity(series.partitions.len().saturating_mul(starts));

    for p in &series.partitions {
        let Some(days) = series.buckets.get(p) else {
            continue;
        };
        let mut r_orders = 0_u64;
        let mut r_rev = ExactRational::ZERO;
        let mut r_cost = ExactRational::ZERO;
        let mut r_active = 0_u32;

        for b in &days[..w] {
            r_orders = r_orders.saturating_add(b.order_count);
            r_rev = r_rev
                .checked_add(b.revenue)
                .map_err(|e| AnalyticsError::LimitExceeded {
                    reason: format!("rolling revenue overflow: {e}"),
                })?;
            r_cost = r_cost
                .checked_add(b.cost)
                .map_err(|e| AnalyticsError::LimitExceeded {
                    reason: format!("rolling cost overflow: {e}"),
                })?;
            if b.has_activity {
                r_active = r_active.saturating_add(1);
            }
        }

        for offset in 0..starts {
            if offset % limits.poll_cancel_interval.max(1) == 0 && cancel.is_cancelled() {
                return Err(AnalyticsError::Cancelled);
            }
            if offset > 0 {
                let drop_b = &days[offset - 1];
                let add_b = &days[offset + w - 1];
                r_orders = r_orders
                    .saturating_sub(drop_b.order_count)
                    .saturating_add(add_b.order_count);
                r_rev = r_rev
                    .checked_sub(drop_b.revenue)
                    .and_then(|v| v.checked_add(add_b.revenue))
                    .map_err(|e| AnalyticsError::LimitExceeded {
                        reason: format!("rolling revenue overflow: {e}"),
                    })?;
                r_cost = r_cost
                    .checked_sub(drop_b.cost)
                    .and_then(|v| v.checked_add(add_b.cost))
                    .map_err(|e| AnalyticsError::LimitExceeded {
                        reason: format!("rolling cost overflow: {e}"),
                    })?;
                if drop_b.has_activity {
                    r_active = r_active.saturating_sub(1);
                }
                if add_b.has_activity {
                    r_active = r_active.saturating_add(1);
                }
            }

            let profit = r_rev
                .checked_sub(r_cost)
                .map_err(|e| AnalyticsError::LimitExceeded {
                    reason: format!("rolling profit overflow: {e}"),
                })?;
            let start_day = series.start_day + i64::try_from(offset).unwrap_or(0);
            let end_day_inclusive = start_day + i64::from(width_days) - 1;
            out.push(RollingWindow {
                partition_key: p.clone(),
                start_day,
                end_day_inclusive,
                width_days,
                order_count: r_orders,
                revenue: r_rev,
                cost: r_cost,
                profit,
                is_empty: r_orders == 0,
                active_days: r_active,
                empty_days: width_days.saturating_sub(r_active),
            });
        }
    }

    Ok(out)
}

/// Compute cumulative running totals for each dense calendar day inside every partition.
pub fn compute_running_totals(
    series: &CalendarSeries,
) -> Result<Vec<RunningPoint>, AnalyticsError> {
    let mut out = Vec::with_capacity(
        series
            .partitions
            .len()
            .saturating_mul(usize::try_from(series.total_days).unwrap_or(0)),
    );
    for p in &series.partitions {
        let Some(days) = series.buckets.get(p) else {
            continue;
        };
        let mut c_orders = 0_u64;
        let mut c_rev = ExactRational::ZERO;
        let mut c_cost = ExactRational::ZERO;
        for b in days {
            c_orders = c_orders.saturating_add(b.order_count);
            c_rev = c_rev
                .checked_add(b.revenue)
                .map_err(|e| AnalyticsError::LimitExceeded {
                    reason: format!("running revenue overflow: {e}"),
                })?;
            c_cost = c_cost
                .checked_add(b.cost)
                .map_err(|e| AnalyticsError::LimitExceeded {
                    reason: format!("running cost overflow: {e}"),
                })?;
            let c_profit =
                c_rev
                    .checked_sub(c_cost)
                    .map_err(|e| AnalyticsError::LimitExceeded {
                        reason: format!("running profit overflow: {e}"),
                    })?;
            out.push(RunningPoint {
                partition_key: p.clone(),
                day: b.day,
                cumulative_orders: c_orders,
                cumulative_revenue: c_rev,
                cumulative_cost: c_cost,
                cumulative_profit: c_profit,
            });
        }
    }
    Ok(out)
}

/// Select the global maximum-profit window(s), preserving exact ties across all partitions.
#[must_use]
pub fn select_best_windows(windows: &[RollingWindow]) -> Vec<RollingWindow> {
    let mut best: Option<ExactRational> = None;
    let mut winners = Vec::new();
    for w in windows {
        match best {
            None => {
                best = Some(w.profit);
                winners.push(w.clone());
            }
            Some(cur) if w.profit.checked_cmp(cur).is_ok_and(|o| o.is_gt()) => {
                best = Some(w.profit);
                winners.clear();
                winners.push(w.clone());
            }
            Some(cur) if w.profit == cur => {
                winners.push(w.clone());
            }
            Some(_) => {}
        }
    }
    winners.sort_by(|a, b| {
        a.partition_key
            .cmp(&b.partition_key)
            .then_with(|| a.start_day.cmp(&b.start_day))
    });
    winners
}

/// Look up the immediately preceding same-partition window `[t - N, t)` and compute exact growth.
///
/// - If `t - N < start_day`, returns `preceding: None` and `Undefined(OutOfRange)` without dropping the winner.
/// - If `prev_profit == 0`, returns `Undefined(ZeroDenominator)` while preserving `abs_profit_change`.
/// - If `prev_profit < 0`, returns `Undefined(NegativeBaseGrowth)` while preserving `abs_profit_change`.
#[must_use]
pub fn compare_with_preceding(
    winner: &RollingWindow,
    all_windows: &[RollingWindow],
) -> PrecedingComparison {
    let target_start = winner.start_day - i64::from(winner.width_days);
    let preceding = all_windows
        .iter()
        .find(|w| {
            w.partition_key == winner.partition_key
                && w.width_days == winner.width_days
                && w.start_day == target_start
        })
        .cloned();

    let Some(prev) = preceding else {
        return PrecedingComparison {
            winner: winner.clone(),
            preceding: None,
            abs_profit_change: None,
            growth: ExactValue::Undefined(UndefinedReason::OutOfRange),
        };
    };

    let abs_change = winner.profit.checked_sub(prev.profit).ok();
    let growth = if prev.profit.is_zero() {
        ExactValue::Undefined(UndefinedReason::ZeroDenominator)
    } else if prev.profit.num() < 0 {
        ExactValue::Undefined(UndefinedReason::NegativeBaseGrowth)
    } else {
        match abs_change.and_then(|d| d.checked_div(prev.profit).ok()) {
            Some(r) => ExactValue::Ratio(r),
            None => ExactValue::Undefined(UndefinedReason::DomainError),
        }
    };

    PrecedingComparison {
        winner: winner.clone(),
        preceding: Some(prev),
        abs_profit_change: abs_change,
        growth,
    }
}
