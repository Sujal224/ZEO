//! Deterministic local analytics planning, compound filters, relative periods,
//! ranking, follow-up refinement, and validated schema-only model planning (Phase 4.5.3).

mod filters;
mod follow_up;
mod local;
mod model_plan;
mod time_periods;

pub use local::{PlanningOutcome, PlanningSource, plan_analytics_request, plan_question};
pub use model_plan::{
    CompositeRejection, CompositeRejectionKind, CompositeSectionPlan, MAX_COMPOSITE_SECTIONS,
    PlannerFuture, PlanningError, PriorPlanSummary, ProposedCompositePlan, ProposedModelPlan,
    SchemaOnlyPlanRequest, SchemaOnlyPlannerPort, SectionVisualKind, UnconfiguredSchemaPlanner,
    ValidatedCompositePlan, ValidatedCompositeSection, build_schema_only_request,
    validate_composite_plan, validate_composite_plan_detailed, validate_proposed_plan,
};
pub use time_periods::{ResolvedPeriod, parse_iso_date, resolve_relative_period};

use crate::analytics::{ColumnType, DatasetColumnSchema};

pub(crate) fn unique<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

pub(crate) fn norm_key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub(crate) fn matches_col_name(col: &DatasetColumnSchema, normalized: &str) -> bool {
    let header = norm_key(&col.original_name);
    header == normalized
        || col.id.eq_ignore_ascii_case(normalized)
        || (col.col_type == ColumnType::IntegerMinorUnits
            && ["paise", "cents"]
                .iter()
                .any(|suffix| header.strip_suffix(suffix) == Some(normalized)))
}
