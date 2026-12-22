//! Deterministic reports for single-measure, composite, and calculation-graph analytics.
mod composite;
mod explanation;
mod graph;
mod visualization;

pub use composite::{CompositeRenderOutput, ExecutedCompositeSection, render_composite};
pub use graph::{
    BoundCell, BoundNodeSection, CellBindingKey, GraphEvidenceResult, SourceLocator,
    build_graph_evidence, verify_all_bindings_resolve,
};
pub use visualization::render;

/// The summary is also the citation excerpt. The report is the persisted v1 envelope.
#[derive(Debug)]
pub struct AnalysisReport {
    pub summary: String,
    pub report: serde_json::Value,
}
