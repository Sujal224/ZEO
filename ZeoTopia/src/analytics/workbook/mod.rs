//! Multi-sheet workbook schema, manifest construction, snapshot sealing, and sheet selection.

mod manifest;
pub mod relationships;
pub mod snapshot;
pub(crate) mod xlsx_inspect;

pub use manifest::{
    LEGACY_SNAPSHOT_FORMAT, SheetCandidate, SheetSelection, WORKBOOK_SCHEMA_VERSION,
    WORKBOOK_SNAPSHOT_FORMAT, WorkbookSchema, WorksheetSchema, build_workbook_schema,
    resolve_visible_sheet,
};
pub use relationships::{profile_join_pair, suggest_workbook_relationships};
pub use snapshot::{
    EXACT_TOKENS_TABLE, build_workbook_snapshot_sqlite, read_exact_tokens, verify_workbook_snapshot,
};
