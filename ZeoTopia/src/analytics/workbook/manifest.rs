//! Versioned workbook schema manifest and deterministic visible-sheet resolution.

use serde::{Deserialize, Serialize};

use crate::analytics::{DatasetSheetSchema, ImportedSheet, planner::plan_question};

/// Current version of the `WorkbookSchema` manifest stored in operational metadata.
pub const WORKBOOK_SCHEMA_VERSION: u32 = 1;
/// Snapshot format identifier for legacy per-sheet SQLite snapshots.
pub const LEGACY_SNAPSHOT_FORMAT: &str = "legacy-single-sheet-v1";
/// Snapshot format identifier for sealed multi-sheet workbook SQLite snapshots.
pub const WORKBOOK_SNAPSHOT_FORMAT: &str = "workbook-sqlite-v1";

/// Versioned schema metadata for one populated visible worksheet inside a workbook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorksheetSchema {
    pub sheet_index: u32,
    #[serde(flatten)]
    pub sheet: DatasetSheetSchema,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Versioned schema manifest describing a single sealed workbook revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbookSchema {
    pub schema_version: u32,
    pub workbook_id: String,
    pub source_kind: String,
    pub snapshot_format: String,
    pub date_system: String,
    pub sheet_count: u32,
    pub hidden_sheet_count: u32,
    pub total_row_count: u64,
    pub has_formulas: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub sheets: Vec<WorksheetSchema>,
}

/// Build a canonical versioned `WorkbookSchema` from imported visible sheets.
#[must_use]
pub fn build_workbook_schema(
    workbook_id: &str,
    source_kind: &str,
    date_system: &str,
    hidden_sheet_count: u32,
    workbook_warnings: &[String],
    sheets: &[ImportedSheet],
) -> WorkbookSchema {
    let mut total_row_count: u64 = 0;
    let mut has_formulas = false;
    let mut worksheet_schemas = Vec::with_capacity(sheets.len());

    for (idx, sheet) in sheets.iter().enumerate() {
        total_row_count = total_row_count.saturating_add(sheet.schema.row_count);
        has_formulas |= sheet.schema.has_formulas;
        worksheet_schemas.push(WorksheetSchema {
            sheet_index: u32::try_from(idx).unwrap_or(u32::MAX),
            sheet: sheet.schema.clone(),
            warnings: sheet.warnings.clone(),
        });
    }

    WorkbookSchema {
        schema_version: WORKBOOK_SCHEMA_VERSION,
        workbook_id: workbook_id.to_owned(),
        source_kind: source_kind.to_owned(),
        snapshot_format: WORKBOOK_SNAPSHOT_FORMAT.to_owned(),
        date_system: date_system.to_owned(),
        sheet_count: u32::try_from(sheets.len()).unwrap_or(u32::MAX),
        hidden_sheet_count,
        total_row_count,
        has_formulas,
        warnings: workbook_warnings.to_vec(),
        sheets: worksheet_schemas,
    }
}

/// Candidate visible worksheet evaluated during chat sheet resolution.
#[derive(Debug, Clone)]
pub struct SheetCandidate<'a> {
    pub dataset_id: &'a str,
    pub sheet_id: &'a str,
    pub sheet_name: &'a str,
    pub schema: &'a DatasetSheetSchema,
}

/// Outcome of resolving visible sheets for a single-sheet chat calculation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SheetSelection {
    /// Exactly one visible sheet matched unambiguously.
    Single(usize),
    /// Multiple explicit `sheet_ids` were provided (cross-sheet ops arrive in Phase 4.5.2).
    MultipleSelected,
    /// Caller requested a `sheet_id` that is hidden or does not exist in this revision.
    UnknownRequested,
    /// No explicit sheet was selected and multiple visible sheets could match or none clearly matched.
    Ambiguous,
    /// Workbook contains no queryable visible sheets.
    Empty,
}

/// Resolve the single visible target sheet for `question` within one authorized workbook.
///
/// - Explicit `selected_sheet_ids` strictly restricts scope to visible sheet IDs (`s1`, `s2`, ...).
/// - Single-sheet workbooks resolve directly to index `0`.
/// - Multi-sheet workbooks without explicit selection auto-select only when **exactly one**
///   visible sheet yields a valid deterministic plan for `question`.
#[must_use]
pub fn resolve_visible_sheet(
    sheets: &[SheetCandidate<'_>],
    selected_sheet_ids: &[String],
    question: &str,
    revision: u32,
) -> SheetSelection {
    if sheets.is_empty() {
        return SheetSelection::Empty;
    }

    if !selected_sheet_ids.is_empty() {
        if selected_sheet_ids.len() > 1 {
            let all_valid = selected_sheet_ids
                .iter()
                .all(|req| sheets.iter().any(|s| s.sheet_id == req));
            return if all_valid {
                SheetSelection::MultipleSelected
            } else {
                SheetSelection::UnknownRequested
            };
        }
        let target = &selected_sheet_ids[0];
        return sheets
            .iter()
            .position(|s| s.sheet_id == target)
            .map_or(SheetSelection::UnknownRequested, SheetSelection::Single);
    }

    if sheets.len() == 1 {
        return SheetSelection::Single(0);
    }

    let matches: Vec<usize> = sheets
        .iter()
        .enumerate()
        .filter_map(|(idx, s)| {
            plan_question(question, s.dataset_id, revision, s.schema).map(|_| idx)
        })
        .collect();

    if matches.len() == 1 {
        SheetSelection::Single(matches[0])
    } else {
        SheetSelection::Ambiguous
    }
}
