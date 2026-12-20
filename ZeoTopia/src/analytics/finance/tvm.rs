//! Foundational time-value-of-money (TVM) functions shared by formula evaluation
//! and Phase 4.5.5 investment / lending verification.

/// Net Present Value using end-of-period periodic cash flows (Excel `NPV(rate, v1, v2, ...)`).
#[must_use]
pub fn npv(rate: f64, cash_flows: &[f64]) -> Option<f64> {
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
#[must_use]
pub fn pv(rate: f64, nper: f64, pmt: f64, fv: f64, ptype: f64) -> Option<f64> {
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
#[must_use]
pub fn fv(rate: f64, nper: f64, pmt: f64, pv_val: f64, ptype: f64) -> Option<f64> {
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
#[must_use]
pub fn pmt(rate: f64, nper: f64, pv_val: f64, fv_val: f64, ptype: f64) -> Option<f64> {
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

/// Internal Rate of Return matching Excel `IRR(values, [guess])` via bounded solver.
///
/// Delegates to `investments::irr_checked` so sign-change checks, ambiguous-root
/// detection, and bounded convergence are consistent everywhere.
#[must_use]
pub fn irr(cash_flows: &[f64], guess: f64) -> Option<f64> {
    super::investments::irr_checked(cash_flows, guess).ok()
}
