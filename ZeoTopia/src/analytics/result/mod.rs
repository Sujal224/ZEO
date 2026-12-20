//! Deterministic reports for the single-measure chat planner.
mod explanation;
mod visualization;

pub use visualization::render;

/// The summary is also the citation excerpt. The report is the persisted v1 envelope.
#[derive(Debug)]
pub struct AnalysisReport {
    pub summary: String,
    pub report: serde_json::Value,
}
