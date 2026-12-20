//! Deterministic chat grammar. Unrecognized restrictions must never become unfiltered totals.
use super::{
    AnalyticsPlan, ColumnType, DatasetColumnSchema, DatasetSheetSchema, DimensionSpec,
    DimensionTransform, FilterOp, FilterSpec, FilterValue, MeasureOp, MeasureSpec, OrderSpec,
    SortDirection,
};

fn unique<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

fn key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn matches_name(col: &DatasetColumnSchema, name: &str) -> bool {
    let header = key(&col.original_name);
    header == name
        || (col.col_type == ColumnType::IntegerMinorUnits
            && ["paise", "cents"]
                .iter()
                .any(|suffix| header.strip_suffix(suffix) == Some(name)))
}

/// Parse one aggregate, optional grouping and one inclusive calendar year.
/// Every field is resolved from the selected sheet. Ambiguity returns clarification.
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
                    group.push_str(w)
                } else {
                    metric.push_str(w)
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
                    .filter(|c| !metric.is_empty() && matches_name(c, &metric)),
            )?;
            if col.has_formulas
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
        }],
        filters: vec![],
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
            for (op, n) in [(FilterOp::Gte, y), (FilterOp::Lt, y + 1)] {
                plan.filters.push(FilterSpec {
                    column: date.id.clone(),
                    op,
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
                .filter(|c| !group.is_empty() && matches_name(c, &group)),
        )?;
        if col.has_formulas || col.col_type == ColumnType::IntegerMinorUnits {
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
