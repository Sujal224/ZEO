/// Bounded spreadsheet & query limits (`Agent.md` §8 & §10).
#[derive(Debug, Clone)]
pub struct AnalyticsLimits {
    pub max_worksheets: usize,
    pub max_rows_per_sheet: usize,
    pub max_cells_per_workbook: usize,
    pub max_cell_chars: usize,
    pub max_query_limit: u32,
    pub max_filters: usize,
    pub max_filter_depth: usize,
    pub max_filter_predicates: usize,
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
            max_filter_depth: 8,
            max_filter_predicates: 32,
            max_dimensions: 4,
            max_measures: 8,
            query_timeout_ms: 5_000,
            max_snapshot_bytes: 100 * 1024 * 1024, // 100 MiB
        }
    }
}
