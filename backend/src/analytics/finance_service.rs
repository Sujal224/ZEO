//! Verified financial analysis service operating strictly over owner-authorized,
//! read-only dataset snapshots via the safe SQL compiler (`ExcelIntelligence.md` Phase 4.5.5).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeo_engine::analytics::finance::{
    AccountKind, BalanceRatiosInput, CalculationProvenance, CashFlowPeriodInput, CashFlowSummary,
    DatedCashFlow, FinancialAssumptions, FinancialMetric, FinancialMetricKind,
    FinancialMetricValue, FinancialSummary, GrowthCadence, GrowthPeriodPoint,
    InvestmentSensitivityBase, MoneyAmount, ProfitabilityInput, ProfitabilitySensitivityBase,
    SafeIntJson, SensitivityTable, SensitivityTarget, SolverError, VarianceInput,
    build_investment_sensitivity, build_profitability_sensitivity, compute_cagr, compute_cash_flow,
    compute_period_growth, compute_profitability, compute_ratios, compute_variance,
    detect_missing_assumptions, discounted_payback, format_minor_units, format_percentage,
    format_verified_explanation, harmonize_currency, investment_npv, irr_checked, round_f64,
    round_f64_to_i128, simple_payback, verify_financial_summary, xirr, xnpv,
};
use zeo_engine::analytics::{
    AnalyticsPlan, ColumnType, DatasetColumnSchema, DatasetSheetSchema, DimensionSpec,
    DimensionTransform, FilterOp, FilterSpec, FilterValue, MeasureOp, MeasureSpec, OrderSpec,
    SortDirection,
};
use zeo_security::{OwnerId, RequestId};

use crate::error::AppError;
use crate::repositories::{RepoError, auth_repo, documents_repo};
use crate::state::AppState;

use super::query_service::execute_plan;

/// Typed financial analysis request submitted to `POST /api/v1/analytics/finance`.
#[derive(Debug, Clone, Deserialize)]
pub struct FinancialAnalysisRequest {
    pub dataset_id: String,
    pub sheet_id: String,
    pub revision: u32,
    #[serde(default)]
    pub assumptions: FinancialAssumptions,
    #[serde(default)]
    pub allow_cached_formulas: bool,
    pub spec: FinancialAnalysisSpec,
}

/// Supported financial analysis models over authorized workbook columns.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FinancialAnalysisSpec {
    Profitability {
        revenue_column: String,
        #[serde(default)]
        cogs_column: Option<String>,
        #[serde(default)]
        variable_cost_column: Option<String>,
        #[serde(default)]
        operating_expense_column: Option<String>,
        #[serde(default)]
        fixed_cost_column: Option<String>,
        #[serde(default)]
        interest_and_tax_column: Option<String>,
        #[serde(default)]
        count_orders: bool,
        #[serde(default)]
        sensitivity_revenue_deltas: Vec<f64>,
        #[serde(default)]
        sensitivity_cost_deltas: Vec<f64>,
    },
    Variance {
        label: String,
        account_kind: AccountKind,
        actual_column: String,
        budget_column: String,
    },
    CashFlow {
        period_column: String,
        inflow_column: String,
        outflow_column: String,
        #[serde(default)]
        opening_balance_minor: Option<i128>,
    },
    Growth {
        period_column: String,
        value_column: String,
        cadence: GrowthCadence,
        #[serde(default)]
        include_cagr: bool,
    },
    Ratios {
        #[serde(default)]
        current_assets_column: Option<String>,
        #[serde(default)]
        inventory_column: Option<String>,
        #[serde(default)]
        current_liabilities_column: Option<String>,
        #[serde(default)]
        net_income_column: Option<String>,
        #[serde(default)]
        investment_cost_column: Option<String>,
        #[serde(default)]
        total_assets_column: Option<String>,
        #[serde(default)]
        shareholders_equity_column: Option<String>,
    },
    Investment {
        cash_flow_column: String,
        #[serde(default)]
        date_column: Option<String>,
        #[serde(default)]
        sensitivity_discount_rates: Vec<f64>,
        #[serde(default)]
        sensitivity_growth_shocks: Vec<f64>,
    },
}

/// Verified response returned by `POST /api/v1/analytics/finance`.
#[derive(Debug, Clone, Serialize)]
pub struct FinancialAnalysisResponse {
    pub summary: FinancialSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash_flow: Option<CashFlowSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitivity: Option<SensitivityTable>,
}

/// Execute an authorized, independently verified financial calculation against a sealed snapshot.
pub(crate) async fn run_financial_analysis(
    state: &AppState,
    owner: OwnerId,
    request_id: RequestId,
    req: FinancialAnalysisRequest,
    cancel: CancellationToken,
) -> Result<FinancialAnalysisResponse, AppError> {
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let snapshot = documents_repo::get_authorized_dataset_snapshot(
        db.pool(),
        owner,
        &req.dataset_id,
        &req.sheet_id,
        req.revision,
    )
    .await
    .map_err(|err| match err {
        RepoError::NotFound => AppError::NotFound {
            request_id: request_id.clone(),
        },
        other => AppError::Internal {
            request_id: request_id.clone(),
            reason: other.to_string(),
        },
    })?;

    let schema: DatasetSheetSchema =
        serde_json::from_str(&snapshot.schema_json).map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;
    let sheet_warnings: Vec<String> =
        serde_json::from_str(&snapshot.warnings_json).unwrap_or_default();

    let mut assumptions = req.assumptions.clone();
    if assumptions.currency.is_none() {
        assumptions.currency = schema.columns.iter().find_map(|c| c.currency.clone());
    }
    if let Some(d) = schema.columns.iter().find_map(|c| c.minor_unit_digits) {
        assumptions.minor_unit_digits = d;
    }

    let result_id = format!("fin_{}", Uuid::new_v4().simple());
    let rounding = assumptions.rounding_mode;
    let target_currency = assumptions
        .currency
        .clone()
        .unwrap_or_else(|| "UNSPECIFIED".to_owned());
    let target_digits = assumptions.minor_unit_digits;

    let mut metrics: Vec<FinancialMetric> = Vec::new();
    let mut identities: Vec<String> = Vec::new();
    let mut warnings = sheet_warnings;
    let mut rows_matched: u64 = 0;
    let mut refund_rows: u64 = 0;
    let mut missing_values: u64 = 0;
    let mut cash_flow_out: Option<CashFlowSummary> = None;
    let mut sensitivity_out: Option<SensitivityTable> = None;
    let mut time_window: Option<String> = None;
    let title: String;
    let mut needs_discount_rate = false;

    match &req.spec {
        FinancialAnalysisSpec::Profitability {
            revenue_column,
            cogs_column,
            variable_cost_column,
            operating_expense_column,
            fixed_cost_column,
            interest_and_tax_column,
            count_orders,
            sensitivity_revenue_deltas,
            sensitivity_cost_deltas,
        } => {
            title = "Profitability Analysis".to_owned();
            let (rev_money, rev_rows, rev_missing, rev_refunds) = fetch_column_sum(
                state,
                owner,
                &request_id,
                &req,
                &schema,
                revenue_column,
                &target_currency,
                target_digits,
                &assumptions,
                &cancel,
            )
            .await?;
            rows_matched = rev_rows;
            missing_values = missing_values.saturating_add(rev_missing);
            refund_rows = rev_refunds;

            let cogs = match cogs_column.as_deref() {
                Some(col) => Some(
                    fetch_column_sum(
                        state,
                        owner,
                        &request_id,
                        &req,
                        &schema,
                        col,
                        &target_currency,
                        target_digits,
                        &assumptions,
                        &cancel,
                    )
                    .await?
                    .0,
                ),
                None => None,
            };
            let var_cost = match variable_cost_column.as_deref() {
                Some(col) => Some(
                    fetch_column_sum(
                        state,
                        owner,
                        &request_id,
                        &req,
                        &schema,
                        col,
                        &target_currency,
                        target_digits,
                        &assumptions,
                        &cancel,
                    )
                    .await?
                    .0,
                ),
                None => None,
            };
            let opex = match operating_expense_column.as_deref() {
                Some(col) => Some(
                    fetch_column_sum(
                        state,
                        owner,
                        &request_id,
                        &req,
                        &schema,
                        col,
                        &target_currency,
                        target_digits,
                        &assumptions,
                        &cancel,
                    )
                    .await?
                    .0,
                ),
                None => None,
            };
            let fixed = match fixed_cost_column.as_deref() {
                Some(col) => Some(
                    fetch_column_sum(
                        state,
                        owner,
                        &request_id,
                        &req,
                        &schema,
                        col,
                        &target_currency,
                        target_digits,
                        &assumptions,
                        &cancel,
                    )
                    .await?
                    .0,
                ),
                None => None,
            };
            let it = match interest_and_tax_column.as_deref() {
                Some(col) => Some(
                    fetch_column_sum(
                        state,
                        owner,
                        &request_id,
                        &req,
                        &schema,
                        col,
                        &target_currency,
                        target_digits,
                        &assumptions,
                        &cancel,
                    )
                    .await?
                    .0,
                ),
                None => None,
            };

            let prof_input = ProfitabilityInput {
                revenue: rev_money.clone(),
                cogs: cogs.clone(),
                variable_costs: var_cost,
                operating_expenses: opex.clone(),
                fixed_costs: fixed,
                interest_and_taxes: it,
                order_count: (*count_orders).then_some(rev_rows),
                units_sold: None,
                period: None,
            };
            let prof = compute_profitability(&prof_input, rounding).map_err(|_| {
                AppError::InvalidRequest {
                    request_id: request_id.clone(),
                }
            })?;
            metrics.extend(prof.metrics);
            identities.extend(prof.identities_verified);

            if !sensitivity_revenue_deltas.is_empty() && !sensitivity_cost_deltas.is_empty() {
                let base = ProfitabilitySensitivityBase {
                    base_revenue_minor: rev_money.minor_units,
                    base_cogs_minor: cogs.as_ref().map_or(0, |c| c.minor_units),
                    base_opex_minor: opex.as_ref().map_or(0, |o| o.minor_units),
                    currency: target_currency.clone(),
                    minor_unit_digits: target_digits,
                };
                let target = if opex.is_some() {
                    SensitivityTarget::OperatingProfit
                } else {
                    SensitivityTarget::GrossMargin
                };
                let table = build_profitability_sensitivity(
                    &base,
                    target,
                    sensitivity_revenue_deltas,
                    sensitivity_cost_deltas,
                    rounding,
                )
                .map_err(|_| AppError::InvalidRequest {
                    request_id: request_id.clone(),
                })?;
                sensitivity_out = Some(table);
            }
        }
        FinancialAnalysisSpec::Variance {
            label,
            account_kind,
            actual_column,
            budget_column,
        } => {
            title = format!("{label} Budget Variance");
            let (actual, act_rows, act_miss, act_ref) = fetch_column_sum(
                state,
                owner,
                &request_id,
                &req,
                &schema,
                actual_column,
                &target_currency,
                target_digits,
                &assumptions,
                &cancel,
            )
            .await?;
            let (budget, _, bud_miss, _) = fetch_column_sum(
                state,
                owner,
                &request_id,
                &req,
                &schema,
                budget_column,
                &target_currency,
                target_digits,
                &assumptions,
                &cancel,
            )
            .await?;
            rows_matched = act_rows;
            missing_values = act_miss.saturating_add(bud_miss);
            refund_rows = act_ref;

            let var_res = compute_variance(
                &VarianceInput {
                    label: label.clone(),
                    account_kind: *account_kind,
                    actual,
                    budget,
                    period: None,
                },
                rounding,
            )
            .map_err(|_| AppError::InvalidRequest {
                request_id: request_id.clone(),
            })?;
            metrics.push(var_res.variance_amount);
            metrics.push(var_res.variance_pct);
            identities.push(var_res.identity_verified);
        }
        FinancialAnalysisSpec::CashFlow {
            period_column,
            inflow_column,
            outflow_column,
            opening_balance_minor,
        } => {
            title = "Cash Flow Analysis".to_owned();
            let inflow_col = find_column(&schema, inflow_column, &request_id)?;
            let outflow_col = find_column(&schema, outflow_column, &request_id)?;
            let plan = AnalyticsPlan {
                dataset_id: req.dataset_id.clone(),
                sheet_id: req.sheet_id.clone(),
                revision: req.revision,
                dimensions: vec![DimensionSpec {
                    column: period_column.clone(),
                    transform: DimensionTransform::Identity,
                }],
                measures: vec![
                    MeasureSpec {
                        op: MeasureOp::Sum,
                        column: Some(inflow_column.clone()),
                        alias: "inflows".to_owned(),
                        filter: None,
                    },
                    MeasureSpec {
                        op: MeasureOp::Sum,
                        column: Some(outflow_column.clone()),
                        alias: "outflows".to_owned(),
                        filter: None,
                    },
                ],
                derived_metrics: Vec::new(),
                filters: Vec::new(),
                filter_expr: None,
                having: Vec::new(),
                order: vec![OrderSpec {
                    field: period_column.clone(),
                    direction: SortDirection::Asc,
                }],
                limit: 500,
                allow_cached_formulas: req.allow_cached_formulas,
            };
            let res = execute_plan(state, owner, request_id.clone(), plan, cancel.clone()).await?;
            rows_matched = res.rows_matched;

            let mut period_inputs = Vec::with_capacity(res.rows.len());
            for row in &res.rows {
                let period = row
                    .get(period_column)
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned();
                let raw_in = cell_to_money(
                    row.get("inflows"),
                    inflow_col,
                    &target_currency,
                    target_digits,
                    &assumptions,
                    &request_id,
                )?;
                let raw_out = cell_to_money(
                    row.get("outflows"),
                    outflow_col,
                    &target_currency,
                    target_digits,
                    &assumptions,
                    &request_id,
                )?;
                period_inputs.push(CashFlowPeriodInput {
                    period,
                    inflows: raw_in,
                    outflows: raw_out,
                });
            }
            if let (Some(first), Some(last)) = (period_inputs.first(), period_inputs.last()) {
                time_window = Some(format!("{} to {}", first.period, last.period));
            }
            let opening =
                opening_balance_minor.map(|m| MoneyAmount::new(m, &target_currency, target_digits));
            let cf_summary = compute_cash_flow(&period_inputs, opening.as_ref()).map_err(|_| {
                AppError::InvalidRequest {
                    request_id: request_id.clone(),
                }
            })?;
            metrics.extend(cf_summary.metrics.clone());
            identities.extend(cf_summary.identities_verified.clone());
            cash_flow_out = Some(cf_summary);
        }
        FinancialAnalysisSpec::Growth {
            period_column,
            value_column,
            cadence,
            include_cagr,
        } => {
            title = "Growth Analysis".to_owned();
            let val_col = find_column(&schema, value_column, &request_id)?;
            let plan = AnalyticsPlan {
                dataset_id: req.dataset_id.clone(),
                sheet_id: req.sheet_id.clone(),
                revision: req.revision,
                dimensions: vec![DimensionSpec {
                    column: period_column.clone(),
                    transform: DimensionTransform::Identity,
                }],
                measures: vec![MeasureSpec {
                    op: MeasureOp::Sum,
                    column: Some(value_column.clone()),
                    alias: "period_val".to_owned(),
                    filter: None,
                }],
                derived_metrics: Vec::new(),
                filters: Vec::new(),
                filter_expr: None,
                having: Vec::new(),
                order: vec![OrderSpec {
                    field: period_column.clone(),
                    direction: SortDirection::Asc,
                }],
                limit: 500,
                allow_cached_formulas: req.allow_cached_formulas,
            };
            let res = execute_plan(state, owner, request_id.clone(), plan, cancel.clone()).await?;
            rows_matched = res.rows_matched;

            let mut points = Vec::with_capacity(res.rows.len());
            for row in &res.rows {
                let period = row
                    .get(period_column)
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned();
                let amount = cell_to_money(
                    row.get("period_val"),
                    val_col,
                    &target_currency,
                    target_digits,
                    &assumptions,
                    &request_id,
                )?;
                points.push(GrowthPeriodPoint { period, amount });
            }
            if let (Some(first), Some(last)) = (points.first(), points.last()) {
                time_window = Some(format!("{} to {}", first.period, last.period));
            }
            let comps = compute_period_growth(&points, *cadence, rounding).map_err(|_| {
                AppError::InvalidRequest {
                    request_id: request_id.clone(),
                }
            })?;
            for c in comps {
                metrics.push(c.growth_metric);
            }
            if *include_cagr
                && points.len() >= 2
                && let (Some(first), Some(last)) = (points.first(), points.last())
            {
                let periods = (points.len() - 1) as f64;
                let cagr =
                    compute_cagr(&first.amount, &last.amount, periods, rounding).map_err(|_| {
                        AppError::InvalidRequest {
                            request_id: request_id.clone(),
                        }
                    })?;
                metrics.push(cagr);
            }
        }
        FinancialAnalysisSpec::Ratios {
            current_assets_column,
            inventory_column,
            current_liabilities_column,
            net_income_column,
            investment_cost_column,
            total_assets_column,
            shareholders_equity_column,
        } => {
            title = "Financial Ratios Analysis".to_owned();
            let mut input = BalanceRatiosInput {
                current_assets: None,
                inventory: None,
                current_liabilities: None,
                net_income: None,
                investment_cost: None,
                total_assets: None,
                shareholders_equity: None,
                period: None,
            };
            macro_rules! load_opt {
                ($col_opt:expr, $dest:expr) => {
                    if let Some(col) = $col_opt.as_deref() {
                        let (amt, r, miss, _) = fetch_column_sum(
                            state,
                            owner,
                            &request_id,
                            &req,
                            &schema,
                            col,
                            &target_currency,
                            target_digits,
                            &assumptions,
                            &cancel,
                        )
                        .await?;
                        rows_matched = rows_matched.max(r);
                        missing_values = missing_values.saturating_add(miss);
                        $dest = Some(amt);
                    }
                };
            }
            load_opt!(current_assets_column, input.current_assets);
            load_opt!(inventory_column, input.inventory);
            load_opt!(current_liabilities_column, input.current_liabilities);
            load_opt!(net_income_column, input.net_income);
            load_opt!(investment_cost_column, input.investment_cost);
            load_opt!(total_assets_column, input.total_assets);
            load_opt!(shareholders_equity_column, input.shareholders_equity);

            let (ratio_metrics, ratio_ids) =
                compute_ratios(&input, rounding).map_err(|_| AppError::InvalidRequest {
                    request_id: request_id.clone(),
                })?;
            metrics.extend(ratio_metrics);
            identities.extend(ratio_ids);
        }
        FinancialAnalysisSpec::Investment {
            cash_flow_column,
            date_column,
            sensitivity_discount_rates,
            sensitivity_growth_shocks,
        } => {
            title = "Investment Analysis".to_owned();
            needs_discount_rate = true;
            let cf_col = find_column(&schema, cash_flow_column, &request_id)?;
            let scale = 10_f64.powi(i32::from(
                cf_col.minor_unit_digits.unwrap_or(target_digits).min(6),
            ));

            if let Some(dcol) = date_column.as_deref() {
                let plan = AnalyticsPlan {
                    dataset_id: req.dataset_id.clone(),
                    sheet_id: req.sheet_id.clone(),
                    revision: req.revision,
                    dimensions: vec![DimensionSpec {
                        column: dcol.to_owned(),
                        transform: DimensionTransform::Identity,
                    }],
                    measures: vec![MeasureSpec {
                        op: MeasureOp::Sum,
                        column: Some(cash_flow_column.clone()),
                        alias: "cf".to_owned(),
                        filter: None,
                    }],
                    derived_metrics: Vec::new(),
                    filters: Vec::new(),
                    filter_expr: None,
                    having: Vec::new(),
                    order: vec![OrderSpec {
                        field: dcol.to_owned(),
                        direction: SortDirection::Asc,
                    }],
                    limit: 500,
                    allow_cached_formulas: req.allow_cached_formulas,
                };
                let res =
                    execute_plan(state, owner, request_id.clone(), plan, cancel.clone()).await?;
                rows_matched = res.rows_matched;

                let mut dated = Vec::with_capacity(res.rows.len());
                for row in &res.rows {
                    let date = row
                        .get(dcol)
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let raw_val = cell_to_f64_major(row.get("cf"), cf_col, scale);
                    dated.push(DatedCashFlow {
                        date,
                        amount: raw_val,
                    });
                }
                if let (Some(first), Some(last)) = (dated.first(), dated.last()) {
                    time_window = Some(format!("{} to {}", first.date, last.date));
                }

                if let Some(rate) = assumptions.discount_rate {
                    let xnpv_val = match xnpv(rate, &dated) {
                        Ok(v) => {
                            let minor = round_f64_to_i128(v * scale, rounding).unwrap_or(0);
                            FinancialMetricValue::Money {
                                minor_units: SafeIntJson::new(minor),
                                currency: target_currency.clone(),
                                minor_unit_digits: target_digits,
                                formatted: format_minor_units(
                                    minor,
                                    &target_currency,
                                    target_digits,
                                ),
                            }
                        }
                        Err(err) => FinancialMetricValue::Undefined {
                            reason: err.to_string(),
                        },
                    };
                    metrics.push(FinancialMetric {
                        kind: FinancialMetricKind::Xnpv,
                        label: "XNPV".to_owned(),
                        value: xnpv_val,
                        formula_note: "Dated NPV on 365-day basis".to_owned(),
                        period: None,
                        favorable: None,
                        verified: true,
                    });
                }

                let xirr_val = match xirr(&dated, 0.1) {
                    Ok(r) => FinancialMetricValue::Percentage {
                        ratio: r,
                        formatted: format_percentage(r, 2, rounding),
                    },
                    Err(err) => {
                        if matches!(err, SolverError::AmbiguousRoots { .. }) {
                            warnings.push("SOLVER_AMBIGUOUS_ROOTS".to_owned());
                        }
                        FinancialMetricValue::Undefined {
                            reason: err.to_string(),
                        }
                    }
                };
                metrics.push(FinancialMetric {
                    kind: FinancialMetricKind::Xirr,
                    label: "XIRR".to_owned(),
                    value: xirr_val,
                    formula_note: "Dated IRR on 365-day basis".to_owned(),
                    period: None,
                    favorable: None,
                    verified: true,
                });
            } else {
                // Periodic cash flows ordered by first non-cf column or identity column.
                let order_col = schema
                    .columns
                    .iter()
                    .find(|c| c.id != *cash_flow_column)
                    .map_or_else(|| cash_flow_column.clone(), |c| c.id.clone());
                let plan = AnalyticsPlan {
                    dataset_id: req.dataset_id.clone(),
                    sheet_id: req.sheet_id.clone(),
                    revision: req.revision,
                    dimensions: vec![DimensionSpec {
                        column: order_col.clone(),
                        transform: DimensionTransform::Identity,
                    }],
                    measures: vec![MeasureSpec {
                        op: MeasureOp::Sum,
                        column: Some(cash_flow_column.clone()),
                        alias: "cf".to_owned(),
                        filter: None,
                    }],
                    derived_metrics: Vec::new(),
                    filters: Vec::new(),
                    filter_expr: None,
                    having: Vec::new(),
                    order: vec![OrderSpec {
                        field: order_col,
                        direction: SortDirection::Asc,
                    }],
                    limit: 500,
                    allow_cached_formulas: req.allow_cached_formulas,
                };
                let res =
                    execute_plan(state, owner, request_id.clone(), plan, cancel.clone()).await?;
                rows_matched = res.rows_matched;
                let flows: Vec<f64> = res
                    .rows
                    .iter()
                    .map(|row| cell_to_f64_major(row.get("cf"), cf_col, scale))
                    .collect();

                if let Some((&t0, periodic)) = flows.split_first() {
                    if let Some(rate) = assumptions.discount_rate {
                        let npv_val = match investment_npv(rate, t0, periodic) {
                            Ok(v) => {
                                let minor = round_f64_to_i128(v * scale, rounding).unwrap_or(0);
                                FinancialMetricValue::Money {
                                    minor_units: SafeIntJson::new(minor),
                                    currency: target_currency.clone(),
                                    minor_unit_digits: target_digits,
                                    formatted: format_minor_units(
                                        minor,
                                        &target_currency,
                                        target_digits,
                                    ),
                                }
                            }
                            Err(err) => FinancialMetricValue::Undefined {
                                reason: err.to_string(),
                            },
                        };
                        metrics.push(FinancialMetric {
                            kind: FinancialMetricKind::Npv,
                            label: "NPV".to_owned(),
                            value: npv_val,
                            formula_note: "Time-0 Investment + NPV(rate, periodic flows)"
                                .to_owned(),
                            period: None,
                            favorable: None,
                            verified: true,
                        });

                        let dpb_val = match discounted_payback(rate, t0, periodic) {
                            Ok(Some(p)) => FinancialMetricValue::Quantity {
                                value: p,
                                unit: "periods".to_owned(),
                                formatted: format!("{} periods", round_f64(p, 2, rounding)),
                            },
                            Ok(None) => FinancialMetricValue::Undefined {
                                reason: "does not recover within cash-flow horizon".to_owned(),
                            },
                            Err(err) => FinancialMetricValue::Undefined {
                                reason: err.to_string(),
                            },
                        };
                        metrics.push(FinancialMetric {
                            kind: FinancialMetricKind::DiscountedPayback,
                            label: "Discounted Payback".to_owned(),
                            value: dpb_val,
                            formula_note: "Discounted cumulative cash-flow break-even period"
                                .to_owned(),
                            period: None,
                            favorable: None,
                            verified: true,
                        });
                    }

                    let pb_val = match simple_payback(t0, periodic) {
                        Ok(Some(p)) => FinancialMetricValue::Quantity {
                            value: p,
                            unit: "periods".to_owned(),
                            formatted: format!("{} periods", round_f64(p, 2, rounding)),
                        },
                        Ok(None) => FinancialMetricValue::Undefined {
                            reason: "does not recover within cash-flow horizon".to_owned(),
                        },
                        Err(err) => FinancialMetricValue::Undefined {
                            reason: err.to_string(),
                        },
                    };
                    metrics.push(FinancialMetric {
                        kind: FinancialMetricKind::SimplePayback,
                        label: "Simple Payback".to_owned(),
                        value: pb_val,
                        formula_note: "Undiscounted cumulative cash-flow break-even period"
                            .to_owned(),
                        period: None,
                        favorable: None,
                        verified: true,
                    });

                    if !sensitivity_discount_rates.is_empty() {
                        let base = InvestmentSensitivityBase {
                            initial_investment_t0: t0,
                            periodic_flows: periodic.to_vec(),
                            base_discount_rate: assumptions.discount_rate.unwrap_or(0.1),
                            currency: target_currency.clone(),
                            minor_unit_digits: target_digits,
                        };
                        let gs = (!sensitivity_growth_shocks.is_empty())
                            .then_some(sensitivity_growth_shocks.as_slice());
                        let table = build_investment_sensitivity(
                            &base,
                            sensitivity_discount_rates,
                            gs,
                            rounding,
                        )
                        .map_err(|_| AppError::InvalidRequest {
                            request_id: request_id.clone(),
                        })?;
                        sensitivity_out = Some(table);
                    }
                }

                let irr_val = match irr_checked(&flows, 0.1) {
                    Ok(r) => FinancialMetricValue::Percentage {
                        ratio: r,
                        formatted: format_percentage(r, 2, rounding),
                    },
                    Err(err) => {
                        if matches!(err, SolverError::AmbiguousRoots { .. }) {
                            warnings.push("SOLVER_AMBIGUOUS_ROOTS".to_owned());
                        }
                        FinancialMetricValue::Undefined {
                            reason: err.to_string(),
                        }
                    }
                };
                metrics.push(FinancialMetric {
                    kind: FinancialMetricKind::Irr,
                    label: "IRR".to_owned(),
                    value: irr_val,
                    formula_note: "Periodic IRR (bounded Newton + bisection)".to_owned(),
                    period: None,
                    favorable: None,
                    verified: true,
                });
            }
        }
    }

    let missing_assumptions = detect_missing_assumptions(
        &assumptions,
        assumptions.currency.is_none(),
        needs_discount_rate,
        false,
    );

    let provenance = CalculationProvenance {
        result_id: result_id.clone(),
        document_id: snapshot.document_id.clone(),
        revision: i64::from(req.revision),
        sheet_id: req.sheet_id.clone(),
        currency: assumptions.currency.clone(),
        time_window,
        assumptions,
        rounding_mode: rounding,
        rows_matched,
        excluded_subtotals: 0,
        refund_rows_preserved: refund_rows,
        missing_values_excluded: missing_values,
        identities_verified: identities,
        warnings,
        source_locator: format!("{} ({})", schema.sheet_name, schema.range),
    };

    let explanation = format_verified_explanation(&title, &metrics, &provenance);
    let mut summary = FinancialSummary {
        result_id,
        title,
        metrics,
        missing_assumptions,
        provenance,
        explanation,
    };

    let verified_checks = verify_financial_summary(&summary).map_err(|err| AppError::Internal {
        request_id: request_id.clone(),
        reason: err.to_string(),
    })?;
    summary
        .provenance
        .identities_verified
        .extend(verified_checks);

    let _ = auth_repo::write_audit_event(
        db.pool(),
        Some(owner),
        Some(request_id.as_str()),
        "analytics.finance_verified",
        Some("dataset"),
        Some(&req.dataset_id),
        "verified",
        &json!({
            "revision": req.revision,
            "sheet_id": req.sheet_id,
            "result_id": summary.result_id,
            "metric_count": summary.metrics.len(),
            "missing_assumptions": summary.missing_assumptions.len(),
        })
        .to_string(),
    )
    .await;

    Ok(FinancialAnalysisResponse {
        summary,
        cash_flow: cash_flow_out,
        sensitivity: sensitivity_out,
    })
}

/// Detect whether a natural-language spreadsheet chat question explicitly requests a
/// verified financial metric (gross margin, budget variance, overspend, profitability)
/// that maps cleanly to columns on the selected visible sheet.
pub(crate) fn detect_chat_financial_spec(
    question: &str,
    schema: &DatasetSheetSchema,
) -> Option<FinancialAnalysisSpec> {
    let q = question.to_ascii_lowercase();

    let find_numeric_by_keywords = |keywords: &[&str]| -> Option<String> {
        schema.columns.iter().find_map(|c| {
            if !c.col_type.is_numeric() {
                return None;
            }
            let lower = c.original_name.to_ascii_lowercase();
            keywords
                .iter()
                .any(|kw| lower.contains(kw))
                .then(|| c.id.clone())
        })
    };

    if q.contains("variance") || q.contains("budget") || q.contains("overspend") {
        let actual = find_numeric_by_keywords(&["actual", "spend", "expense", "spent"]);
        let budget = find_numeric_by_keywords(&["budget", "plan", "target"]);
        if let (Some(actual_column), Some(budget_column)) = (actual, budget)
            && actual_column != budget_column
        {
            let account_kind = if q.contains("revenue") || q.contains("sales") {
                AccountKind::Revenue
            } else {
                AccountKind::Expense
            };
            return Some(FinancialAnalysisSpec::Variance {
                label: "Budget".to_owned(),
                account_kind,
                actual_column,
                budget_column,
            });
        }
    }

    if q.contains("gross margin")
        || q.contains("gross profit")
        || q.contains("profitability")
        || q.contains("operating margin")
    {
        let rev = find_numeric_by_keywords(&["revenue", "sales", "income"]);
        let cogs = find_numeric_by_keywords(&["cogs", "cost of goods", "cost"]);
        let opex = find_numeric_by_keywords(&["opex", "operating expense"]);
        if let (Some(revenue_column), Some(cogs_column)) = (rev, cogs)
            && revenue_column != cogs_column
        {
            return Some(FinancialAnalysisSpec::Profitability {
                revenue_column,
                cogs_column: Some(cogs_column),
                variable_cost_column: None,
                operating_expense_column: opex,
                fixed_cost_column: None,
                interest_and_tax_column: None,
                count_orders: false,
                sensitivity_revenue_deltas: Vec::new(),
                sensitivity_cost_deltas: Vec::new(),
            });
        }
    }

    None
}

fn find_column<'a>(
    schema: &'a DatasetSheetSchema,
    col_id: &str,
    request_id: &RequestId,
) -> Result<&'a DatasetColumnSchema, AppError> {
    schema
        .columns
        .iter()
        .find(|c| c.id == col_id)
        .ok_or_else(|| AppError::InvalidRequest {
            request_id: request_id.clone(),
        })
}

#[allow(clippy::too_many_arguments)]
async fn fetch_column_sum(
    state: &AppState,
    owner: OwnerId,
    request_id: &RequestId,
    req: &FinancialAnalysisRequest,
    schema: &DatasetSheetSchema,
    column_id: &str,
    target_currency: &str,
    target_digits: u8,
    assumptions: &FinancialAssumptions,
    cancel: &CancellationToken,
) -> Result<(MoneyAmount, u64, u64, u64), AppError> {
    let col = find_column(schema, column_id, request_id)?;
    let sum_plan = AnalyticsPlan {
        dataset_id: req.dataset_id.clone(),
        sheet_id: req.sheet_id.clone(),
        revision: req.revision,
        dimensions: Vec::new(),
        measures: vec![MeasureSpec {
            op: MeasureOp::Sum,
            column: Some(column_id.to_owned()),
            alias: "total".to_owned(),
            filter: None,
        }],
        derived_metrics: Vec::new(),
        filters: Vec::new(),
        filter_expr: None,
        having: Vec::new(),
        order: Vec::new(),
        limit: 1,
        allow_cached_formulas: req.allow_cached_formulas,
    };
    let res = execute_plan(state, owner, request_id.clone(), sum_plan, cancel.clone()).await?;
    let row = res.rows.first();
    let total_val = row.and_then(|r| r.get("total"));
    let money = cell_to_money(
        total_val,
        col,
        target_currency,
        target_digits,
        assumptions,
        request_id,
    )?;
    let amounts_counted = row
        .and_then(|r| r.get("amounts_counted"))
        .and_then(Value::as_u64)
        .unwrap_or(res.rows_matched);
    let missing = res.rows_matched.saturating_sub(amounts_counted);

    // Count negative rows (refunds preserved) via safe parameterized filter `< 0`.
    let refund_plan = AnalyticsPlan {
        dataset_id: req.dataset_id.clone(),
        sheet_id: req.sheet_id.clone(),
        revision: req.revision,
        dimensions: Vec::new(),
        measures: vec![MeasureSpec {
            op: MeasureOp::RowCount,
            column: None,
            alias: "neg_rows".to_owned(),
            filter: None,
        }],
        derived_metrics: Vec::new(),
        filters: vec![FilterSpec {
            column: column_id.to_owned(),
            op: FilterOp::Lt,
            value: Some(FilterValue::Integer(0)),
        }],
        filter_expr: None,
        having: Vec::new(),
        order: Vec::new(),
        limit: 1,
        allow_cached_formulas: req.allow_cached_formulas,
    };
    let refund_rows = execute_plan(
        state,
        owner,
        request_id.clone(),
        refund_plan,
        cancel.clone(),
    )
    .await
    .map_or(0, |r| {
        r.rows
            .first()
            .and_then(|row| row.get("neg_rows"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    });

    Ok((money, res.rows_matched, missing, refund_rows))
}

fn cell_to_money(
    cell: Option<&Value>,
    col: &DatasetColumnSchema,
    target_currency: &str,
    target_digits: u8,
    assumptions: &FinancialAssumptions,
    request_id: &RequestId,
) -> Result<MoneyAmount, AppError> {
    let col_currency = col
        .currency
        .clone()
        .unwrap_or_else(|| target_currency.to_owned());
    let col_digits = col.minor_unit_digits.unwrap_or(target_digits);

    let minor: i128 = match cell {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) => {
            if col.col_type == ColumnType::IntegerMinorUnits {
                if let Some(i) = n.as_i64() {
                    i128::from(i)
                } else {
                    let f = n.as_f64().unwrap_or(0.0);
                    round_f64_to_i128(f, assumptions.rounding_mode).map_err(|_| {
                        AppError::InvalidRequest {
                            request_id: request_id.clone(),
                        }
                    })?
                }
            } else {
                let scale = 10_f64.powi(i32::from(col_digits.min(6)));
                let f = n.as_f64().unwrap_or(0.0) * scale;
                round_f64_to_i128(f, assumptions.rounding_mode).map_err(|_| {
                    AppError::InvalidRequest {
                        request_id: request_id.clone(),
                    }
                })?
            }
        }
        Some(Value::String(s)) => {
            if let Ok(i) = s.trim().parse::<i128>() {
                i
            } else if let Ok(f) = s.trim().parse::<f64>() {
                let scale = 10_f64.powi(i32::from(col_digits.min(6)));
                round_f64_to_i128(f * scale, assumptions.rounding_mode).map_err(|_| {
                    AppError::InvalidRequest {
                        request_id: request_id.clone(),
                    }
                })?
            } else {
                0
            }
        }
        _ => 0,
    };

    let raw = MoneyAmount::new(minor, col_currency, col_digits);
    harmonize_currency(
        &raw,
        target_currency,
        target_digits,
        &assumptions.currency_conversions,
        assumptions.rounding_mode,
    )
    .map_err(|_| AppError::InvalidRequest {
        request_id: request_id.clone(),
    })
}

fn cell_to_f64_major(cell: Option<&Value>, col: &DatasetColumnSchema, scale: f64) -> f64 {
    let raw = match cell {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    if col.col_type == ColumnType::IntegerMinorUnits {
        raw / scale
    } else {
        raw
    }
}
