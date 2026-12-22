//! Shared spreadsheet schemas, plans and result types.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::analytics::calculation::PrecisionStatus;
use crate::analytics::formula::FormulaColumnStatus;
/// Version string stamped on every saved analytics result for reproducibility.
pub const COMPILER_VERSION: &str = "analytics-sql-v1";
/// JS `Number.MAX_SAFE_INTEGER` (2^53 - 1). Larger minor-unit totals emit decimal strings.
pub const JS_MAX_SAFE_INTEGER: i128 = 9_007_199_254_740_991;

/// Logical cell type stored inside an immutable dataset snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnType {
    Date,
    IntegerMinorUnits,
    Integer,
    Decimal,
    String,
    Boolean,
}

impl ColumnType {
    /// SQLite storage affinity used inside the sealed snapshot database.
    #[must_use]
    pub const fn sqlite_type(self) -> &'static str {
        match self {
            Self::IntegerMinorUnits | Self::Integer | Self::Boolean => "INTEGER",
            Self::Decimal => "REAL",
            Self::Date | Self::String => "TEXT",
        }
    }

    #[must_use]
    pub const fn is_numeric(self) -> bool {
        matches!(
            self,
            Self::IntegerMinorUnits | Self::Integer | Self::Decimal
        )
    }
}

/// Schema description for one column (`c1`, `c2`, ...) preserving original display header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatasetColumnSchema {
    pub id: String,
    pub original_name: String,
    pub col_type: ColumnType,
    pub unit: Option<String>,
    pub currency: Option<String>,
    pub minor_unit_digits: Option<u8>,
    pub nullable: bool,
    pub null_count: u64,
    pub has_formulas: bool,
    #[serde(default)]
    pub formula_status: FormulaColumnStatus,
    /// Lossless precision guarantee (`legacy_float` by default for pre-Phase-2 schemas).
    #[serde(default)]
    pub precision: PrecisionStatus,
    /// Maximum fractional decimal scale observed for exact decimal columns (`0..=18`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exact_scale: Option<u8>,
    pub notes: Option<String>,
}

/// Complete schema metadata stored in `datasets.schema_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatasetSheetSchema {
    pub sheet_id: String,
    pub sheet_name: String,
    pub range: String,
    pub row_count: u64,
    pub header_row: u32,
    pub date_system: String,
    pub has_formulas: bool,
    #[serde(default)]
    pub formula_cell_count: u64,
    #[serde(default)]
    pub formula_discrepancy_count: u64,
    pub columns: Vec<DatasetColumnSchema>,
}

/// Typed cell value normalized during import.
#[derive(Debug, Clone, PartialEq)]
pub enum SnapshotCell {
    Null,
    Integer(i64),
    Decimal(f64),
    Text(String),
    Boolean(bool),
}

/// Imported rectangular sheet ready to seal into a read-only SQLite snapshot.
#[derive(Debug, Clone)]
pub struct ImportedSheet {
    pub schema: DatasetSheetSchema,
    pub warnings: Vec<String>,
    /// Ordered tuples of `(original_row_number_1_based, cell_values)`.
    pub rows: Vec<(i64, Vec<SnapshotCell>)>,
    /// Lossless original decimal tokens keyed by `(row_number_1_based, col_index_0_based)`
    /// persisted in the sealed snapshot's internal `_zeo_exact_tokens` sidecar table.
    pub exact_tokens: BTreeMap<(i64, usize), String>,
}

/// Allowed dimension transforms (`Agent.md` §10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DimensionTransform {
    Identity,
    CalendarQuarter,
    CalendarMonth,
    CalendarYear,
}

/// One grouping dimension in a typed analytics plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DimensionSpec {
    pub column: String,
    #[serde(default = "default_identity_transform")]
    pub transform: DimensionTransform,
}

fn default_identity_transform() -> DimensionTransform {
    DimensionTransform::Identity
}

/// Allowed measure aggregations (`Agent.md` §10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasureOp {
    Sum,
    Avg,
    Min,
    Max,
    RowCount,
    NonNullCount,
    DistinctCount,
}

/// One measure aggregation in a typed analytics plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeasureSpec {
    #[serde(default)]
    pub column: Option<String>,
    pub op: MeasureOp,
    pub alias: String,
    /// Optional row-level condition for filtered aggregates (e.g. `wins` where `result = 'Win'`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<FilterSpec>,
}

/// Arithmetic operator allowed on two projected measure aliases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DerivedOp {
    Divide,
    Add,
    Subtract,
    Multiply,
}

/// Reporting format hint for a derived metric (rounding occurs at the presentation boundary).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DerivedFormat {
    Number,
    Percent,
    Ratio,
}

/// Post-aggregation derived metric computed safely from two projected measure aliases
/// (e.g., `win_rate = wins / total_matches`, `kd_ratio = total_kills / total_deaths`).
///
/// Division uses `NULLIF(CAST(right AS REAL), 0.0)` so zero denominators return `NULL`
/// rather than `Inf`, `NaN`, or fabricated zeros.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedMetricSpec {
    pub alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub left_alias: String,
    pub op: DerivedOp,
    pub right_alias: String,
    #[serde(default = "default_derived_format")]
    pub format: DerivedFormat,
    #[serde(default = "default_derived_decimals")]
    pub decimals: u8,
}

fn default_derived_format() -> DerivedFormat {
    DerivedFormat::Ratio
}

fn default_derived_decimals() -> u8 {
    2
}

/// Allowed filter operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
    IsNull,
    IsNotNull,
}

/// Typed literal value bound safely as a SQL parameter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FilterValue {
    Bool(bool),
    Integer(i64),
    Decimal(f64),
    Text(String),
}

/// One typed filter predicate over a registered column ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterSpec {
    pub column: String,
    pub op: FilterOp,
    #[serde(default)]
    pub value: Option<FilterValue>,
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Asc,
    Desc,
}

/// Order clause referencing a projected dimension/measure output field alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderSpec {
    pub field: String,
    #[serde(default = "default_asc")]
    pub direction: SortDirection,
}

fn default_asc() -> SortDirection {
    SortDirection::Asc
}

/// Supported text matching modes compiled strictly to parameterized `LIKE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextMatchMode {
    Contains,
    StartsWith,
    EndsWith,
    Like,
}

/// Nested boolean filter tree supporting AND/OR/NOT, comparisons, ranges, membership,
/// null checks, and text matching (Phase 4.5.3; bounded to depth 8 and 32 predicates).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FilterExpression {
    Predicate(FilterSpec),
    And {
        items: Vec<FilterExpression>,
    },
    Or {
        items: Vec<FilterExpression>,
    },
    Not {
        item: Box<FilterExpression>,
    },
    Between {
        column: String,
        low: FilterValue,
        high: FilterValue,
        #[serde(default)]
        negated: bool,
    },
    In {
        column: String,
        values: Vec<FilterValue>,
        #[serde(default)]
        negated: bool,
    },
    TextMatch {
        column: String,
        mode: TextMatchMode,
        pattern: String,
        #[serde(default)]
        negated: bool,
    },
}

/// Post-aggregation `HAVING` predicate over a projected measure alias.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HavingPredicate {
    pub field: String,
    pub op: FilterOp,
    pub value: FilterValue,
}

/// Provider- and SQL-free typed analytics query plan (`Agent.md` §10).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyticsPlan {
    pub dataset_id: String,
    pub revision: u32,
    pub sheet_id: String,
    #[serde(default)]
    pub dimensions: Vec<DimensionSpec>,
    #[serde(default)]
    pub measures: Vec<MeasureSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_metrics: Vec<DerivedMetricSpec>,
    #[serde(default)]
    pub filters: Vec<FilterSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_expr: Option<FilterExpression>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub having: Vec<HavingPredicate>,
    #[serde(default)]
    pub order: Vec<OrderSpec>,
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub allow_cached_formulas: bool,
}

fn default_limit() -> u32 {
    20
}

/// Typed cell value returned in `AnalyticsResult` JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AnalyticsCell {
    Null,
    Bool(bool),
    Integer(i64),
    Decimal(f64),
    Text(String),
}

/// Column header emitted in `AnalyticsResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultColumn {
    pub key: String,
    pub label: String,
    pub col_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minor_unit_digits: Option<u8>,
}

/// Deterministic, reproducible result returned by the safe SQL analytics executor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyticsResult {
    pub result_id: String,
    pub dataset_id: String,
    pub revision: u32,
    pub sheet_id: String,
    pub plan_hash: String,
    pub compiler_version: String,
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<serde_json::Map<String, serde_json::Value>>,
    pub rows_matched: u64,
    pub truncated: bool,
    pub warnings: Vec<String>,
}
