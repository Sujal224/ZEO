//! Unified local deterministic planner supporting legacy grammar, compound `WHERE`
//! filters, relative date windows, `HAVING`, `top N` / `bottom N` ranking, and follow-ups.

use crate::analytics::planner::filters::{
    extract_ranking, parse_filter_expression, parse_having_clause,
};
use crate::analytics::planner::follow_up::try_follow_up;
use crate::analytics::planner::time_periods::resolve_relative_period;
use crate::analytics::planner::{matches_col_name, unique};
use crate::analytics::{
    AnalyticsLimits, AnalyticsPlan, ColumnType, DatasetColumnSchema, DatasetSheetSchema,
    DimensionSpec, DimensionTransform, FilterOp, FilterSpec, FilterValue, FormulaColumnStatus,
    MeasureOp, MeasureSpec, OrderSpec, SortDirection,
};

fn col_allows_auto_plan(col: &DatasetColumnSchema) -> bool {
    match col.formula_status {
        FormulaColumnStatus::Blocked | FormulaColumnStatus::RequiresCacheConsent => false,
        FormulaColumnStatus::Verified => true,
        FormulaColumnStatus::None => !col.has_formulas,
    }
}

/// Provenance indicating how a validated plan was produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanningSource {
    Local,
    FollowUp,
    ModelSchemaOnly,
}

/// Result of local deterministic planning before optional schema-only model fallback.
#[derive(Debug, Clone, PartialEq)]
pub enum PlanningOutcome {
    Planned {
        plan: Box<AnalyticsPlan>,
        source: PlanningSource,
        assumptions: Vec<String>,
    },
    NeedsClarification {
        message: String,
    },
}

/// Backwards-compatible single-sheet deterministic chat grammar (`Phase 4.5.0`–`4.5.1`).
///
/// Unrecognized restrictions never become unfiltered totals; returns `None` to trigger clarification.
#[must_use]
pub fn plan_question(
    question: &str,
    dataset_id: &str,
    revision: u32,
    sheet: &DatasetSheetSchema,
) -> Option<AnalyticsPlan> {
    let lower = question.to_lowercase();
    let mut metric = String::new();
    let mut group = String::new();
    let mut grouping = false;
    let mut year = None;
    let mut period = None;
    let mut operation = None;
    for word in lower
        .split(|c: char| c.is_whitespace() || matches!(c, '?' | '.' | ',' | '_'))
        .filter(|w| !w.is_empty())
    {
        let op = match word {
            "sum" | "total" => Some(MeasureOp::Sum),
            "average" | "avg" | "mean" => Some(MeasureOp::Avg),
            "min" | "minimum" | "lowest" => Some(MeasureOp::Min),
            "max" | "maximum" | "highest" => Some(MeasureOp::Max),
            "count" => Some(MeasureOp::NonNullCount),
            _ => None,
        };
        if let Some(op) = op {
            if operation.replace(op).is_some() {
                return None;
            }
            continue;
        }
        let transform = match word {
            "quarter" | "quarters" | "quarterly" => Some(DimensionTransform::CalendarQuarter),
            "month" | "months" | "monthly" => Some(DimensionTransform::CalendarMonth),
            "year" | "years" | "yearly" | "annual" => Some(DimensionTransform::CalendarYear),
            _ => None,
        };
        if let Some(t) = transform {
            if period.replace(t).is_some() {
                return None;
            }
            continue;
        }
        match word {
            "by" | "per" if !grouping => grouping = true,
            "show" | "me" | "chart" | "graph" | "plot" | "bar" | "line" | "table" | "please"
            | "the" | "what" | "is" | "of" | "for" | "in" | "calendar" | "calculate"
            | "explain" | "a" | "give" | "display" => {}
            "fiscal" | "before" | "after" | "since" | "until" | "excluding" | "where" | "only"
            | "from" | "between" | "except" => return None,
            w if w.len() == 4 && w.bytes().all(|b| b.is_ascii_digit()) => {
                let y = w.parse::<u32>().ok()?;
                if !(1000..9999).contains(&y) || year.replace(y).is_some() {
                    return None;
                }
            }
            w if w.chars().all(char::is_alphanumeric) => {
                if grouping {
                    group.push_str(w);
                } else {
                    metric.push_str(w);
                }
            }
            _ => return None,
        }
    }

    let mut op = operation.unwrap_or(MeasureOp::Sum);
    let column =
        if op == MeasureOp::NonNullCount && matches!(metric.as_str(), "" | "rows" | "records") {
            op = MeasureOp::RowCount;
            None
        } else {
            let col = unique(
                sheet
                    .columns
                    .iter()
                    .filter(|c| !metric.is_empty() && matches_col_name(c, &metric)),
            )?;
            if !col_allows_auto_plan(col)
                || (op != MeasureOp::NonNullCount && !col.col_type.is_numeric())
                || (op == MeasureOp::Avg && col.col_type == ColumnType::IntegerMinorUnits)
            {
                return None;
            }
            Some(col.id.clone())
        };

    let mut plan = AnalyticsPlan {
        dataset_id: dataset_id.to_owned(),
        revision,
        sheet_id: sheet.sheet_id.clone(),
        dimensions: vec![],
        measures: vec![MeasureSpec {
            column,
            op,
            alias: "metric".into(),
            filter: None,
        }],
        derived_metrics: vec![],
        filters: vec![],
        filter_expr: None,
        having: vec![],
        order: vec![],
        limit: 100,
        allow_cached_formulas: false,
    };

    if period.is_some() || year.is_some() {
        let date = unique(
            sheet
                .columns
                .iter()
                .filter(|c| c.col_type == ColumnType::Date && !c.has_formulas),
        )?;
        if let Some(y) = year {
            for (f_op, n) in [(FilterOp::Gte, y), (FilterOp::Lt, y + 1)] {
                plan.filters.push(FilterSpec {
                    column: date.id.clone(),
                    op: f_op,
                    value: Some(FilterValue::Text(format!("{n}-01-01"))),
                });
            }
        }
        if let Some(transform) = period {
            if !group.is_empty() {
                return None;
            }
            plan.dimensions.push(DimensionSpec {
                column: date.id.clone(),
                transform,
            });
            let field = match transform {
                DimensionTransform::CalendarQuarter => "quarter",
                DimensionTransform::CalendarMonth => "month",
                DimensionTransform::CalendarYear => "year",
                DimensionTransform::Identity => return None,
            };
            plan.order.push(OrderSpec {
                field: field.into(),
                direction: SortDirection::Asc,
            });
        }
    }

    if grouping && period.is_none() {
        let col = unique(
            sheet
                .columns
                .iter()
                .filter(|c| !group.is_empty() && matches_col_name(c, &group)),
        )?;
        if !col_allows_auto_plan(col) || col.col_type == ColumnType::IntegerMinorUnits {
            return None;
        }
        plan.dimensions.push(DimensionSpec {
            column: col.id.clone(),
            transform: DimensionTransform::Identity,
        });
        plan.order.push(OrderSpec {
            field: col.id.clone(),
            direction: SortDirection::Asc,
        });
    }

    Some(plan)
}

/// Full Phase 4.5.3 local planner resolving follow-ups, compound `WHERE` filter expressions,
/// `HAVING` predicates, relative periods, and `top N` / `bottom N` ranking deterministically.
#[must_use]
pub fn plan_analytics_request(
    question: &str,
    dataset_id: &str,
    revision: u32,
    sheet: &DatasetSheetSchema,
    reference_date: Option<&str>,
    previous_plan: Option<&AnalyticsPlan>,
    limits: &AnalyticsLimits,
) -> PlanningOutcome {
    let trimmed = question.trim().trim_end_matches(['?', '.']);
    if trimmed.is_empty() {
        return PlanningOutcome::NeedsClarification {
            message: "Please enter an analytics question naming a metric and optional filter."
                .to_owned(),
        };
    }

    // 1. Check deterministic follow-up refinement first when scope matches exactly.
    if let Some(prev) = previous_plan
        && let Some((plan, assumptions)) = try_follow_up(
            trimmed,
            prev,
            dataset_id,
            revision,
            sheet,
            reference_date,
            limits,
        )
    {
        return PlanningOutcome::Planned {
            plan: Box::new(plan),
            source: PlanningSource::FollowUp,
            assumptions,
        };
    }

    // 2. Split off optional trailing `HAVING <...>` and `WHERE <...>` clauses cleanly.
    let (before_having, having_raw) = split_keyword_clause(trimmed, " having ");
    let (core_raw, where_raw) = split_keyword_clause(before_having, " where ");

    let mut assumptions = Vec::new();
    let mut working = core_raw.to_lowercase();

    // 3. Extract optional `top N` / `bottom N` ranking clause.
    let ranking = match extract_ranking(&working, limits.max_query_limit) {
        Ok(Some((dir, n, residual))) => {
            working = residual;
            Some((dir, n))
        }
        Ok(None) => None,
        Err(err) => {
            return PlanningOutcome::NeedsClarification {
                message: err.to_string(),
            };
        }
    };

    // 4. Extract optional relative date window using caller-supplied `reference_date`.
    let rel_period = if let Some(ref_date) = reference_date {
        if let Some((period, residual)) = resolve_relative_period(&working, ref_date) {
            working = residual;
            assumptions.push(format!("Date window resolved to {}", period.label));
            Some(period)
        } else {
            None
        }
    } else {
        None
    };

    // 5. Resolve core aggregate/grouping/year using exact deterministic grammar.
    let Some(mut plan) = plan_question(&working, dataset_id, revision, sheet) else {
        return PlanningOutcome::NeedsClarification {
            message: "I could not safely resolve every filter or column in that question. Please clarify using visible column names and explicit conditions."
                .to_owned(),
        };
    };

    if let Some(period) = rel_period {
        let Some(date_col) = unique(
            sheet
                .columns
                .iter()
                .filter(|c| c.col_type == ColumnType::Date && !c.has_formulas),
        ) else {
            return PlanningOutcome::NeedsClarification {
                message: "This sheet does not have a single unambiguous date column for a relative date window."
                    .to_owned(),
            };
        };
        if !plan.filters.is_empty() {
            return PlanningOutcome::NeedsClarification {
                message:
                    "Please specify either a calendar year or a relative date period, not both."
                        .to_owned(),
            };
        }
        plan.filters.extend(period.to_filter_specs(&date_col.id));
    }

    // 6. Attach strict compound `WHERE` filter tree (never silently dropped).
    if let Some(w_raw) = where_raw {
        match parse_filter_expression(w_raw, sheet, limits) {
            Ok(expr) => {
                plan.filter_expr = Some(expr);
                assumptions.push("Applied compound WHERE filter".to_owned());
            }
            Err(err) => {
                return PlanningOutcome::NeedsClarification {
                    message: format!("Could not parse filter condition: {err}"),
                };
            }
        }
    }

    // 7. Attach `HAVING` predicates targeting projected measure alias.
    if let Some(h_raw) = having_raw {
        let metric_alias = plan.measures.first().map_or("metric", |m| m.alias.as_str());
        let metric_col_type = plan
            .measures
            .first()
            .and_then(|m| m.column.as_deref())
            .and_then(|cid| sheet.columns.iter().find(|c| c.id == cid))
            .map_or(ColumnType::Integer, |c| c.col_type);
        match parse_having_clause(h_raw, metric_alias, metric_col_type) {
            Ok(preds) => {
                plan.having = preds;
                assumptions.push("Applied HAVING threshold filter".to_owned());
            }
            Err(err) => {
                return PlanningOutcome::NeedsClarification {
                    message: format!("Could not parse HAVING condition: {err}"),
                };
            }
        }
    }

    // 8. Apply ranking (`top N` / `bottom N`).
    if let Some((dir, n)) = ranking
        && let Some(measure) = plan.measures.first()
    {
        plan.order = vec![OrderSpec {
            field: measure.alias.clone(),
            direction: dir,
        }];
        plan.limit = n;
        let label = if dir == SortDirection::Desc {
            "top"
        } else {
            "bottom"
        };
        assumptions.push(format!("Ranked {label} {n} by {}", measure.alias));
    }

    PlanningOutcome::Planned {
        plan: Box::new(plan),
        source: PlanningSource::Local,
        assumptions,
    }
}

fn split_keyword_clause<'a>(input: &'a str, marker: &str) -> (&'a str, Option<&'a str>) {
    let lower = input.to_lowercase();
    if let Some(pos) = lower.find(marker) {
        let head = input[..pos].trim();
        let tail = input[pos + marker.len()..].trim();
        (head, (!tail.is_empty()).then_some(tail))
    } else {
        (input, None)
    }
}
