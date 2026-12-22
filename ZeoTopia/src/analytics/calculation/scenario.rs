//! Immutable scenario simulation, exact affine parity inversion, and allowlisted
//! finance solver adapters for calculation graph v1 (`Astra.md` §4 & Phase 6).
//!
//! Discount simulations and affine inversions use exact reduced [`ExactRational`]
//! arithmetic with zero-residual substitution proof. Nonlinear finance solvers
//! remain explicitly labeled [`PrecisionStatus::Approximate`] with fresh residual checks.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::analytics::calculation::values::{
    ExactRational, ExactValue, PrecisionStatus, UndefinedReason, ValueError,
};
use crate::analytics::finance::investments::{SolverError, irr_checked};

/// Typed diagnostic returned by scenario simulation and affine inversion.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ScenarioError {
    #[error("discount rate must be within [0, 1]")]
    RateOutOfDomain,

    #[error("cannot invert discount rate when revenue is zero")]
    ZeroRevenue,

    #[error("negative revenue requires an explicit economic interpretation before inversion")]
    NegativeRevenue,

    #[error("exact parity rate {required_rate} is outside [0, 1] and therefore infeasible")]
    Infeasible { required_rate: String },

    #[error("exact arithmetic error: {0}")]
    Math(#[from] ValueError),

    #[error("allowlisted finance solver refused or failed: {0}")]
    FinanceSolver(String),

    #[error("finance solver residual check failed")]
    ResidualCheckFailed,
}

/// Result of simulating a fixed-cost additional discount `d` on baseline `(R, C)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscountSimulation {
    pub baseline_revenue: ExactRational,
    pub baseline_cost: ExactRational,
    pub baseline_profit: ExactRational,
    pub discount_rate: ExactRational,
    pub revenue: ExactRational,
    pub cost: ExactRational,
    pub profit: ExactRational,
    pub margin: ExactValue,
}

/// Result of solving `R * (1 - d) - C = P` exactly for the parity discount rate `d`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParitySolution {
    pub discount_rate: ExactRational,
    pub simulated_revenue: ExactRational,
    pub cost: ExactRational,
    pub target_profit: ExactRational,
    pub simulated_profit: ExactRational,
    pub margin: ExactValue,
    pub substitution_residual: ExactRational,
}

/// Result from an allowlisted approximate nonlinear finance solver.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoundedIrrResult {
    pub rate: f64,
    pub precision: PrecisionStatus,
    pub abs_npv_residual: f64,
    pub tolerance: f64,
}

/// Simulate an immutable additional discount `discount_rate` (in `[0, 1]`) on `revenue`,
/// holding `cost` fixed. Never mutates the baseline values.
pub fn simulate_fixed_cost_discount(
    revenue: ExactRational,
    cost: ExactRational,
    discount_rate: ExactRational,
) -> Result<DiscountSimulation, ScenarioError> {
    if discount_rate.checked_cmp(ExactRational::ZERO)?.is_lt()
        || discount_rate.checked_cmp(ExactRational::ONE)?.is_gt()
    {
        return Err(ScenarioError::RateOutOfDomain);
    }

    let baseline_profit = revenue.checked_sub(cost)?;
    let factor = ExactRational::ONE.checked_sub(discount_rate)?;
    let sim_rev = revenue.checked_mul(factor)?;
    let sim_profit = sim_rev.checked_sub(cost)?;
    let margin = if sim_rev.is_zero() {
        ExactValue::Undefined(UndefinedReason::ZeroDenominator)
    } else if sim_rev.num() < 0 {
        ExactValue::Undefined(UndefinedReason::DomainError)
    } else {
        ExactValue::Ratio(sim_profit.checked_div(sim_rev)?)
    };

    Ok(DiscountSimulation {
        baseline_revenue: revenue,
        baseline_cost: cost,
        baseline_profit,
        discount_rate,
        revenue: sim_rev,
        cost,
        profit: sim_profit,
        margin,
    })
}

/// Compute the exact affine parity discount `d = (G - P) / R` that reduces profit `G = R - C`
/// to exactly `target_profit = P`, verifying zero substitution residual.
///
/// Does not clip infeasible rates outside `[0, 1]`.
pub fn solve_parity_discount(
    revenue: ExactRational,
    cost: ExactRational,
    target_profit: ExactRational,
) -> Result<ParitySolution, ScenarioError> {
    if revenue.is_zero() {
        return Err(ScenarioError::ZeroRevenue);
    }
    if revenue.num() < 0 {
        return Err(ScenarioError::NegativeRevenue);
    }

    let baseline_profit = revenue.checked_sub(cost)?;
    let gap = baseline_profit.checked_sub(target_profit)?;
    let d = gap.checked_div(revenue)?;

    if d.checked_cmp(ExactRational::ZERO)?.is_lt() || d.checked_cmp(ExactRational::ONE)?.is_gt() {
        return Err(ScenarioError::Infeasible {
            required_rate: d.to_fraction_string(),
        });
    }

    let sim = simulate_fixed_cost_discount(revenue, cost, d)?;
    let residual = sim.profit.checked_sub(target_profit)?;
    if !residual.is_zero() {
        return Err(ScenarioError::ResidualCheckFailed);
    }

    Ok(ParitySolution {
        discount_rate: d,
        simulated_revenue: sim.revenue,
        cost,
        target_profit,
        simulated_profit: sim.profit,
        margin: sim.margin,
        substitution_residual: residual,
    })
}

/// Evaluate exact profit residual `R * (1 - d) - C - P` for any candidate rate `d`
/// (e.g. proving a rounded display rate like `38.33%` leaves a nonzero residual `0.01`).
pub fn substitution_residual(
    revenue: ExactRational,
    cost: ExactRational,
    target_profit: ExactRational,
    candidate_rate: ExactRational,
) -> Result<ExactRational, ScenarioError> {
    let sim = simulate_fixed_cost_discount(revenue, cost, candidate_rate)?;
    Ok(sim.profit.checked_sub(target_profit)?)
}

/// Allowlisted bounded nonlinear IRR solver adapter delegating to `finance::investments::irr_checked`.
///
/// Always labels output [`PrecisionStatus::Approximate`] and verifies a fresh NPV residual
/// `|NPV(r)| <= 1e-9 + 1e-12 * sum(|cf|)`.
pub fn solve_irr_bounded(
    cash_flows: &[f64],
    guess: f64,
) -> Result<BoundedIrrResult, ScenarioError> {
    let rate = irr_checked(cash_flows, guess).map_err(|err| match err {
        SolverError::InvalidSignConvention => {
            ScenarioError::FinanceSolver("invalid_sign_convention".to_owned())
        }
        SolverError::NonConvergence => ScenarioError::FinanceSolver("non_convergence".to_owned()),
        SolverError::AmbiguousRoots { roots } => {
            ScenarioError::FinanceSolver(format!("ambiguous_roots:{}", roots.len()))
        }
        SolverError::InvalidInput { reason } => {
            ScenarioError::FinanceSolver(format!("invalid_input:{reason}"))
        }
    })?;

    if !rate.is_finite() || rate <= -1.0 {
        return Err(ScenarioError::ResidualCheckFailed);
    }
    let scale: f64 = cash_flows.iter().map(|c| c.abs()).sum();
    let tolerance = 1e-9 + 1e-12 * scale;
    let base = 1.0 + rate;
    let mut residual = 0.0;
    for (i, &cf) in cash_flows.iter().enumerate() {
        let t = i32::try_from(i).map_err(|_| ScenarioError::ResidualCheckFailed)?;
        residual += cf / base.powi(t);
    }
    let abs_res = residual.abs();
    if !abs_res.is_finite() || abs_res > tolerance {
        return Err(ScenarioError::ResidualCheckFailed);
    }

    Ok(BoundedIrrResult {
        rate,
        precision: PrecisionStatus::Approximate,
        abs_npv_residual: abs_res,
        tolerance,
    })
}
