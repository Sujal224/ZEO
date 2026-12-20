use super::{AnalysisReport, explanation};
use crate::analytics::{
    AnalyticsError, AnalyticsPlan, AnalyticsResult, DatasetSheetSchema, FilterValue, MeasureOp,
};
use serde_json::{Value, json};

/// Derive table, chart and explanation from a single executed chat plan.
pub fn render(
    plan: &AnalyticsPlan,
    schema: &DatasetSheetSchema,
    result: &AnalyticsResult,
    chart_requested: bool,
    explain: bool,
) -> Result<AnalysisReport, AnalyticsError> {
    let invalid = || AnalyticsError::InvalidPlan {
        reason: "missing chat measure or metric".into(),
    };
    let measure = plan.measures.first().ok_or_else(invalid)?;
    let metric = result
        .columns
        .iter()
        .find(|c| c.key == "metric")
        .ok_or_else(invalid)?;
    let name = schema
        .columns
        .iter()
        .find(|c| Some(&c.id) == measure.column.as_ref())
        .map_or("rows", |c| c.original_name.as_str());
    let op = match measure.op {
        MeasureOp::Sum => "Sum",
        MeasureOp::Min => "Minimum",
        MeasureOp::Max => "Maximum",
        MeasureOp::Avg => "Average",
        MeasureOp::RowCount | MeasureOp::NonNullCount => "Count",
        MeasureOp::DistinctCount => "Distinct count",
    };
    let title = format!("{op} of {name}");
    let columns = result
        .columns
        .iter()
        .map(|c| {
            let label = match c.key.as_str() {
                "metric" => title.clone(),
                "rows_matched" => "Rows matched".into(),
                "amounts_counted" => "Values counted".into(),
                _ => c.label.clone(),
            };
            let mut column = json!({"key":c.key,"label":label,"type":c.col_type});
            if let Some(currency) = &c.currency {
                column["currency"] = json!(currency)
            }
            if let Some(digits) = c.minor_unit_digits {
                column["minorUnitDigits"] = json!(digits)
            }
            column
        })
        .collect::<Vec<_>>();
    let year = plan.filters.first().and_then(|f| match &f.value {
        Some(FilterValue::Text(date)) => date.get(..4),
        _ => None,
    });
    let window = year.map_or(String::new(), |y| format!(" · Calendar year {y}"));
    let provenance = format!(
        "{} · {} · Revision {}{window}",
        schema.sheet_name, schema.range, plan.revision
    );
    let mut table = json!({"type":"table","result_id":result.result_id,"columns":columns,"rows":result.rows,"rowsMatched":result.rows_matched,"truncated":result.truncated,"provenance":provenance});
    let mut summary = explanation::summarize(plan, result, metric, op, year, &mut table);
    if explain && !result.truncated {
        explanation::explain(&mut summary, plan, result, &table);
    }
    let mut chart = Value::Null;
    if !result.truncated && result.rows_matched > 0 {
        if chart_requested && !plan.dimensions.is_empty() {
            let x = &result.columns[0].key;
            let mut spec = json!({"kind":"bar","x":x,"y":["metric"],"title":format!("{title} by {}{window}",result.columns[0].label),"missing":"gap"});
            if let Some(currency) = &metric.currency {
                spec["currency"] = json!(currency);
                spec["minor_unit_digits"] = json!(metric.minor_unit_digits)
            }
            if x == "quarter"
                && let Some(y) = year
            {
                spec["categories"] =
                    json!((1..=4).map(|q| format!("{y}-Q{q}")).collect::<Vec<_>>());
            }
            chart = json!({"type":"chart","result_id":result.result_id,"spec":spec});
        } else if chart_requested {
            summary.push_str(" Choose a grouping column to draw a chart.")
        }
    }
    let report = json!({"table":table,"chart":chart,"plan":plan,"plan_hash":result.plan_hash,"compiler_version":result.compiler_version});
    if report.to_string().len() > 2 * 1024 * 1024 {
        return Err(AnalyticsError::LimitExceeded {
            reason: "report exceeds 2 MiB".into(),
        });
    }
    Ok(AnalysisReport { summary, report })
}
