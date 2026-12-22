//! Deterministic reports for single-measure and composite multi-metric analytics.
mod composite;
mod explanation;
mod visualization;

pub use composite::{CompositeRenderOutput, ExecutedCompositeSection, render_composite};
pub use visualization::render;

/// The summary is also the citation excerpt. The report is the persisted v1 envelope.
#[derive(Debug)]
pub struct AnalysisReport {
    pub summary: String,
    pub report: serde_json::Value,
}
