//! Checked financial calculation, investment solver, sensitivity, and verification subsystem
//! (`ExcelIntelligence.md` Phase 4.5.5).

pub mod investments;
pub mod metrics;
pub mod money;
pub mod sensitivity;
pub mod tvm;
pub mod types;
pub mod verify;

pub use investments::{
    AmortizationSummary, DatedCashFlow, SolverError, amortization_summary, discounted_payback,
    investment_npv, irr_checked, parse_iso_date_days, simple_payback, xirr, xnpv,
};
pub use metrics::{
    AccountKind, BalanceRatiosInput, CashFlowPeriodInput, CashFlowPeriodResult, CashFlowSummary,
    ExpenseCategoryItem, ExpenseDriverItem, GrowthCadence, GrowthComparison, GrowthPeriodPoint,
    ProfitabilityInput, ProfitabilityResult, VarianceInput, VarianceResult, compute_cagr,
    compute_cash_flow, compute_expense_analysis, compute_period_growth, compute_profitability,
    compute_ratios, compute_variance,
};
pub use money::{
    CurrencyConversionRule, JS_MAX_SAFE_INTEGER, MoneyAmount, RoundingMode, SafeIntJson,
    checked_div_round_i128, format_minor_units, format_percentage, format_ratio,
    rescale_minor_units, round_f64, round_f64_to_i128,
};
pub use sensitivity::{
    InvestmentSensitivityBase, MAX_SENSITIVITY_AXIS_LEN, ProfitabilitySensitivityBase,
    SensitivityAxis, SensitivityCell, SensitivityTable, SensitivityTarget, SensitivityVariable,
    build_investment_sensitivity, build_profitability_sensitivity,
};
pub use types::{
    CalculationProvenance, CashFlowSignConvention, FinancialAssumptions, FinancialMetric,
    FinancialMetricKind, FinancialMetricValue, FinancialSummary, MissingAssumption,
};
pub use verify::{
    detect_missing_assumptions, format_verified_explanation, harmonize_currency,
    verify_financial_summary,
};
