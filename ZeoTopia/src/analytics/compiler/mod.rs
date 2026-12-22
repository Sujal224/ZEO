//! Safe typed analytics plan compiler (`Agent.md` §10).
//!
//! Validates every identifier, type, transform, operator, alias, formula guard,
//! and limit before emitting fixed parameterized SQLite SQL.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;

mod cross_sheet;
pub use cross_sheet::{CompiledWorkbookQuery, compile_workbook_plan, workbook_plan_approval_hash};

use crate::analytics::sql_validator::{AuthorizedSchema, SqlValidationLimits, validate_sql};
use crate::analytics::{
    AnalyticsError, AnalyticsLimits, AnalyticsPlan, COMPILER_VERSION, ColumnType,
    DatasetColumnSchema, DatasetSheetSchema, DerivedFormat, DerivedMetricSpec, DerivedOp,
    DimensionTransform, FilterExpression, FilterOp, FilterSpec, FilterValue, FormulaColumnStatus,
    HavingPredicate, MeasureOp, ResultColumn, SortDirection, TextMatchMode,
};
use crate::util::sha256_hex;

/// Compute the stable plan hash used to bind explicit cached-formula approvals
/// independently of the `allow_cached_formulas` toggle itself.
#[must_use]
pub fn plan_approval_hash(plan: &AnalyticsPlan) -> String {
    let mut normalized = plan.clone();
    normalized.allow_cached_formulas = false;
    sha256_hex(
        json!({
            "compiler": COMPILER_VERSION,
            "plan": normalized,
        })
        .to_string()
        .as_bytes(),
    )
}

/// Bound literal parameter passed safely into `rusqlite` parameterized queries.
#[derive(Debug, Clone, PartialEq)]
pub enum BoundParam {
    Bool(i64),
    Integer(i64),
    Decimal(f64),
    Text(String),
}

/// Validated, parameterized SQL query emitted exclusively by the compiler.
#[derive(Debug, Clone)]
pub struct CompiledQuery {
    pub sql: String,
    pub params: Vec<BoundParam>,
    pub output_columns: Vec<ResultColumn>,
    pub plan_hash: String,
    pub limit: u32,
    pub authorized_schema: AuthorizedSchema,
    /// True if any referenced column relies on unsupported cached formulas requiring explicit consent.
    pub requires_cache_consent: bool,
    /// Column IDs requiring cached-formula consent.
    pub consent_columns: Vec<String>,
}

/// Validate `plan` strictly against `schema` and compile fixed parameterized SQLite SQL.
pub fn compile_plan(
    plan: &AnalyticsPlan,
    schema: &DatasetSheetSchema,
    limits: &AnalyticsLimits,
) -> Result<CompiledQuery, AnalyticsError> {
    if plan.sheet_id != schema.sheet_id || !is_safe_sheet_id(&plan.sheet_id) {
        return Err(AnalyticsError::InvalidPlan {
            reason: "unknown or invalid sheet_id".to_owned(),
        });
    }
    if plan.limit == 0 || plan.limit > limits.max_query_limit {
        return Err(AnalyticsError::InvalidPlan {
            reason: "limit must be between 1 and max_query_limit".to_owned(),
        });
    }
    if plan.dimensions.len() > limits.max_dimensions {
        return Err(AnalyticsError::InvalidPlan {
            reason: "too many dimensions".to_owned(),
        });
    }
    if plan.measures.len() > limits.max_measures {
        return Err(AnalyticsError::InvalidPlan {
            reason: "too many measures".to_owned(),
        });
    }
    if plan.derived_metrics.len() > limits.max_measures {
        return Err(AnalyticsError::InvalidPlan {
            reason: "too many derived metrics".to_owned(),
        });
    }
    if plan.filters.len() > limits.max_filters {
        return Err(AnalyticsError::InvalidPlan {
            reason: "too many filters".to_owned(),
        });
    }
    if plan.dimensions.is_empty() && plan.measures.is_empty() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "plan must request at least one dimension or measure".to_owned(),
        });
    }

    let col_map: BTreeMap<&str, &DatasetColumnSchema> =
        schema.columns.iter().map(|c| (c.id.as_str(), c)).collect();

    let mut select_exprs: Vec<String> = Vec::new();
    let mut inner_aliases: Vec<String> = Vec::new();
    let mut group_positions: Vec<String> = Vec::new();
    let mut output_columns: Vec<ResultColumn> = Vec::new();
    let mut allowed_order_fields: BTreeSet<String> = BTreeSet::new();
    let mut measure_aliases: BTreeSet<String> = BTreeSet::new();
    let mut params: Vec<BoundParam> = Vec::new();
    let mut predicate_count: usize = 0;
    let mut formula_usage = FormulaUsage::default();

    for (idx, dim) in plan.dimensions.iter().enumerate() {
        let col = lookup_col(&col_map, &dim.column)?;
        formula_usage.record(col);
        let (expr, alias, out_type) = match dim.transform {
            DimensionTransform::Identity => (
                col.id.clone(),
                col.id.clone(),
                sqlite_result_type(col.col_type),
            ),
            DimensionTransform::CalendarQuarter => {
                if col.col_type != ColumnType::Date {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: "calendar_quarter requires a date column".to_owned(),
                    });
                }
                let expr = format!(
                    "substr({c}, 1, 4) || '-Q' || (((CAST(substr({c}, 6, 2) AS INTEGER) - 1) / 3) + 1)",
                    c = col.id
                );
                (expr, "quarter".to_owned(), "text")
            }
            DimensionTransform::CalendarMonth => {
                if col.col_type != ColumnType::Date {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: "calendar_month requires a date column".to_owned(),
                    });
                }
                (
                    format!("substr({}, 1, 7)", col.id),
                    "month".to_owned(),
                    "text",
                )
            }
            DimensionTransform::CalendarYear => {
                if col.col_type != ColumnType::Date {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: "calendar_year requires a date column".to_owned(),
                    });
                }
                (
                    format!("substr({}, 1, 4)", col.id),
                    "year".to_owned(),
                    "text",
                )
            }
        };

        if !allowed_order_fields.insert(alias.clone()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("duplicate projected field alias '{alias}'"),
            });
        }

        select_exprs.push(format!("{expr} AS {alias}"));
        inner_aliases.push(alias.clone());
        group_positions.push((idx + 1).to_string());
        output_columns.push(ResultColumn {
            key: alias.clone(),
            label: if dim.transform == DimensionTransform::Identity {
                col.original_name.clone()
            } else {
                alias
            },
            col_type: out_type.to_owned(),
            currency: col.currency.clone(),
            minor_unit_digits: col.minor_unit_digits,
        });
    }

    for measure in &plan.measures {
        if !is_safe_alias(&measure.alias) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "measure alias must match [a-z][a-z0-9_]{0,63}".to_owned(),
            });
        }
        if !allowed_order_fields.insert(measure.alias.clone()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("duplicate projected field alias '{}'", measure.alias),
            });
        }

        let filter_cond = if let Some(filter) = &measure.filter {
            predicate_count = predicate_count.saturating_add(1);
            Some(compile_measure_filter(
                filter,
                &col_map,
                &mut formula_usage,
                &mut params,
            )?)
        } else {
            None
        };

        let (expr, col_type_str, currency, digits, label) = match measure.op {
            MeasureOp::RowCount => {
                let sql_expr = match filter_cond {
                    Some(cond) => format!("SUM(CASE WHEN {cond} THEN 1 ELSE 0 END)"),
                    None => "COUNT(*)".to_owned(),
                };
                (sql_expr, "integer", None, None, measure.alias.clone())
            }
            MeasureOp::NonNullCount => {
                let col_id =
                    measure
                        .column
                        .as_deref()
                        .ok_or_else(|| AnalyticsError::InvalidPlan {
                            reason: "non_null_count requires a column".to_owned(),
                        })?;
                let col = lookup_col(&col_map, col_id)?;
                formula_usage.record(col);
                let sql_expr = match filter_cond {
                    Some(cond) => format!("COUNT(CASE WHEN {cond} THEN {} ELSE NULL END)", col.id),
                    None => format!("COUNT({})", col.id),
                };
                (sql_expr, "integer", None, None, measure.alias.clone())
            }
            MeasureOp::DistinctCount => {
                let col_id =
                    measure
                        .column
                        .as_deref()
                        .ok_or_else(|| AnalyticsError::InvalidPlan {
                            reason: "distinct_count requires a column".to_owned(),
                        })?;
                let col = lookup_col(&col_map, col_id)?;
                formula_usage.record(col);
                let sql_expr = match filter_cond {
                    Some(cond) => {
                        format!(
                            "COUNT(DISTINCT CASE WHEN {cond} THEN {} ELSE NULL END)",
                            col.id
                        )
                    }
                    None => format!("COUNT(DISTINCT {})", col.id),
                };
                (sql_expr, "integer", None, None, measure.alias.clone())
            }
            MeasureOp::Sum | MeasureOp::Avg | MeasureOp::Min | MeasureOp::Max => {
                let col_id =
                    measure
                        .column
                        .as_deref()
                        .ok_or_else(|| AnalyticsError::InvalidPlan {
                            reason: "numeric aggregation requires a column".to_owned(),
                        })?;
                let col = lookup_col(&col_map, col_id)?;
                formula_usage.record(col);
                if !col.col_type.is_numeric()
                    && !matches!(measure.op, MeasureOp::Min | MeasureOp::Max)
                {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: "sum/avg requires a numeric column".to_owned(),
                    });
                }
                let fn_name = match measure.op {
                    MeasureOp::Sum => "SUM",
                    MeasureOp::Avg => "AVG",
                    MeasureOp::Min => "MIN",
                    MeasureOp::Max => "MAX",
                    _ => "SUM",
                };
                let out_type = if measure.op == MeasureOp::Avg {
                    "decimal"
                } else {
                    sqlite_result_type(col.col_type)
                };
                let inner_arg = match filter_cond {
                    Some(cond) => format!("CASE WHEN {cond} THEN {} ELSE NULL END", col.id),
                    None => col.id.clone(),
                };
                (
                    format!("{fn_name}({inner_arg})"),
                    out_type,
                    col.currency.clone(),
                    col.minor_unit_digits,
                    measure.alias.clone(),
                )
            }
        };

        select_exprs.push(format!("{expr} AS {}", measure.alias));
        inner_aliases.push(measure.alias.clone());
        measure_aliases.insert(measure.alias.clone());
        output_columns.push(ResultColumn {
            key: measure.alias.clone(),
            label,
            col_type: col_type_str.to_owned(),
            currency,
            minor_unit_digits: digits,
        });
    }

    // Always append exact group row count (rows_matched) and non-null count for the first numeric measure.
    select_exprs.push("COUNT(*) AS _rows_matched".to_owned());
    inner_aliases.push("_rows_matched".to_owned());
    output_columns.push(ResultColumn {
        key: "rows_matched".to_owned(),
        label: "rows_matched".to_owned(),
        col_type: "integer".to_owned(),
        currency: None,
        minor_unit_digits: None,
    });

    if let Some(first_val_col) = plan.measures.iter().find_map(|m| {
        if matches!(
            m.op,
            MeasureOp::Sum | MeasureOp::Avg | MeasureOp::Min | MeasureOp::Max
        ) {
            m.column.as_deref()
        } else {
            None
        }
    }) {
        select_exprs.push(format!("COUNT({first_val_col}) AS _amounts_counted"));
        inner_aliases.push("_amounts_counted".to_owned());
        output_columns.push(ResultColumn {
            key: "amounts_counted".to_owned(),
            label: "amounts_counted".to_owned(),
            col_type: "integer".to_owned(),
            currency: None,
            minor_unit_digits: None,
        });
    }

    let mut derived_select_exprs: Vec<String> = Vec::with_capacity(plan.derived_metrics.len());
    for derived in &plan.derived_metrics {
        let (sql_expr, out_col) = compile_derived_metric(derived, &measure_aliases)?;
        if !allowed_order_fields.insert(derived.alias.clone()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("duplicate projected field alias '{}'", derived.alias),
            });
        }
        derived_select_exprs.push(sql_expr);
        output_columns.push(out_col);
    }

    let mut where_clauses = Vec::new();
    for filter in &plan.filters {
        predicate_count = predicate_count.saturating_add(1);
        let col = lookup_col(&col_map, &filter.column)?;
        formula_usage.record(col);
        match filter.op {
            FilterOp::IsNull => {
                where_clauses.push(format!("{} IS NULL", col.id));
            }
            FilterOp::IsNotNull => {
                where_clauses.push(format!("{} IS NOT NULL", col.id));
            }
            op => {
                let Some(val) = &filter.value else {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: "filter operator requires a literal value".to_owned(),
                    });
                };
                let sql_op = match op {
                    FilterOp::Eq => "=",
                    FilterOp::Ne => "!=",
                    FilterOp::Gt => ">",
                    FilterOp::Gte => ">=",
                    FilterOp::Lt => "<",
                    FilterOp::Lte => "<=",
                    FilterOp::IsNull | FilterOp::IsNotNull => "=",
                };
                params.push(coerce_filter_param(val, col.col_type)?);
                where_clauses.push(format!("{} {sql_op} ?", col.id));
            }
        }
    }

    if let Some(expr) = &plan.filter_expr {
        let sql_expr = compile_filter_expr(
            expr,
            &col_map,
            limits,
            1,
            &mut predicate_count,
            &mut formula_usage,
            &mut params,
        )?;
        where_clauses.push(sql_expr);
    }
    if predicate_count > limits.max_filter_predicates {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "filter predicate count exceeds {}",
                limits.max_filter_predicates
            ),
        });
    }

    let mut having_clauses = Vec::new();
    for h in &plan.having {
        let (clause, param) = compile_having_predicate(h, &measure_aliases)?;
        having_clauses.push(clause);
        params.push(param);
    }

    // Phase 4.5.4 formula policy:
    // - Blocked formulas (cycles, hidden deps, external refs, forbidden fns, missing caches)
    //   are ALWAYS refused even if allow_cached_formulas=true.
    // - Unsupported eligible cached formulas (or legacy unverified formulas) require explicit consent.
    // - Recalculated & verified formula columns execute directly against materialized snapshot values.
    formula_usage.enforce(plan.allow_cached_formulas)?;

    let mut inner_sql = format!(
        "SELECT {} FROM {}",
        select_exprs.join(", "),
        schema.sheet_id
    );
    if !where_clauses.is_empty() {
        inner_sql.push_str(" WHERE ");
        inner_sql.push_str(&where_clauses.join(" AND "));
    }
    if !group_positions.is_empty() {
        inner_sql.push_str(" GROUP BY ");
        inner_sql.push_str(&group_positions.join(", "));
    }
    if !having_clauses.is_empty() {
        inner_sql.push_str(" HAVING ");
        inner_sql.push_str(&having_clauses.join(" AND "));
    }

    let mut order_sql = String::new();
    if !plan.order.is_empty() {
        let mut order_parts = Vec::with_capacity(plan.order.len());
        for ord in &plan.order {
            if !allowed_order_fields.contains(&ord.field) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("order field '{}' is not a projected column", ord.field),
                });
            }
            let dir = match ord.direction {
                SortDirection::Asc => "ASC",
                SortDirection::Desc => "DESC",
            };
            order_parts.push(format!("{} {dir}", ord.field));
        }
        order_sql.push_str(" ORDER BY ");
        order_sql.push_str(&order_parts.join(", "));
    }

    // Fetch limit + 1 to detect truncation accurately without lying about completeness.
    let limit_sql = format!(" LIMIT {}", u64::from(plan.limit) + 1);
    let sql = if derived_select_exprs.is_empty() {
        format!("{inner_sql}{order_sql}{limit_sql}")
    } else {
        let mut outer_fields = inner_aliases;
        outer_fields.extend(derived_select_exprs);
        format!(
            "WITH agg_base AS ({inner_sql}) SELECT {} FROM agg_base{order_sql}{limit_sql}",
            outer_fields.join(", ")
        )
    };

    // Build deny-by-default authorization contract from trusted schema metadata.
    let authorized_schema = AuthorizedSchema::empty().with_table(
        &schema.sheet_id,
        schema.columns.iter().map(|c| c.id.as_str()),
    );

    // Independently validate the compiled SQL through the AST allowlist & single-statement check.
    let validation_limits = SqlValidationLimits::default();
    let validated = validate_sql(&sql, &authorized_schema, &validation_limits)?;
    if validated.placeholder_count != params.len() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "compiled placeholder count mismatch".to_owned(),
        });
    }

    let plan_hash = sha256_hex(
        json!({
            "compiler": COMPILER_VERSION,
            "plan": plan,
        })
        .to_string()
        .as_bytes(),
    );

    let consent_columns: Vec<String> = formula_usage.consent_columns.into_iter().collect();
    let requires_cache_consent = !consent_columns.is_empty();

    Ok(CompiledQuery {
        sql: validated.sql,
        params,
        output_columns,
        plan_hash,
        limit: plan.limit,
        authorized_schema,
        requires_cache_consent,
        consent_columns,
    })
}

#[derive(Debug, Default)]
pub(crate) struct FormulaUsage {
    pub blocked_columns: BTreeSet<String>,
    pub consent_columns: BTreeSet<String>,
}

impl FormulaUsage {
    pub(crate) fn record(&mut self, col: &DatasetColumnSchema) {
        match col.formula_status {
            FormulaColumnStatus::Blocked => {
                self.blocked_columns.insert(col.id.clone());
            }
            FormulaColumnStatus::RequiresCacheConsent => {
                self.consent_columns.insert(col.id.clone());
            }
            FormulaColumnStatus::Verified => {}
            FormulaColumnStatus::None => {
                // Legacy Phase 03.5 snapshots stored has_formulas=true with no formula_status.
                if col.has_formulas {
                    self.consent_columns.insert(col.id.clone());
                }
            }
        }
    }

    pub(crate) fn enforce(&self, allow_cached_formulas: bool) -> Result<(), AnalyticsError> {
        if !self.blocked_columns.is_empty() {
            return Err(AnalyticsError::UnsupportedFormula {
                reason: "plan depends on blocked formula cells (cycle, hidden/external dependency, forbidden function, or absent cache)"
                    .to_owned(),
            });
        }
        if !self.consent_columns.is_empty() && !allow_cached_formulas {
            return Err(AnalyticsError::UnsupportedFormula {
                reason: "plan depends on unsupported cached formula cells; explicit revision+plan approval and allow_cached_formulas=true are required"
                    .to_owned(),
            });
        }
        Ok(())
    }
}

pub(crate) fn lookup_col<'a>(
    col_map: &'a BTreeMap<&str, &DatasetColumnSchema>,
    col_id: &str,
) -> Result<&'a DatasetColumnSchema, AnalyticsError> {
    if !is_safe_column_id(col_id) {
        return Err(AnalyticsError::InvalidPlan {
            reason: format!("disallowed column identifier '{col_id}'"),
        });
    }
    col_map
        .get(col_id)
        .copied()
        .ok_or_else(|| AnalyticsError::InvalidPlan {
            reason: format!("unknown column identifier '{col_id}'"),
        })
}

pub(crate) fn coerce_filter_param(
    val: &FilterValue,
    col_type: ColumnType,
) -> Result<BoundParam, AnalyticsError> {
    match (val, col_type) {
        (FilterValue::Text(s), ColumnType::Date | ColumnType::String) => {
            Ok(BoundParam::Text(s.clone()))
        }
        (FilterValue::Integer(i), ColumnType::IntegerMinorUnits | ColumnType::Integer) => {
            Ok(BoundParam::Integer(*i))
        }
        (FilterValue::Integer(i), ColumnType::Decimal) => Ok(BoundParam::Decimal(*i as f64)),
        (FilterValue::Decimal(f), ColumnType::Decimal) => {
            if !f.is_finite() {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "filter decimal must be finite".to_owned(),
                });
            }
            Ok(BoundParam::Decimal(*f))
        }
        (FilterValue::Bool(b), ColumnType::Boolean) => Ok(BoundParam::Bool(if *b { 1 } else { 0 })),
        _ => Err(AnalyticsError::InvalidPlan {
            reason: "filter literal type does not match column type".to_owned(),
        }),
    }
}

pub(crate) fn is_safe_sheet_id(raw: &str) -> bool {
    raw.strip_prefix('s')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn is_safe_column_id(raw: &str) -> bool {
    raw.strip_prefix('c')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn is_safe_alias(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

pub(crate) const fn sqlite_result_type(col_type: ColumnType) -> &'static str {
    match col_type {
        ColumnType::IntegerMinorUnits => "currency_minor_units",
        ColumnType::Integer => "integer",
        ColumnType::Decimal => "decimal",
        ColumnType::Date => "date",
        ColumnType::String | ColumnType::Boolean => "text",
    }
}

fn compile_filter_expr(
    expr: &FilterExpression,
    col_map: &BTreeMap<&str, &DatasetColumnSchema>,
    limits: &AnalyticsLimits,
    depth: usize,
    predicate_count: &mut usize,
    formula_usage: &mut FormulaUsage,
    params: &mut Vec<BoundParam>,
) -> Result<String, AnalyticsError> {
    if depth > limits.max_filter_depth {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!("filter nesting depth exceeds {}", limits.max_filter_depth),
        });
    }
    match expr {
        FilterExpression::Predicate(filter) => {
            *predicate_count = predicate_count.saturating_add(1);
            let col = lookup_col(col_map, &filter.column)?;
            formula_usage.record(col);
            match filter.op {
                FilterOp::IsNull => Ok(format!("{} IS NULL", col.id)),
                FilterOp::IsNotNull => Ok(format!("{} IS NOT NULL", col.id)),
                op => {
                    let Some(val) = &filter.value else {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: "filter operator requires a literal value".to_owned(),
                        });
                    };
                    let sql_op = match op {
                        FilterOp::Eq => "=",
                        FilterOp::Ne => "!=",
                        FilterOp::Gt => ">",
                        FilterOp::Gte => ">=",
                        FilterOp::Lt => "<",
                        FilterOp::Lte => "<=",
                        FilterOp::IsNull | FilterOp::IsNotNull => "=",
                    };
                    params.push(coerce_filter_param(val, col.col_type)?);
                    Ok(format!("{} {sql_op} ?", col.id))
                }
            }
        }
        FilterExpression::And { items } | FilterExpression::Or { items } => {
            if items.is_empty() {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "boolean filter group must not be empty".to_owned(),
                });
            }
            let sep = if matches!(expr, FilterExpression::And { .. }) {
                " AND "
            } else {
                " OR "
            };
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(compile_filter_expr(
                    item,
                    col_map,
                    limits,
                    depth + 1,
                    predicate_count,
                    formula_usage,
                    params,
                )?);
            }
            Ok(format!("({})", parts.join(sep)))
        }
        FilterExpression::Not { item } => {
            let inner = compile_filter_expr(
                item,
                col_map,
                limits,
                depth + 1,
                predicate_count,
                formula_usage,
                params,
            )?;
            Ok(format!("(NOT ({inner}))"))
        }
        FilterExpression::Between {
            column,
            low,
            high,
            negated,
        } => {
            *predicate_count = predicate_count.saturating_add(1);
            let col = lookup_col(col_map, column)?;
            formula_usage.record(col);
            params.push(coerce_filter_param(low, col.col_type)?);
            params.push(coerce_filter_param(high, col.col_type)?);
            let kw = if *negated { "NOT BETWEEN" } else { "BETWEEN" };
            Ok(format!("{} {kw} ? AND ?", col.id))
        }
        FilterExpression::In {
            column,
            values,
            negated,
        } => {
            *predicate_count = predicate_count.saturating_add(1);
            let col = lookup_col(col_map, column)?;
            formula_usage.record(col);
            if values.is_empty() || values.len() > 128 {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "IN list size must be between 1 and 128".to_owned(),
                });
            }
            let mut placeholders = Vec::with_capacity(values.len());
            for v in values {
                params.push(coerce_filter_param(v, col.col_type)?);
                placeholders.push("?");
            }
            let kw = if *negated { "NOT IN" } else { "IN" };
            Ok(format!("{} {kw} ({})", col.id, placeholders.join(", ")))
        }
        FilterExpression::TextMatch {
            column,
            mode,
            pattern,
            negated,
        } => {
            *predicate_count = predicate_count.saturating_add(1);
            let col = lookup_col(col_map, column)?;
            formula_usage.record(col);
            if col.col_type != ColumnType::String {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "text matching requires a string column".to_owned(),
                });
            }
            if pattern.is_empty() || pattern.chars().count() > 128 {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "text match pattern length must be 1..=128".to_owned(),
                });
            }
            let lower = pattern.to_lowercase();
            let bound = match mode {
                TextMatchMode::Contains => {
                    if lower.contains('%') || lower.contains('_') {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: "wildcards are not allowed in literal CONTAINS".to_owned(),
                        });
                    }
                    format!("%{lower}%")
                }
                TextMatchMode::StartsWith => {
                    if lower.contains('%') || lower.contains('_') {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: "wildcards are not allowed in literal STARTS WITH".to_owned(),
                        });
                    }
                    format!("{lower}%")
                }
                TextMatchMode::EndsWith => {
                    if lower.contains('%') || lower.contains('_') {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: "wildcards are not allowed in literal ENDS WITH".to_owned(),
                        });
                    }
                    format!("%{lower}")
                }
                TextMatchMode::Like => lower,
            };
            params.push(BoundParam::Text(bound));
            let kw = if *negated { "NOT LIKE" } else { "LIKE" };
            Ok(format!("LOWER({}) {kw} ?", col.id))
        }
    }
}

fn compile_having_predicate(
    h: &HavingPredicate,
    measure_aliases: &BTreeSet<String>,
) -> Result<(String, BoundParam), AnalyticsError> {
    if !measure_aliases.contains(&h.field) {
        return Err(AnalyticsError::InvalidPlan {
            reason: format!("HAVING field '{}' is not a projected measure", h.field),
        });
    }
    let sql_op = match h.op {
        FilterOp::Eq => "=",
        FilterOp::Ne => "!=",
        FilterOp::Gt => ">",
        FilterOp::Gte => ">=",
        FilterOp::Lt => "<",
        FilterOp::Lte => "<=",
        FilterOp::IsNull | FilterOp::IsNotNull => {
            return Err(AnalyticsError::InvalidPlan {
                reason: "HAVING requires a numeric comparison operator".to_owned(),
            });
        }
    };
    let param = match &h.value {
        FilterValue::Integer(i) => BoundParam::Integer(*i),
        FilterValue::Decimal(f) if f.is_finite() => BoundParam::Decimal(*f),
        _ => {
            return Err(AnalyticsError::InvalidPlan {
                reason: "HAVING value must be a finite numeric literal".to_owned(),
            });
        }
    };
    Ok((format!("{} {sql_op} ?", h.field), param))
}

fn compile_measure_filter(
    filter: &FilterSpec,
    col_map: &BTreeMap<&str, &DatasetColumnSchema>,
    formula_usage: &mut FormulaUsage,
    params: &mut Vec<BoundParam>,
) -> Result<String, AnalyticsError> {
    let col = lookup_col(col_map, &filter.column)?;
    formula_usage.record(col);
    match filter.op {
        FilterOp::IsNull => Ok(format!("{} IS NULL", col.id)),
        FilterOp::IsNotNull => Ok(format!("{} IS NOT NULL", col.id)),
        op => {
            let Some(val) = &filter.value else {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "measure filter operator requires a literal value".to_owned(),
                });
            };
            let sql_op = match op {
                FilterOp::Eq => "=",
                FilterOp::Ne => "!=",
                FilterOp::Gt => ">",
                FilterOp::Gte => ">=",
                FilterOp::Lt => "<",
                FilterOp::Lte => "<=",
                FilterOp::IsNull | FilterOp::IsNotNull => "=",
            };
            params.push(coerce_filter_param(val, col.col_type)?);
            Ok(format!("{} {sql_op} ?", col.id))
        }
    }
}

fn compile_derived_metric(
    derived: &DerivedMetricSpec,
    measure_aliases: &BTreeSet<String>,
) -> Result<(String, ResultColumn), AnalyticsError> {
    if !is_safe_alias(&derived.alias) {
        return Err(AnalyticsError::InvalidPlan {
            reason: "derived metric alias must match [a-z][a-z0-9_]{0,63}".to_owned(),
        });
    }
    if derived.decimals > 6 {
        return Err(AnalyticsError::InvalidPlan {
            reason: "derived metric decimals must be between 0 and 6".to_owned(),
        });
    }
    if !measure_aliases.contains(&derived.left_alias)
        || !measure_aliases.contains(&derived.right_alias)
    {
        return Err(AnalyticsError::InvalidPlan {
            reason: "derived metric must reference projected base measure aliases".to_owned(),
        });
    }
    let expr = match derived.op {
        DerivedOp::Divide => format!(
            "(CAST({} AS REAL) / NULLIF(CAST({} AS REAL), 0.0))",
            derived.left_alias, derived.right_alias
        ),
        DerivedOp::Add => format!(
            "(CAST({} AS REAL) + CAST({} AS REAL))",
            derived.left_alias, derived.right_alias
        ),
        DerivedOp::Subtract => format!(
            "(CAST({} AS REAL) - CAST({} AS REAL))",
            derived.left_alias, derived.right_alias
        ),
        DerivedOp::Multiply => format!(
            "(CAST({} AS REAL) * CAST({} AS REAL))",
            derived.left_alias, derived.right_alias
        ),
    };
    let col_type = match derived.format {
        DerivedFormat::Percent => "percent",
        DerivedFormat::Ratio => "ratio",
        DerivedFormat::Number => "decimal",
    };
    Ok((
        format!("{expr} AS {}", derived.alias),
        ResultColumn {
            key: derived.alias.clone(),
            label: derived
                .label
                .clone()
                .unwrap_or_else(|| derived.alias.clone()),
            col_type: col_type.to_owned(),
            currency: None,
            minor_unit_digits: None,
        },
    ))
}
