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

/// Bounded execution budgets for calculation graph v1 (`Astra.md` §5).
#[derive(Debug, Clone)]
pub struct GraphLimits {
    pub max_nodes: usize,
    pub max_edges: usize,
    pub max_depth: usize,
    pub max_expr_depth: usize,
    pub max_expr_nodes: usize,
    pub max_parameters: usize,
    pub max_outputs: usize,
    pub max_dimensions: usize,
    pub max_measures: usize,
    pub max_joined_rows_per_stage: usize,
    pub max_total_row_visits: usize,
    pub max_groups: usize,
    pub max_distinct_keys: usize,
    pub max_working_bytes: usize,
    pub max_rolling_width: u32,
    pub max_calendar_days: u32,
    pub max_group_days: usize,
    pub max_group_day_measure_slots: usize,
    pub execution_timeout_ms: u64,
    pub max_visible_rows: usize,
    pub max_result_bytes: usize,
    pub poll_cancel_interval: usize,
}

impl Default for GraphLimits {
    fn default() -> Self {
        Self {
            max_nodes: 64,
            max_edges: 128,
            max_depth: 16,
            max_expr_depth: 8,
            max_expr_nodes: 256,
            max_parameters: 32,
            max_outputs: 6,
            max_dimensions: 4,
            max_measures: 8,
            max_joined_rows_per_stage: 100_000,
            max_total_row_visits: 500_000,
            max_groups: 10_000,
            max_distinct_keys: 100_000,
            max_working_bytes: 64 * 1024 * 1024,
            max_rolling_width: 366,
            max_calendar_days: 3_660,
            max_group_days: 250_000,
            max_group_day_measure_slots: 1_000_000,
            execution_timeout_ms: 5_000,
            max_visible_rows: 1_000,
            max_result_bytes: 2 * 1024 * 1024,
            poll_cancel_interval: 1_024,
        }
    }
}
