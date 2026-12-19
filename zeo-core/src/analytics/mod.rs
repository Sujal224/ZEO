//! Spreadsheet ingestion and typed, safe SQL analytics compiler (`Agent.md` §10).
//!
//! Security invariants:
//! - Unrestricted model-authored SQL is strictly disabled.
//! - Callers submit typed `AnalyticsPlan` values over opaque `s1`/`c1` identifiers.
//! - Queries compile into fixed parameterized SQLite templates with bound values only.
//! - Snapshots open read-only with `PRAGMA query_only = ON` and bounded timeouts.

pub mod compiler;
pub mod executor;
pub mod importer;
pub mod sql_validator;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Version string stamped on every saved analytics result for reproducibility.
pub const COMPILER_VERSION: &str = "analytics-sql-v1";
/// JS `Number.MAX_SAFE_INTEGER` (2^53 - 1). Larger minor-unit totals emit decimal strings.
pub const JS_MAX_SAFE_INTEGER: i128 = 9_007_199_254_740_991;

/// Bounded spreadsheet & query limits (`Agent.md` §8 & §10).
#[derive(Debug, Clone)]
pub struct AnalyticsLimits {
    pub max_worksheets: usize,
    pub max_rows_per_sheet: usize,
    pub max_cells_per_workbook: usize,
    pub max_cell_chars: usize,
    pub max_query_limit: u32,
    pub max_filters: usize,
    pub max_dimensions: usize,
    pub max_measures: usize,
    pub query_timeout_ms: u64,
    pub max_snapshot_bytes: u64,
}

impl Default for AnalyticsLimits {
    fn default() -> Self {
        Self {
            max_worksheets: 20,
            max_rows_per_sheet: 100_000,
            max_cells_per_workbook: 1_000_000,
            max_cell_chars: 4_096,
            max_query_limit: 1_000,
            max_filters: 16,
            max_dimensions: 4,
            max_measures: 8,
            query_timeout_ms: 5_000,
            max_snapshot_bytes: 100 * 1024 * 1024, // 100 MiB
        }
    }
}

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasureSpec {
    #[serde(default)]
    pub column: Option<String>,
    pub op: MeasureOp,
    pub alias: String,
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
    #[serde(default)]
    pub filters: Vec<FilterSpec>,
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

/// Typed errors emitted by spreadsheet import, plan compilation, and execution.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AnalyticsError {
    #[error("unsupported or malformed spreadsheet: {reason}")]
    MalformedSpreadsheet { reason: String },

    #[error("spreadsheet exceeds limit: {reason}")]
    LimitExceeded { reason: String },

    #[error("ambiguous schema or mixed data: {reason}")]
    AmbiguousSchema { reason: String },

    #[error("unsupported formula cell: {reason}")]
    UnsupportedFormula { reason: String },

    #[error("invalid analytics plan: {reason}")]
    InvalidPlan { reason: String },

    #[error("SQL validation rejected query: {0}")]
    SqlValidation(#[from] sql_validator::SqlValidationError),

    #[error("analytics execution timed out")]
    DeadlineExceeded,

    #[error("analytics execution cancelled")]
    Cancelled,

    #[error("analytics snapshot execution error: {reason}")]
    ExecutionFailed { reason: String },
}

impl AnalyticsError {
    /// Safe machine-readable code matching `Agent.md` §6.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::MalformedSpreadsheet { .. } => "MALFORMED_DOCUMENT",
            Self::LimitExceeded { .. } => "LIMIT_EXCEEDED",
            Self::AmbiguousSchema { .. } => "AMBIGUOUS_SCHEMA",
            Self::UnsupportedFormula { .. } => "UNSUPPORTED_FORMULA",
            Self::InvalidPlan { .. } | Self::SqlValidation(_) => "INVALID_REQUEST",
            Self::DeadlineExceeded => "DEADLINE_EXCEEDED",
            Self::Cancelled => "CANCELLED_BY_USER",
            Self::ExecutionFailed { .. } => "INTERNAL_ERROR",
        }
    }
}
