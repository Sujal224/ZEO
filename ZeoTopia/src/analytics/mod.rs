//! Spreadsheet ingestion and typed, safe SQL analytics compiler (`Agent.md` §10).
//!
//! Security invariants:
//! - Unrestricted model-authored SQL is strictly disabled.
//! - Callers submit typed `AnalyticsPlan` values over opaque `s1`/`c1` identifiers.
//! - Queries compile into fixed parameterized SQLite templates with bound values only.
//! - Snapshots open read-only with `PRAGMA query_only = ON` and bounded timeouts.

pub mod calculation;
pub mod compiler;
pub mod executor;
pub mod finance;
pub mod formula;
pub mod importer;
pub mod planner;
pub mod sql_validator;
pub mod workbook;

mod cross_sheet_types;
mod error;
mod limits;
pub mod result;
mod types;

pub use calculation::{
    ExactDecimal, ExactRational, ExactValue, GRAPH_ENGINE_VERSION, GRAPH_VERSION,
    GraphExecutionResult, GraphScope, NullReason, PrecisionStatus, ProposalV1, UndefinedReason,
    ValidatedGraph, ValueError, execute_graph, validate_graph,
};
pub use cross_sheet_types::{
    CompareSheetBranch, CompareTotalsSpec, CrossSheetOperation, JoinClause, JoinDimensionSpec,
    JoinFilterSpec, JoinKeyPair, JoinKeyProfile, JoinMeasureSpec, JoinSpec, JoinType,
    RelationshipCardinality, SheetRelationship, UnionColumnMapping, UnionSourceSpec, UnionSpec,
    WORKBOOK_COMPILER_VERSION, WORKBOOK_PLAN_VERSION, WorkbookAnalysisPlan, WorkbookAnalysisResult,
};
pub use error::AnalyticsError;
pub use finance::{
    CalculationProvenance, FinancialAssumptions, FinancialMetric, FinancialMetricKind,
    FinancialMetricValue, FinancialSummary, MissingAssumption, RoundingMode, SafeIntJson,
    SensitivityTable,
};
pub use formula::{
    FormulaCellRecord, FormulaColumnStatus, FormulaDependencyEdge, FormulaDependencyGraph,
    FormulaEvalStatus, FormulaExpression,
};
pub use limits::{AnalyticsLimits, GraphLimits};
pub use types::*;
pub use workbook::{
    LEGACY_SNAPSHOT_FORMAT, WORKBOOK_SCHEMA_VERSION, WORKBOOK_SNAPSHOT_FORMAT, WorkbookSchema,
    WorksheetSchema,
};
