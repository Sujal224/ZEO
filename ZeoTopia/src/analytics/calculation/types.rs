//! Typed calculation graph v1 contracts (`Astra.md` §3).
//!
//! Only [`crate::analytics::calculation::validate_graph`] can construct a
//! [`ValidatedGraph`]. Proposals carry opaque IDs only; trusted scope, parameters,
//! join confirmations, and precision policy are attached by the caller.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::analytics::calculation::values::{ExactValue, PrecisionStatus};
use crate::analytics::limits::GraphLimits;
use crate::analytics::types::DatasetSheetSchema;

/// Current schema version for `ProposalV1`.
pub const GRAPH_VERSION: u32 = 1;

/// Engine version stamped on every graph execution result.
pub const GRAPH_ENGINE_VERSION: &str = "calculation-graph-v1";

/// Confirmed equality join binding supplied by the trusted scope (never by a model flag).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmedJoinBinding {
    pub left_sheet_id: String,
    pub right_sheet_id: String,
    pub left_keys: Vec<String>,
    pub right_keys: Vec<String>,
}

/// Server-attached trusted scope for validating and executing a calculation graph.
#[derive(Debug, Clone)]
pub struct GraphScope {
    pub dataset_id: String,
    pub revision: u32,
    pub snapshot_digest: String,
    pub sheets: Vec<DatasetSheetSchema>,
    pub confirmed_joins: BTreeMap<String, ConfirmedJoinBinding>,
    pub formula_approved_cols: BTreeSet<(String, String)>,
}

/// Typed literal bound to a parameter ID outside the proposal structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ParamValue {
    String(String),
    Int(i64),
    Decimal(String),
    Date(String),
    Bool(bool),
    StringList(Vec<String>),
}

/// Parameter slot bound to a server-verified literal and optional prompt byte span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundParameter {
    pub id: String,
    pub value: ParamValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_span: Option<(usize, usize)>,
}

/// Semantic checks enforced during validation and execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticPolicy {
    /// Reject missing currency alignment across binary addition/subtraction.
    pub currency_strict: bool,
    /// Require every left row to match a dimension row when a join requests it.
    pub enforce_complete_lookup: bool,
}

impl Default for SemanticPolicy {
    fn default() -> Self {
        Self {
            currency_strict: true,
            enforce_complete_lookup: true,
        }
    }
}

/// Static value kind inferred for every graph field during validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Int,
    Decimal,
    Ratio,
    Bool,
    Text,
    Date,
    Unknown,
}

/// Inferred static type metadata for one output column/field of a graph node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldType {
    pub kind: FieldKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<u8>,
    pub nullable: bool,
    pub precision: PrecisionStatus,
}

/// Structural shape of a graph node's output relation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataShape {
    Rows,
    Groups { keys: Vec<String> },
    Selected { keys: Vec<String> },
    Scalar,
    Truth,
}

/// Closed set of arithmetic binary operators for exact graph expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
}

/// Closed set of typed comparison operators for exact predicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Typed reference to a prior node's output field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldRef {
    pub node_id: String,
    pub field_id: String,
}

/// Closed expression AST evaluated strictly in exact Rust arithmetic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Expr {
    Column {
        sheet_id: String,
        column_id: String,
    },
    Field {
        #[serde(flatten)]
        field_ref: FieldRef,
    },
    Param {
        id: String,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    If {
        condition: Box<Predicate>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },
    Coalesce {
        primary: Box<Expr>,
        fallback: Box<Expr>,
    },
}

/// Closed Boolean predicate AST for filters and per-measure conditions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Predicate {
    Compare {
        op: CompareOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    IsNull {
        expr: Box<Expr>,
    },
    IsNotNull {
        expr: Box<Expr>,
    },
    In {
        expr: Box<Expr>,
        param_id: String,
    },
    And {
        items: Vec<Predicate>,
    },
    Or {
        items: Vec<Predicate>,
    },
    Not {
        item: Box<Predicate>,
    },
}

/// Allowed safe join types inside calculation graphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphJoinType {
    Inner,
    Left,
}

/// Policy controlling how unmatched left rows are handled by a join node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingLookupPolicy {
    AllowNull,
    RequireCompleteLookup,
}

/// Exact aggregation operations supported by `Group` nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggOp {
    Sum,
    Avg,
    Min,
    Max,
    CountRows,
    Count,
    CountDistinct,
}

/// One named aggregate output inside a `Group` node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasureDef {
    pub field_id: String,
    pub op: AggOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<Expr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<Predicate>,
}

/// One named computed expression field inside a `Map` or `Derive` node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputedFieldDef {
    pub field_id: String,
    pub expr: Expr,
}

/// Ranking tie-breaking mode for `Rank` nodes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RankMode {
    /// Standard competition ranking (`1, 1, 3`).
    #[default]
    Competition,
    /// Dense ranking (`1, 1, 2`).
    Dense,
}

/// Sort direction for `Rank` and `TopN` operators.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDir {
    Asc,
    #[default]
    Desc,
}

/// Set comparison operation between two `ArgMax`/`ArgMin` winning key sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetCompareOp {
    SetEqual,
    Overlap,
}

/// Closed node operation schema for calculation graphs (Phases 3–4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GraphNodeOp {
    Source {
        sheet_id: String,
        columns: Vec<String>,
    },
    Filter {
        predicate: Predicate,
    },
    Join {
        join_type: GraphJoinType,
        relationship_id: String,
        missing_lookup: MissingLookupPolicy,
    },
    Map {
        fields: Vec<ComputedFieldDef>,
    },
    Group {
        keys: Vec<String>,
        measures: Vec<MeasureDef>,
    },
    Derive {
        fields: Vec<ComputedFieldDef>,
    },
    Share {
        field_id: String,
        out_field_id: String,
        #[serde(default)]
        partition_keys: Vec<String>,
    },
    Rank {
        by_field_id: String,
        #[serde(default)]
        direction: SortDir,
        #[serde(default)]
        mode: RankMode,
        out_field_id: String,
    },
    TopN {
        by_field_id: String,
        #[serde(default)]
        direction: SortDir,
        limit: usize,
    },
    ArgMax {
        by_field_id: String,
        key_fields: Vec<String>,
    },
    ArgMin {
        by_field_id: String,
        key_fields: Vec<String>,
    },
    Compare {
        compare_op: SetCompareOp,
        out_field_id: String,
    },
}

/// One DAG node inside a `ProposalV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(flatten)]
    pub op: GraphNodeOp,
}

/// Requested output binding pointing to a validated node (and optional field).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphOutputSpec {
    pub request_id: String,
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_id: Option<String>,
    pub view: String,
}

/// Structured omission reason preserved from planning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphOmission {
    pub request_id: String,
    pub code: String,
    #[serde(default)]
    pub refs: Vec<String>,
}

/// Untrusted strict proposal decoded before validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalV1 {
    pub version: u32,
    pub nodes: Vec<GraphNode>,
    #[serde(default)]
    pub outputs: Vec<GraphOutputSpec>,
    #[serde(default)]
    pub omissions: Vec<GraphOmission>,
}

/// Inferred output schema for a single validated graph node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSchema {
    pub shape: DataShape,
    pub fields: BTreeMap<String, FieldType>,
    /// Underlying sheet columns exposed in row-level nodes (keyed by `(sheet_id, column_id)`).
    pub source_columns: BTreeMap<(String, String), FieldType>,
    pub estimated_rows: usize,
}

/// Executable calculation graph — constructible ONLY via [`super::validate::validate_graph`].
#[derive(Debug, Clone)]
pub struct ValidatedGraph {
    pub(crate) proposal: ProposalV1,
    pub(crate) scope: GraphScope,
    pub(crate) parameters: BTreeMap<String, BoundParameter>,
    pub(crate) semantic_policy: SemanticPolicy,
    pub(crate) limits: GraphLimits,
    pub(crate) topo_order: Vec<String>,
    pub(crate) node_schemas: BTreeMap<String, NodeSchema>,
    pub(crate) estimated_row_visits: usize,
    pub(crate) graph_hash: String,
}

impl ValidatedGraph {
    /// Deterministic SHA-256 hash over canonical graph proposal, scope digest, and parameters
    /// (excludes approval flags so authorization stays independent).
    #[must_use]
    pub fn graph_hash(&self) -> &str {
        &self.graph_hash
    }

    /// Validated topological execution order of node IDs.
    #[must_use]
    pub fn topo_order(&self) -> &[String] {
        &self.topo_order
    }

    /// Static cost-model upper bound on total row visits across relational stages.
    #[must_use]
    pub const fn estimated_row_visits(&self) -> usize {
        self.estimated_row_visits
    }

    /// Inferred schema for one validated node ID.
    #[must_use]
    pub fn node_schema(&self, node_id: &str) -> Option<&NodeSchema> {
        self.node_schemas.get(node_id)
    }

    /// Semantic policy validated for this graph.
    #[must_use]
    pub const fn semantic_policy(&self) -> SemanticPolicy {
        self.semantic_policy
    }

    /// Borrow the validated proposal.
    #[must_use]
    pub const fn proposal(&self) -> &ProposalV1 {
        &self.proposal
    }
}

/// Source row coordinate lineage recorded for each row inside an execution table.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceCoord {
    pub sheet_id: String,
    pub row_num: i64,
}

/// Metadata captured by selection, ranking, share, and top-N operators.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionMeta {
    pub total_rows: usize,
    pub displayed_rows: usize,
    pub cutoff_tied: bool,
    pub tie_detected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denominator_scope: Option<String>,
}

/// Runtime table materialized by a single validated graph node.
#[derive(Debug, Clone)]
pub struct NodeTable {
    pub node_id: String,
    pub shape: DataShape,
    pub field_order: Vec<String>,
    pub rows: Vec<GraphRow>,
    pub selection_meta: Option<SelectionMeta>,
}

/// One typed exact row inside a [`NodeTable`].
#[derive(Debug, Clone)]
pub struct GraphRow {
    pub fields: BTreeMap<String, ExactValue>,
    pub columns: BTreeMap<(String, String), ExactValue>,
    pub coords: Vec<SourceCoord>,
}

/// Join coverage diagnostics captured during exact execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinStats {
    pub node_id: String,
    pub relationship_id: String,
    pub left_rows: usize,
    pub matched_rows: usize,
    pub unmatched_left_rows: usize,
}

/// Output of executing a [`ValidatedGraph`] against a sealed snapshot.
#[derive(Debug, Clone)]
pub struct GraphExecutionResult {
    pub graph_hash: String,
    pub engine_version: String,
    pub dataset_id: String,
    pub revision: u32,
    pub snapshot_digest: String,
    pub tables: BTreeMap<String, NodeTable>,
    pub join_stats: Vec<JoinStats>,
    pub total_row_visits: usize,
    pub warnings: Vec<String>,
}
