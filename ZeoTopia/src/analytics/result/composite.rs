//! Cohesive multi-metric & composite analytics renderer.
//!
//! Turns one or more executed `AnalyticsResult` sections (KPI overview totals,
//! distinct counts, derived ratios, and top-N rankings) into structured KINETIC
//! dashboard JSON — without requiring the legacy single `"metric"` alias.

use serde_json::{Value, json};

use crate::analytics::finance::money::money;
use crate::analytics::planner::SectionVisualKind;
use crate::analytics::{
    AnalyticsPlan, AnalyticsResult, DatasetColumnSchema, DatasetSheetSchema, DerivedMetricSpec,
    DerivedOp, DimensionTransform, FilterOp, FilterValue, MeasureOp, MeasureSpec, ResultColumn,
};

/// One executed section ready for composite rendering.
#[derive(Debug)]
pub struct ExecutedCompositeSection<'a> {
    pub title: &'a str,
    pub visual: SectionVisualKind,
    pub plan: &'a AnalyticsPlan,
    pub result: &'a AnalyticsResult,
}

/// Rendered composite report containing a cohesive dashboard envelope plus prose summary.
#[derive(Debug)]
pub struct CompositeRenderOutput {
    pub summary: String,
    pub dashboard: Value,
    /// Per-section `(result_id, report_json)` pairs matching the existing `results` table schema.
    pub section_reports: Vec<(String, Value)>,
}

fn humanize_alias(raw: &str) -> String {
    let words: Vec<String> = raw
        .split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        raw.to_owned()
    } else {
        words.join(" ")
    }
}

fn format_grouped_int(n: i128) -> String {
    let neg = n < 0;
    let s = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3 + 1);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if neg {
        out.push('-');
    }
    out.chars().rev().collect()
}

fn format_decimal(val: f64, decimals: u8) -> String {
    if !val.is_finite() {
        return "—".to_owned();
    }
    let d = usize::from(decimals.min(6));
    let raw = format!("{val:.d$}");
    if let Some((int_part, frac_part)) = raw.split_once('.') {
        if let Ok(parsed) = int_part.parse::<i128>() {
            return format!("{}.{}", format_grouped_int(parsed), frac_part);
        }
    } else if let Ok(parsed) = raw.parse::<i128>() {
        return format_grouped_int(parsed);
    }
    raw
}

fn format_currency_decimal(val: f64, currency: &str) -> String {
    let symbol = match currency.to_ascii_uppercase().as_str() {
        "USD" => "$",
        "INR" => "₹",
        "EUR" => "€",
        "GBP" => "£",
        _ => "",
    };
    let num = format_decimal(val.abs(), 2);
    let sign = if val < 0.0 { "-" } else { "" };
    if symbol.is_empty() {
        format!("{sign}{num} {currency}")
    } else {
        format!("{sign}{symbol}{num}")
    }
}

fn format_filter_literal(val: &FilterValue) -> String {
    match val {
        FilterValue::Bool(b) => b.to_string(),
        FilterValue::Integer(i) => i.to_string(),
        FilterValue::Decimal(f) => format_decimal(*f, 2),
        FilterValue::Text(s) => s.clone(),
    }
}

fn col_label<'a>(schema: &'a DatasetSheetSchema, col_id: &'a str) -> &'a str {
    schema
        .columns
        .iter()
        .find(|c| c.id == col_id)
        .map_or(col_id, |c| c.original_name.as_str())
}

fn measure_formula_note(schema: &DatasetSheetSchema, m: &MeasureSpec) -> String {
    let base = match m.op {
        MeasureOp::RowCount => "Total rows".to_owned(),
        MeasureOp::NonNullCount => {
            let name = m
                .column
                .as_deref()
                .map_or("values", |id| col_label(schema, id));
            format!("Count {name}")
        }
        MeasureOp::DistinctCount => {
            let name = m
                .column
                .as_deref()
                .map_or("values", |id| col_label(schema, id));
            format!("Distinct {name}")
        }
        MeasureOp::Sum => {
            let name = m
                .column
                .as_deref()
                .map_or("values", |id| col_label(schema, id));
            format!("Σ {name}")
        }
        MeasureOp::Avg => {
            let name = m
                .column
                .as_deref()
                .map_or("values", |id| col_label(schema, id));
            format!("Avg {name}")
        }
        MeasureOp::Min => {
            let name = m
                .column
                .as_deref()
                .map_or("values", |id| col_label(schema, id));
            format!("Min {name}")
        }
        MeasureOp::Max => {
            let name = m
                .column
                .as_deref()
                .map_or("values", |id| col_label(schema, id));
            format!("Max {name}")
        }
    };
    if let Some(f) = &m.filter {
        let f_col = col_label(schema, &f.column);
        let op = match f.op {
            FilterOp::Eq => "=",
            FilterOp::Ne => "≠",
            FilterOp::Gt => ">",
            FilterOp::Gte => "≥",
            FilterOp::Lt => "<",
            FilterOp::Lte => "≤",
            FilterOp::IsNull => "is blank",
            FilterOp::IsNotNull => "not blank",
        };
        match &f.value {
            Some(v) => format!("{base} · {f_col} {op} {}", format_filter_literal(v)),
            None => format!("{base} · {f_col} {op}"),
        }
    } else {
        base
    }
}

fn derived_formula_note(d: &DerivedMetricSpec) -> String {
    let op = match d.op {
        DerivedOp::Divide => "÷",
        DerivedOp::Add => "+",
        DerivedOp::Subtract => "−",
        DerivedOp::Multiply => "×",
    };
    format!(
        "{} {op} {}",
        humanize_alias(&d.left_alias),
        humanize_alias(&d.right_alias)
    )
}

fn format_cell_value(
    col: &ResultColumn,
    val: &Value,
    derived_decimals: u8,
) -> (String, &'static str) {
    if val.is_null() {
        return ("—".to_owned(), "undefined");
    }
    match col.col_type.as_str() {
        "currency_minor_units" => {
            let currency = col.currency.as_deref().unwrap_or("USD");
            if let Some(n) = val
                .as_i64()
                .map(i128::from)
                .or_else(|| val.as_str().and_then(|s| s.parse().ok()))
            {
                (money(n, currency), "money")
            } else {
                (val.to_string(), "decimal")
            }
        }
        "percent" => match val.as_f64() {
            Some(f) if f.is_finite() => (
                format!("{}%", format_decimal(f * 100.0, derived_decimals.max(1))),
                "percent",
            ),
            _ => ("—".to_owned(), "undefined"),
        },
        "ratio" => match val.as_f64() {
            Some(f) if f.is_finite() => {
                (format!("{}×", format_decimal(f, derived_decimals)), "ratio")
            }
            _ => ("—".to_owned(), "undefined"),
        },
        "integer" => {
            if let Some(n) = val
                .as_i64()
                .map(i128::from)
                .or_else(|| val.as_str().and_then(|s| s.parse().ok()))
            {
                (format_grouped_int(n), "integer")
            } else if let Some(f) = val.as_f64() {
                (format_decimal(f, 0), "integer")
            } else {
                (val.to_string(), "integer")
            }
        }
        "decimal" => match val.as_f64() {
            Some(f) if f.is_finite() => {
                if let Some(currency) = col.currency.as_deref() {
                    (format_currency_decimal(f, currency), "money")
                } else {
                    (format_decimal(f, 2), "decimal")
                }
            }
            _ => ("—".to_owned(), "undefined"),
        },
        _ => (
            val.as_str().map_or_else(|| val.to_string(), str::to_owned),
            "text",
        ),
    }
}

fn resolve_visual(section: &ExecutedCompositeSection<'_>) -> SectionVisualKind {
    if section.visual != SectionVisualKind::Auto {
        return section.visual;
    }
    if section.plan.dimensions.is_empty() {
        return SectionVisualKind::Kpi;
    }
    if section.plan.dimensions.len() == 1 {
        let dim = &section.plan.dimensions[0];
        if dim.transform != DimensionTransform::Identity {
            return SectionVisualKind::Line;
        }
        if !section.plan.order.is_empty() && section.plan.limit <= 20 {
            return SectionVisualKind::Ranking;
        }
        return SectionVisualKind::Bar;
    }
    SectionVisualKind::Table
}

fn visual_str(kind: SectionVisualKind) -> &'static str {
    match kind {
        SectionVisualKind::Auto => "auto",
        SectionVisualKind::Kpi => "kpi",
        SectionVisualKind::Ranking => "ranking",
        SectionVisualKind::Bar => "bar",
        SectionVisualKind::Line => "line",
        SectionVisualKind::Table => "table",
    }
}

fn build_section_columns_json(
    schema: &DatasetSheetSchema,
    plan: &AnalyticsPlan,
    result: &AnalyticsResult,
) -> Vec<Value> {
    result
        .columns
        .iter()
        .filter(|c| c.key != "rows_matched" && c.key != "amounts_counted")
        .map(|c| {
            let derived = plan.derived_metrics.iter().find(|d| d.alias == c.key);
            let label = if let Some(d) = derived {
                d.label.clone().unwrap_or_else(|| humanize_alias(&d.alias))
            } else if c.label == c.key {
                schema
                    .columns
                    .iter()
                    .find(|sc: &&DatasetColumnSchema| sc.id == c.key)
                    .map_or_else(|| humanize_alias(&c.key), |sc| sc.original_name.clone())
            } else {
                c.label.clone()
            };
            let table_type = match c.col_type.as_str() {
                "currency_minor_units" => "currency_minor_units",
                "integer" => "integer",
                "decimal" | "percent" | "ratio" => "decimal",
                "date" => "date",
                _ => "text",
            };
            let mut col_obj = json!({
                "key": c.key,
                "label": label,
                "type": table_type,
            });
            if let Some(currency) = &c.currency {
                col_obj["currency"] = json!(currency);
            }
            if let Some(digits) = c.minor_unit_digits {
                col_obj["minorUnitDigits"] = json!(digits);
            }
            col_obj
        })
        .collect()
}

/// Build a cohesive KINETIC composite dashboard JSON payload from 1..=6 executed sections.
pub fn render_composite(
    schema: &DatasetSheetSchema,
    sections: &[ExecutedCompositeSection<'_>],
    assumptions: &[String],
    omitted: &[String],
) -> CompositeRenderOutput {
    let mut kpis: Vec<Value> = Vec::new();
    let mut rendered_sections: Vec<Value> = Vec::new();
    let mut section_reports: Vec<(String, Value)> = Vec::new();
    let mut headline_parts: Vec<String> = Vec::new();
    let mut total_rows_matched: u64 = 0;

    for section in sections {
        total_rows_matched = total_rows_matched.max(section.result.rows_matched);
        let visual = resolve_visual(section);
        let provenance = format!(
            "{} · {} · rev {}",
            schema.sheet_name, schema.range, section.plan.revision
        );
        let columns_json = build_section_columns_json(schema, section.plan, section.result);

        let table_payload = json!({
            "type": "table",
            "result_id": section.result.result_id,
            "columns": columns_json,
            "rows": section.result.rows,
            "rowsMatched": section.result.rows_matched,
            "truncated": section.result.truncated,
            "provenance": provenance,
        });

        let mut section_chart = Value::Null;

        if visual == SectionVisualKind::Kpi {
            if let Some(row) = section.result.rows.first() {
                // Show derived metrics prominently alongside non-helper base measures.
                let derived_refs: std::collections::BTreeSet<&str> = section
                    .plan
                    .derived_metrics
                    .iter()
                    .flat_map(|d| [d.left_alias.as_str(), d.right_alias.as_str()])
                    .collect();

                for (idx, m) in section.plan.measures.iter().enumerate() {
                    // Keep denominator-only helper counts hidden unless there are no derived metrics
                    // or the user clearly benefits (always show distinct_count/sum/avg/min/max).
                    let is_helper_only = m.filter.is_some()
                        && derived_refs.contains(m.alias.as_str())
                        && section.plan.measures.len() > 2;
                    if is_helper_only {
                        continue;
                    }
                    let Some(col) = section.result.columns.iter().find(|c| c.key == m.alias) else {
                        continue;
                    };
                    let val = row.get(&m.alias).unwrap_or(&Value::Null);
                    let (formatted, kind) = format_cell_value(col, val, 2);
                    let label = humanize_alias(&m.alias);
                    let accent = kpis.is_empty() && idx == 0;
                    if headline_parts.len() < 3 && kind != "undefined" {
                        headline_parts.push(format!("**{label}:** {formatted}"));
                    }
                    kpis.push(json!({
                        "id": format!("{}:{}", section.result.result_id, m.alias),
                        "label": label,
                        "formatted": formatted,
                        "kind": kind,
                        "formula_note": measure_formula_note(schema, m),
                        "accent": accent,
                    }));
                }

                for d in &section.plan.derived_metrics {
                    let Some(col) = section.result.columns.iter().find(|c| c.key == d.alias) else {
                        continue;
                    };
                    let val = row.get(&d.alias).unwrap_or(&Value::Null);
                    let (formatted, kind) = format_cell_value(col, val, d.decimals);
                    let label = d.label.clone().unwrap_or_else(|| humanize_alias(&d.alias));
                    if headline_parts.len() < 4 && kind != "undefined" {
                        headline_parts.push(format!("**{label}:** {formatted}"));
                    }
                    kpis.push(json!({
                        "id": format!("{}:{}", section.result.result_id, d.alias),
                        "label": label,
                        "formatted": formatted,
                        "kind": kind,
                        "formula_note": derived_formula_note(d),
                        "accent": false,
                    }));
                }
            }
        } else {
            // Determine primary metric column (prefer ORDER BY field if projected, else first derived, else first measure).
            let primary_key: Option<String> = section
                .plan
                .order
                .first()
                .map(|o| o.field.clone())
                .or_else(|| {
                    section
                        .plan
                        .derived_metrics
                        .first()
                        .map(|d| d.alias.clone())
                })
                .or_else(|| section.plan.measures.first().map(|m| m.alias.clone()));

            let dim_key = section
                .result
                .columns
                .first()
                .map(|c| c.key.clone())
                .unwrap_or_default();

            if let Some(pk) = &primary_key
                && let Some(pcol) = section.result.columns.iter().find(|c| &c.key == pk)
                && !section.result.rows.is_empty()
                && !dim_key.is_empty()
                && pk != &dim_key
            {
                let d_decimals = section
                    .plan
                    .derived_metrics
                    .iter()
                    .find(|d| &d.alias == pk)
                    .map_or(2, |d| d.decimals);

                if let Some(top_row) = section.result.rows.first() {
                    let top_dim = top_row
                        .get(&dim_key)
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| top_row.get(&dim_key).map(ToString::to_string))
                        .unwrap_or_default();
                    let (top_fmt, top_kind) = format_cell_value(
                        pcol,
                        top_row.get(pk).unwrap_or(&Value::Null),
                        d_decimals,
                    );
                    if !top_dim.is_empty() && top_kind != "undefined" && headline_parts.len() < 4 {
                        headline_parts
                            .push(format!("**{}:** {top_dim} ({top_fmt})", section.title));
                    }
                }

                // Emit trusted declarative ECharts config for Bar / Line views.
                if matches!(visual, SectionVisualKind::Bar | SectionVisualKind::Line)
                    && !section.result.truncated
                {
                    let mut spec = json!({
                        "kind": if visual == SectionVisualKind::Line { "line" } else { "bar" },
                        "x": dim_key,
                        "y": [pk],
                        "title": section.title,
                        "missing": "gap",
                    });
                    if let Some(currency) = &pcol.currency {
                        spec["currency"] = json!(currency);
                        spec["minor_unit_digits"] = json!(pcol.minor_unit_digits.unwrap_or(2));
                    }
                    section_chart = json!({
                        "type": "chart",
                        "result_id": section.result.result_id,
                        "spec": spec,
                    });
                }
            }

            // Build pre-formatted leaderboard items for crisp Ranking cards.
            let mut rank_items: Vec<Value> = Vec::new();
            if visual == SectionVisualKind::Ranking
                && let Some(pk) = &primary_key
                && let Some(pcol) = section.result.columns.iter().find(|c| &c.key == pk)
                && !dim_key.is_empty()
            {
                let d_decimals = section
                    .plan
                    .derived_metrics
                    .iter()
                    .find(|d| &d.alias == pk)
                    .map_or(2, |d| d.decimals);
                let max_abs = section
                    .result
                    .rows
                    .iter()
                    .filter_map(|r| r.get(pk).and_then(Value::as_f64).map(f64::abs))
                    .fold(0.0_f64, f64::max);

                for (rank_idx, row) in section.result.rows.iter().enumerate() {
                    let label = row
                        .get(&dim_key)
                        .and_then(|v| {
                            if v.is_null() {
                                Some("—".to_owned())
                            } else {
                                v.as_str()
                                    .map(str::to_owned)
                                    .or_else(|| Some(v.to_string()))
                            }
                        })
                        .unwrap_or_else(|| "—".to_owned());
                    let raw_val = row.get(pk).unwrap_or(&Value::Null);
                    let (formatted, _) = format_cell_value(pcol, raw_val, d_decimals);
                    let ratio = match (raw_val.as_f64(), max_abs > 0.0) {
                        (Some(v), true) if v.is_finite() => (v.abs() / max_abs).clamp(0.0, 1.0),
                        _ => 0.0,
                    };
                    let secondary = section
                        .result
                        .columns
                        .iter()
                        .filter(|c| {
                            c.key != dim_key
                                && &c.key != pk
                                && c.key != "rows_matched"
                                && c.key != "amounts_counted"
                        })
                        .take(2)
                        .filter_map(|c| {
                            let val = row.get(&c.key)?;
                            if val.is_null() {
                                return None;
                            }
                            let (fmt, _) = format_cell_value(c, val, 2);
                            let lbl = section
                                .plan
                                .derived_metrics
                                .iter()
                                .find(|d| d.alias == c.key)
                                .and_then(|d| d.label.clone())
                                .unwrap_or_else(|| humanize_alias(&c.key));
                            Some(format!("{lbl} {fmt}"))
                        })
                        .collect::<Vec<_>>()
                        .join(" · ");

                    rank_items.push(json!({
                        "rank": rank_idx + 1,
                        "label": label,
                        "formatted": formatted,
                        "share": ratio,
                        "secondary": if secondary.is_empty() { Value::Null } else { json!(secondary) },
                    }));
                }
            }

            rendered_sections.push(json!({
                "result_id": section.result.result_id,
                "title": section.title,
                "visual": visual_str(visual),
                "table": table_payload,
                "chart": section_chart,
                "rank_items": rank_items,
                "primary_label": primary_key.as_deref().map(humanize_alias),
                "truncated": section.result.truncated,
                "provenance": provenance,
            }));
        }

        section_reports.push((
            section.result.result_id.clone(),
            json!({
                "table": table_payload,
                "chart": section_chart,
                "plan": section.plan,
                "plan_hash": section.result.plan_hash,
                "compiler_version": section.result.compiler_version,
            }),
        ));
    }

    let summary = if headline_parts.is_empty() {
        format!(
            "Analyzed **{}** ({} rows).",
            schema.sheet_name,
            format_grouped_int(i128::from(total_rows_matched))
        )
    } else {
        format!(
            "Snapshot from **{}** ({} rows): {}.",
            schema.sheet_name,
            format_grouped_int(i128::from(total_rows_matched)),
            headline_parts.join(" · ")
        )
    };

    let primary_result_id = sections.first().map_or("", |s| s.result.result_id.as_str());
    let primary_plan_hash = sections.first().map_or("", |s| s.result.plan_hash.as_str());
    let compiler_version = sections
        .first()
        .map_or("", |s| s.result.compiler_version.as_str());

    let dashboard = json!({
        "type": "analytics.composite",
        "result_id": primary_result_id,
        "sheet_name": schema.sheet_name,
        "sheet_range": schema.range,
        "revision": sections.first().map_or(1, |s| s.plan.revision),
        "rows_matched": total_rows_matched,
        "plan_hash": primary_plan_hash,
        "compiler_version": compiler_version,
        "kpis": kpis,
        "sections": rendered_sections,
        "assumptions": assumptions,
        "omitted": omitted,
    });

    // Attach the full dashboard onto the first section's persisted report so reload restores it cleanly!
    if let Some((_, first_report)) = section_reports.first_mut() {
        first_report["composite"] = dashboard.clone();
    }

    CompositeRenderOutput {
        summary,
        dashboard,
        section_reports,
    }
}
