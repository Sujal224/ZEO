//! Typed cross-sheet workbook schemas, relationships, plans, and results (Phase 4.5.2).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::analytics::{
    DimensionSpec, DimensionTransform, FilterOp, FilterSpec, FilterValue, MeasureOp, MeasureSpec,
    OrderSpec, ResultColumn, SortDirection,
};

/// Version string stamped on every cross-sheet workbook analytics result.
pub const WORKBOOK_COMPILER_VERSION: &str = "analytics-workbook-sql-v2";

/// Current version for `WorkbookAnalysisPlan`.
pub const WORKBOOK_PLAN_VERSION: u32 = 2;

/// Detected relationship cardinality between two visible worksheets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipCardinality {
    OneToOne,
    OneToMany,
    ManyToOne,
    ManyToMany,
}

/// Discovered key-overlap profile and duplication risk for one candidate sheet relationship.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetRelationship {
    pub id: String,
    pub left_sheet_id: String,
    pub right_sheet_id: String,
    pub left_sheet_name: String,
    pub right_sheet_name: String,
    pub left_keys: Vec<String>,
    pub right_keys: Vec<String>,
    pub left_key_names: Vec<String>,
    pub right_key_names: Vec<String>,
    pub cardinality: RelationshipCardinality,
    pub confidence: f64,
    pub left_total_rows: u64,
    pub right_total_rows: u64,
    pub left_null_keys: u64,
    pub right_null_keys: u64,
    pub left_distinct_keys: u64,
    pub right_distinct_keys: u64,
    pub left_duplicate_keys: u64,
    pub right_duplicate_keys: u64,
    pub matched_distinct_keys: u64,
    pub unmatched_left_rows: u64,
    pub unmatched_right_rows: u64,
    pub duplication_risk: bool,
    pub requires_confirmation: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Measured join-key quality for a specific pair of sheets and composite key columns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinKeyProfile {
    pub left_sheet_id: String,
    pub right_sheet_id: String,
    pub left_keys: Vec<String>,
    pub right_keys: Vec<String>,
    pub cardinality: RelationshipCardinality,
    pub left_total_rows: u64,
    pub right_total_rows: u64,
    pub left_null_keys: u64,
    pub right_null_keys: u64,
    pub left_distinct_keys: u64,
    pub right_distinct_keys: u64,
    pub left_duplicate_keys: u64,
    pub right_duplicate_keys: u64,
    pub matched_distinct_keys: u64,
    pub unmatched_left_rows: u64,
    pub unmatched_right_rows: u64,
    pub duplication_risk: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Supported cross-sheet operations in `WorkbookAnalysisPlan`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CrossSheetOperation {
    /// Compare independent aggregates from multiple sheets without joining rows.
    CompareTotals(CompareTotalsSpec),
    /// Vertically stack compatible sheets via `UNION ALL`.
    UnionAll(UnionSpec),
    /// Confirmed inner or left join across visible sheets with fan-out protection.
    Join(JoinSpec),
}

/// One independent sheet aggregate inside `CompareTotals`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompareSheetBranch {
    pub alias: String,
    pub sheet_id: String,
    pub measure: MeasureSpec,
    #[serde(default)]
    pub dimension: Option<DimensionSpec>,
    #[serde(default)]
    pub filters: Vec<FilterSpec>,
}

/// Independent cross-sheet total comparison (never multiplies rows).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompareTotalsSpec {
    pub branches: Vec<CompareSheetBranch>,
    #[serde(default)]
    pub order: Vec<OrderSpec>,
    #[serde(default = "default_cross_sheet_limit")]
    pub limit: u32,
}

/// One source table branch inside `UnionSpec`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnionSourceSpec {
    pub sheet_id: String,
    #[serde(default)]
    pub filters: Vec<FilterSpec>,
}

/// Explicit positional mapping from each union source sheet to one output alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnionColumnMapping {
    pub alias: String,
    /// Column ID per source sheet in exact `UnionSpec::sources` order.
    pub source_columns: Vec<String>,
}

/// Compatible vertical stacking (`UNION ALL`) across visible sheets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnionSpec {
    pub sources: Vec<UnionSourceSpec>,
    pub column_mappings: Vec<UnionColumnMapping>,
    #[serde(default = "default_true")]
    pub include_source_sheet: bool,
    #[serde(default)]
    pub dimensions: Vec<DimensionSpec>,
    #[serde(default)]
    pub measures: Vec<MeasureSpec>,
    #[serde(default)]
    pub order: Vec<OrderSpec>,
    #[serde(default = "default_cross_sheet_limit")]
    pub limit: u32,
}

/// Allowed safe join types for Phase 4.5.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinType {
    Inner,
    Left,
}

/// One composite equality predicate joining `left_sheet_id.left_column = right_sheet_id.right_column`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinKeyPair {
    pub left_sheet_id: String,
    pub left_column: String,
    pub right_column: String,
}

/// One confirmed join step extending the query from `base_sheet_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JoinClause {
    pub join_type: JoinType,
    pub right_sheet_id: String,
    pub on: Vec<JoinKeyPair>,
    #[serde(default)]
    pub aggregate_right_first: bool,
    #[serde(default)]
    pub right_filters: Vec<FilterSpec>,
}

/// Qualified dimension column reference inside a join query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinDimensionSpec {
    pub sheet_id: String,
    pub column: String,
    #[serde(default = "default_identity_transform")]
    pub transform: DimensionTransform,
    #[serde(default)]
    pub alias: Option<String>,
}

/// Qualified measure aggregation inside a join query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinMeasureSpec {
    #[serde(default)]
    pub sheet_id: Option<String>,
    #[serde(default)]
    pub column: Option<String>,
    pub op: MeasureOp,
    pub alias: String,
}

/// Qualified filter predicate inside a join query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JoinFilterSpec {
    pub sheet_id: String,
    pub column: String,
    pub op: FilterOp,
    #[serde(default)]
    pub value: Option<FilterValue>,
}

/// Confirmed safe inner/left join plan with explicit fan-out and many-to-many guards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JoinSpec {
    pub base_sheet_id: String,
    pub joins: Vec<JoinClause>,
    /// Must be `true` before execution; unconfirmed joins are rejected.
    #[serde(default)]
    pub confirmed: bool,
    #[serde(default)]
    pub dimensions: Vec<JoinDimensionSpec>,
    #[serde(default)]
    pub measures: Vec<JoinMeasureSpec>,
    #[serde(default)]
    pub filters: Vec<JoinFilterSpec>,
    #[serde(default)]
    pub order: Vec<OrderSpec>,
    #[serde(default = "default_cross_sheet_limit")]
    pub limit: u32,
}

/// Versioned SQL-free cross-sheet analytics plan over a sealed `workbook-sqlite-v1` revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkbookAnalysisPlan {
    #[serde(default = "default_workbook_plan_version")]
    pub plan_version: u32,
    pub workbook_id: String,
    pub revision: u32,
    pub operation: CrossSheetOperation,
    #[serde(default)]
    pub allow_cached_formulas: bool,
}

/// Deterministic cross-sheet result returned by the safe workbook SQL executor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkbookAnalysisResult {
    pub result_id: String,
    pub workbook_id: String,
    pub revision: u32,
    pub operation: String,
    pub sheet_ids: Vec<String>,
    pub plan_hash: String,
    pub compiler_version: String,
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<Map<String, Value>>,
    pub rows_matched: u64,
    pub truncated: bool,
    pub warnings: Vec<String>,
    pub provenance: Value,
}

/// Direction helper reused cleanly inside cross-sheet compiler.
pub(crate) const fn sort_dir_sql(dir: SortDirection) -> &'static str {
    match dir {
        SortDirection::Asc => "ASC",
        SortDirection::Desc => "DESC",
    }
}

const fn default_workbook_plan_version() -> u32 {
    WORKBOOK_PLAN_VERSION
}

const fn default_cross_sheet_limit() -> u32 {
    100
}

const fn default_true() -> bool {
    true
}

const fn default_identity_transform() -> DimensionTransform {
    DimensionTransform::Identity
}
