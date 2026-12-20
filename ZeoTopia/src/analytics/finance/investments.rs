//! Investment, lending, payback, and dated cash-flow solvers (NPV, IRR, XNPV, XIRR,
//! simple/discounted payback, and amortization summaries).
//!
//! Conventions (`ExcelIntelligence.md`):
//! - End-of-period periodic cash flows with a separate time-zero investment for project NPV.
//! - Dated cash flows (`XNPV` / `XIRR`) use an exact 365-day basis `(d_i - d_0) / 365.0`.
//! - Bounded root searches explicitly distinguish invalid sign conventions, non-convergence,
//!   and ambiguous multiple real roots.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::tvm;

/// Maximum bounded iterations for Newton-Raphson and bisection root searches.
const MAX_NEWTON_ITERS: usize = 80;
const MAX_BISECT_ITERS: usize = 100;
const ROOT_TOL: f64 = 1e-10;
const DISTINCT_ROOT_EPS: f64 = 1e-4;

/// Bounded root-search intervals spanning `-99%` to `+10,000%` return.
const SEARCH_GRID: &[f64] = &[
    -0.99, -0.95, -0.85, -0.7, -0.5, -0.3, -0.15, -0.05, 0.0, 0.05, 0.12, 0.25, 0.5, 0.8, 1.2, 2.0,
    4.0, 10.0, 25.0, 50.0, 100.0,
];

/// Typed diagnostic returned by investment and dated cash-flow solvers.
#[derive(Debug, Clone, PartialEq, Error, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SolverError {
    #[error("cash flows must contain at least one negative outflow and one positive inflow")]
    InvalidSignConvention,

    #[error("bounded solver did not converge to a valid rate")]
    NonConvergence,

    #[error("multiple real roots detected in bounded interval ({} roots)", roots.len())]
    AmbiguousRoots { roots: Vec<f64> },

    #[error("invalid solver input: {reason}")]
    InvalidInput { reason: String },
}

/// Dated cash flow with ISO `YYYY-MM-DD` date and signed monetary amount.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatedCashFlow {
    pub date: String,
    pub amount: f64,
}

/// Lending / loan amortization summary derived from `PV`/`PMT`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AmortizationSummary {
    pub periodic_payment: f64,
    pub total_paid: f64,
    pub total_interest: f64,
    pub periods: u32,
}

/// Project NPV separating time-zero initial investment (typically negative) from
/// end-of-period periodic cash flows (`t = 1..n`).
pub fn investment_npv(
    rate: f64,
    initial_investment_t0: f64,
    periodic_flows: &[f64],
) -> Result<f64, SolverError> {
    if !rate.is_finite() || rate <= -1.0 {
        return Err(SolverError::InvalidInput {
            reason: "discount rate must be finite and greater than -100%".to_owned(),
        });
    }
    if !initial_investment_t0.is_finite() {
        return Err(SolverError::InvalidInput {
            reason: "initial investment must be finite".to_owned(),
        });
    }
    if periodic_flows.is_empty() {
        return Ok(initial_investment_t0);
    }
    let pv_periodic = tvm::npv(rate, periodic_flows).ok_or_else(|| SolverError::InvalidInput {
        reason: "periodic cash flows contain non-finite values or overflow".to_owned(),
    })?;
    let total = initial_investment_t0 + pv_periodic;
    if total.is_finite() {
        Ok(total)
    } else {
        Err(SolverError::NonConvergence)
    }
}

/// Checked Internal Rate of Return (`IRR`) on periodic cash flows (`t = 0..n`).
///
/// Explicitly reports `InvalidSignConvention`, `AmbiguousRoots`, or `NonConvergence`.
pub fn irr_checked(cash_flows: &[f64], guess: f64) -> Result<f64, SolverError> {
    if cash_flows.len() < 2 {
        return Err(SolverError::InvalidInput {
            reason: "IRR requires at least 2 periodic cash flows".to_owned(),
        });
    }
    if cash_flows.iter().any(|v| !v.is_finite()) {
        return Err(SolverError::InvalidInput {
            reason: "IRR cash flows must be finite".to_owned(),
        });
    }
    let has_pos = cash_flows.iter().any(|&v| v > 0.0);
    let has_neg = cash_flows.iter().any(|&v| v < 0.0);
    if !has_pos || !has_neg {
        return Err(SolverError::InvalidSignConvention);
    }

    let eval_f = |r: f64| -> Option<(f64, f64)> {
        let base = 1.0 + r;
        if base <= 0.0 {
            return None;
        }
        let mut f = 0.0;
        let mut df = 0.0;
        for (i, &cf) in cash_flows.iter().enumerate() {
            let t = i32::try_from(i).ok()?;
            let denom = base.powi(t);
            if !denom.is_finite() || denom == 0.0 {
                return None;
            }
            f += cf / denom;
            if i > 0 {
                df -= f64::from(t) * cf / (denom * base);
            }
        }
        (f.is_finite() && df.is_finite()).then_some((f, df))
    };

    solve_unique_rate(&eval_f, guess, count_sign_changes(cash_flows) > 1)
}

/// Dated Net Present Value (`XNPV`) using an exact 365-day basis `(d_i - d_0) / 365.0`.
///
/// `d_0` is the earliest date in `dated_flows` (matching Excel's `XNPV` when sorted
/// chronologically; unsorted inputs are ordered deterministically by date while keeping
/// the earliest date as `d_0`).
pub fn xnpv(rate: f64, dated_flows: &[DatedCashFlow]) -> Result<f64, SolverError> {
    if !rate.is_finite() || rate <= -1.0 {
        return Err(SolverError::InvalidInput {
            reason: "discount rate must be finite and greater than -100%".to_owned(),
        });
    }
    let parsed = parse_dated_flows(dated_flows)?;
    let d0 = parsed[0].0;
    let base = 1.0 + rate;
    let mut total = 0.0_f64;
    for &(day, cf) in &parsed {
        let exp = ((day - d0) as f64) / 365.0;
        let denom = base.powf(exp);
        if !denom.is_finite() || denom == 0.0 {
            return Err(SolverError::NonConvergence);
        }
        total += cf / denom;
    }
    if total.is_finite() {
        Ok(total)
    } else {
        Err(SolverError::NonConvergence)
    }
}

/// Dated Internal Rate of Return (`XIRR`) using an exact 365-day basis `(d_i - d_0) / 365.0`.
///
/// Explicitly reports `InvalidSignConvention`, `AmbiguousRoots`, `NonConvergence`, or `InvalidInput`.
pub fn xirr(dated_flows: &[DatedCashFlow], guess: f64) -> Result<f64, SolverError> {
    let parsed = parse_dated_flows(dated_flows)?;
    let has_pos = parsed.iter().any(|&(_, v)| v > 0.0);
    let has_neg = parsed.iter().any(|&(_, v)| v < 0.0);
    if !has_pos || !has_neg {
        return Err(SolverError::InvalidSignConvention);
    }

    let d0 = parsed[0].0;
    if parsed.iter().all(|&(d, _)| d == d0) {
        return Err(SolverError::InvalidInput {
            reason: "XIRR requires cash flows on at least two distinct dates".to_owned(),
        });
    }

    let exps: Vec<(f64, f64)> = parsed
        .iter()
        .map(|&(day, cf)| (((day - d0) as f64) / 365.0, cf))
        .collect();
    let amounts: Vec<f64> = exps.iter().map(|&(_, cf)| cf).collect();

    let eval_f = |r: f64| -> Option<(f64, f64)> {
        let base = 1.0 + r;
        if base <= 0.0 {
            return None;
        }
        let mut f = 0.0;
        let mut df = 0.0;
        for &(t, cf) in &exps {
            let denom = base.powf(t);
            if !denom.is_finite() || denom == 0.0 {
                return None;
            }
            f += cf / denom;
            if t != 0.0 {
                df -= t * cf / (denom * base);
            }
        }
        (f.is_finite() && df.is_finite()).then_some((f, df))
    };

    solve_unique_rate(&eval_f, guess, count_sign_changes(&amounts) > 1)
}

/// Simple payback period (in periods) for an initial time-zero outlay plus periodic flows.
///
/// Returns `Ok(None)` if cumulative cash flows never recover the initial outlay within the horizon.
pub fn simple_payback(
    initial_investment_t0: f64,
    periodic_flows: &[f64],
) -> Result<Option<f64>, SolverError> {
    if !initial_investment_t0.is_finite() || periodic_flows.iter().any(|v| !v.is_finite()) {
        return Err(SolverError::InvalidInput {
            reason: "payback inputs must be finite".to_owned(),
        });
    }
    if initial_investment_t0 >= 0.0 {
        return Ok(Some(0.0));
    }
    let mut cumulative = initial_investment_t0;
    for (idx, &cf) in periodic_flows.iter().enumerate() {
        let prev = cumulative;
        cumulative += cf;
        if cumulative >= 0.0 {
            if cf <= 0.0 {
                return Ok(Some((idx + 1) as f64));
            }
            let frac = (-prev) / cf;
            return Ok(Some((idx as f64) + frac));
        }
    }
    Ok(None)
}

/// Discounted payback period (in periods) discounting each periodic flow at `rate`.
///
/// Returns `Ok(None)` if discounted cumulative cash flows never turn non-negative.
pub fn discounted_payback(
    rate: f64,
    initial_investment_t0: f64,
    periodic_flows: &[f64],
) -> Result<Option<f64>, SolverError> {
    if !rate.is_finite() || rate <= -1.0 {
        return Err(SolverError::InvalidInput {
            reason: "discount rate must be finite and greater than -100%".to_owned(),
        });
    }
    if !initial_investment_t0.is_finite() || periodic_flows.iter().any(|v| !v.is_finite()) {
        return Err(SolverError::InvalidInput {
            reason: "payback inputs must be finite".to_owned(),
        });
    }
    if initial_investment_t0 >= 0.0 {
        return Ok(Some(0.0));
    }
    let mut cumulative = initial_investment_t0;
    for (idx, &cf) in periodic_flows.iter().enumerate() {
        let period = i32::try_from(idx + 1).map_err(|_| SolverError::InvalidInput {
            reason: "too many payback periods".to_owned(),
        })?;
        let denom = (1.0 + rate).powi(period);
        if !denom.is_finite() || denom == 0.0 {
            return Err(SolverError::NonConvergence);
        }
        let disc_cf = cf / denom;
        let prev = cumulative;
        cumulative += disc_cf;
        if cumulative >= 0.0 {
            if disc_cf <= 0.0 {
                return Ok(Some((idx + 1) as f64));
            }
            let frac = (-prev) / disc_cf;
            return Ok(Some((idx as f64) + frac));
        }
    }
    Ok(None)
}

/// Fixed-payment loan amortization summary derived from `tvm::pmt`.
pub fn amortization_summary(
    rate_per_period: f64,
    periods: u32,
    principal: f64,
    residual_fv: f64,
    payment_at_start: bool,
) -> Result<AmortizationSummary, SolverError> {
    if periods == 0 || !principal.is_finite() || principal <= 0.0 {
        return Err(SolverError::InvalidInput {
            reason: "amortization requires positive principal and at least 1 period".to_owned(),
        });
    }
    let ptype = if payment_at_start { 1.0 } else { 0.0 };
    let payment = tvm::pmt(
        rate_per_period,
        f64::from(periods),
        principal,
        residual_fv,
        ptype,
    )
    .ok_or(SolverError::NonConvergence)?;
    let total_paid = (-payment) * f64::from(periods);
    let total_interest = total_paid - principal + residual_fv;
    Ok(AmortizationSummary {
        periodic_payment: payment,
        total_paid,
        total_interest,
        periods,
    })
}

/// Parse an ISO `YYYY-MM-DD` date into a serial day count (Howard Hinnant's civil algorithm).
pub fn parse_iso_date_days(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let date_part = trimmed.split('T').next().unwrap_or(trimmed);
    let mut parts = date_part.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1900..=9999).contains(&y) || !(1..=12).contains(&m) {
        return None;
    }
    let max_d = days_in_month(y, m);
    if d == 0 || d > max_d {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

fn parse_dated_flows(flows: &[DatedCashFlow]) -> Result<Vec<(i64, f64)>, SolverError> {
    if flows.len() < 2 {
        return Err(SolverError::InvalidInput {
            reason: "dated cash-flow analysis requires at least 2 entries".to_owned(),
        });
    }
    let mut parsed = Vec::with_capacity(flows.len());
    for item in flows {
        if !item.amount.is_finite() {
            return Err(SolverError::InvalidInput {
                reason: "dated cash-flow amount must be finite".to_owned(),
            });
        }
        let day = parse_iso_date_days(&item.date).ok_or_else(|| SolverError::InvalidInput {
            reason: format!("invalid ISO date '{}' in dated cash flows", item.date),
        })?;
        parsed.push((day, item.amount));
    }
    parsed.sort_by_key(|&(day, _)| day);
    Ok(parsed)
}

fn count_sign_changes(values: &[f64]) -> usize {
    let mut prev_sign = 0_i8;
    let mut changes = 0usize;
    for &v in values {
        let s = if v > 0.0 {
            1
        } else if v < 0.0 {
            -1
        } else {
            0
        };
        if s != 0 {
            if prev_sign != 0 && s != prev_sign {
                changes += 1;
            }
            prev_sign = s;
        }
    }
    changes
}

fn push_distinct_root(roots: &mut Vec<f64>, candidate: f64) {
    if candidate.is_finite()
        && candidate > -0.999_999
        && candidate <= 100.0
        && !roots
            .iter()
            .any(|&r| (r - candidate).abs() < DISTINCT_ROOT_EPS)
    {
        roots.push(candidate);
    }
}

fn solve_unique_rate<F>(
    eval_f: &F,
    guess: f64,
    multiple_sign_changes: bool,
) -> Result<f64, SolverError>
where
    F: Fn(f64) -> Option<(f64, f64)>,
{
    let mut roots: Vec<f64> = Vec::new();

    // Always scan bounded brackets when multiple sign changes exist so ambiguous roots
    // are caught deterministically instead of silently returning whichever root Newton hits first.
    if multiple_sign_changes {
        for win in SEARCH_GRID.windows(2) {
            if let Some(root) = bisect_bracket(eval_f, win[0], win[1]) {
                push_distinct_root(&mut roots, root);
            }
        }
        if roots.len() > 1 {
            roots.sort_by(f64::total_cmp);
            return Err(SolverError::AmbiguousRoots { roots });
        }
    }

    // Bounded Newton-Raphson from user guess (or 10% default).
    let start = if guess.is_finite() && guess > -0.99 && guess < 100.0 {
        guess
    } else {
        0.1
    };
    if let Some(root) = newton_search(eval_f, start) {
        push_distinct_root(&mut roots, root);
        if roots.len() > 1 {
            roots.sort_by(f64::total_cmp);
            return Err(SolverError::AmbiguousRoots { roots });
        }
        return Ok(root);
    }

    if let Some(&single) = roots.first() {
        return Ok(single);
    }

    // Full bracketed bisection fallback if Newton did not converge.
    for win in SEARCH_GRID.windows(2) {
        if let Some(root) = bisect_bracket(eval_f, win[0], win[1]) {
            push_distinct_root(&mut roots, root);
        }
    }
    match roots.len() {
        0 => Err(SolverError::NonConvergence),
        1 => Ok(roots[0]),
        _ => {
            roots.sort_by(f64::total_cmp);
            Err(SolverError::AmbiguousRoots { roots })
        }
    }
}

fn newton_search<F>(eval_f: &F, initial: f64) -> Option<f64>
where
    F: Fn(f64) -> Option<(f64, f64)>,
{
    let mut r = initial;
    for _ in 0..MAX_NEWTON_ITERS {
        let (f, df) = eval_f(r)?;
        if f.abs() < ROOT_TOL {
            return Some(r);
        }
        if df.abs() < 1e-14 {
            return None;
        }
        let next = r - f / df;
        if !next.is_finite() || next <= -0.999_999 || next > 100.0 {
            return None;
        }
        if (next - r).abs() < 1e-11 {
            let (f_check, _) = eval_f(next)?;
            if f_check.abs() < 1e-7 {
                return Some(next);
            }
        }
        r = next;
    }
    None
}

fn bisect_bracket<F>(eval_f: &F, mut lo: f64, mut hi: f64) -> Option<f64>
where
    F: Fn(f64) -> Option<(f64, f64)>,
{
    let (mut flo, _) = eval_f(lo)?;
    let (fhi, _) = eval_f(hi)?;
    if flo.abs() < ROOT_TOL {
        return Some(lo);
    }
    if fhi.abs() < ROOT_TOL {
        return Some(hi);
    }
    if flo.signum() == fhi.signum() {
        return None;
    }
    for _ in 0..MAX_BISECT_ITERS {
        let mid = 0.5 * (lo + hi);
        let (fmid, _) = eval_f(mid)?;
        if fmid.abs() < ROOT_TOL || (hi - lo).abs() < 1e-11 {
            return Some(mid);
        }
        if flo.signum() == fmid.signum() {
            lo = mid;
            flo = fmid;
        } else {
            hi = mid;
        }
    }
    Some(0.5 * (lo + hi))
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = i64::from(m) + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
