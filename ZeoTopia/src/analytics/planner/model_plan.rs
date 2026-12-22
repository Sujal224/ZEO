//! Optional schema-only model planning contract and strict fail-closed plan validator.
//!
//! Security guarantee:
//!   `SchemaOnlyPlanRequest` is structurally incapable of carrying rows, cell values,
//!   formulas, caches, filesystem paths, secrets, or full workbooks. Even column `notes`
//!   are stripped before calling `SchemaOnlyPlannerPort`. Every model-proposed plan is
//!   independently re-validated against pinned authorized scope, column types, nesting
//!   depth (<= 8), predicate count (<= 32), HAVING aliases, and formula consent (`false`).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::analytics::{
    AnalyticsError, AnalyticsLimits, AnalyticsPlan, ColumnType, DatasetColumnSchema,
    DatasetSheetSchema, DimensionTransform, FilterExpression, FilterOp, FilterSpec, FilterValue,
    FormulaColumnStatus, HavingPredicate, MeasureOp, TextMatchMode,
};

fn col_blocks_model_plan(col: &DatasetColumnSchema) -> bool {
    match col.formula_status {
        FormulaColumnStatus::Blocked | FormulaColumnStatus::RequiresCacheConsent => true,
        FormulaColumnStatus::Verified => false,
        FormulaColumnStatus::None => col.has_formulas,
    }
}

/// Boxed `Send` future returned by `SchemaOnlyPlannerPort`.
pub type PlannerFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, PlanningError>> + Send + 'a>>;

/// Errors emitted by optional schema-only planning adapters.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PlanningError {
    #[error("schema-only planner is not configured")]
    Unavailable,

    #[error("schema-only planner timed out")]
    Timeout,

    #[error("schema-only planner returned invalid output: {reason}")]
    InvalidOutput { reason: String },
}

/// Safe stripped schema summary sent to an optional model planner (zero rows/cells/formulas/notes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriorPlanSummary {
    pub sheet_id: String,
    pub dimension_columns: Vec<String>,
    pub measure_aliases: Vec<String>,
    pub limit: u32,
}

/// Minimal schema-only request payload sent to an optional model planner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaOnlyPlanRequest {
    pub question: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    pub sheet_schemas: Vec<DatasetSheetSchema>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prior_plan: Option<PriorPlanSummary>,
}

impl SchemaOnlyPlanRequest {
    /// Attach authorized opaque scope identifiers (`dataset_id`, `revision`) so a
    /// schema-only model planner can echo them back for strict scope validation.
    #[must_use]
    pub fn with_scope(mut self, dataset_id: &str, revision: u32) -> Self {
        self.dataset_id = Some(dataset_id.to_owned());
        self.revision = Some(revision);
        self
    }
}

/// Structured proposal returned by a schema-only model planner (always untrusted until validated).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposedModelPlan {
    pub plan: AnalyticsPlan,
    #[serde(default)]
    pub assumptions: Vec<String>,
}

/// Hard cap on independent query sections executed from one composite chat prompt.
pub const MAX_COMPOSITE_SECTIONS: usize = 6;

/// Visual layout hint for one section inside a composite multi-metric answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionVisualKind {
    #[default]
    Auto,
    Kpi,
    Ranking,
    Bar,
    Line,
    Table,
}

/// One proposed sub-analysis inside a composite multi-metric response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompositeSectionPlan {
    pub title: String,
    #[serde(default)]
    pub visual: SectionVisualKind,
    pub plan: AnalyticsPlan,
}

/// Multi-section proposal returned by a schema-only planner for composite prompts
/// combining KPI totals, distinct counts, derived ratios, and top-N rankings in one turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposedCompositePlan {
    #[serde(default)]
    pub sections: Vec<CompositeSectionPlan>,
    /// Backward-compatible single-plan fallback if `sections` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<AnalyticsPlan>,
    #[serde(default)]
    pub assumptions: Vec<String>,
    /// Requested items that could not be safely mapped to visible columns.
    #[serde(default)]
    pub omitted: Vec<String>,
}

/// One independently validated section ready for safe compilation and execution.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedCompositeSection {
    pub title: String,
    pub visual: SectionVisualKind,
    pub plan: AnalyticsPlan,
}

/// Category explaining why a composite proposal could not produce any valid section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositeRejectionKind {
    /// Proposal had no `sections` and no legacy `plan`.
    Empty,
    /// Proposal included sections, but every section failed safety validation.
    AllInvalid,
}

/// Structured rejection preserving sanitized omission notes and failure reasons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositeRejection {
    pub kind: CompositeRejectionKind,
    pub omitted: Vec<String>,
    pub reasons: Vec<String>,
}

/// Validated composite plan returned by `validate_composite_plan`.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedCompositePlan {
    pub sections: Vec<ValidatedCompositeSection>,
    pub assumptions: Vec<String>,
    pub omitted: Vec<String>,
}

/// Provider-neutral port for ONE bounded schema-only planning call.
pub trait SchemaOnlyPlannerPort: std::fmt::Debug + Send + Sync {
    fn propose_plan<'a>(
        &'a self,
        request: SchemaOnlyPlanRequest,
    ) -> PlannerFuture<'a, ProposedModelPlan>;

    /// Propose a multi-section composite plan (defaults to wrapping `propose_plan`
    /// so single-plan adapters and existing tests remain 100% compatible).
    fn propose_composite_plan<'a>(
        &'a self,
        request: SchemaOnlyPlanRequest,
    ) -> PlannerFuture<'a, ProposedCompositePlan> {
        Box::pin(async move {
            let single = self.propose_plan(request).await?;
            Ok(ProposedCompositePlan {
                sections: vec![CompositeSectionPlan {
                    title: "Summary".to_owned(),
                    visual: SectionVisualKind::Auto,
                    plan: single.plan,
                }],
                plan: None,
                assumptions: single.assumptions,
                omitted: Vec::new(),
            })
        })
    }
}

/// Default planner used when no model planner adapter is configured.
#[derive(Debug, Default)]
pub struct UnconfiguredSchemaPlanner;

impl SchemaOnlyPlannerPort for UnconfiguredSchemaPlanner {
    fn propose_plan<'a>(
        &'a self,
        _request: SchemaOnlyPlanRequest,
    ) -> PlannerFuture<'a, ProposedModelPlan> {
        Box::pin(async { Err(PlanningError::Unavailable) })
    }
}

/// Build a redacted schema-only planning request stripping column `notes` and any extra metadata.
#[must_use]
pub fn build_schema_only_request(
    question: &str,
    reference_date: Option<&str>,
    schemas: &[DatasetSheetSchema],
    prior_plan: Option<&AnalyticsPlan>,
) -> SchemaOnlyPlanRequest {
    let redacted_schemas = schemas
        .iter()
        .map(|s| DatasetSheetSchema {
            sheet_id: s.sheet_id.clone(),
            sheet_name: s.sheet_name.clone(),
            range: s.range.clone(),
            row_count: s.row_count,
            header_row: s.header_row,
            date_system: s.date_system.clone(),
            has_formulas: s.has_formulas,
            formula_cell_count: s.formula_cell_count,
            formula_discrepancy_count: s.formula_discrepancy_count,
            columns: s
                .columns
                .iter()
                .map(|c| DatasetColumnSchema {
                    id: c.id.clone(),
                    original_name: c.original_name.clone(),
                    col_type: c.col_type,
                    unit: c.unit.clone(),
                    currency: c.currency.clone(),
                    minor_unit_digits: c.minor_unit_digits,
                    nullable: c.nullable,
                    null_count: c.null_count,
                    has_formulas: c.has_formulas,
                    formula_status: c.formula_status,
                    precision: c.precision,
                    exact_scale: c.exact_scale,
                    // Strip notes so free-form text can never leak sample values.
                    notes: None,
                })
                .collect(),
        })
        .collect();

    let prior = prior_plan.map(|p| PriorPlanSummary {
        sheet_id: p.sheet_id.clone(),
        dimension_columns: p.dimensions.iter().map(|d| d.column.clone()).collect(),
        measure_aliases: p.measures.iter().map(|m| m.alias.clone()).collect(),
        limit: p.limit,
    });

    SchemaOnlyPlanRequest {
        question: question.trim().to_owned(),
        reference_date: reference_date.map(str::to_owned),
        dataset_id: None,
        revision: None,
        sheet_schemas: redacted_schemas,
        prior_plan: prior,
    }
}

/// Independently validate an untrusted model-proposed `AnalyticsPlan` against the pinned
/// authorized dataset, revision, sheet schema, limits, and deny-by-default formula policy.
pub fn validate_proposed_plan(
    proposed: &ProposedModelPlan,
    authorized_dataset_id: &str,
    authorized_revision: u32,
    authorized_sheet: &DatasetSheetSchema,
    limits: &AnalyticsLimits,
) -> Result<AnalyticsPlan, AnalyticsError> {
    let mut plan = proposed.plan.clone();
    if plan.dataset_id != authorized_dataset_id
        || plan.revision != authorized_revision
        || plan.sheet_id != authorized_sheet.sheet_id
    {
        return Err(AnalyticsError::InvalidPlan {
            reason: "proposed plan scope does not match authorized dataset revision".to_owned(),
        });
    }
    if plan.limit == 0 || plan.limit > limits.max_query_limit {
        return Err(AnalyticsError::InvalidPlan {
            reason: "proposed plan limit is out of bounds".to_owned(),
        });
    }
    if plan.dimensions.len() > limits.max_dimensions || plan.measures.len() > limits.max_measures {
        return Err(AnalyticsError::InvalidPlan {
            reason: "proposed plan exceeds dimension or measure limit".to_owned(),
        });
    }
    if plan.filters.len() > limits.max_filters {
        return Err(AnalyticsError::InvalidPlan {
            reason: "proposed plan exceeds flat filter limit".to_owned(),
        });
    }
    if plan.dimensions.is_empty() && plan.measures.is_empty() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "proposed plan must request at least one dimension or measure".to_owned(),
        });
    }

    // Model proposals may NEVER opt into cached formula evaluation on the user's behalf.
    plan.allow_cached_formulas = false;

    let col_map: BTreeMap<&str, &DatasetColumnSchema> = authorized_sheet
        .columns
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();

    let mut projected_aliases = BTreeSet::new();
    let mut measure_aliases = BTreeSet::new();

    for dim in &plan.dimensions {
        let col = lookup_checked(&col_map, &dim.column)?;
        if col_blocks_model_plan(col) {
            return Err(AnalyticsError::UnsupportedFormula {
                reason: "proposed plan references unverified or blocked formula column".to_owned(),
            });
        }
        let alias = match dim.transform {
            DimensionTransform::Identity => col.id.clone(),
            DimensionTransform::CalendarQuarter => {
                require_date(col)?;
                "quarter".to_owned()
            }
            DimensionTransform::CalendarMonth => {
                require_date(col)?;
                "month".to_owned()
            }
            DimensionTransform::CalendarYear => {
                require_date(col)?;
                "year".to_owned()
            }
        };
        if !projected_aliases.insert(alias) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "duplicate projected dimension alias".to_owned(),
            });
        }
    }

    for measure in &plan.measures {
        if !is_safe_alias(&measure.alias) || !projected_aliases.insert(measure.alias.clone()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "proposed measure alias is invalid or duplicate".to_owned(),
            });
        }
        match measure.op {
            MeasureOp::RowCount => {}
            MeasureOp::NonNullCount | MeasureOp::DistinctCount => {
                let cid = measure
                    .column
                    .as_deref()
                    .ok_or_else(|| AnalyticsError::InvalidPlan {
                        reason: "measure requires a column".to_owned(),
                    })?;
                let col = lookup_checked(&col_map, cid)?;
                if col_blocks_model_plan(col) {
                    return Err(AnalyticsError::UnsupportedFormula {
                        reason: "proposed plan references unverified or blocked formula column"
                            .to_owned(),
                    });
                }
            }
            MeasureOp::Sum | MeasureOp::Avg | MeasureOp::Min | MeasureOp::Max => {
                let cid = measure
                    .column
                    .as_deref()
                    .ok_or_else(|| AnalyticsError::InvalidPlan {
                        reason: "numeric measure requires a column".to_owned(),
                    })?;
                let col = lookup_checked(&col_map, cid)?;
                if col_blocks_model_plan(col) {
                    return Err(AnalyticsError::UnsupportedFormula {
                        reason: "proposed plan references unverified or blocked formula column"
                            .to_owned(),
                    });
                }
                if !col.col_type.is_numeric()
                    && !matches!(measure.op, MeasureOp::Min | MeasureOp::Max)
                {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: "sum/avg requires numeric column".to_owned(),
                    });
                }
            }
        }
        measure_aliases.insert(measure.alias.clone());
    }

    let mut predicate_count = 0usize;
    for measure in &plan.measures {
        if let Some(filter) = &measure.filter {
            validate_flat_filter(filter, &col_map)?;
            predicate_count += 1;
        }
    }
    for derived in &plan.derived_metrics {
        if plan.derived_metrics.len() > limits.max_measures {
            return Err(AnalyticsError::InvalidPlan {
                reason: "proposed plan exceeds derived metric limit".to_owned(),
            });
        }
        if !is_safe_alias(&derived.alias) || !projected_aliases.insert(derived.alias.clone()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "proposed derived metric alias is invalid or duplicate".to_owned(),
            });
        }
        if derived.decimals > 6 {
            return Err(AnalyticsError::InvalidPlan {
                reason: "proposed derived metric decimals out of bounds".to_owned(),
            });
        }
        if !measure_aliases.contains(&derived.left_alias)
            || !measure_aliases.contains(&derived.right_alias)
        {
            return Err(AnalyticsError::InvalidPlan {
                reason: "proposed derived metric must reference base measure aliases".to_owned(),
            });
        }
    }
    for filter in &plan.filters {
        validate_flat_filter(filter, &col_map)?;
        predicate_count += 1;
    }
    if let Some(expr) = &plan.filter_expr {
        validate_filter_expr(expr, &col_map, 1, limits, &mut predicate_count)?;
    }
    if predicate_count > limits.max_filter_predicates {
        return Err(AnalyticsError::LimitExceeded {
            reason: "proposed plan exceeds max_filter_predicates".to_owned(),
        });
    }

    for h in &plan.having {
        validate_having(h, &measure_aliases)?;
    }

    for ord in &plan.order {
        if !projected_aliases.contains(&ord.field) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "proposed ORDER BY references unprojected field".to_owned(),
            });
        }
    }

    Ok(plan)
}

fn sanitize_note_list(items: &[String], max_items: usize) -> Vec<String> {
    items
        .iter()
        .map(|s| s.trim().chars().take(180).collect::<String>())
        .filter(|s| !s.is_empty())
        .take(max_items)
        .collect()
}

/// Validate each proposed section independently (fail-closed per section) while
/// preserving structured omissions, over-budget notes, and rejection reasons.
pub fn validate_composite_plan_detailed(
    proposed: &ProposedCompositePlan,
    authorized_dataset_id: &str,
    authorized_revision: u32,
    authorized_sheet: &DatasetSheetSchema,
    limits: &AnalyticsLimits,
) -> Result<ValidatedCompositePlan, CompositeRejection> {
    let mut omitted = sanitize_note_list(&proposed.omitted, 8);
    let total_proposed = proposed.sections.len();

    let raw_sections: Vec<CompositeSectionPlan> = if !proposed.sections.is_empty() {
        if total_proposed > MAX_COMPOSITE_SECTIONS && omitted.len() < 8 {
            omitted.push(format!(
                "Skipped {} extra section(s) beyond the limit of {MAX_COMPOSITE_SECTIONS}.",
                total_proposed - MAX_COMPOSITE_SECTIONS
            ));
        }
        proposed
            .sections
            .iter()
            .take(MAX_COMPOSITE_SECTIONS)
            .cloned()
            .collect()
    } else if let Some(single) = &proposed.plan {
        vec![CompositeSectionPlan {
            title: "Summary".to_owned(),
            visual: SectionVisualKind::Auto,
            plan: single.clone(),
        }]
    } else {
        return Err(CompositeRejection {
            kind: CompositeRejectionKind::Empty,
            omitted,
            reasons: vec!["composite proposal contains no sections".to_owned()],
        });
    };

    let mut valid_sections = Vec::with_capacity(raw_sections.len());
    let mut reasons = Vec::new();

    for section in raw_sections {
        let title: String = section.title.trim().chars().take(80).collect();
        let display_title = if title.is_empty() {
            "Analysis".to_owned()
        } else {
            title
        };
        let wrapped = ProposedModelPlan {
            plan: section.plan,
            assumptions: Vec::new(),
        };
        match validate_proposed_plan(
            &wrapped,
            authorized_dataset_id,
            authorized_revision,
            authorized_sheet,
            limits,
        ) {
            Ok(plan) => valid_sections.push(ValidatedCompositeSection {
                title: display_title,
                visual: section.visual,
                plan,
            }),
            Err(err) => {
                if reasons.len() < 6 {
                    reasons.push(format!("{display_title}: {err}"));
                }
                if omitted.len() < 8 {
                    omitted.push(format!(
                        "Skipped \"{display_title}\" because it did not pass schema validation."
                    ));
                }
            }
        }
    }

    if valid_sections.is_empty() {
        return Err(CompositeRejection {
            kind: CompositeRejectionKind::AllInvalid,
            omitted,
            reasons,
        });
    }

    let assumptions = sanitize_note_list(&proposed.assumptions, 12);

    Ok(ValidatedCompositePlan {
        sections: valid_sections,
        assumptions,
        omitted,
    })
}

/// Validate each proposed section independently (fail-closed per section).
/// Returns `Ok` if at least one section passes all safety checks; skipped sections
/// are recorded transparently in `omitted` so partial valid answers still succeed.
pub fn validate_composite_plan(
    proposed: &ProposedCompositePlan,
    authorized_dataset_id: &str,
    authorized_revision: u32,
    authorized_sheet: &DatasetSheetSchema,
    limits: &AnalyticsLimits,
) -> Result<ValidatedCompositePlan, AnalyticsError> {
    validate_composite_plan_detailed(
        proposed,
        authorized_dataset_id,
        authorized_revision,
        authorized_sheet,
        limits,
    )
    .map_err(|rej| AnalyticsError::InvalidPlan {
        reason: rej
            .reasons
            .into_iter()
            .next()
            .unwrap_or_else(|| "no proposed sections passed safety validation".to_owned()),
    })
}

fn validate_flat_filter(
    filter: &FilterSpec,
    col_map: &BTreeMap<&str, &DatasetColumnSchema>,
) -> Result<(), AnalyticsError> {
    let col = lookup_checked(col_map, &filter.column)?;
    if col_blocks_model_plan(col) {
        return Err(AnalyticsError::UnsupportedFormula {
            reason: "proposed filter references unverified or blocked formula column".to_owned(),
        });
    }
    match filter.op {
        FilterOp::IsNull | FilterOp::IsNotNull => Ok(()),
        _ => {
            let val = filter
                .value
                .as_ref()
                .ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: "filter operator requires literal value".to_owned(),
                })?;
            validate_value_type(val, col.col_type)
        }
    }
}

fn validate_filter_expr(
    expr: &FilterExpression,
    col_map: &BTreeMap<&str, &DatasetColumnSchema>,
    depth: usize,
    limits: &AnalyticsLimits,
    predicate_count: &mut usize,
) -> Result<(), AnalyticsError> {
    if depth > limits.max_filter_depth {
        return Err(AnalyticsError::LimitExceeded {
            reason: "proposed filter nesting depth exceeds limit".to_owned(),
        });
    }
    match expr {
        FilterExpression::Predicate(spec) => {
            *predicate_count = predicate_count.saturating_add(1);
            validate_flat_filter(spec, col_map)
        }
        FilterExpression::And { items } | FilterExpression::Or { items } => {
            if items.is_empty() {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "empty boolean filter group".to_owned(),
                });
            }
            for item in items {
                validate_filter_expr(item, col_map, depth + 1, limits, predicate_count)?;
            }
            Ok(())
        }
        FilterExpression::Not { item } => {
            validate_filter_expr(item, col_map, depth + 1, limits, predicate_count)
        }
        FilterExpression::Between {
            column, low, high, ..
        } => {
            *predicate_count = predicate_count.saturating_add(1);
            let col = lookup_checked(col_map, column)?;
            if col_blocks_model_plan(col) {
                return Err(AnalyticsError::UnsupportedFormula {
                    reason:
                        "proposed BETWEEN filter references unverified or blocked formula column"
                            .to_owned(),
                });
            }
            validate_value_type(low, col.col_type)?;
            validate_value_type(high, col.col_type)
        }
        FilterExpression::In { column, values, .. } => {
            *predicate_count = predicate_count.saturating_add(1);
            let col = lookup_checked(col_map, column)?;
            if col_blocks_model_plan(col) {
                return Err(AnalyticsError::UnsupportedFormula {
                    reason: "proposed IN filter references unverified or blocked formula column"
                        .to_owned(),
                });
            }
            if values.is_empty() || values.len() > 128 {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "IN list size must be between 1 and 128".to_owned(),
                });
            }
            for v in values {
                validate_value_type(v, col.col_type)?;
            }
            Ok(())
        }
        FilterExpression::TextMatch {
            column,
            mode,
            pattern,
            ..
        } => {
            *predicate_count = predicate_count.saturating_add(1);
            let col = lookup_checked(col_map, column)?;
            if col_blocks_model_plan(col) {
                return Err(AnalyticsError::UnsupportedFormula {
                    reason: "proposed text filter references unverified or blocked formula column"
                        .to_owned(),
                });
            }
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
            if !matches!(mode, TextMatchMode::Like)
                && (pattern.contains('%') || pattern.contains('_'))
            {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "wildcards are not allowed in literal text matching".to_owned(),
                });
            }
            Ok(())
        }
    }
}

fn validate_having(
    h: &HavingPredicate,
    measure_aliases: &BTreeSet<String>,
) -> Result<(), AnalyticsError> {
    if !measure_aliases.contains(&h.field) {
        return Err(AnalyticsError::InvalidPlan {
            reason: "HAVING field must reference a projected measure alias".to_owned(),
        });
    }
    if matches!(h.op, FilterOp::IsNull | FilterOp::IsNotNull) {
        return Err(AnalyticsError::InvalidPlan {
            reason: "HAVING predicate requires comparison operator".to_owned(),
        });
    }
    match &h.value {
        FilterValue::Integer(_) => Ok(()),
        FilterValue::Decimal(f) if f.is_finite() => Ok(()),
        _ => Err(AnalyticsError::InvalidPlan {
            reason: "HAVING value must be a finite numeric literal".to_owned(),
        }),
    }
}

fn validate_value_type(val: &FilterValue, col_type: ColumnType) -> Result<(), AnalyticsError> {
    match (val, col_type) {
        (FilterValue::Text(_), ColumnType::Date | ColumnType::String) => Ok(()),
        (FilterValue::Integer(_), ColumnType::IntegerMinorUnits | ColumnType::Integer) => Ok(()),
        (FilterValue::Integer(_), ColumnType::Decimal) => Ok(()),
        (FilterValue::Decimal(f), ColumnType::Decimal) if f.is_finite() => Ok(()),
        (FilterValue::Bool(_), ColumnType::Boolean) => Ok(()),
        _ => Err(AnalyticsError::InvalidPlan {
            reason: "proposed filter literal type mismatch".to_owned(),
        }),
    }
}

fn lookup_checked<'a>(
    col_map: &'a BTreeMap<&str, &DatasetColumnSchema>,
    col_id: &str,
) -> Result<&'a DatasetColumnSchema, AnalyticsError> {
    if !col_id
        .strip_prefix('c')
        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(AnalyticsError::InvalidPlan {
            reason: "disallowed column identifier".to_owned(),
        });
    }
    col_map
        .get(col_id)
        .copied()
        .ok_or_else(|| AnalyticsError::InvalidPlan {
            reason: "unknown column identifier".to_owned(),
        })
}

fn require_date(col: &DatasetColumnSchema) -> Result<(), AnalyticsError> {
    if col.col_type != ColumnType::Date {
        return Err(AnalyticsError::InvalidPlan {
            reason: "calendar transform requires date column".to_owned(),
        });
    }
    Ok(())
}

fn is_safe_alias(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}
