use crate::analytics::{
    AnalyticsPlan, AnalyticsResult, FilterValue, MeasureOp, ResultColumn, finance::money::money,
};
use serde_json::{Value, json};
fn integer(v: &Value) -> Option<i128> {
    v.as_i64()
        .map(i128::from)
        .or_else(|| v.as_str()?.parse().ok())
}

pub(super) fn summarize(
    plan: &AnalyticsPlan,
    result: &AnalyticsResult,
    metric: &ResultColumn,
    op: &str,
    year: Option<&str>,
    table: &mut Value,
) -> String {
    let measure = &plan.measures[0];
    let mut summary = format!("{} rows matched.", result.rows_matched);
    if result.truncated {
        summary = "Only the first 100 groups are shown. Narrow your question for a complete total."
            .into();
    } else if result.rows_matched == 0 {
        summary = "No rows matched this calculation.".into();
    } else {
        let values = result
            .rows
            .iter()
            .filter_map(|r| r.get("amounts_counted")?.as_u64())
            .sum::<u64>();
        if result.columns.iter().any(|c| c.key == "amounts_counted") {
            table["amountsCounted"] = json!(values);
            summary.push_str(&format!(" {values} values contributed."));
        }
        if measure.op == MeasureOp::Sum && values > 0 && metric.col_type != "decimal" {
            let total = result
                .rows
                .iter()
                .filter_map(|r| integer(&r["metric"]))
                .sum::<i128>();
            let display = if let Some(currency) = metric.currency.as_deref() {
                table["totalMinorUnits"] = if total.abs() <= crate::analytics::JS_MAX_SAFE_INTEGER {
                    json!(total as i64)
                } else {
                    json!(total.to_string())
                };
                money(total, currency)
            } else {
                total.to_string()
            };
            summary = format!("Total **{display}**. {summary}");
            if result.columns[0].key == "quarter" && year.is_some() {
                for row in &result.rows {
                    if let (Some(quarter), Some(value)) = (
                        row.get("quarter")
                            .and_then(Value::as_str)
                            .and_then(|q| q.split_once('-').map(|(_, q)| q)),
                        row.get("metric").and_then(integer),
                    ) {
                        let formatted = metric
                            .currency
                            .as_deref()
                            .map_or_else(|| value.to_string(), |c| money(value, c));
                        summary.push_str(&format!(" {quarter} {formatted}."));
                    }
                }
            }
        } else if plan.dimensions.is_empty()
            && let Some(raw) = result
                .rows
                .first()
                .and_then(|r| r.get("metric"))
                .filter(|v| !v.is_null())
        {
            let display = match (integer(raw), metric.currency.as_deref()) {
                (Some(n), Some(currency)) => money(n, currency),
                _ => raw.as_str().map_or_else(|| raw.to_string(), str::to_owned),
            };
            summary = format!("{op} **{display}**. {summary}");
        }
    }
    summary
}

pub(super) fn explain(
    summary: &mut String,
    plan: &AnalyticsPlan,
    result: &AnalyticsResult,
    table: &Value,
) {
    if let Some(FilterValue::Text(start)) = plan.filters.first().and_then(|f| f.value.as_ref())
        && let Some(FilterValue::Text(end)) = plan.filters.last().and_then(|f| f.value.as_ref())
    {
        summary.push_str(&format!(
            " I included dates from {start} up to but excluding {end}."
        ));
    }
    if let Some(count) = table["amountsCounted"].as_u64() {
        let blanks = result.rows_matched.saturating_sub(count);
        if blanks > 0 {
            summary.push_str(&format!(" I skipped {blanks} blank values."));
        }
    }
}
