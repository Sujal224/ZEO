//! Evidence-bound result builder and provenance verifier for calculation graph v1 (`Astra.md` §6).
//!
//! Every output cell carries a stable `(result_id, node_id, row_key, field_id)` identity,
//! exact unrounded machine value (or typed non-value reason), server-formatted display text,
//! precision status, and source row coordinates.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::analytics::calculation::dates::format_days;
use crate::analytics::calculation::types::{
    GraphExecutionResult, NodeTable, SelectionMeta, SourceCoord, ValidatedGraph,
};
use crate::analytics::calculation::values::{
    ExactValue, NullReason, PrecisionStatus, UndefinedReason,
};

/// Stable address of one evidence-bound cell inside a [`GraphEvidenceResult`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CellBindingKey {
    pub result_id: String,
    pub node_id: String,
    pub row_key: String,
    pub field_id: String,
}

/// Serialized source row coordinate attached to an evidence-bound value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLocator {
    pub sheet_id: String,
    pub row_num: i64,
}

impl From<&SourceCoord> for SourceLocator {
    fn from(c: &SourceCoord) -> Self {
        Self {
            sheet_id: c.sheet_id.clone(),
            row_num: c.row_num,
        }
    }
}

/// One evidence-bound output cell proving its exact value, display format, and lineage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundCell {
    pub key: CellBindingKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exact_value: Option<String>,
    pub display: String,
    pub precision: PrecisionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub null_reason: Option<NullReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undefined_reason: Option<UndefinedReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    pub sources: Vec<SourceLocator>,
}

/// Complete evidence-bound section corresponding to one validated output node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundNodeSection {
    pub request_id: String,
    pub node_id: String,
    pub view: String,
    pub field_order: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_meta: Option<SelectionMeta>,
    pub cells: Vec<BoundCell>,
}

/// Verified evidence-bound result envelope for a calculation graph execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEvidenceResult {
    pub result_id: String,
    pub graph_hash: String,
    pub engine_version: String,
    pub dataset_id: String,
    pub revision: u32,
    pub snapshot_digest: String,
    pub sections: Vec<BoundNodeSection>,
    pub bindings: BTreeMap<String, BoundCell>,
    pub warnings: Vec<String>,
}

/// Construct a deterministic [`GraphEvidenceResult`] binding every output cell to its
/// exact value, precision status, and source row coordinates.
#[must_use]
pub fn build_graph_evidence(
    graph: &ValidatedGraph,
    exec: &GraphExecutionResult,
) -> GraphEvidenceResult {
    let result_id = format!("gres_{}", Uuid::new_v4().simple());
    let mut sections = Vec::with_capacity(graph.proposal().outputs.len());
    let mut bindings = BTreeMap::new();

    for out_spec in &graph.proposal().outputs {
        let Some(table) = exec.tables.get(&out_spec.node_id) else {
            continue;
        };
        let node_schema = graph.node_schema(&out_spec.node_id);
        let section_cells = bind_table_cells(&result_id, table, node_schema, &mut bindings);
        sections.push(BoundNodeSection {
            request_id: out_spec.request_id.clone(),
            node_id: out_spec.node_id.clone(),
            view: out_spec.view.clone(),
            field_order: table.field_order.clone(),
            selection_meta: table.selection_meta.clone(),
            cells: section_cells,
        });
    }

    GraphEvidenceResult {
        result_id,
        graph_hash: exec.graph_hash.clone(),
        engine_version: exec.engine_version.clone(),
        dataset_id: exec.dataset_id.clone(),
        revision: exec.revision,
        snapshot_digest: exec.snapshot_digest.clone(),
        sections,
        bindings,
        warnings: exec.warnings.clone(),
    }
}

/// Verify that every cell in every rendered section resolves to an entry in `bindings`
/// with a non-empty display string and matching result identity.
#[must_use]
pub fn verify_all_bindings_resolve(result: &GraphEvidenceResult) -> bool {
    for section in &result.sections {
        for cell in &section.cells {
            if cell.key.result_id != result.result_id || cell.display.is_empty() {
                return false;
            }
            let flat_key = format!(
                "{}:{}:{}:{}",
                cell.key.result_id, cell.key.node_id, cell.key.row_key, cell.key.field_id
            );
            if !result.bindings.contains_key(&flat_key) {
                return false;
            }
        }
    }
    true
}

fn bind_table_cells(
    result_id: &str,
    table: &NodeTable,
    node_schema: Option<&crate::analytics::calculation::NodeSchema>,
    bindings: &mut BTreeMap<String, BoundCell>,
) -> Vec<BoundCell> {
    let mut cells = Vec::new();
    for (row_idx, row) in table.rows.iter().enumerate() {
        let row_key = format!("r{}", row_idx + 1);
        let sources: Vec<SourceLocator> = row.coords.iter().map(SourceLocator::from).collect();

        for field_id in &table.field_order {
            let val = row
                .fields
                .get(field_id)
                .unwrap_or(&ExactValue::Missing(NullReason::Blank));
            let precision = node_schema
                .and_then(|ns| ns.fields.get(field_id))
                .map_or(PrecisionStatus::Exact, |ft| ft.precision);

            let (exact_value, display, null_reason, undefined_reason, unavailable_reason) =
                format_exact_value(val);

            let key = CellBindingKey {
                result_id: result_id.to_owned(),
                node_id: table.node_id.clone(),
                row_key: row_key.clone(),
                field_id: field_id.clone(),
            };
            let flat_key = format!(
                "{}:{}:{}:{}",
                key.result_id, key.node_id, key.row_key, key.field_id
            );
            let cell = BoundCell {
                key,
                exact_value,
                display,
                precision,
                null_reason,
                undefined_reason,
                unavailable_reason,
                sources: sources.clone(),
            };
            bindings.insert(flat_key, cell.clone());
            cells.push(cell);
        }
    }
    cells
}

fn format_exact_value(
    val: &ExactValue,
) -> (
    Option<String>,
    String,
    Option<NullReason>,
    Option<UndefinedReason>,
    Option<String>,
) {
    match val {
        ExactValue::Int(i) => (Some(i.to_string()), i.to_string(), None, None, None),
        ExactValue::Exact(d) => {
            let s = d.to_canonical_string();
            (Some(s.clone()), s, None, None, None)
        }
        ExactValue::Ratio(r) => {
            let exact = r.to_fraction_string();
            let display = if r.den() == 1 {
                exact.clone()
            } else {
                r.format_decimal(4).unwrap_or_else(|_| exact.clone())
            };
            (Some(exact), display, None, None, None)
        }
        ExactValue::Bool(b) => (Some(b.to_string()), b.to_string(), None, None, None),
        ExactValue::Text(s) => (Some(s.clone()), s.clone(), None, None, None),
        ExactValue::Date(days) => {
            let iso = format_days(*days);
            (Some(iso.clone()), iso, None, None, None)
        }
        ExactValue::Missing(r) => (None, "—".to_owned(), Some(*r), None, None),
        ExactValue::Undefined(r) => (None, "—".to_owned(), None, Some(*r), None),
        ExactValue::Unavailable(msg) => (None, "—".to_owned(), None, None, Some(msg.clone())),
    }
}
