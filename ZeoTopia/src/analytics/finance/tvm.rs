//! Foundational time-value-of-money (TVM) functions shared by formula evaluation
//! and Phase 4.5.5 financial modeling.

/// Net Present Value using end-of-period periodic cash flows (Excel `NPV(rate, v1, v2, ...)`).
pub(crate) fn npv(rate: f64, cash_flows: &[f64]) -> Option<f64> {
    if !rate.is_finite() || rate <= -1.0 || cash_flows.is_empty() {
        return None;
    }
    let mut total = 0.0_f64;
    for (idx, &cf) in cash_flows.iter().enumerate() {
        if !cf.is_finite() {
            return None;
        }
        let period = i32::try_from(idx + 1).ok()?;
        let denom = (1.0 + rate).powi(period);
        if !denom.is_finite() || denom == 0.0 {
            return None;
        }
        total += cf / denom;
    }
    total.is_finite().then_some(total)
}

/// Present Value matching Excel `PV(rate, nper, pmt, [fv], [type])`.
pub(crate) fn pv(rate: f64, nper: f64, pmt: f64, fv: f64, ptype: f64) -> Option<f64> {
    if !rate.is_finite() || !nper.is_finite() || !pmt.is_finite() || !fv.is_finite() {
        return None;
    }
    let timing = if ptype != 0.0 { 1.0 } else { 0.0 };
    let val = if rate.abs() < 1e-12 {
        -(fv + pmt * nper)
    } else {
        let factor = (1.0 + rate).powf(nper);
        if !factor.is_finite() || factor == 0.0 {
            return None;
        }
        -(fv + pmt * (1.0 + rate * timing) * (factor - 1.0) / rate) / factor
    };
    val.is_finite().then_some(val)
}

/// Future Value matching Excel `FV(rate, nper, pmt, [pv], [type])`.
pub(crate) fn fv(rate: f64, nper: f64, pmt: f64, pv_val: f64, ptype: f64) -> Option<f64> {
    if !rate.is_finite() || !nper.is_finite() || !pmt.is_finite() || !pv_val.is_finite() {
        return None;
    }
    let timing = if ptype != 0.0 { 1.0 } else { 0.0 };
    let val = if rate.abs() < 1e-12 {
        -(pv_val + pmt * nper)
    } else {
        let factor = (1.0 + rate).powf(nper);
        if !factor.is_finite() {
            return None;
        }
        -(pv_val * factor + pmt * (1.0 + rate * timing) * (factor - 1.0) / rate)
    };
    val.is_finite().then_some(val)
}

/// Periodic Payment matching Excel `PMT(rate, nper, pv, [fv], [type])`.
pub(crate) fn pmt(rate: f64, nper: f64, pv_val: f64, fv_val: f64, ptype: f64) -> Option<f64> {
    if !rate.is_finite()
        || !nper.is_finite()
        || nper == 0.0
        || !pv_val.is_finite()
        || !fv_val.is_finite()
    {
        return None;
    }
    let timing = if ptype != 0.0 { 1.0 } else { 0.0 };
    let val = if rate.abs() < 1e-12 {
        -(pv_val + fv_val) / nper
    } else {
        let factor = (1.0 + rate).powf(nper);
        let denom = (1.0 + rate * timing) * (factor - 1.0);
        if !factor.is_finite() || denom.abs() < 1e-15 {
            return None;
        }
        -(fv_val + pv_val * factor) * rate / denom
    };
    val.is_finite().then_some(val)
}

/// Internal Rate of Return matching Excel `IRR(values, [guess])` via bounded Newton + bisection.
///
/// Requires at least one positive and one negative cash flow (sign change).
pub(crate) fn irr(cash_flows: &[f64], guess: f64) -> Option<f64> {
    if cash_flows.len() < 2 || cash_flows.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let has_pos = cash_flows.iter().any(|&v| v > 0.0);
    let has_neg = cash_flows.iter().any(|&v| v < 0.0);
    if !has_pos || !has_neg {
        return None;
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
                df -= (f64::from(t)) * cf / (denom * base);
            }
        }
        (f.is_finite() && df.is_finite()).then_some((f, df))
    };

    // Bounded Newton-Raphson first.
    let mut r = if guess.is_finite() && guess > -0.99 && guess < 100.0 {
        guess
    } else {
        0.1
    };
    for _ in 0..80 {
        if let Some((f, df)) = eval_f(r) {
            if f.abs() < 1e-10 {
                return Some(r);
            }
            if df.abs() < 1e-14 {
                break;
            }
            let next = r - f / df;
            if !next.is_finite() || next <= -0.999_999 || next > 1_000.0 {
                break;
            }
            if (next - r).abs() < 1e-11 {
                return Some(next);
            }
            r = next;
        } else {
            break;
        }
    }

    // Bounded bisection fallback across bracketed intervals.
    let brackets = [
        (-0.99, 0.0),
        (0.0, 0.5),
        (0.5, 2.0),
        (2.0, 10.0),
        (10.0, 100.0),
    ];
    for (mut lo, mut hi) in brackets {
        let Some((mut flo, _)) = eval_f(lo) else {
            continue;
        };
        let Some((fhi, _)) = eval_f(hi) else {
            continue;
        };
        if flo.abs() < 1e-10 {
            return Some(lo);
        }
        if fhi.abs() < 1e-10 {
            return Some(hi);
        }
        if flo.signum() == fhi.signum() {
            continue;
        }
        for _ in 0..100 {
            let mid = 0.5 * (lo + hi);
            let Some((fmid, _)) = eval_f(mid) else {
                break;
            };
            if fmid.abs() < 1e-10 || (hi - lo).abs() < 1e-11 {
                return Some(mid);
            }
            if flo.signum() == fmid.signum() {
                lo = mid;
                flo = fmid;
            } else {
                hi = mid;
            }
        }
    }
    None
}
