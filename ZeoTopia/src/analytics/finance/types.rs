//! Typed financial metric, assumption, provenance, and summary models (`ExcelIntelligence.md`).

use serde::{Deserialize, Serialize};

use super::money::{CurrencyConversionRule, RoundingMode, SafeIntJson};

/// Sign convention for cash flows in investment and cash-flow analyses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CashFlowSignConvention {
    /// Outflows/investments are negative, inflows/returns are positive (standard Excel/financial sign convention).
    #[default]
    OutflowNegativeInflowPositive,
    /// Separate unsigned inflow and outflow columns; net cash flow = inflows - outflows.
    SeparateUnsignedColumns,
}

/// Material assumptions attached to every financial calculation and reported in provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FinancialAssumptions {
    /// Fiscal year start month (1 = January / calendar year default, 4 = April, etc.).
    #[serde(default = "default_fiscal_start")]
    pub fiscal_year_start_month: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default = "default_minor_unit_digits")]
    pub minor_unit_digits: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discount_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_rate: Option<f64>,
    #[serde(default)]
    pub sign_convention: CashFlowSignConvention,
    #[serde(default)]
    pub rounding_mode: RoundingMode,
    /// Day-count basis for dated XNPV/XIRR calculations (365 days per year per `ExcelIntelligence.md`).
    #[serde(default = "default_day_count_basis")]
    pub day_count_basis: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub currency_conversions: Vec<CurrencyConversionRule>,
    #[serde(default = "default_true")]
    pub exclude_confirmed_subtotals: bool,
    #[serde(default = "default_true")]
    pub preserve_refunds: bool,
}

const fn default_fiscal_start() -> u8 {
    1
}

const fn default_minor_unit_digits() -> u8 {
    2
}

const fn default_day_count_basis() -> u16 {
    365
}

const fn default_true() -> bool {
    true
}

impl Default for FinancialAssumptions {
    fn default() -> Self {
        Self {
            fiscal_year_start_month: 1,
            currency: None,
            minor_unit_digits: 2,
            discount_rate: None,
            tax_rate: None,
            sign_convention: CashFlowSignConvention::OutflowNegativeInflowPositive,
            rounding_mode: RoundingMode::HalfAwayFromZero,
            day_count_basis: 365,
            currency_conversions: Vec::new(),
            exclude_confirmed_subtotals: true,
            preserve_refunds: true,
        }
    }
}

/// Explicitly flagged missing material assumption that must be clarified instead of guessed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingAssumption {
    pub key: String,
    pub question: String,
    pub material: bool,
}

/// Canonical family of verified financial metrics supported by ZEO.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinancialMetricKind {
    Revenue,
    AverageOrderValue,
    Contribution,
    ContributionMargin,
    GrossProfit,
    GrossMargin,
    OperatingProfit,
    OperatingMargin,
    NetProfit,
    NetMargin,
    BreakEvenUnits,
    GrowthMom,
    GrowthQoq,
    GrowthYoy,
    Cagr,
    BudgetVariance,
    BudgetVariancePct,
    ExpenseShare,
    CashInflows,
    CashOutflows,
    NetCashFlow,
    CumulativeCashBalance,
    WorkingCapital,
    CurrentRatio,
    QuickRatio,
    Roi,
    Roa,
    Roe,
    Npv,
    Irr,
    Xnpv,
    Xirr,
    Pv,
    Fv,
    Pmt,
    SimplePayback,
    DiscountedPayback,
}

/// Strongly-typed value returned for a financial metric, preserving exact minor units
/// (with unsafe JS integers encoded as strings) and explicit undefined denominators.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FinancialMetricValue {
    Money {
        minor_units: SafeIntJson,
        currency: String,
        minor_unit_digits: u8,
        formatted: String,
    },
    Percentage {
        /// Exact unrounded ratio (e.g., `0.4` for 40%).
        ratio: f64,
        /// Boundary-rounded display string (e.g., `"40.00%"`).
        formatted: String,
    },
    Ratio {
        value: f64,
        formatted: String,
    },
    Quantity {
        value: f64,
        unit: String,
        formatted: String,
    },
    Undefined {
        reason: String,
    },
}

/// One independently verified financial metric with formula provenance and favorability.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FinancialMetric {
    pub kind: FinancialMetricKind,
    pub label: String,
    pub value: FinancialMetricValue,
    pub formula_note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<String>,
    /// For variance metrics: `Some(true)` = favorable, `Some(false)` = unfavorable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorable: Option<bool>,
    pub verified: bool,
}

/// Full reproducible provenance record for a verified financial summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalculationProvenance {
    pub result_id: String,
    pub document_id: String,
    pub revision: i64,
    pub sheet_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_window: Option<String>,
    pub assumptions: FinancialAssumptions,
    pub rounding_mode: RoundingMode,
    pub rows_matched: u64,
    pub excluded_subtotals: u64,
    pub refund_rows_preserved: u64,
    pub missing_values_excluded: u64,
    pub identities_verified: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub source_locator: String,
}

/// Verified financial summary payload shared across HTTP responses and `financial.summary` SSE frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FinancialSummary {
    pub result_id: String,
    pub title: String,
    pub metrics: Vec<FinancialMetric>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_assumptions: Vec<MissingAssumption>,
    pub provenance: CalculationProvenance,
    pub explanation: String,
}
