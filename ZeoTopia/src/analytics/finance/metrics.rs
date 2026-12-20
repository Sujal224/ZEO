//! Checked business-finance calculators operating on aggregated minor units:
//! profitability, margins, break-even, growth (MoM/QoQ/YoY/CAGR), budget variance,
//! expense driver analysis, cash flows, and balance-sheet/return ratios.

use serde::{Deserialize, Serialize};

use crate::analytics::AnalyticsError;

use super::money::{
    MoneyAmount, RoundingMode, SafeIntJson, format_minor_units, format_percentage, format_ratio,
    round_f64,
};
use super::types::{FinancialMetric, FinancialMetricKind, FinancialMetricValue};

/// Aggregated inputs for profitability, contribution, AOV, and break-even analysis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfitabilityInput {
    pub revenue: MoneyAmount,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cogs: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable_costs: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operating_expenses: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_costs: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interest_and_taxes: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units_sold: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<String>,
}

/// Verified profitability output preserving exact minor units and accounting identities.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfitabilityResult {
    pub metrics: Vec<FinancialMetric>,
    pub identities_verified: Vec<String>,
}

/// Compute revenue, AOV, contribution, gross/operating/net profit & margins, and break-even units
/// strictly from aggregated components (never averaging per-row ratios).
pub fn compute_profitability(
    input: &ProfitabilityInput,
    rounding: RoundingMode,
) -> Result<ProfitabilityResult, AnalyticsError> {
    let mut metrics = Vec::new();
    let mut identities = Vec::new();
    let currency = &input.revenue.currency;
    let digits = input.revenue.minor_unit_digits;
    let period = input.period.clone();

    metrics.push(money_metric(
        FinancialMetricKind::Revenue,
        "Revenue",
        &input.revenue,
        "Aggregated net revenue (refunds preserved, confirmed subtotals excluded)",
        period.clone(),
    ));

    // Average Order Value = Revenue / Orders.
    if let Some(orders) = input.order_count {
        let value = if orders == 0 {
            FinancialMetricValue::Undefined {
                reason: "undefined denominator: order count is 0".to_owned(),
            }
        } else {
            let aov_minor = super::money::checked_div_round_i128(
                input.revenue.minor_units,
                i128::from(orders),
                rounding,
            )?;
            let aov = MoneyAmount::new(aov_minor, currency, digits);
            FinancialMetricValue::Money {
                minor_units: SafeIntJson::new(aov.minor_units),
                currency: aov.currency.clone(),
                minor_unit_digits: aov.minor_unit_digits,
                formatted: aov.format_display(),
            }
        };
        metrics.push(FinancialMetric {
            kind: FinancialMetricKind::AverageOrderValue,
            label: "Average Order Value".to_owned(),
            value,
            formula_note: "Revenue / Orders".to_owned(),
            period: period.clone(),
            favorable: None,
            verified: true,
        });
    }

    // Contribution & Contribution Margin = Revenue - Variable Costs.
    if let Some(var_cost) = &input.variable_costs {
        let contribution = input.revenue.checked_sub(var_cost)?;
        debug_assert_eq!(
            contribution.minor_units + var_cost.minor_units,
            input.revenue.minor_units
        );
        identities.push("contribution == revenue - variable_costs".to_owned());
        metrics.push(money_metric(
            FinancialMetricKind::Contribution,
            "Contribution",
            &contribution,
            "Revenue - Variable Costs",
            period.clone(),
        ));
        metrics.push(margin_metric(
            FinancialMetricKind::ContributionMargin,
            "Contribution Margin",
            contribution.minor_units,
            input.revenue.minor_units,
            "Contribution / Revenue",
            period.clone(),
            rounding,
        ));

        // Break-even units = Fixed Costs / Unit Contribution Margin.
        if let (Some(fixed), Some(units)) = (&input.fixed_costs, input.units_sold) {
            fixed.ensure_compatible(&input.revenue)?;
            let be_val = if !units.is_finite() || units <= 0.0 {
                FinancialMetricValue::Undefined {
                    reason: "undefined denominator: units sold must be positive".to_owned(),
                }
            } else {
                let unit_cm = (contribution.minor_units as f64) / units;
                if !unit_cm.is_finite() || unit_cm <= 0.0 {
                    FinancialMetricValue::Undefined {
                        reason: "undefined break-even: unit contribution margin is <= 0".to_owned(),
                    }
                } else {
                    let be_units = (fixed.minor_units as f64) / unit_cm;
                    let rounded = round_f64(be_units, 2, rounding);
                    FinancialMetricValue::Quantity {
                        value: be_units,
                        unit: "units".to_owned(),
                        formatted: format!("{rounded:.2} units"),
                    }
                }
            };
            metrics.push(FinancialMetric {
                kind: FinancialMetricKind::BreakEvenUnits,
                label: "Break-Even Units".to_owned(),
                value: be_val,
                formula_note: "Fixed Costs / (Contribution / Units Sold)".to_owned(),
                period: period.clone(),
                favorable: None,
                verified: true,
            });
        }
    }

    // Gross Profit & Gross Margin = Revenue - COGS.
    let gross_profit = if let Some(cogs) = &input.cogs {
        let gp = input.revenue.checked_sub(cogs)?;
        identities.push("gross_profit == revenue - cogs".to_owned());
        metrics.push(money_metric(
            FinancialMetricKind::GrossProfit,
            "Gross Profit",
            &gp,
            "Revenue - Cost of Goods Sold",
            period.clone(),
        ));
        metrics.push(margin_metric(
            FinancialMetricKind::GrossMargin,
            "Gross Margin",
            gp.minor_units,
            input.revenue.minor_units,
            "Gross Profit / Revenue",
            period.clone(),
            rounding,
        ));
        Some(gp)
    } else {
        None
    };

    // Operating Profit & Operating Margin = Gross Profit - Operating Expenses.
    let operating_profit =
        if let (Some(gp), Some(opex)) = (&gross_profit, &input.operating_expenses) {
            let op = gp.checked_sub(opex)?;
            identities.push("operating_profit == gross_profit - operating_expenses".to_owned());
            metrics.push(money_metric(
                FinancialMetricKind::OperatingProfit,
                "Operating Profit",
                &op,
                "Gross Profit - Operating Expenses",
                period.clone(),
            ));
            metrics.push(margin_metric(
                FinancialMetricKind::OperatingMargin,
                "Operating Margin",
                op.minor_units,
                input.revenue.minor_units,
                "Operating Profit / Revenue",
                period.clone(),
                rounding,
            ));
            Some(op)
        } else {
            None
        };

    // Net Profit & Net Margin = Operating Profit - Interest & Taxes.
    if let (Some(op), Some(it)) = (&operating_profit, &input.interest_and_taxes) {
        let np = op.checked_sub(it)?;
        identities.push("net_profit == operating_profit - interest_and_taxes".to_owned());
        metrics.push(money_metric(
            FinancialMetricKind::NetProfit,
            "Net Profit",
            &np,
            "Operating Profit - Interest and Taxes",
            period.clone(),
        ));
        metrics.push(margin_metric(
            FinancialMetricKind::NetMargin,
            "Net Margin",
            np.minor_units,
            input.revenue.minor_units,
            "Net Profit / Revenue",
            period,
            rounding,
        ));
    }

    Ok(ProfitabilityResult {
        metrics,
        identities_verified: identities,
    })
}

/// Cadence for period-over-period growth analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrowthCadence {
    Mom,
    Qoq,
    Yoy,
}

/// Single ordered period point for growth calculation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrowthPeriodPoint {
    pub period: String,
    pub amount: MoneyAmount,
}

/// Computed period-over-period growth point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrowthComparison {
    pub period: String,
    pub prior_period: String,
    pub delta: MoneyAmount,
    pub growth_metric: FinancialMetric,
}

/// Compute MoM / QoQ / YoY growth across ordered period totals.
///
/// Uses exact checked subtraction and reports undefined percentage growth when the prior period is 0.
pub fn compute_period_growth(
    points: &[GrowthPeriodPoint],
    cadence: GrowthCadence,
    rounding: RoundingMode,
) -> Result<Vec<GrowthComparison>, AnalyticsError> {
    if points.len() < 2 {
        return Ok(Vec::new());
    }
    let (kind, label) = match cadence {
        GrowthCadence::Mom => (FinancialMetricKind::GrowthMom, "MoM Growth"),
        GrowthCadence::Qoq => (FinancialMetricKind::GrowthQoq, "QoQ Growth"),
        GrowthCadence::Yoy => (FinancialMetricKind::GrowthYoy, "YoY Growth"),
    };
    let mut out = Vec::with_capacity(points.len() - 1);
    for win in points.windows(2) {
        let prev = &win[0];
        let curr = &win[1];
        let delta = curr.amount.checked_sub(&prev.amount)?;
        let value = if prev.amount.minor_units == 0 {
            FinancialMetricValue::Undefined {
                reason: format!(
                    "undefined growth rate: prior period '{}' value is 0",
                    prev.period
                ),
            }
        } else {
            let ratio = (delta.minor_units as f64) / (prev.amount.minor_units.abs() as f64);
            FinancialMetricValue::Percentage {
                ratio,
                formatted: format_percentage(ratio, 2, rounding),
            }
        };
        out.push(GrowthComparison {
            period: curr.period.clone(),
            prior_period: prev.period.clone(),
            delta,
            growth_metric: FinancialMetric {
                kind,
                label: label.to_owned(),
                value,
                formula_note: format!("({} - {}) / |{}|", curr.period, prev.period, prev.period),
                period: Some(curr.period.clone()),
                favorable: None,
                verified: true,
            },
        });
    }
    Ok(out)
}

/// Compound Annual Growth Rate: `(end / start)^(1 / periods) - 1`.
pub fn compute_cagr(
    start: &MoneyAmount,
    end: &MoneyAmount,
    periods: f64,
    rounding: RoundingMode,
) -> Result<FinancialMetric, AnalyticsError> {
    start.ensure_compatible(end)?;
    let value = if !periods.is_finite() || periods <= 0.0 {
        FinancialMetricValue::Undefined {
            reason: "undefined CAGR: number of compounding periods must be positive".to_owned(),
        }
    } else if start.minor_units <= 0 || end.minor_units <= 0 {
        FinancialMetricValue::Undefined {
            reason: "undefined CAGR: start and end values must both be strictly positive"
                .to_owned(),
        }
    } else {
        let ratio =
            ((end.minor_units as f64) / (start.minor_units as f64)).powf(1.0 / periods) - 1.0;
        if ratio.is_finite() {
            FinancialMetricValue::Percentage {
                ratio,
                formatted: format_percentage(ratio, 2, rounding),
            }
        } else {
            FinancialMetricValue::Undefined {
                reason: "undefined CAGR: non-finite result".to_owned(),
            }
        }
    };
    Ok(FinancialMetric {
        kind: FinancialMetricKind::Cagr,
        label: "CAGR".to_owned(),
        value,
        formula_note: "(End / Start)^(1 / Periods) - 1".to_owned(),
        period: None,
        favorable: None,
        verified: true,
    })
}

/// Account polarity controlling whether a positive `actual - budget` variance is favorable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    /// Higher actual than budget is favorable (e.g., revenue, profit).
    Revenue,
    /// Higher actual than budget is unfavorable / overspend (e.g., expense, cost).
    Expense,
}

/// Input for actual-versus-budget variance analysis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VarianceInput {
    pub label: String,
    pub account_kind: AccountKind,
    pub actual: MoneyAmount,
    pub budget: MoneyAmount,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<String>,
}

/// Verified budget variance output (`actual - budget` and percentage variance).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VarianceResult {
    pub variance_amount: FinancialMetric,
    pub variance_pct: FinancialMetric,
    pub favorable: bool,
    pub identity_verified: String,
}

/// Compute `actual - budget`, percentage variance, and favorability.
///
/// Example (`ExcelIntelligence.md`): `₹92,000` actual vs `₹80,000` budget (Expense)
/// gives `+₹12,000` and `+15.00%` overspend (`favorable = false`).
pub fn compute_variance(
    input: &VarianceInput,
    rounding: RoundingMode,
) -> Result<VarianceResult, AnalyticsError> {
    let diff = input.actual.checked_sub(&input.budget)?;
    let favorable = match input.account_kind {
        AccountKind::Revenue => diff.minor_units >= 0,
        AccountKind::Expense => diff.minor_units <= 0,
    };

    let variance_amount = FinancialMetric {
        kind: FinancialMetricKind::BudgetVariance,
        label: format!("{} Variance", input.label),
        value: FinancialMetricValue::Money {
            minor_units: SafeIntJson::new(diff.minor_units),
            currency: diff.currency.clone(),
            minor_unit_digits: diff.minor_unit_digits,
            formatted: diff.format_display(),
        },
        formula_note: "Actual - Budget".to_owned(),
        period: input.period.clone(),
        favorable: Some(favorable),
        verified: true,
    };

    let pct_val = if input.budget.minor_units == 0 {
        FinancialMetricValue::Undefined {
            reason: "undefined denominator: budget is 0".to_owned(),
        }
    } else {
        let ratio = (diff.minor_units as f64) / (input.budget.minor_units.abs() as f64);
        FinancialMetricValue::Percentage {
            ratio,
            formatted: format_percentage(ratio, 2, rounding),
        }
    };
    let variance_pct = FinancialMetric {
        kind: FinancialMetricKind::BudgetVariancePct,
        label: format!("{} Variance %", input.label),
        value: pct_val,
        formula_note: "(Actual - Budget) / |Budget|".to_owned(),
        period: input.period.clone(),
        favorable: Some(favorable),
        verified: true,
    };

    Ok(VarianceResult {
        variance_amount,
        variance_pct,
        favorable,
        identity_verified: "variance == actual - budget".to_owned(),
    })
}

/// Category expense line item for share and driver contribution analysis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExpenseCategoryItem {
    pub category: String,
    pub amount: MoneyAmount,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_amount: Option<MoneyAmount>,
}

/// Verified expense share & period-over-period change driver.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExpenseDriverItem {
    pub category: String,
    pub amount: MoneyAmount,
    pub share_metric: FinancialMetric,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_from_prior: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contribution_to_total_change_pct: Option<f64>,
}

/// Compute verified expense category shares and period-over-period change contributions.
pub fn compute_expense_analysis(
    items: &[ExpenseCategoryItem],
    rounding: RoundingMode,
) -> Result<(MoneyAmount, Vec<ExpenseDriverItem>), AnalyticsError> {
    let Some(first) = items.first() else {
        return Err(AnalyticsError::InvalidPlan {
            reason: "expense analysis requires at least one category".to_owned(),
        });
    };
    let mut total = MoneyAmount::new(0, &first.amount.currency, first.amount.minor_unit_digits);
    let mut total_delta: i128 = 0;
    let mut has_prior = false;
    for item in items {
        total = total.checked_add(&item.amount)?;
        if let Some(prior) = &item.prior_amount {
            let d = item.amount.checked_sub(prior)?;
            total_delta = total_delta.checked_add(d.minor_units).ok_or_else(|| {
                AnalyticsError::LimitExceeded {
                    reason: "expense delta overflow".to_owned(),
                }
            })?;
            has_prior = true;
        }
    }

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let share_metric = margin_metric(
            FinancialMetricKind::ExpenseShare,
            &format!("{} Share", item.category),
            item.amount.minor_units,
            total.minor_units,
            "Category Expense / Total Expense",
            None,
            rounding,
        );
        let delta_from_prior = match &item.prior_amount {
            Some(prior) => Some(item.amount.checked_sub(prior)?),
            None => None,
        };
        let contribution_to_total_change_pct = if has_prior && total_delta != 0 {
            delta_from_prior
                .as_ref()
                .map(|d| (d.minor_units as f64) / (total_delta as f64))
        } else {
            None
        };
        out.push(ExpenseDriverItem {
            category: item.category.clone(),
            amount: item.amount.clone(),
            share_metric,
            delta_from_prior,
            contribution_to_total_change_pct,
        });
    }
    Ok((total, out))
}

/// Ordered period cash-flow input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CashFlowPeriodInput {
    pub period: String,
    pub inflows: MoneyAmount,
    pub outflows: MoneyAmount,
}

/// Verified cash-flow period row with net and cumulative balance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CashFlowPeriodResult {
    pub period: String,
    pub inflows: MoneyAmount,
    pub outflows: MoneyAmount,
    pub net_cash_flow: MoneyAmount,
    pub cumulative_balance: MoneyAmount,
}

/// Verified multi-period cash-flow summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CashFlowSummary {
    pub periods: Vec<CashFlowPeriodResult>,
    pub total_inflows: MoneyAmount,
    pub total_outflows: MoneyAmount,
    pub total_net_cash_flow: MoneyAmount,
    pub ending_balance: MoneyAmount,
    pub metrics: Vec<FinancialMetric>,
    pub identities_verified: Vec<String>,
}

/// Compute inflows, outflows, net cash flows, and cumulative running balances across ordered periods.
pub fn compute_cash_flow(
    periods: &[CashFlowPeriodInput],
    opening_balance: Option<&MoneyAmount>,
) -> Result<CashFlowSummary, AnalyticsError> {
    let Some(first) = periods.first() else {
        return Err(AnalyticsError::InvalidPlan {
            reason: "cash-flow analysis requires at least one period".to_owned(),
        });
    };
    let currency = &first.inflows.currency;
    let digits = first.inflows.minor_unit_digits;

    let mut running = match opening_balance {
        Some(ob) => {
            ob.ensure_compatible(&first.inflows)?;
            ob.clone()
        }
        None => MoneyAmount::new(0, currency, digits),
    };
    let mut total_inflows = MoneyAmount::new(0, currency, digits);
    let mut total_outflows = MoneyAmount::new(0, currency, digits);
    let mut rows = Vec::with_capacity(periods.len());

    for p in periods {
        let net = p.inflows.checked_sub(&p.outflows)?;
        running = running.checked_add(&net)?;
        total_inflows = total_inflows.checked_add(&p.inflows)?;
        total_outflows = total_outflows.checked_add(&p.outflows)?;
        rows.push(CashFlowPeriodResult {
            period: p.period.clone(),
            inflows: p.inflows.clone(),
            outflows: p.outflows.clone(),
            net_cash_flow: net,
            cumulative_balance: running.clone(),
        });
    }

    let total_net = total_inflows.checked_sub(&total_outflows)?;
    let opening_minor = opening_balance.map_or(0, |o| o.minor_units);
    let expected_end = opening_minor
        .checked_add(total_net.minor_units)
        .ok_or_else(|| AnalyticsError::LimitExceeded {
            reason: "cumulative cash balance overflow".to_owned(),
        })?;
    if running.minor_units != expected_end {
        return Err(AnalyticsError::ExecutionFailed {
            reason: "cash-flow cumulative balance identity mismatch".to_owned(),
        });
    }

    let metrics = vec![
        money_metric(
            FinancialMetricKind::CashInflows,
            "Total Cash Inflows",
            &total_inflows,
            "Sum of period cash inflows",
            None,
        ),
        money_metric(
            FinancialMetricKind::CashOutflows,
            "Total Cash Outflows",
            &total_outflows,
            "Sum of period cash outflows",
            None,
        ),
        money_metric(
            FinancialMetricKind::NetCashFlow,
            "Net Cash Flow",
            &total_net,
            "Total Cash Inflows - Total Cash Outflows",
            None,
        ),
        money_metric(
            FinancialMetricKind::CumulativeCashBalance,
            "Ending Cumulative Balance",
            &running,
            "Opening Balance + Cumulative Net Cash Flow",
            None,
        ),
    ];

    Ok(CashFlowSummary {
        periods: rows,
        total_inflows,
        total_outflows,
        total_net_cash_flow: total_net,
        ending_balance: running,
        metrics,
        identities_verified: vec![
            "net_cash_flow == inflows - outflows".to_owned(),
            "ending_balance == opening_balance + sum(net_cash_flow)".to_owned(),
        ],
    })
}

/// Inputs for liquidity and return ratios.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BalanceRatiosInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_assets: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_liabilities: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_income: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub investment_cost: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_assets: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shareholders_equity: Option<MoneyAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<String>,
}

/// Compute Working Capital, Current Ratio, Quick Ratio, ROI, ROA, and ROE.
pub fn compute_ratios(
    input: &BalanceRatiosInput,
    rounding: RoundingMode,
) -> Result<(Vec<FinancialMetric>, Vec<String>), AnalyticsError> {
    let mut metrics = Vec::new();
    let mut identities = Vec::new();
    let period = input.period.clone();

    if let (Some(ca), Some(cl)) = (&input.current_assets, &input.current_liabilities) {
        let wc = ca.checked_sub(cl)?;
        identities.push("working_capital == current_assets - current_liabilities".to_owned());
        metrics.push(money_metric(
            FinancialMetricKind::WorkingCapital,
            "Working Capital",
            &wc,
            "Current Assets - Current Liabilities",
            period.clone(),
        ));
        metrics.push(ratio_metric(
            FinancialMetricKind::CurrentRatio,
            "Current Ratio",
            ca.minor_units,
            cl.minor_units,
            "Current Assets / Current Liabilities",
            period.clone(),
            rounding,
        ));
        if let Some(inv) = &input.inventory {
            let quick_assets = ca.checked_sub(inv)?;
            metrics.push(ratio_metric(
                FinancialMetricKind::QuickRatio,
                "Quick Ratio",
                quick_assets.minor_units,
                cl.minor_units,
                "(Current Assets - Inventory) / Current Liabilities",
                period.clone(),
                rounding,
            ));
        }
    }

    if let Some(ni) = &input.net_income {
        if let Some(cost) = &input.investment_cost {
            ni.ensure_compatible(cost)?;
            metrics.push(margin_metric(
                FinancialMetricKind::Roi,
                "ROI",
                ni.minor_units,
                cost.minor_units,
                "Net Gain / Investment Cost",
                period.clone(),
                rounding,
            ));
        }
        if let Some(assets) = &input.total_assets {
            ni.ensure_compatible(assets)?;
            metrics.push(margin_metric(
                FinancialMetricKind::Roa,
                "ROA",
                ni.minor_units,
                assets.minor_units,
                "Net Income / Total Assets",
                period.clone(),
                rounding,
            ));
        }
        if let Some(equity) = &input.shareholders_equity {
            ni.ensure_compatible(equity)?;
            metrics.push(margin_metric(
                FinancialMetricKind::Roe,
                "ROE",
                ni.minor_units,
                equity.minor_units,
                "Net Income / Shareholders' Equity",
                period,
                rounding,
            ));
        }
    }

    Ok((metrics, identities))
}

fn money_metric(
    kind: FinancialMetricKind,
    label: &str,
    amount: &MoneyAmount,
    formula_note: &str,
    period: Option<String>,
) -> FinancialMetric {
    FinancialMetric {
        kind,
        label: label.to_owned(),
        value: FinancialMetricValue::Money {
            minor_units: SafeIntJson::new(amount.minor_units),
            currency: amount.currency.clone(),
            minor_unit_digits: amount.minor_unit_digits,
            formatted: format_minor_units(
                amount.minor_units,
                &amount.currency,
                amount.minor_unit_digits,
            ),
        },
        formula_note: formula_note.to_owned(),
        period,
        favorable: None,
        verified: true,
    }
}

fn margin_metric(
    kind: FinancialMetricKind,
    label: &str,
    numerator: i128,
    denominator: i128,
    formula_note: &str,
    period: Option<String>,
    rounding: RoundingMode,
) -> FinancialMetric {
    let value = if denominator == 0 {
        FinancialMetricValue::Undefined {
            reason: format!("undefined denominator in '{label}': denominator is 0"),
        }
    } else {
        let ratio = (numerator as f64) / (denominator as f64);
        FinancialMetricValue::Percentage {
            ratio,
            formatted: format_percentage(ratio, 2, rounding),
        }
    };
    FinancialMetric {
        kind,
        label: label.to_owned(),
        value,
        formula_note: formula_note.to_owned(),
        period,
        favorable: None,
        verified: true,
    }
}

fn ratio_metric(
    kind: FinancialMetricKind,
    label: &str,
    numerator: i128,
    denominator: i128,
    formula_note: &str,
    period: Option<String>,
    rounding: RoundingMode,
) -> FinancialMetric {
    let value = if denominator == 0 {
        FinancialMetricValue::Undefined {
            reason: format!("undefined denominator in '{label}': denominator is 0"),
        }
    } else {
        let val = (numerator as f64) / (denominator as f64);
        FinancialMetricValue::Ratio {
            value: val,
            formatted: format_ratio(val, 2, rounding),
        }
    };
    FinancialMetric {
        kind,
        label: label.to_owned(),
        value,
        formula_note: formula_note.to_owned(),
        period,
        favorable: None,
        verified: true,
    }
}
