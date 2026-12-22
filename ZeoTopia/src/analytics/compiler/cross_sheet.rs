//! Cross-sheet safe SQL compiler (Phase 4.5.2):
//! - `CompareTotals`: independent per-sheet aggregates combined without joining rows.
//! - `UnionAll`: strictly type-compatible vertical table stacking with provenance.
//! - `Join`: confirmed safe inner/left joins with composite keys, many-to-many rejection,
//!   one-to-many fan-out protection, and optional right-side pre-aggregation.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::analytics::compiler::{
    BoundParam, coerce_filter_param, is_safe_alias, is_safe_sheet_id, lookup_col,
    sqlite_result_type,
};
use crate::analytics::cross_sheet_types::sort_dir_sql;
use crate::analytics::sql_validator::{AuthorizedSchema, SqlValidationLimits, validate_sql};
use crate::analytics::{
    AnalyticsError, AnalyticsLimits, ColumnType, CompareTotalsSpec, CrossSheetOperation,
    DatasetColumnSchema, DatasetSheetSchema, DimensionTransform, FilterOp, FilterSpec,
    FormulaColumnStatus, JoinKeyProfile, JoinSpec, JoinType, MeasureOp, RelationshipCardinality,
    ResultColumn, UnionSpec, WORKBOOK_COMPILER_VERSION, WorkbookAnalysisPlan,
};
use crate::util::sha256_hex;

/// Compiled cross-sheet query validated against the SQL AST allowlist.
#[derive(Debug, Clone)]
pub struct CompiledWorkbookQuery {
    pub operation: String,
    pub sheet_ids: Vec<String>,
    pub sql: String,
    pub params: Vec<BoundParam>,
    pub output_columns: Vec<ResultColumn>,
    pub plan_hash: String,
    pub limit: u32,
    pub authorized_schema: AuthorizedSchema,
    pub warnings: Vec<String>,
    pub provenance: Value,
}

/// Compile a versioned `WorkbookAnalysisPlan` strictly against authorized visible sheets.
///
/// For `CrossSheetOperation::Join`, callers must pass one measured `JoinKeyProfile` per
/// `JoinClause` in exact order (computed read-only against the sealed workbook snapshot).
pub fn compile_workbook_plan(
    plan: &WorkbookAnalysisPlan,
    schemas: &[DatasetSheetSchema],
    join_profiles: &[JoinKeyProfile],
    limits: &AnalyticsLimits,
) -> Result<CompiledWorkbookQuery, AnalyticsError> {
    if plan.plan_version != 2 {
        return Err(AnalyticsError::InvalidPlan {
            reason: "unsupported workbook plan_version".to_owned(),
        });
    }
    if schemas.is_empty() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "workbook has no visible sheets".to_owned(),
        });
    }

    let sheet_map: BTreeMap<&str, &DatasetSheetSchema> =
        schemas.iter().map(|s| (s.sheet_id.as_str(), s)).collect();

    let (operation, sheet_ids, raw_sql, params, output_columns, limit, authz, warnings, provenance) =
        match &plan.operation {
            CrossSheetOperation::CompareTotals(spec) => {
                compile_compare_totals(spec, &sheet_map, plan.allow_cached_formulas, limits)?
            }
            CrossSheetOperation::UnionAll(spec) => {
                compile_union_all(spec, &sheet_map, plan.allow_cached_formulas, limits)?
            }
            CrossSheetOperation::Join(spec) => compile_join(
                spec,
                &sheet_map,
                join_profiles,
                plan.allow_cached_formulas,
                limits,
            )?,
        };

    let sql_limits = SqlValidationLimits::default();
    let validated = validate_sql(&raw_sql, &authz, &sql_limits)?;
    if validated.placeholder_count != params.len() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "compiled cross-sheet placeholder count mismatch".to_owned(),
        });
    }

    let plan_hash = sha256_hex(
        json!({
            "compiler": WORKBOOK_COMPILER_VERSION,
            "plan": plan,
        })
        .to_string()
        .as_bytes(),
    );

    Ok(CompiledWorkbookQuery {
        operation,
        sheet_ids,
        sql: validated.sql,
        params,
        output_columns,
        plan_hash,
        limit,
        authorized_schema: authz,
        warnings,
        provenance,
    })
}

#[allow(clippy::type_complexity)]
fn compile_compare_totals(
    spec: &CompareTotalsSpec,
    sheet_map: &BTreeMap<&str, &DatasetSheetSchema>,
    allow_cached_formulas: bool,
    limits: &AnalyticsLimits,
) -> Result<
    (
        String,
        Vec<String>,
        String,
        Vec<BoundParam>,
        Vec<ResultColumn>,
        u32,
        AuthorizedSchema,
        Vec<String>,
        Value,
    ),
    AnalyticsError,
> {
    if spec.branches.len() < 2 || spec.branches.len() > 6 {
        return Err(AnalyticsError::InvalidPlan {
            reason: "compare_totals requires between 2 and 6 branches".to_owned(),
        });
    }
    if spec.limit == 0 || spec.limit > limits.max_query_limit {
        return Err(AnalyticsError::InvalidPlan {
            reason: "limit must be between 1 and max_query_limit".to_owned(),
        });
    }

    let first_dim_transform = spec.branches[0].dimension.as_ref().map(|d| d.transform);
    let has_dim = first_dim_transform.is_some();
    if spec
        .branches
        .iter()
        .any(|b| b.dimension.as_ref().map(|d| d.transform) != first_dim_transform)
    {
        return Err(AnalyticsError::InvalidPlan {
            reason: "all compare_totals branches must share the same grouping grain".to_owned(),
        });
    }

    let mut seen_aliases = BTreeSet::new();
    let mut sheet_ids = BTreeSet::new();
    let mut authz_cols: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut currencies = BTreeSet::new();
    let mut params = Vec::new();
    let mut branch_sqls = Vec::with_capacity(spec.branches.len());
    let mut branch_meta = Vec::with_capacity(spec.branches.len());
    let mut warnings = Vec::new();
    let mut metric_col_types = BTreeSet::new();

    for branch in &spec.branches {
        if !is_safe_alias(&branch.alias) || !seen_aliases.insert(branch.alias.as_str()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "compare_totals branch aliases must be unique safe identifiers".to_owned(),
            });
        }
        let sheet = lookup_sheet(sheet_map, &branch.sheet_id)?;
        let col_map = build_col_map(sheet);
        let sheet_entry = authz_cols.entry(sheet.sheet_id.clone()).or_default();
        sheet_entry.insert("_row_num".to_owned());
        sheet_ids.insert(sheet.sheet_id.clone());

        if branch.filters.len() > limits.max_filters {
            return Err(AnalyticsError::InvalidPlan {
                reason: "too many filters on compare_totals branch".to_owned(),
            });
        }

        let dim_expr = if let Some(dim) = &branch.dimension {
            let col = lookup_col(&col_map, &dim.column)?;
            guard_formula(col, allow_cached_formulas)?;
            sheet_entry.insert(col.id.clone());
            Some(dimension_sql_expr(col, dim.transform, None)?.0)
        } else {
            None
        };

        let (agg_sql, out_type, currency, count_col) =
            measure_sql_expr(&branch.measure, &col_map, None, allow_cached_formulas)?;
        if let Some(col_id) = &branch.measure.column {
            sheet_entry.insert(col_id.clone());
        }
        if let Some(curr) = currency {
            currencies.insert(curr);
        }
        metric_col_types.insert(out_type);

        let amounts_expr = if let Some(cid) = count_col {
            format!("COUNT({cid})")
        } else {
            "COUNT(*)".to_owned()
        };

        let mut where_parts = Vec::new();
        for filter in &branch.filters {
            let (clause, maybe_param) =
                filter_sql_clause(filter, &col_map, None, allow_cached_formulas)?;
            sheet_entry.insert(filter.column.clone());
            where_parts.push(clause);
            if let Some(p) = maybe_param {
                params.push(p);
            }
        }

        let mut sql = if let Some(grain_expr) = dim_expr {
            format!(
                "SELECT '{}' AS branch, '{}' AS sheet_id, {grain_expr} AS grain, {agg_sql} AS metric, COUNT(*) AS rows_matched, {amounts_expr} AS amounts_counted FROM {}",
                branch.alias, sheet.sheet_id, sheet.sheet_id
            )
        } else {
            format!(
                "SELECT '{}' AS branch, '{}' AS sheet_id, {agg_sql} AS metric, COUNT(*) AS rows_matched, {amounts_expr} AS amounts_counted FROM {}",
                branch.alias, sheet.sheet_id, sheet.sheet_id
            )
        };
        if !where_parts.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&where_parts.join(" AND "));
        }
        if has_dim {
            sql.push_str(" GROUP BY 3");
        }
        branch_sqls.push(sql);
        branch_meta.push(json!({
            "alias": branch.alias,
            "sheet_id": sheet.sheet_id,
            "sheet_name": sheet.sheet_name,
            "range": sheet.range,
        }));
    }

    if currencies.len() > 1 {
        warnings.push("INCOMPATIBLE_CURRENCY_COMPARISON".to_owned());
    }

    let mut allowed_order: BTreeSet<&str> = [
        "branch",
        "sheet_id",
        "metric",
        "rows_matched",
        "amounts_counted",
    ]
    .into_iter()
    .collect();
    if has_dim {
        allowed_order.insert("grain");
    }

    let mut sql = format!("SELECT * FROM ({}) AS cmp", branch_sqls.join(" UNION ALL "));
    if !spec.order.is_empty() {
        let mut parts = Vec::with_capacity(spec.order.len());
        for ord in &spec.order {
            if !allowed_order.contains(ord.field.as_str()) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("order field '{}' is not projected", ord.field),
                });
            }
            parts.push(format!("{} {}", ord.field, sort_dir_sql(ord.direction)));
        }
        sql.push_str(" ORDER BY ");
        sql.push_str(&parts.join(", "));
    }
    sql.push_str(&format!(" LIMIT {}", u64::from(spec.limit) + 1));

    let metric_type = if metric_col_types.len() == 1 {
        metric_col_types.iter().next().copied().unwrap_or("decimal")
    } else {
        "decimal"
    };
    let shared_currency = (currencies.len() == 1)
        .then(|| currencies.iter().next().cloned())
        .flatten();
    let shared_digits = (metric_type == "currency_minor_units").then_some(2);

    let mut output_columns = vec![
        ResultColumn {
            key: "branch".to_owned(),
            label: "Branch".to_owned(),
            col_type: "text".to_owned(),
            currency: None,
            minor_unit_digits: None,
        },
        ResultColumn {
            key: "sheet_id".to_owned(),
            label: "Sheet".to_owned(),
            col_type: "text".to_owned(),
            currency: None,
            minor_unit_digits: None,
        },
    ];
    if has_dim {
        output_columns.push(ResultColumn {
            key: "grain".to_owned(),
            label: "Group".to_owned(),
            col_type: "text".to_owned(),
            currency: None,
            minor_unit_digits: None,
        });
    }
    output_columns.push(ResultColumn {
        key: "metric".to_owned(),
        label: "Value".to_owned(),
        col_type: metric_type.to_owned(),
        currency: shared_currency,
        minor_unit_digits: shared_digits,
    });
    output_columns.push(ResultColumn {
        key: "rows_matched".to_owned(),
        label: "Rows matched".to_owned(),
        col_type: "integer".to_owned(),
        currency: None,
        minor_unit_digits: None,
    });
    output_columns.push(ResultColumn {
        key: "amounts_counted".to_owned(),
        label: "Values counted".to_owned(),
        col_type: "integer".to_owned(),
        currency: None,
        minor_unit_digits: None,
    });

    Ok((
        "compare_totals".to_owned(),
        sheet_ids.into_iter().collect(),
        sql,
        params,
        output_columns,
        spec.limit,
        build_authorized_schema(authz_cols),
        warnings,
        json!({ "kind": "compare_totals", "branches": branch_meta }),
    ))
}

#[allow(clippy::type_complexity)]
fn compile_union_all(
    spec: &UnionSpec,
    sheet_map: &BTreeMap<&str, &DatasetSheetSchema>,
    allow_cached_formulas: bool,
    limits: &AnalyticsLimits,
) -> Result<
    (
        String,
        Vec<String>,
        String,
        Vec<BoundParam>,
        Vec<ResultColumn>,
        u32,
        AuthorizedSchema,
        Vec<String>,
        Value,
    ),
    AnalyticsError,
> {
    if spec.sources.len() < 2 || spec.sources.len() > 8 {
        return Err(AnalyticsError::InvalidPlan {
            reason: "union_all requires between 2 and 8 source sheets".to_owned(),
        });
    }
    if spec.column_mappings.is_empty() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "union_all requires at least one column mapping".to_owned(),
        });
    }
    if spec.limit == 0 || spec.limit > limits.max_query_limit {
        return Err(AnalyticsError::InvalidPlan {
            reason: "limit must be between 1 and max_query_limit".to_owned(),
        });
    }

    let mut seen_aliases = BTreeSet::new();
    let mut mapped_types: Vec<(String, ColumnType, Option<String>, Option<u8>)> =
        Vec::with_capacity(spec.column_mappings.len());
    let mut authz_cols: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut sheet_ids = BTreeSet::new();
    let mut source_schemas = Vec::with_capacity(spec.sources.len());

    for src in &spec.sources {
        let sheet = lookup_sheet(sheet_map, &src.sheet_id)?;
        authz_cols
            .entry(sheet.sheet_id.clone())
            .or_default()
            .insert("_row_num".to_owned());
        sheet_ids.insert(sheet.sheet_id.clone());
        source_schemas.push((sheet, build_col_map(sheet)));
    }

    for mapping in &spec.column_mappings {
        if !is_safe_alias(&mapping.alias) || !seen_aliases.insert(mapping.alias.as_str()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "union_all column mapping aliases must be unique safe identifiers"
                    .to_owned(),
            });
        }
        if mapping.alias == "source_sheet" || mapping.alias == "rows_matched" {
            return Err(AnalyticsError::InvalidPlan {
                reason: "union_all column alias conflicts with reserved column".to_owned(),
            });
        }
        if mapping.source_columns.len() != spec.sources.len() {
            return Err(AnalyticsError::InvalidPlan {
                reason: "each union column mapping must specify one column per source sheet"
                    .to_owned(),
            });
        }

        let mut expected: Option<(ColumnType, Option<String>, Option<u8>)> = None;
        for (src_idx, col_id) in mapping.source_columns.iter().enumerate() {
            let (sheet, col_map) = &source_schemas[src_idx];
            let col = lookup_col(col_map, col_id)?;
            guard_formula(col, allow_cached_formulas)?;
            if let Some(set) = authz_cols.get_mut(&sheet.sheet_id) {
                set.insert(col.id.clone());
            }
            match &expected {
                None => {
                    expected = Some((col.col_type, col.currency.clone(), col.minor_unit_digits));
                }
                Some((exp_type, exp_curr, exp_digits)) => {
                    if col.col_type != *exp_type {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: format!(
                                "incompatible column types in union mapping '{}'",
                                mapping.alias
                            ),
                        });
                    }
                    if *exp_type == ColumnType::IntegerMinorUnits
                        && (&col.currency != exp_curr || &col.minor_unit_digits != exp_digits)
                    {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: format!(
                                "incompatible currencies or minor units in union mapping '{}'",
                                mapping.alias
                            ),
                        });
                    }
                }
            }
        }
        let (col_type, curr, digits) = expected.ok_or_else(|| AnalyticsError::InvalidPlan {
            reason: "empty union column mapping".to_owned(),
        })?;
        mapped_types.push((mapping.alias.clone(), col_type, curr, digits));
    }

    let mut params = Vec::new();
    let mut branch_sqls = Vec::with_capacity(spec.sources.len());
    for (src_idx, src) in spec.sources.iter().enumerate() {
        let (sheet, col_map) = &source_schemas[src_idx];
        if src.filters.len() > limits.max_filters {
            return Err(AnalyticsError::InvalidPlan {
                reason: "too many filters in union_all source".to_owned(),
            });
        }
        let mut proj = Vec::new();
        if spec.include_source_sheet {
            proj.push(format!("'{}' AS source_sheet", sheet.sheet_id));
        }
        for mapping in &spec.column_mappings {
            proj.push(format!(
                "{} AS {}",
                mapping.source_columns[src_idx], mapping.alias
            ));
        }
        let mut where_parts = Vec::new();
        for filter in &src.filters {
            let (clause, maybe_param) =
                filter_sql_clause(filter, col_map, None, allow_cached_formulas)?;
            if let Some(set) = authz_cols.get_mut(&sheet.sheet_id) {
                set.insert(filter.column.clone());
            }
            where_parts.push(clause);
            if let Some(p) = maybe_param {
                params.push(p);
            }
        }
        let mut sql = format!("SELECT {} FROM {}", proj.join(", "), sheet.sheet_id);
        if !where_parts.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&where_parts.join(" AND "));
        }
        branch_sqls.push(sql);
    }

    let mapped_map: BTreeMap<&str, (ColumnType, Option<&str>, Option<u8>)> = mapped_types
        .iter()
        .map(|(alias, ty, curr, digits)| (alias.as_str(), (*ty, curr.as_deref(), *digits)))
        .collect();

    let (sql, output_columns, allowed_order) = if spec.dimensions.is_empty()
        && spec.measures.is_empty()
    {
        let mut cols = Vec::new();
        let mut order_fields = BTreeSet::new();
        if spec.include_source_sheet {
            order_fields.insert("source_sheet".to_owned());
            cols.push(ResultColumn {
                key: "source_sheet".to_owned(),
                label: "Source sheet".to_owned(),
                col_type: "text".to_owned(),
                currency: None,
                minor_unit_digits: None,
            });
        }
        for (alias, ty, curr, digits) in &mapped_types {
            order_fields.insert(alias.clone());
            cols.push(ResultColumn {
                key: alias.clone(),
                label: alias.clone(),
                col_type: sqlite_result_type(*ty).to_owned(),
                currency: curr.clone(),
                minor_unit_digits: *digits,
            });
        }
        (
            format!("SELECT * FROM ({}) AS u", branch_sqls.join(" UNION ALL ")),
            cols,
            order_fields,
        )
    } else {
        let mut select_exprs = Vec::new();
        let mut group_pos = Vec::new();
        let mut cols = Vec::new();
        let mut order_fields = BTreeSet::new();

        for (idx, dim) in spec.dimensions.iter().enumerate() {
            let (ty, curr, digits) = if dim.column == "source_sheet" && spec.include_source_sheet {
                (ColumnType::String, None, None)
            } else {
                mapped_map
                    .get(dim.column.as_str())
                    .copied()
                    .ok_or_else(|| AnalyticsError::InvalidPlan {
                        reason: format!("unknown union dimension '{}'", dim.column),
                    })?
            };
            let (expr, alias, out_type) = match dim.transform {
                DimensionTransform::Identity => (
                    dim.column.clone(),
                    dim.column.clone(),
                    sqlite_result_type(ty),
                ),
                DimensionTransform::CalendarQuarter => {
                    if ty != ColumnType::Date {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: "calendar_quarter requires a date column".to_owned(),
                        });
                    }
                    (
                        format!(
                            "substr({c}, 1, 4) || '-Q' || (((CAST(substr({c}, 6, 2) AS INTEGER) - 1) / 3) + 1)",
                            c = dim.column
                        ),
                        "quarter".to_owned(),
                        "text",
                    )
                }
                DimensionTransform::CalendarMonth => {
                    if ty != ColumnType::Date {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: "calendar_month requires a date column".to_owned(),
                        });
                    }
                    (
                        format!("substr({}, 1, 7)", dim.column),
                        "month".to_owned(),
                        "text",
                    )
                }
                DimensionTransform::CalendarYear => {
                    if ty != ColumnType::Date {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: "calendar_year requires a date column".to_owned(),
                        });
                    }
                    (
                        format!("substr({}, 1, 4)", dim.column),
                        "year".to_owned(),
                        "text",
                    )
                }
            };
            if !order_fields.insert(alias.clone()) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("duplicate projected alias '{alias}'"),
                });
            }
            select_exprs.push(format!("{expr} AS {alias}"));
            group_pos.push((idx + 1).to_string());
            cols.push(ResultColumn {
                key: alias.clone(),
                label: alias,
                col_type: out_type.to_owned(),
                currency: curr.map(str::to_owned),
                minor_unit_digits: digits,
            });
        }

        for measure in &spec.measures {
            if !is_safe_alias(&measure.alias) || !order_fields.insert(measure.alias.clone()) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "union measure alias must be unique safe identifier".to_owned(),
                });
            }
            let (expr, out_type, curr, digits) =
                match measure.op {
                    MeasureOp::RowCount => ("COUNT(*)".to_owned(), "integer", None, None),
                    MeasureOp::NonNullCount => {
                        let cid = measure.column.as_deref().ok_or_else(|| {
                            AnalyticsError::InvalidPlan {
                                reason: "non_null_count requires a mapped column".to_owned(),
                            }
                        })?;
                        if !mapped_map.contains_key(cid) {
                            return Err(AnalyticsError::InvalidPlan {
                                reason: format!("unknown union measure column '{cid}'"),
                            });
                        }
                        (format!("COUNT({cid})"), "integer", None, None)
                    }
                    MeasureOp::DistinctCount => {
                        let cid = measure.column.as_deref().ok_or_else(|| {
                            AnalyticsError::InvalidPlan {
                                reason: "distinct_count requires a mapped column".to_owned(),
                            }
                        })?;
                        if !mapped_map.contains_key(cid) {
                            return Err(AnalyticsError::InvalidPlan {
                                reason: format!("unknown union measure column '{cid}'"),
                            });
                        }
                        (format!("COUNT(DISTINCT {cid})"), "integer", None, None)
                    }
                    MeasureOp::Sum | MeasureOp::Avg | MeasureOp::Min | MeasureOp::Max => {
                        let cid = measure.column.as_deref().ok_or_else(|| {
                            AnalyticsError::InvalidPlan {
                                reason: "numeric aggregation requires a mapped column".to_owned(),
                            }
                        })?;
                        let (ty, curr, digits) = mapped_map.get(cid).copied().ok_or_else(|| {
                            AnalyticsError::InvalidPlan {
                                reason: format!("unknown union measure column '{cid}'"),
                            }
                        })?;
                        if !ty.is_numeric()
                            && !matches!(measure.op, MeasureOp::Min | MeasureOp::Max)
                        {
                            return Err(AnalyticsError::InvalidPlan {
                                reason: "sum/avg requires a numeric mapped column".to_owned(),
                            });
                        }
                        let fn_name = match measure.op {
                            MeasureOp::Sum => "SUM",
                            MeasureOp::Avg => "AVG",
                            MeasureOp::Min => "MIN",
                            MeasureOp::Max => "MAX",
                            _ => "SUM",
                        };
                        let out_ty = if measure.op == MeasureOp::Avg {
                            "decimal"
                        } else {
                            sqlite_result_type(ty)
                        };
                        (
                            format!("{fn_name}({cid})"),
                            out_ty,
                            curr.map(str::to_owned),
                            digits,
                        )
                    }
                };
            select_exprs.push(format!("{expr} AS {}", measure.alias));
            cols.push(ResultColumn {
                key: measure.alias.clone(),
                label: measure.alias.clone(),
                col_type: out_type.to_owned(),
                currency: curr,
                minor_unit_digits: digits,
            });
        }

        select_exprs.push("COUNT(*) AS rows_matched".to_owned());
        order_fields.insert("rows_matched".to_owned());
        cols.push(ResultColumn {
            key: "rows_matched".to_owned(),
            label: "Rows matched".to_owned(),
            col_type: "integer".to_owned(),
            currency: None,
            minor_unit_digits: None,
        });

        let mut agg_sql = format!(
            "SELECT {} FROM ({}) AS u",
            select_exprs.join(", "),
            branch_sqls.join(" UNION ALL ")
        );
        if !group_pos.is_empty() {
            agg_sql.push_str(" GROUP BY ");
            agg_sql.push_str(&group_pos.join(", "));
        }
        (agg_sql, cols, order_fields)
    };

    let mut final_sql = sql;
    if !spec.order.is_empty() {
        let mut parts = Vec::with_capacity(spec.order.len());
        for ord in &spec.order {
            if !allowed_order.contains(&ord.field) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("order field '{}' is not projected", ord.field),
                });
            }
            parts.push(format!("{} {}", ord.field, sort_dir_sql(ord.direction)));
        }
        final_sql.push_str(" ORDER BY ");
        final_sql.push_str(&parts.join(", "));
    }
    final_sql.push_str(&format!(" LIMIT {}", u64::from(spec.limit) + 1));

    let provenance = json!({
        "kind": "union_all",
        "sources": spec.sources.iter().map(|s| &s.sheet_id).collect::<Vec<_>>(),
        "mappings": spec.column_mappings,
    });

    Ok((
        "union_all".to_owned(),
        sheet_ids.into_iter().collect(),
        final_sql,
        params,
        output_columns,
        spec.limit,
        build_authorized_schema(authz_cols),
        Vec::new(),
        provenance,
    ))
}

#[allow(clippy::type_complexity)]
fn compile_join(
    spec: &JoinSpec,
    sheet_map: &BTreeMap<&str, &DatasetSheetSchema>,
    join_profiles: &[JoinKeyProfile],
    allow_cached_formulas: bool,
    limits: &AnalyticsLimits,
) -> Result<
    (
        String,
        Vec<String>,
        String,
        Vec<BoundParam>,
        Vec<ResultColumn>,
        u32,
        AuthorizedSchema,
        Vec<String>,
        Value,
    ),
    AnalyticsError,
> {
    if !spec.confirmed {
        return Err(AnalyticsError::InvalidPlan {
            reason:
                "join requires explicit confirmation (confirmed=true) after reviewing key profile"
                    .to_owned(),
        });
    }
    if spec.joins.is_empty() || spec.joins.len() > 6 {
        return Err(AnalyticsError::InvalidPlan {
            reason: "join plan requires between 1 and 6 joins".to_owned(),
        });
    }
    if join_profiles.len() != spec.joins.len() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "join key profiles must be computed for every join clause before compilation"
                .to_owned(),
        });
    }
    if spec.limit == 0 || spec.limit > limits.max_query_limit {
        return Err(AnalyticsError::InvalidPlan {
            reason: "limit must be between 1 and max_query_limit".to_owned(),
        });
    }

    let base_sheet = lookup_sheet(sheet_map, &spec.base_sheet_id)?;
    let mut sheet_alias_map: BTreeMap<&str, String> = BTreeMap::new();
    sheet_alias_map.insert(base_sheet.sheet_id.as_str(), "b".to_owned());

    let mut authz_cols: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    authz_cols
        .entry(base_sheet.sheet_id.clone())
        .or_default()
        .insert("_row_num".to_owned());

    let mut sheet_ids = BTreeSet::new();
    sheet_ids.insert(base_sheet.sheet_id.clone());

    let mut warnings = Vec::new();
    let mut params = Vec::new();
    let mut join_clauses_sql = Vec::with_capacity(spec.joins.len());
    let mut agg_right_sheets: BTreeSet<&str> = BTreeSet::new();
    let mut pre_agg_measures: BTreeMap<(&str, &str), String> = BTreeMap::new();

    // First pass: validate join clauses, profiles, cardinality, and fan-out protection.
    for (idx, (clause, profile)) in spec.joins.iter().zip(join_profiles.iter()).enumerate() {
        let right_sheet = lookup_sheet(sheet_map, &clause.right_sheet_id)?;
        if sheet_alias_map.contains_key(right_sheet.sheet_id.as_str()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "duplicate sheet_id in join chain is not supported yet".to_owned(),
            });
        }
        if clause.on.is_empty() || clause.on.len() > 4 {
            return Err(AnalyticsError::InvalidPlan {
                reason: "each join requires 1 to 4 equality key pairs".to_owned(),
            });
        }

        // Uncontrolled many-to-many multiplication is ALWAYS blocked.
        if profile.cardinality == RelationshipCardinality::ManyToMany
            && !clause.aggregate_right_first
        {
            return Err(AnalyticsError::AmbiguousSchema {
                reason: format!(
                    "many-to-many join on '{}' blocked to prevent row multiplication; set aggregate_right_first=true",
                    right_sheet.sheet_id
                ),
            });
        }

        // Detect classic SQL fan-out bug: summing/averaging left-side measures across a 1:N join.
        if profile.cardinality == RelationshipCardinality::OneToMany
            && !clause.aggregate_right_first
        {
            let aggregates_left = spec.measures.iter().any(|m| {
                matches!(m.op, MeasureOp::Sum | MeasureOp::Avg)
                    && m.sheet_id
                        .as_deref()
                        .is_some_and(|sid| sheet_alias_map.contains_key(sid))
            });
            if aggregates_left {
                return Err(AnalyticsError::AmbiguousSchema {
                    reason: format!(
                        "aggregating left-side measure across one-to-many join to '{}' risks row duplication; set aggregate_right_first=true",
                        right_sheet.sheet_id
                    ),
                });
            }
            warnings.push("DUPLICATE_KEY_RISK".to_owned());
        }

        for w in &profile.warnings {
            if !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }

        let right_alias = format!("j{}", idx + 1);
        let right_col_map = build_col_map(right_sheet);
        let right_entry = authz_cols.entry(right_sheet.sheet_id.clone()).or_default();
        right_entry.insert("_row_num".to_owned());
        sheet_ids.insert(right_sheet.sheet_id.clone());

        let mut on_parts = Vec::with_capacity(clause.on.len());
        let mut right_key_cols = Vec::with_capacity(clause.on.len());
        for pair in &clause.on {
            let Some(left_alias) = sheet_alias_map.get(pair.left_sheet_id.as_str()) else {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "join key references sheet '{}' before it enters scope",
                        pair.left_sheet_id
                    ),
                });
            };
            let left_sheet = lookup_sheet(sheet_map, &pair.left_sheet_id)?;
            let left_col_map = build_col_map(left_sheet);
            let lcol = lookup_col(&left_col_map, &pair.left_column)?;
            let rcol = lookup_col(&right_col_map, &pair.right_column)?;
            guard_formula(lcol, allow_cached_formulas)?;
            guard_formula(rcol, allow_cached_formulas)?;
            if lcol.col_type != rcol.col_type {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "join key column types must match".to_owned(),
                });
            }
            if lcol.col_type == ColumnType::IntegerMinorUnits && lcol.currency != rcol.currency {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "join key currencies must match".to_owned(),
                });
            }
            if let Some(left_set) = authz_cols.get_mut(&pair.left_sheet_id) {
                left_set.insert(lcol.id.clone());
            }
            if let Some(right_set) = authz_cols.get_mut(&right_sheet.sheet_id) {
                right_set.insert(rcol.id.clone());
            }
            on_parts.push(format!(
                "{left_alias}.{} = {right_alias}.{}",
                lcol.id, rcol.id
            ));
            right_key_cols.push(rcol.id.as_str());
        }

        let join_kw = match clause.join_type {
            JoinType::Inner => "INNER JOIN",
            JoinType::Left => "LEFT OUTER JOIN",
        };

        if clause.aggregate_right_first {
            // Non-key dimensions on an aggregated right sheet would break unique-key guarantee.
            for dim in &spec.dimensions {
                if dim.sheet_id == right_sheet.sheet_id
                    && !right_key_cols.contains(&dim.column.as_str())
                {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: "non-key dimension cannot be projected from an aggregate_right_first sheet".to_owned(),
                    });
                }
            }
            for filter in &spec.filters {
                if filter.sheet_id == right_sheet.sheet_id
                    && !right_key_cols.contains(&filter.column.as_str())
                {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: "use right_filters when filtering non-key columns on an aggregate_right_first sheet".to_owned(),
                    });
                }
            }
            let mut sub_select: Vec<String> =
                right_key_cols.iter().map(|k| (*k).to_owned()).collect();
            let mut sub_group: Vec<String> =
                (1..=right_key_cols.len()).map(|p| p.to_string()).collect();
            if sub_group.is_empty() {
                sub_group.push("1".to_owned());
            }
            for m in &spec.measures {
                if m.sheet_id.as_deref() == Some(right_sheet.sheet_id.as_str()) {
                    if !is_safe_alias(&m.alias) {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: "join measure alias must be a safe identifier".to_owned(),
                        });
                    }
                    let (agg, _, _, _) = measure_sql_expr(
                        &crate::analytics::MeasureSpec {
                            column: m.column.clone(),
                            op: m.op,
                            alias: m.alias.clone(),
                            filter: None,
                        },
                        &right_col_map,
                        None,
                        allow_cached_formulas,
                    )?;
                    let sub_alias = format!("pre_{}", m.alias);
                    sub_select.push(format!("{agg} AS {sub_alias}"));
                    if let Some(cid) = &m.column
                        && let Some(right_set) = authz_cols.get_mut(&right_sheet.sheet_id)
                    {
                        right_set.insert(cid.clone());
                    }
                    pre_agg_measures.insert(
                        (right_sheet.sheet_id.as_str(), m.alias.as_str()),
                        format!("{right_alias}.{sub_alias}"),
                    );
                }
            }

            let mut sub_where = Vec::new();
            for filter in &clause.right_filters {
                let (clause_sql, maybe_param) =
                    filter_sql_clause(filter, &right_col_map, None, allow_cached_formulas)?;
                if let Some(right_set) = authz_cols.get_mut(&right_sheet.sheet_id) {
                    right_set.insert(filter.column.clone());
                }
                sub_where.push(clause_sql);
                if let Some(p) = maybe_param {
                    params.push(p);
                }
            }
            let mut sub_sql = format!(
                "SELECT {} FROM {}",
                sub_select.join(", "),
                right_sheet.sheet_id
            );
            if !sub_where.is_empty() {
                sub_sql.push_str(" WHERE ");
                sub_sql.push_str(&sub_where.join(" AND "));
            }
            sub_sql.push_str(" GROUP BY ");
            sub_sql.push_str(&sub_group.join(", "));
            agg_right_sheets.insert(right_sheet.sheet_id.as_str());
            join_clauses_sql.push(format!(
                "{join_kw} ({sub_sql}) AS {right_alias} ON {}",
                on_parts.join(" AND ")
            ));
        } else {
            join_clauses_sql.push(format!(
                "{join_kw} {} AS {right_alias} ON {}",
                right_sheet.sheet_id,
                on_parts.join(" AND ")
            ));
        }

        sheet_alias_map.insert(right_sheet.sheet_id.as_str(), right_alias);
    }

    // Build SELECT projections.
    let mut select_exprs = Vec::new();
    let mut group_pos = Vec::new();
    let mut output_columns = Vec::new();
    let mut allowed_order = BTreeSet::new();

    for (idx, dim) in spec.dimensions.iter().enumerate() {
        let Some(tbl_alias) = sheet_alias_map.get(dim.sheet_id.as_str()) else {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("dimension references unknown join sheet '{}'", dim.sheet_id),
            });
        };
        let sheet = lookup_sheet(sheet_map, &dim.sheet_id)?;
        let col_map = build_col_map(sheet);
        let col = lookup_col(&col_map, &dim.column)?;
        guard_formula(col, allow_cached_formulas)?;
        if let Some(set) = authz_cols.get_mut(&dim.sheet_id) {
            set.insert(col.id.clone());
        }
        let (expr, default_alias, out_type) =
            dimension_sql_expr(col, dim.transform, Some(tbl_alias))?;
        let alias = dim.alias.clone().unwrap_or(default_alias);
        if !is_safe_alias(&alias) || !allowed_order.insert(alias.clone()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("invalid or duplicate join dimension alias '{alias}'"),
            });
        }
        select_exprs.push(format!("{expr} AS {alias}"));
        group_pos.push((idx + 1).to_string());
        output_columns.push(ResultColumn {
            key: alias,
            label: col.original_name.clone(),
            col_type: out_type.to_owned(),
            currency: col.currency.clone(),
            minor_unit_digits: col.minor_unit_digits,
        });
    }

    for measure in &spec.measures {
        if !is_safe_alias(&measure.alias) || !allowed_order.insert(measure.alias.clone()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "join measure alias must be a unique safe identifier".to_owned(),
            });
        }
        let (expr, out_type, curr, digits) = if measure.op == MeasureOp::RowCount {
            ("COUNT(*)".to_owned(), "integer", None, None)
        } else {
            let sid = measure
                .sheet_id
                .as_deref()
                .ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: "join measure requires sheet_id".to_owned(),
                })?;
            let Some(tbl_alias) = sheet_alias_map.get(sid) else {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("measure references unknown join sheet '{sid}'"),
                });
            };
            let sheet = lookup_sheet(sheet_map, sid)?;
            let col_map = build_col_map(sheet);

            if agg_right_sheets.contains(sid)
                && let Some(pre_col) = pre_agg_measures.get(&(sid, measure.alias.as_str()))
            {
                let col_id =
                    measure
                        .column
                        .as_deref()
                        .ok_or_else(|| AnalyticsError::InvalidPlan {
                            reason: "pre-aggregated join measure requires column".to_owned(),
                        })?;
                let col = lookup_col(&col_map, col_id)?;
                let outer_fn = match measure.op {
                    MeasureOp::Sum | MeasureOp::NonNullCount | MeasureOp::DistinctCount => "SUM",
                    MeasureOp::Avg => "AVG",
                    MeasureOp::Min => "MIN",
                    MeasureOp::Max => "MAX",
                    MeasureOp::RowCount => "COUNT",
                };
                let out_ty = match measure.op {
                    MeasureOp::Avg => "decimal",
                    MeasureOp::NonNullCount | MeasureOp::DistinctCount => "integer",
                    _ => sqlite_result_type(col.col_type),
                };
                (
                    format!("{outer_fn}({pre_col})"),
                    out_ty,
                    col.currency.clone(),
                    col.minor_unit_digits,
                )
            } else {
                let (expr, out_ty, curr, _) = measure_sql_expr(
                    &crate::analytics::MeasureSpec {
                        column: measure.column.clone(),
                        op: measure.op,
                        alias: measure.alias.clone(),
                        filter: None,
                    },
                    &col_map,
                    Some(tbl_alias),
                    allow_cached_formulas,
                )?;
                if let Some(cid) = &measure.column
                    && let Some(set) = authz_cols.get_mut(sid)
                {
                    set.insert(cid.clone());
                }
                let digits = (out_ty == "currency_minor_units").then_some(2);
                (expr, out_ty, curr, digits)
            }
        };
        select_exprs.push(format!("{expr} AS {}", measure.alias));
        output_columns.push(ResultColumn {
            key: measure.alias.clone(),
            label: measure.alias.clone(),
            col_type: out_type.to_owned(),
            currency: curr,
            minor_unit_digits: digits,
        });
    }

    if select_exprs.is_empty() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "join plan must select at least one dimension or measure".to_owned(),
        });
    }

    select_exprs.push("COUNT(*) AS rows_matched".to_owned());
    allowed_order.insert("rows_matched".to_owned());
    output_columns.push(ResultColumn {
        key: "rows_matched".to_owned(),
        label: "Rows matched".to_owned(),
        col_type: "integer".to_owned(),
        currency: None,
        minor_unit_digits: None,
    });

    let mut where_parts = Vec::new();
    for filter in &spec.filters {
        let Some(tbl_alias) = sheet_alias_map.get(filter.sheet_id.as_str()) else {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("filter references unknown join sheet '{}'", filter.sheet_id),
            });
        };
        let sheet = lookup_sheet(sheet_map, &filter.sheet_id)?;
        let col_map = build_col_map(sheet);
        let (clause, maybe_param) = filter_sql_clause(
            &FilterSpec {
                column: filter.column.clone(),
                op: filter.op,
                value: filter.value.clone(),
            },
            &col_map,
            Some(tbl_alias),
            allow_cached_formulas,
        )?;
        if let Some(set) = authz_cols.get_mut(&filter.sheet_id) {
            set.insert(filter.column.clone());
        }
        where_parts.push(clause);
        if let Some(p) = maybe_param {
            params.push(p);
        }
    }

    let mut sql = format!(
        "SELECT {} FROM {} AS b {}",
        select_exprs.join(", "),
        base_sheet.sheet_id,
        join_clauses_sql.join(" ")
    );
    if !where_parts.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&where_parts.join(" AND "));
    }
    if !group_pos.is_empty() {
        sql.push_str(" GROUP BY ");
        sql.push_str(&group_pos.join(", "));
    }
    if !spec.order.is_empty() {
        let mut parts = Vec::with_capacity(spec.order.len());
        for ord in &spec.order {
            if !allowed_order.contains(&ord.field) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("order field '{}' is not projected", ord.field),
                });
            }
            parts.push(format!("{} {}", ord.field, sort_dir_sql(ord.direction)));
        }
        sql.push_str(" ORDER BY ");
        sql.push_str(&parts.join(", "));
    }
    sql.push_str(&format!(" LIMIT {}", u64::from(spec.limit) + 1));

    let provenance = json!({
        "kind": "join",
        "base_sheet_id": base_sheet.sheet_id,
        "joins": join_profiles,
    });

    Ok((
        "join".to_owned(),
        sheet_ids.into_iter().collect(),
        sql,
        params,
        output_columns,
        spec.limit,
        build_authorized_schema(authz_cols),
        warnings,
        provenance,
    ))
}

fn lookup_sheet<'a>(
    sheet_map: &'a BTreeMap<&str, &'a DatasetSheetSchema>,
    sheet_id: &str,
) -> Result<&'a DatasetSheetSchema, AnalyticsError> {
    if !is_safe_sheet_id(sheet_id) {
        return Err(AnalyticsError::InvalidPlan {
            reason: format!("disallowed sheet identifier '{sheet_id}'"),
        });
    }
    sheet_map
        .get(sheet_id)
        .copied()
        .ok_or_else(|| AnalyticsError::InvalidPlan {
            reason: format!("unknown sheet identifier '{sheet_id}'"),
        })
}

fn build_col_map(sheet: &DatasetSheetSchema) -> BTreeMap<&str, &DatasetColumnSchema> {
    sheet.columns.iter().map(|c| (c.id.as_str(), c)).collect()
}

/// Compute the stable workbook plan hash used to bind explicit cached-formula approvals
/// independently of the `allow_cached_formulas` toggle itself.
#[must_use]
pub fn workbook_plan_approval_hash(plan: &WorkbookAnalysisPlan) -> String {
    let mut normalized = plan.clone();
    normalized.allow_cached_formulas = false;
    sha256_hex(
        json!({
            "compiler": WORKBOOK_COMPILER_VERSION,
            "plan": normalized,
        })
        .to_string()
        .as_bytes(),
    )
}

fn guard_formula(
    col: &DatasetColumnSchema,
    allow_cached_formulas: bool,
) -> Result<(), AnalyticsError> {
    match col.formula_status {
        FormulaColumnStatus::Blocked => Err(AnalyticsError::UnsupportedFormula {
            reason: "plan depends on blocked formula cells (cycle, hidden/external dependency, forbidden function, or absent cache)"
                .to_owned(),
        }),
        FormulaColumnStatus::RequiresCacheConsent => {
            if !allow_cached_formulas {
                Err(AnalyticsError::UnsupportedFormula {
                    reason: "plan depends on unsupported cached formula cells; explicit approval and allow_cached_formulas=true are required"
                        .to_owned(),
                })
            } else {
                Ok(())
            }
        }
        FormulaColumnStatus::Verified => Ok(()),
        FormulaColumnStatus::None => {
            if col.has_formulas && !allow_cached_formulas {
                Err(AnalyticsError::UnsupportedFormula {
                    reason: "plan depends on formula cells; set allow_cached_formulas=true only after reviewing warning"
                        .to_owned(),
                })
            } else {
                Ok(())
            }
        }
    }
}

fn qualify(table_alias: Option<&str>, col_id: &str) -> String {
    match table_alias {
        Some(alias) => format!("{alias}.{col_id}"),
        None => col_id.to_owned(),
    }
}

fn dimension_sql_expr(
    col: &DatasetColumnSchema,
    transform: DimensionTransform,
    table_alias: Option<&str>,
) -> Result<(String, String, &'static str), AnalyticsError> {
    let qcol = qualify(table_alias, &col.id);
    match transform {
        DimensionTransform::Identity => {
            Ok((qcol, col.id.clone(), sqlite_result_type(col.col_type)))
        }
        DimensionTransform::CalendarQuarter => {
            if col.col_type != ColumnType::Date {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "calendar_quarter requires a date column".to_owned(),
                });
            }
            Ok((
                format!(
                    "substr({qcol}, 1, 4) || '-Q' || (((CAST(substr({qcol}, 6, 2) AS INTEGER) - 1) / 3) + 1)"
                ),
                "quarter".to_owned(),
                "text",
            ))
        }
        DimensionTransform::CalendarMonth => {
            if col.col_type != ColumnType::Date {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "calendar_month requires a date column".to_owned(),
                });
            }
            Ok((format!("substr({qcol}, 1, 7)"), "month".to_owned(), "text"))
        }
        DimensionTransform::CalendarYear => {
            if col.col_type != ColumnType::Date {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "calendar_year requires a date column".to_owned(),
                });
            }
            Ok((format!("substr({qcol}, 1, 4)"), "year".to_owned(), "text"))
        }
    }
}

type MeasureSqlTuple = (String, &'static str, Option<String>, Option<String>);

fn measure_sql_expr(
    measure: &crate::analytics::MeasureSpec,
    col_map: &BTreeMap<&str, &DatasetColumnSchema>,
    table_alias: Option<&str>,
    allow_cached_formulas: bool,
) -> Result<MeasureSqlTuple, AnalyticsError> {
    match measure.op {
        MeasureOp::RowCount => Ok(("COUNT(*)".to_owned(), "integer", None, None)),
        MeasureOp::NonNullCount => {
            let cid = measure
                .column
                .as_deref()
                .ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: "non_null_count requires a column".to_owned(),
                })?;
            let col = lookup_col(col_map, cid)?;
            guard_formula(col, allow_cached_formulas)?;
            let qcol = qualify(table_alias, &col.id);
            Ok((format!("COUNT({qcol})"), "integer", None, Some(qcol)))
        }
        MeasureOp::DistinctCount => {
            let cid = measure
                .column
                .as_deref()
                .ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: "distinct_count requires a column".to_owned(),
                })?;
            let col = lookup_col(col_map, cid)?;
            guard_formula(col, allow_cached_formulas)?;
            let qcol = qualify(table_alias, &col.id);
            Ok((
                format!("COUNT(DISTINCT {qcol})"),
                "integer",
                None,
                Some(qcol),
            ))
        }
        MeasureOp::Sum | MeasureOp::Avg | MeasureOp::Min | MeasureOp::Max => {
            let cid = measure
                .column
                .as_deref()
                .ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: "numeric aggregation requires a column".to_owned(),
                })?;
            let col = lookup_col(col_map, cid)?;
            guard_formula(col, allow_cached_formulas)?;
            if !col.col_type.is_numeric() && !matches!(measure.op, MeasureOp::Min | MeasureOp::Max)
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
            let out_ty = if measure.op == MeasureOp::Avg {
                "decimal"
            } else {
                sqlite_result_type(col.col_type)
            };
            let qcol = qualify(table_alias, &col.id);
            Ok((
                format!("{fn_name}({qcol})"),
                out_ty,
                col.currency.clone(),
                Some(qcol),
            ))
        }
    }
}

fn filter_sql_clause(
    filter: &FilterSpec,
    col_map: &BTreeMap<&str, &DatasetColumnSchema>,
    table_alias: Option<&str>,
    allow_cached_formulas: bool,
) -> Result<(String, Option<BoundParam>), AnalyticsError> {
    let col = lookup_col(col_map, &filter.column)?;
    guard_formula(col, allow_cached_formulas)?;
    let qcol = qualify(table_alias, &col.id);
    match filter.op {
        FilterOp::IsNull => Ok((format!("{qcol} IS NULL"), None)),
        FilterOp::IsNotNull => Ok((format!("{qcol} IS NOT NULL"), None)),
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
            let param = coerce_filter_param(val, col.col_type)?;
            Ok((format!("{qcol} {sql_op} ?"), Some(param)))
        }
    }
}

fn build_authorized_schema(authz_cols: BTreeMap<String, BTreeSet<String>>) -> AuthorizedSchema {
    let mut authz = AuthorizedSchema::empty();
    for (table, cols) in authz_cols {
        authz = authz.with_table(table, cols);
    }
    authz
}
