//! Independent financial verification, missing-assumption detection, and factual
//! explanation synthesis without inventing causes (`ExcelIntelligence.md`).

use crate::analytics::AnalyticsError;

use super::money::{CurrencyConversionRule, MoneyAmount, RoundingMode, format_percentage};
use super::types::{
    CalculationProvenance, FinancialAssumptions, FinancialMetric, FinancialMetricKind,
    FinancialMetricValue, FinancialSummary, MissingAssumption,
};

/// Check which material assumptions are missing for a given analysis kind.
#[must_use]
pub fn detect_missing_assumptions(
    assumptions: &FinancialAssumptions,
    needs_currency: bool,
    needs_discount_rate: bool,
    needs_tax_rate: bool,
) -> Vec<MissingAssumption> {
    let mut missing = Vec::new();
    if needs_currency
        && assumptions
            .currency
            .as_deref()
            .unwrap_or("")
            .trim()
            .is_empty()
    {
        missing.push(MissingAssumption {
            key: "currency".to_owned(),
            question: "Which currency code (for example INR or USD) applies to these amounts?"
                .to_owned(),
            material: true,
        });
    }
    if needs_discount_rate && assumptions.discount_rate.is_none() {
        missing.push(MissingAssumption {
            key: "discount_rate".to_owned(),
            question: "What annual discount rate should be used for present-value and discounted payback calculations?".to_owned(),
            material: true,
        });
    }
    if needs_tax_rate && assumptions.tax_rate.is_none() {
        missing.push(MissingAssumption {
            key: "tax_rate".to_owned(),
            question: "What effective tax rate applies to after-tax profit calculations?"
                .to_owned(),
            material: true,
        });
    }
    if !(1..=12).contains(&assumptions.fiscal_year_start_month) {
        missing.push(MissingAssumption {
            key: "fiscal_year_start_month".to_owned(),
            question: "Which month (1-12) starts your fiscal year? Defaults to January (1)."
                .to_owned(),
            material: true,
        });
    }
    missing
}

/// Normalize a list of labeled monetary components into one reporting currency using
/// explicit conversion rules; rejects incompatible currencies without a rule.
pub fn harmonize_currency(
    amount: &MoneyAmount,
    target_currency: &str,
    target_digits: u8,
    rules: &[CurrencyConversionRule],
    rounding: RoundingMode,
) -> Result<MoneyAmount, AnalyticsError> {
    amount.convert_to(target_currency, target_digits, rules, rounding)
}

/// Independently verify reported metrics inside a `FinancialSummary` against core
/// accounting invariants and non-finite guards.
pub fn verify_financial_summary(summary: &FinancialSummary) -> Result<Vec<String>, AnalyticsError> {
    let mut checks = Vec::new();
    let mut revenue_minor: Option<i128> = None;
    let mut gross_profit_minor: Option<i128> = None;
    let mut gross_margin_ratio: Option<f64> = None;
    let mut inflows_minor: Option<i128> = None;
    let mut outflows_minor: Option<i128> = None;
    let mut net_cash_minor: Option<i128> = None;

    for m in &summary.metrics {
        match &m.value {
            FinancialMetricValue::Percentage { ratio, .. } => {
                if !ratio.is_finite() {
                    return Err(AnalyticsError::ExecutionFailed {
                        reason: format!("non-finite percentage in metric '{}'", m.label),
                    });
                }
            }
            FinancialMetricValue::Ratio { value, .. }
            | FinancialMetricValue::Quantity { value, .. } => {
                if !value.is_finite() {
                    return Err(AnalyticsError::ExecutionFailed {
                        reason: format!("non-finite value in metric '{}'", m.label),
                    });
                }
            }
            FinancialMetricValue::Money { .. } | FinancialMetricValue::Undefined { .. } => {}
        }

        match (m.kind, &m.value) {
            (FinancialMetricKind::Revenue, FinancialMetricValue::Money { minor_units, .. }) => {
                revenue_minor = Some(minor_units.get());
            }
            (FinancialMetricKind::GrossProfit, FinancialMetricValue::Money { minor_units, .. }) => {
                gross_profit_minor = Some(minor_units.get());
            }
            (FinancialMetricKind::GrossMargin, FinancialMetricValue::Percentage { ratio, .. }) => {
                gross_margin_ratio = Some(*ratio);
            }
            (FinancialMetricKind::CashInflows, FinancialMetricValue::Money { minor_units, .. }) => {
                inflows_minor = Some(minor_units.get());
            }
            (
                FinancialMetricKind::CashOutflows,
                FinancialMetricValue::Money { minor_units, .. },
            ) => {
                outflows_minor = Some(minor_units.get());
            }
            (FinancialMetricKind::NetCashFlow, FinancialMetricValue::Money { minor_units, .. }) => {
                net_cash_minor = Some(minor_units.get());
            }
            _ => {}
        }
    }

    if let (Some(rev), Some(gp), Some(gm)) = (revenue_minor, gross_profit_minor, gross_margin_ratio)
        && rev != 0
    {
        let expected = (gp as f64) / (rev as f64);
        if (expected - gm).abs() > 1e-9 {
            return Err(AnalyticsError::ExecutionFailed {
                reason: "gross margin failed independent verification against aggregated totals"
                    .to_owned(),
            });
        }
        checks.push(
            "verified: gross_margin == aggregated(gross_profit) / aggregated(revenue)".to_owned(),
        );
    }

    if let (Some(inf), Some(outf), Some(net)) = (inflows_minor, outflows_minor, net_cash_minor) {
        if inf.checked_sub(outf) != Some(net) {
            return Err(AnalyticsError::ExecutionFailed {
                reason: "net cash flow failed independent verification against inflows - outflows"
                    .to_owned(),
            });
        }
        checks.push("verified: net_cash_flow == total_inflows - total_outflows".to_owned());
    }

    Ok(checks)
}

/// Build a concise, factual explanation stating verified numbers, units, window,
/// assumptions, rounding, and source evidence — never speculating on external causes.
#[must_use]
pub fn format_verified_explanation(
    title: &str,
    metrics: &[FinancialMetric],
    provenance: &CalculationProvenance,
) -> String {
    let mut parts = Vec::new();
    let highlights: Vec<String> = metrics
        .iter()
        .take(6)
        .map(|m| {
            let val = match &m.value {
                FinancialMetricValue::Money { formatted, .. }
                | FinancialMetricValue::Percentage { formatted, .. }
                | FinancialMetricValue::Ratio { formatted, .. }
                | FinancialMetricValue::Quantity { formatted, .. } => formatted.clone(),
                FinancialMetricValue::Undefined { reason } => format!("Undefined ({reason})"),
            };
            let fav = match m.favorable {
                Some(true) => " (favorable)",
                Some(false) => " (unfavorable)",
                None => "",
            };
            format!("{}: {val}{fav}", m.label)
        })
        .collect();
    parts.push(format!("{title} — {}.", highlights.join("; ")));

    let rounding_label = match provenance.rounding_mode {
        RoundingMode::HalfAwayFromZero => "half-away-from-zero",
        RoundingMode::HalfEven => "half-even",
    };
    let currency_label = provenance.currency.as_deref().unwrap_or("unspecified");
    let window_label = provenance
        .time_window
        .as_deref()
        .unwrap_or("all matched periods");
    let fiscal_note = if provenance.assumptions.fiscal_year_start_month == 1 {
        "calendar year (Jan start)".to_owned()
    } else {
        format!(
            "fiscal year starting month {}",
            provenance.assumptions.fiscal_year_start_month
        )
    };
    let discount_note = provenance
        .assumptions
        .discount_rate
        .map_or_else(String::new, |r| {
            format!(
                ", discount rate {}",
                format_percentage(r, 2, provenance.rounding_mode)
            )
        });

    parts.push(format!(
        "Verified over {} matched rows ({} subtotals excluded, {} refund rows preserved, {} missing values excluded); currency {currency_label}, window {window_label}, {fiscal_note}{discount_note}, rounding {rounding_label} at reporting boundary; source {}.",
        provenance.rows_matched,
        provenance.excluded_subtotals,
        provenance.refund_rows_preserved,
        provenance.missing_values_excluded,
        provenance.source_locator
    ));

    parts.join(" ")
}
