//! Exact deterministic calculation graph v1 primitives (`Astra.md` Phases 2–3+).
//!
//! Pure engine module with zero Axum, HTTP, Qdrant, or operational SQLx dependencies.

pub mod aggregate;
pub mod dates;
pub mod execute;
pub mod expressions;
pub mod types;
pub mod validate;
pub mod values;

pub use aggregate::ScalarKey;
pub use dates::{
    ExcelDateError, civil_from_days, days_from_civil, days_in_month, excel_serial_to_civil_days,
    excel_serial_to_iso_date_checked, format_civil, format_days, is_leap_year, parse_iso_date_days,
    parse_iso_datetime_days, parse_strict_iso_date,
};
pub use execute::execute_graph;
pub use expressions::{PredicateOutcome, eval_expr, eval_predicate};
pub use types::{
    AggOp, BinaryOp, BoundParameter, CompareOp, ComputedFieldDef, ConfirmedJoinBinding, DataShape,
    Expr, FieldKind, FieldRef, FieldType, GRAPH_ENGINE_VERSION, GRAPH_VERSION,
    GraphExecutionResult, GraphJoinType, GraphNode, GraphNodeOp, GraphOmission, GraphOutputSpec,
    GraphRow, GraphScope, JoinStats, MeasureDef, MissingLookupPolicy, NodeSchema, NodeTable,
    ParamValue, Predicate, ProposalV1, SemanticPolicy, SourceCoord, ValidatedGraph,
};
pub use validate::validate_graph;
pub use values::{
    ExactDecimal, ExactRational, ExactValue, MAX_DECIMAL_TOKEN_LEN, MAX_EXACT_SCALE, NullReason,
    PrecisionStatus, UndefinedReason, ValueError,
};
