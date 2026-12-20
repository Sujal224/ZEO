//! Bounded 1D and 2D financial sensitivity / scenario analysis across
//! discount rate, revenue, costs, and growth (`ExcelIntelligence.md`).

use serde::{Deserialize, Serialize};

use crate::analytics::AnalyticsError;

use super::investments::investment_npv;
use super::money::{RoundingMode, format_minor_units, format_percentage, round_f64_to_i128};

/// Maximum points per sensitivity axis (max 25 x 25 = 625 cells).
pub const MAX_SENSITIVITY_AXIS_LEN: usize = 25;

/// Variable shocked across a sensitivity axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitivityVariable {
    DiscountRate,
    RevenueDeltaPct,
    CostDeltaPct,
    GrowthRate,
}

/// Output target evaluated inside a sensitivity grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitivityTarget {
    Npv,
    GrossProfit,
    GrossMargin,
    OperatingProfit,
}

/// Axis definition for a sensitivity table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensitivityAxis {
    pub variable: SensitivityVariable,
    pub label: String,
    /// Raw decimal values (e.g., `0.08`, `0.10`, `0.12` for 8%, 10%, 12%).
    pub values: Vec<f64>,
    pub formatted_values: Vec<String>,
}

/// Single evaluated scenario cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensitivityCell {
    pub row_index: usize,
    pub col_index: usize,
    pub value: Option<f64>,
    pub formatted: String,
}

/// Bounded sensitivity grid returned to callers and UI tables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensitivityTable {
    pub title: String,
    pub target: SensitivityTarget,
    pub currency: String,
    pub minor_unit_digits: u8,
    pub row_axis: SensitivityAxis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub col_axis: Option<SensitivityAxis>,
    pub base_value: Option<f64>,
    pub base_formatted: String,
    pub cells: Vec<SensitivityCell>,
}

/// Base model for investment NPV sensitivity (discount rate vs cash-flow growth or revenue shock).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvestmentSensitivityBase {
    pub initial_investment_t0: f64,
    pub periodic_flows: Vec<f64>,
    pub base_discount_rate: f64,
    pub currency: String,
    pub minor_unit_digits: u8,
}

/// Base model for profitability sensitivity (revenue delta vs cost delta).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfitabilitySensitivityBase {
    pub base_revenue_minor: i128,
    pub base_cogs_minor: i128,
    pub base_opex_minor: i128,
    pub currency: String,
    pub minor_unit_digits: u8,
}

/// Build a bounded 1D or 2D NPV sensitivity grid over discount rates and optional growth/revenue shocks.
pub fn build_investment_sensitivity(
    base: &InvestmentSensitivityBase,
    discount_rates: &[f64],
    growth_shocks: Option<&[f64]>,
    rounding: RoundingMode,
) -> Result<SensitivityTable, AnalyticsError> {
    validate_axis("discount_rates", discount_rates)?;
    if let Some(gs) = growth_shocks {
        validate_axis("growth_shocks", gs)?;
    }

    let scale = 10_f64.powi(i32::from(base.minor_unit_digits.min(6)));
    let format_money_f64 = |v: f64| -> String {
        round_f64_to_i128(v * scale, rounding).map_or_else(
            |_| format!("{v:.2}"),
            |m| format_minor_units(m, &base.currency, base.minor_unit_digits),
        )
    };

    let base_npv = investment_npv(
        base.base_discount_rate,
        base.initial_investment_t0,
        &base.periodic_flows,
    )
    .ok();
    let base_formatted = base_npv.map_or_else(|| "Undefined".to_owned(), &format_money_f64);

    let row_axis = SensitivityAxis {
        variable: SensitivityVariable::DiscountRate,
        label: "Discount Rate".to_owned(),
        values: discount_rates.to_vec(),
        formatted_values: discount_rates
            .iter()
            .map(|&r| format_percentage(r, 2, rounding))
            .collect(),
    };

    let (col_axis, cols): (Option<SensitivityAxis>, Vec<f64>) = match growth_shocks {
        Some(gs) => (
            Some(SensitivityAxis {
                variable: SensitivityVariable::GrowthRate,
                label: "Cash-Flow Growth Shock".to_owned(),
                values: gs.to_vec(),
                formatted_values: gs
                    .iter()
                    .map(|&g| format_percentage(g, 2, rounding))
                    .collect(),
            }),
            gs.to_vec(),
        ),
        None => (None, vec![0.0]),
    };

    let mut cells = Vec::with_capacity(discount_rates.len() * cols.len());
    for (r_idx, &rate) in discount_rates.iter().enumerate() {
        for (c_idx, &g) in cols.iter().enumerate() {
            let shocked_flows: Vec<f64> = base
                .periodic_flows
                .iter()
                .enumerate()
                .map(|(t, &cf)| {
                    if g == 0.0 {
                        cf
                    } else {
                        cf * (1.0 + g).powi(i32::try_from(t + 1).unwrap_or(1))
                    }
                })
                .collect();
            let val = investment_npv(rate, base.initial_investment_t0, &shocked_flows).ok();
            let formatted = val.map_or_else(|| "Undefined".to_owned(), &format_money_f64);
            cells.push(SensitivityCell {
                row_index: r_idx,
                col_index: c_idx,
                value: val,
                formatted,
            });
        }
    }

    Ok(SensitivityTable {
        title: "NPV Sensitivity Analysis".to_owned(),
        target: SensitivityTarget::Npv,
        currency: base.currency.clone(),
        minor_unit_digits: base.minor_unit_digits,
        row_axis,
        col_axis,
        base_value: base_npv,
        base_formatted,
        cells,
    })
}

/// Build a bounded 2D profitability sensitivity grid across revenue shocks and cost shocks.
pub fn build_profitability_sensitivity(
    base: &ProfitabilitySensitivityBase,
    target: SensitivityTarget,
    revenue_deltas: &[f64],
    cost_deltas: &[f64],
    rounding: RoundingMode,
) -> Result<SensitivityTable, AnalyticsError> {
    validate_axis("revenue_deltas", revenue_deltas)?;
    validate_axis("cost_deltas", cost_deltas)?;

    let eval_case = |rev_delta: f64, cost_delta: f64| -> (Option<f64>, String) {
        let rev_f = (base.base_revenue_minor as f64) * (1.0 + rev_delta);
        let cogs_f = (base.base_cogs_minor as f64) * (1.0 + cost_delta);
        let opex_f = (base.base_opex_minor as f64) * (1.0 + cost_delta);
        let Ok(rev) = round_f64_to_i128(rev_f, rounding) else {
            return (None, "Undefined".to_owned());
        };
        let Ok(cogs) = round_f64_to_i128(cogs_f, rounding) else {
            return (None, "Undefined".to_owned());
        };
        let Ok(opex) = round_f64_to_i128(opex_f, rounding) else {
            return (None, "Undefined".to_owned());
        };
        let gp = rev.saturating_sub(cogs);
        let op = gp.saturating_sub(opex);
        let scale = 10_f64.powi(i32::from(base.minor_unit_digits.min(6)));
        match target {
            SensitivityTarget::GrossProfit => (
                Some((gp as f64) / scale),
                format_minor_units(gp, &base.currency, base.minor_unit_digits),
            ),
            SensitivityTarget::OperatingProfit | SensitivityTarget::Npv => (
                Some((op as f64) / scale),
                format_minor_units(op, &base.currency, base.minor_unit_digits),
            ),
            SensitivityTarget::GrossMargin => {
                if rev == 0 {
                    (None, "Undefined".to_owned())
                } else {
                    let ratio = (gp as f64) / (rev as f64);
                    (Some(ratio), format_percentage(ratio, 2, rounding))
                }
            }
        }
    };

    let (base_value, base_formatted) = eval_case(0.0, 0.0);
    let row_axis = SensitivityAxis {
        variable: SensitivityVariable::RevenueDeltaPct,
        label: "Revenue Change".to_owned(),
        values: revenue_deltas.to_vec(),
        formatted_values: revenue_deltas
            .iter()
            .map(|&d| format_percentage(d, 2, rounding))
            .collect(),
    };
    let col_axis = SensitivityAxis {
        variable: SensitivityVariable::CostDeltaPct,
        label: "Cost Change".to_owned(),
        values: cost_deltas.to_vec(),
        formatted_values: cost_deltas
            .iter()
            .map(|&d| format_percentage(d, 2, rounding))
            .collect(),
    };

    let mut cells = Vec::with_capacity(revenue_deltas.len() * cost_deltas.len());
    for (r_idx, &rd) in revenue_deltas.iter().enumerate() {
        for (c_idx, &cd) in cost_deltas.iter().enumerate() {
            let (value, formatted) = eval_case(rd, cd);
            cells.push(SensitivityCell {
                row_index: r_idx,
                col_index: c_idx,
                value,
                formatted,
            });
        }
    }

    Ok(SensitivityTable {
        title: match target {
            SensitivityTarget::GrossMargin => {
                "Gross Margin Sensitivity (Revenue vs Cost)".to_owned()
            }
            SensitivityTarget::GrossProfit => {
                "Gross Profit Sensitivity (Revenue vs Cost)".to_owned()
            }
            _ => "Operating Profit Sensitivity (Revenue vs Cost)".to_owned(),
        },
        target,
        currency: base.currency.clone(),
        minor_unit_digits: base.minor_unit_digits,
        row_axis,
        col_axis: Some(col_axis),
        base_value,
        base_formatted,
        cells,
    })
}

fn validate_axis(name: &str, values: &[f64]) -> Result<(), AnalyticsError> {
    if values.is_empty() {
        return Err(AnalyticsError::InvalidPlan {
            reason: format!("sensitivity axis '{name}' must not be empty"),
        });
    }
    if values.len() > MAX_SENSITIVITY_AXIS_LEN {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "sensitivity axis '{name}' exceeds limit of {MAX_SENSITIVITY_AXIS_LEN} points"
            ),
        });
    }
    if values.iter().any(|v| !v.is_finite()) {
        return Err(AnalyticsError::InvalidPlan {
            reason: format!("sensitivity axis '{name}' contains non-finite values"),
        });
    }
    Ok(())
}
