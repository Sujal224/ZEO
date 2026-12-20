//! Deterministic follow-up refinement over a prior authorized `AnalyticsPlan`.

use crate::analytics::planner::filters::{extract_ranking, parse_filter_expression};
use crate::analytics::planner::time_periods::resolve_relative_period;
use crate::analytics::planner::{matches_col_name, norm_key, unique};
use crate::analytics::{
    AnalyticsLimits, AnalyticsPlan, ColumnType, DatasetSheetSchema, DimensionSpec,
    DimensionTransform, FilterExpression, FilterOp, FilterSpec, FilterValue, OrderSpec,
    SortDirection,
};

/// Attempt to refine `previous` deterministically from a short follow-up prompt.
///
/// Fails closed (returns `None`) if `previous` targets a different `dataset_id`, `revision`,
/// or `sheet_id`, or if any phrase in `question` cannot be applied cleanly.
pub(crate) fn try_follow_up(
    question: &str,
    previous: &AnalyticsPlan,
    dataset_id: &str,
    revision: u32,
    sheet: &DatasetSheetSchema,
    reference_date: Option<&str>,
    limits: &AnalyticsLimits,
) -> Option<(AnalyticsPlan, Vec<String>)> {
    if previous.dataset_id != dataset_id
        || previous.revision != revision
        || previous.sheet_id != sheet.sheet_id
    {
        return None;
    }

    let trimmed = question.trim().trim_end_matches(['?', '.']);
    let lower = trimmed.to_lowercase();
    let mut plan = previous.clone();
    // Always drop cached-formula consent unless explicitly re-confirmed by the user flow.
    plan.allow_cached_formulas = false;
    let mut assumptions = vec!["Refined from previous plan on the same sheet revision".to_owned()];

    // 1. Add extra filter refinement: "and <expr>" or "where <expr>" or "filter <expr>".
    for prefix in ["and ", "where ", "filter ", "only where "] {
        if let Some(rest) = trimmed
            .to_lowercase()
            .strip_prefix(prefix)
            .map(|_| &trimmed[prefix.len()..])
        {
            let added = parse_filter_expression(rest, sheet, limits).ok()?;
            plan.filter_expr = Some(match plan.filter_expr.take() {
                Some(existing) => FilterExpression::And {
                    items: vec![existing, added],
                },
                None => added,
            });
            assumptions.push("Combined new restriction using AND".to_owned());
            return Some((plan, assumptions));
        }
    }

    // 2. Period refinement: "now for 2027", "what about last quarter", "last month", etc.
    if let Some(ref_date) = reference_date
        && let Some((period, residual)) = resolve_relative_period(&lower, ref_date)
    {
        let stripped: String = residual
            .split_whitespace()
            .filter(|w| !matches!(*w, "what" | "about" | "now" | "for" | "in" | "show" | "and"))
            .collect();
        if stripped.is_empty() {
            let date_col = unique(
                sheet
                    .columns
                    .iter()
                    .filter(|c| c.col_type == ColumnType::Date && !c.has_formulas),
            )?;
            plan.filters.retain(|f| f.column != date_col.id);
            plan.filters.extend(period.to_filter_specs(&date_col.id));
            assumptions.push(format!("Updated date window to {}", period.label));
            return Some((plan, assumptions));
        }
    }

    let cleaned_words: Vec<&str> = lower
        .split_whitespace()
        .filter(|w| {
            !matches!(
                *w,
                "what" | "about" | "now" | "for" | "in" | "show" | "switch" | "to"
            )
        })
        .collect();
    if cleaned_words.len() == 1
        && cleaned_words[0].len() == 4
        && cleaned_words[0].bytes().all(|b| b.is_ascii_digit())
        && let Ok(year) = cleaned_words[0].parse::<u32>()
        && (1000..9999).contains(&year)
    {
        let date_col = unique(
            sheet
                .columns
                .iter()
                .filter(|c| c.col_type == ColumnType::Date && !c.has_formulas),
        )?;
        plan.filters.retain(|f| f.column != date_col.id);
        plan.filters.push(FilterSpec {
            column: date_col.id.clone(),
            op: FilterOp::Gte,
            value: Some(FilterValue::Text(format!("{year}-01-01"))),
        });
        plan.filters.push(FilterSpec {
            column: date_col.id.clone(),
            op: FilterOp::Lt,
            value: Some(FilterValue::Text(format!("{}-01-01", year + 1))),
        });
        assumptions.push(format!("Updated calendar year to {year}"));
        return Some((plan, assumptions));
    }

    // 3. Ranking refinement: "top 5", "bottom 3".
    if let Ok(Some((dir, limit, residual))) = extract_ranking(&lower, limits.max_query_limit) {
        let leftover: String = residual
            .split_whitespace()
            .filter(|w| !matches!(*w, "show" | "only" | "the" | "now"))
            .collect();
        if leftover.is_empty()
            && let Some(measure) = plan.measures.first()
        {
            plan.order = vec![OrderSpec {
                field: measure.alias.clone(),
                direction: dir,
            }];
            plan.limit = limit;
            let label = if dir == SortDirection::Desc {
                "top"
            } else {
                "bottom"
            };
            assumptions.push(format!("Applied {label} {limit} ranking"));
            return Some((plan, assumptions));
        }
    }

    // 4. Grouping refinement: "by month", "by quarter", "by <column>".
    if let Some(target_raw) = lower.strip_prefix("by ") {
        let target = norm_key(target_raw);
        let period_transform = match target.as_str() {
            "quarter" | "quarters" | "quarterly" => {
                Some((DimensionTransform::CalendarQuarter, "quarter"))
            }
            "month" | "months" | "monthly" => Some((DimensionTransform::CalendarMonth, "month")),
            "year" | "years" | "yearly" => Some((DimensionTransform::CalendarYear, "year")),
            _ => None,
        };
        if let Some((transform, field)) = period_transform {
            let date_col = unique(
                sheet
                    .columns
                    .iter()
                    .filter(|c| c.col_type == ColumnType::Date && !c.has_formulas),
            )?;
            plan.dimensions = vec![DimensionSpec {
                column: date_col.id.clone(),
                transform,
            }];
            plan.order = vec![OrderSpec {
                field: field.to_owned(),
                direction: SortDirection::Asc,
            }];
            assumptions.push(format!("Changed grouping to {field}"));
            return Some((plan, assumptions));
        }
        let col = unique(
            sheet
                .columns
                .iter()
                .filter(|c| matches_col_name(c, &target)),
        )?;
        if !col.has_formulas && col.col_type != ColumnType::IntegerMinorUnits {
            plan.dimensions = vec![DimensionSpec {
                column: col.id.clone(),
                transform: DimensionTransform::Identity,
            }];
            plan.order = vec![OrderSpec {
                field: col.id.clone(),
                direction: SortDirection::Asc,
            }];
            assumptions.push(format!("Changed grouping to {}", col.original_name));
            return Some((plan, assumptions));
        }
    }

    None
}
