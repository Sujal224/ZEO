//! Bounded CSV and XLSX importers producing typed schemas and sealed SQLite snapshots.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

use calamine::{Data, Reader, Xlsx, open_workbook_from_rs};

use crate::analytics::calculation::dates::{
    ExcelDateError, excel_serial_to_iso_date_checked, parse_strict_iso_date,
};
use crate::analytics::calculation::values::{ExactDecimal, PrecisionStatus};
use crate::analytics::formula::{
    FormulaCellRecord, FormulaCellValue, FormulaColumnStatus, FormulaDependencyGraph,
    FormulaSheetInput, evaluate_workbook_formulas,
};
use crate::analytics::workbook::snapshot::build_workbook_snapshot_sqlite;
use crate::analytics::workbook::xlsx_inspect::inspect_xlsx_package;
use crate::analytics::{
    AnalyticsError, AnalyticsLimits, ColumnType, DatasetColumnSchema, DatasetSheetSchema,
    ImportedSheet, SnapshotCell,
};

/// Complete workbook import metadata, populated visible sheets, and private formula evaluation records.
#[derive(Debug, Clone)]
pub struct ImportedWorkbook {
    pub source_kind: String,
    pub date_system: String,
    pub hidden_sheet_count: u32,
    pub warnings: Vec<String>,
    pub sheets: Vec<ImportedSheet>,
    pub formula_records: Vec<FormulaCellRecord>,
    pub formula_graph: FormulaDependencyGraph,
}

/// Sealed read-only SQLite snapshot payload ready for `BlobStore` persistence.
#[derive(Debug, Clone)]
pub struct SealedSnapshot {
    pub sqlite_bytes: Vec<u8>,
    pub sha256_hex: String,
    pub size_bytes: u64,
}

/// Import a rectangular UTF-8 CSV file into a single logical sheet (`s1`).
pub fn import_csv(
    bytes: &[u8],
    limits: &AnalyticsLimits,
) -> Result<Vec<ImportedSheet>, AnalyticsError> {
    import_workbook_csv(bytes, limits).map(|wb| wb.sheets)
}

/// Import a rectangular UTF-8 CSV file with workbook-level discovery metadata.
pub fn import_workbook_csv(
    bytes: &[u8],
    limits: &AnalyticsLimits,
) -> Result<ImportedWorkbook, AnalyticsError> {
    if bytes.is_empty() {
        return Err(AnalyticsError::MalformedSpreadsheet {
            reason: "CSV file is empty".to_owned(),
        });
    }
    if bytes.contains(&0) {
        return Err(AnalyticsError::MalformedSpreadsheet {
            reason: "binary NUL byte detected in CSV".to_owned(),
        });
    }
    let text = std::str::from_utf8(bytes).map_err(|_| AnalyticsError::MalformedSpreadsheet {
        reason: "CSV must be valid UTF-8".to_owned(),
    })?;

    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes());

    let mut raw_rows: Vec<(i64, Vec<RawCell>)> = Vec::new();
    let mut max_cols = 0usize;
    let mut total_cells = 0usize;

    for (idx, record_res) in rdr.records().enumerate() {
        let record = record_res.map_err(|_| AnalyticsError::MalformedSpreadsheet {
            reason: "malformed CSV quoting or structure".to_owned(),
        })?;
        let row_num = i64::try_from(idx + 1).unwrap_or(0);
        if idx > limits.max_rows_per_sheet {
            return Err(AnalyticsError::LimitExceeded {
                reason: "CSV row count limit exceeded".to_owned(),
            });
        }
        let mut cells = Vec::with_capacity(record.len());
        for field in record.iter() {
            if field.chars().count() > limits.max_cell_chars {
                return Err(AnalyticsError::LimitExceeded {
                    reason: "cell text length limit exceeded".to_owned(),
                });
            }
            total_cells = total_cells.saturating_add(1);
            if total_cells > limits.max_cells_per_workbook {
                return Err(AnalyticsError::LimitExceeded {
                    reason: "workbook cell count limit exceeded".to_owned(),
                });
            }
            let trimmed = field.trim();
            if trimmed.is_empty() {
                cells.push(RawCell::Empty);
            } else {
                cells.push(RawCell::String(trimmed.to_owned()));
            }
        }
        max_cols = max_cols.max(cells.len());
        raw_rows.push((row_num, cells));
    }

    if raw_rows.is_empty() || max_cols == 0 {
        return Err(AnalyticsError::MalformedSpreadsheet {
            reason: "CSV contains no rows".to_owned(),
        });
    }

    let sheet = build_imported_sheet(
        "s1",
        "CSV",
        raw_rows,
        max_cols,
        &BTreeSet::new(),
        &BTreeMap::new(),
        &[],
        0,
        0,
        "iso8601",
        false,
    )?;
    Ok(ImportedWorkbook {
        source_kind: "csv".to_owned(),
        date_system: "iso8601".to_owned(),
        hidden_sheet_count: 0,
        warnings: Vec::new(),
        sheets: vec![sheet],
        formula_records: Vec::new(),
        formula_graph: FormulaDependencyGraph::default(),
    })
}

/// Import visible sheets from an XLSX workbook (macros/links never executed).
pub fn import_xlsx(
    bytes: &[u8],
    limits: &AnalyticsLimits,
) -> Result<Vec<ImportedSheet>, AnalyticsError> {
    import_workbook_xlsx(bytes, limits).map(|wb| wb.sheets)
}

/// Import all populated visible sheets from an XLSX workbook with package inspection,
/// Excel 1900/1904 date-system detection, hidden-sheet exclusion, topological safe-subset
/// formula evaluation, discrepancy reporting, and safety checks.
pub fn import_workbook_xlsx(
    bytes: &[u8],
    limits: &AnalyticsLimits,
) -> Result<ImportedWorkbook, AnalyticsError> {
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err(AnalyticsError::MalformedSpreadsheet {
            reason: "XLSX ZIP header missing".to_owned(),
        });
    }

    let inspection = inspect_xlsx_package(bytes, limits)?;
    let date_system = inspection.date_system();
    let is_1904 = inspection.is_1904;

    let mut workbook: Xlsx<_> = open_workbook_from_rs(Cursor::new(bytes)).map_err(|_| {
        AnalyticsError::MalformedSpreadsheet {
            reason: "failed to parse XLSX workbook".to_owned(),
        }
    })?;

    let metadata = workbook.sheets_metadata().to_vec();
    let mut visible_names = Vec::new();
    let mut hidden_names = Vec::new();
    for m in metadata {
        if matches!(m.visible, calamine::SheetVisible::Visible) {
            visible_names.push(m.name);
        } else {
            hidden_names.push(m.name);
        }
    }

    if visible_names.is_empty() {
        return Err(AnalyticsError::MalformedSpreadsheet {
            reason: "XLSX workbook has no visible sheets".to_owned(),
        });
    }
    if visible_names.len() > limits.max_worksheets {
        return Err(AnalyticsError::LimitExceeded {
            reason: "XLSX worksheet count limit exceeded".to_owned(),
        });
    }

    struct RawSheetStage {
        sheet_id: String,
        sheet_name: String,
        start_row: u32,
        start_col: u32,
        col_count: usize,
        formula_cols: BTreeSet<usize>,
        raw_rows: Vec<(i64, Vec<RawCell>)>,
    }

    let mut staged_sheets: Vec<RawSheetStage> = Vec::with_capacity(visible_names.len());
    let mut formula_inputs: Vec<FormulaSheetInput> = Vec::with_capacity(visible_names.len());
    let mut workbook_warnings = Vec::new();
    if inspection.hidden_sheet_count > 0 {
        workbook_warnings.push("HIDDEN_SHEETS_EXCLUDED".to_owned());
    }
    let mut total_cells = 0usize;

    for sheet_name in &visible_names {
        let range = workbook.worksheet_range(sheet_name).map_err(|_| {
            AnalyticsError::MalformedSpreadsheet {
                reason: "failed reading XLSX worksheet range".to_owned(),
            }
        })?;
        let (row_count, col_count) = range.get_size();
        if row_count == 0 || col_count == 0 {
            if !workbook_warnings.iter().any(|w| w == "EMPTY_SHEET_SKIPPED") {
                workbook_warnings.push("EMPTY_SHEET_SKIPPED".to_owned());
            }
            continue;
        }
        if row_count > limits.max_rows_per_sheet.saturating_add(1) {
            return Err(AnalyticsError::LimitExceeded {
                reason: "XLSX row count limit exceeded".to_owned(),
            });
        }

        let start = range.start().unwrap_or((0, 0));
        let mut formula_cols: BTreeSet<usize> = BTreeSet::new();
        let mut formula_map: BTreeMap<(u32, u32), String> = BTreeMap::new();
        if let Ok(formula_range) = workbook.worksheet_formula(sheet_name) {
            let f_start = formula_range.start().unwrap_or((0, 0));
            for (r, c, expr) in formula_range.used_cells() {
                let trimmed_expr = expr.trim();
                if trimmed_expr.is_empty() {
                    continue;
                }
                let abs_row = f_start.0 + u32::try_from(r).unwrap_or(0);
                let abs_col = f_start.1 + u32::try_from(c).unwrap_or(0);
                formula_map.insert((abs_row, abs_col), trimmed_expr.to_owned());
                if abs_row > start.0 && abs_col >= start.1 {
                    formula_cols.insert((abs_col - start.1) as usize);
                }
            }
        }

        let mut raw_rows: Vec<(i64, Vec<RawCell>)> = Vec::with_capacity(row_count);
        let mut cached_values: BTreeMap<(u32, u32), FormulaCellValue> = BTreeMap::new();

        for r in 0..row_count {
            let abs_row = start.0 + u32::try_from(r).unwrap_or(0);
            let excel_row = i64::from(abs_row) + 1;
            let mut row_cells = Vec::with_capacity(col_count);
            for c in 0..col_count {
                total_cells = total_cells.saturating_add(1);
                if total_cells > limits.max_cells_per_workbook {
                    return Err(AnalyticsError::LimitExceeded {
                        reason: "XLSX cell count limit exceeded".to_owned(),
                    });
                }
                let abs_col = start.1 + u32::try_from(c).unwrap_or(0);
                let cell = match range.get((r, c)) {
                    Some(Data::Empty) | None => RawCell::Empty,
                    Some(Data::Int(v)) => RawCell::Int(*v),
                    Some(Data::Float(v)) => {
                        if v.is_finite() {
                            RawCell::Float(*v)
                        } else {
                            RawCell::Empty
                        }
                    }
                    Some(Data::Bool(b)) => RawCell::Bool(*b),
                    Some(Data::String(s)) => {
                        if s.chars().count() > limits.max_cell_chars {
                            return Err(AnalyticsError::LimitExceeded {
                                reason: "cell text length limit exceeded".to_owned(),
                            });
                        }
                        let trimmed = s.trim();
                        if trimmed.is_empty() {
                            RawCell::Empty
                        } else {
                            RawCell::String(trimmed.to_owned())
                        }
                    }
                    Some(Data::DateTime(dt)) => RawCell::ExcelDate(dt.as_f64()),
                    Some(Data::DateTimeIso(s)) | Some(Data::DurationIso(s)) => {
                        RawCell::String(s.trim().to_owned())
                    }
                    Some(Data::Error(_)) => RawCell::Empty,
                };
                if !matches!(cell, RawCell::Empty) {
                    cached_values.insert((abs_row, abs_col), raw_to_formula_val(&cell, is_1904));
                }
                row_cells.push(cell);
            }
            raw_rows.push((excel_row, row_cells));
        }

        let sheet_id = format!("s{}", staged_sheets.len() + 1);
        formula_inputs.push(FormulaSheetInput {
            sheet_id: sheet_id.clone(),
            sheet_name: sheet_name.clone(),
            start_row: start.0,
            start_col: start.1,
            cached_values,
            formulas: formula_map,
        });
        staged_sheets.push(RawSheetStage {
            sheet_id,
            sheet_name: sheet_name.clone(),
            start_row: start.0,
            start_col: start.1,
            col_count,
            formula_cols,
            raw_rows,
        });
    }

    if staged_sheets.is_empty() {
        return Err(AnalyticsError::MalformedSpreadsheet {
            reason: "XLSX contains no populated visible sheets".to_owned(),
        });
    }

    // Topologically evaluate all visible workbook formulas and materialize verified values.
    let formula_outcome = evaluate_workbook_formulas(&formula_inputs, &hidden_names, is_1904);

    for (coord, val) in &formula_outcome.materialized_values {
        if let Some(stage) = staged_sheets.get_mut(coord.sheet_idx)
            && coord.row >= stage.start_row
            && coord.col >= stage.start_col
        {
            let rel_r = (coord.row - stage.start_row) as usize;
            let rel_c = (coord.col - stage.start_col) as usize;
            if let Some((_, cells)) = stage.raw_rows.get_mut(rel_r)
                && let Some(slot) = cells.get_mut(rel_c)
            {
                *slot = formula_val_to_raw(val);
            }
        }
    }

    let mut sheets = Vec::with_capacity(staged_sheets.len());
    for (sheet_idx, stage) in staged_sheets.into_iter().enumerate() {
        let col_statuses: BTreeMap<usize, FormulaColumnStatus> = formula_outcome
            .column_statuses
            .iter()
            .filter_map(|(&(s_idx, c_off), &st)| (s_idx == sheet_idx).then_some((c_off, st)))
            .collect();
        let extra_warnings = formula_outcome
            .sheet_warnings
            .get(sheet_idx)
            .map_or(&[][..], Vec::as_slice);
        let formula_count = formula_outcome
            .sheet_formula_counts
            .get(sheet_idx)
            .copied()
            .unwrap_or(0);
        let discrepancy_count = formula_outcome
            .sheet_discrepancy_counts
            .get(sheet_idx)
            .copied()
            .unwrap_or(0);

        let sheet = build_imported_sheet(
            &stage.sheet_id,
            &stage.sheet_name,
            stage.raw_rows,
            stage.col_count,
            &stage.formula_cols,
            &col_statuses,
            extra_warnings,
            formula_count,
            discrepancy_count,
            date_system,
            is_1904,
        )?;
        sheets.push(sheet);
    }

    // Mark workbook-level warning if any cycles or discrepancies were found.
    if !formula_outcome.graph.cycles.is_empty() {
        workbook_warnings.push("FORMULA_CYCLE_DETECTED".to_owned());
    }
    if formula_outcome
        .sheet_discrepancy_counts
        .iter()
        .any(|&c| c > 0)
    {
        workbook_warnings.push("FORMULA_CACHE_DISCREPANCY_DETECTED".to_owned());
    }

    Ok(ImportedWorkbook {
        source_kind: "xlsx".to_owned(),
        date_system: date_system.to_owned(),
        hidden_sheet_count: inspection.hidden_sheet_count,
        warnings: workbook_warnings,
        sheets,
        formula_records: formula_outcome.records,
        formula_graph: formula_outcome.graph,
    })
}

fn raw_to_formula_val(cell: &RawCell, is_1904: bool) -> FormulaCellValue {
    match cell {
        RawCell::Empty => FormulaCellValue::Empty,
        RawCell::Int(i) => FormulaCellValue::Int(*i),
        RawCell::Float(f) => FormulaCellValue::Float(*f),
        RawCell::Bool(b) => FormulaCellValue::Bool(*b),
        RawCell::String(s) => FormulaCellValue::String(s.clone()),
        RawCell::ExcelDate(serial) => match excel_serial_to_iso_date_checked(*serial, is_1904) {
            Ok(iso) => FormulaCellValue::String(iso),
            Err(_) => FormulaCellValue::Empty,
        },
    }
}

fn formula_val_to_raw(val: &FormulaCellValue) -> RawCell {
    match val {
        FormulaCellValue::Empty => RawCell::Empty,
        FormulaCellValue::Int(i) => RawCell::Int(*i),
        FormulaCellValue::Float(f) => RawCell::Float(*f),
        FormulaCellValue::Bool(b) => RawCell::Bool(*b),
        FormulaCellValue::String(s) => RawCell::String(s.clone()),
    }
}

#[derive(Debug, Clone)]
enum RawCell {
    Empty,
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    ExcelDate(f64),
}

#[allow(clippy::too_many_arguments)]
fn build_imported_sheet(
    sheet_id: &str,
    sheet_name: &str,
    mut raw_rows: Vec<(i64, Vec<RawCell>)>,
    col_count: usize,
    formula_cols: &BTreeSet<usize>,
    col_formula_statuses: &BTreeMap<usize, FormulaColumnStatus>,
    extra_formula_warnings: &[String],
    formula_cell_count: u64,
    formula_discrepancy_count: u64,
    date_system: &str,
    is_1904: bool,
) -> Result<ImportedSheet, AnalyticsError> {
    if raw_rows.is_empty() {
        return Err(AnalyticsError::MalformedSpreadsheet {
            reason: "sheet has no header row".to_owned(),
        });
    }

    let (header_row_num, header_cells) = raw_rows.remove(0);
    let mut warnings = Vec::new();
    let mut seen_headers: BTreeMap<String, usize> = BTreeMap::new();
    let mut original_names = Vec::with_capacity(col_count);

    for col_idx in 0..col_count {
        let raw_name = match header_cells.get(col_idx) {
            Some(RawCell::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
            Some(RawCell::Int(i)) => i.to_string(),
            Some(RawCell::Float(f)) => f.to_string(),
            _ => format!("Column {}", col_idx + 1),
        };
        let count = seen_headers.entry(raw_name.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            warnings.push(format!("DUPLICATE_HEADER:{raw_name}"));
        }
        original_names.push(raw_name);
    }

    let mut columns = Vec::with_capacity(col_count);
    let mut detected_currencies: BTreeSet<&'static str> = BTreeSet::new();
    let mut col_types = Vec::with_capacity(col_count);

    for (col_idx, orig_name) in original_names.iter().enumerate().take(col_count) {
        let lower_name = orig_name.to_ascii_lowercase();
        let force_string = lower_name.contains("account")
            || lower_name.contains("postal")
            || lower_name.contains("zip")
            || lower_name.contains("phone")
            || lower_name.contains("code")
            || lower_name.contains("id");

        let mut null_count = 0u64;
        let mut saw_date = 0usize;
        let mut saw_invalid_iso_date = false;
        let mut saw_int = 0usize;
        let mut saw_float = 0usize;
        let mut saw_bool = 0usize;
        let mut saw_str = 0usize;

        for (_, cells) in &raw_rows {
            match cells.get(col_idx).unwrap_or(&RawCell::Empty) {
                RawCell::Empty => null_count += 1,
                RawCell::ExcelDate(_) => saw_date += 1,
                RawCell::Bool(_) => saw_bool += 1,
                RawCell::Int(_) => saw_int += 1,
                RawCell::Float(f) => {
                    if f.fract() == 0.0
                        && *f >= (i64::MIN as f64)
                        && *f <= (i64::MAX as f64)
                        && !lower_name.contains("rate")
                    {
                        saw_int += 1;
                    } else {
                        saw_float += 1;
                    }
                }
                RawCell::String(s) => {
                    if let Some(curr) = detect_currency_symbol(s) {
                        detected_currencies.insert(curr);
                    }
                    if parse_strict_iso_date(s).is_some() {
                        saw_date += 1;
                    } else if is_iso_date_shape(s) {
                        saw_invalid_iso_date = true;
                        saw_str += 1;
                    } else if is_leading_zero_identifier(s) {
                        saw_str += 1;
                    } else if parse_strict_i64(s).is_some() {
                        saw_int += 1;
                    } else if ExactDecimal::parse(s).is_ok()
                        || s.parse::<f64>().is_ok_and(f64::is_finite)
                    {
                        saw_float += 1;
                    } else if matches!(s.to_ascii_lowercase().as_str(), "true" | "false") {
                        saw_bool += 1;
                    } else {
                        saw_str += 1;
                    }
                }
            }
        }

        let is_minor_units_name = lower_name.contains("paise")
            || lower_name.contains("cents")
            || lower_name.contains("minor_units")
            || lower_name.contains("minorunits");

        let col_type = if force_string || saw_str > 0 {
            ColumnType::String
        } else if saw_date > 0 && saw_int == 0 && saw_float == 0 {
            ColumnType::Date
        } else if is_minor_units_name && saw_int > 0 && saw_float == 0 {
            ColumnType::IntegerMinorUnits
        } else if saw_float > 0 {
            ColumnType::Decimal
        } else if saw_int > 0 {
            ColumnType::Integer
        } else if saw_bool > 0 {
            ColumnType::Boolean
        } else {
            ColumnType::String
        };

        let (currency, minor_unit_digits, unit) = if col_type == ColumnType::IntegerMinorUnits {
            if lower_name.contains("paise") {
                (
                    Some("INR".to_owned()),
                    Some(2),
                    Some("INR paise".to_owned()),
                )
            } else if lower_name.contains("cents") {
                (
                    Some("USD".to_owned()),
                    Some(2),
                    Some("USD cents".to_owned()),
                )
            } else {
                (None, Some(2), Some("minor_units".to_owned()))
            }
        } else if col_type == ColumnType::Date {
            (None, None, Some("ISO-8601 date".to_owned()))
        } else {
            (None, None, None)
        };

        let has_formulas = formula_cols.contains(&col_idx);
        let formula_status = col_formula_statuses
            .get(&col_idx)
            .copied()
            .unwrap_or(FormulaColumnStatus::None);
        if has_formulas {
            warnings.push(format!("FORMULA_CELLS_DETECTED:c{}", col_idx + 1));
        }
        if saw_date > 0 && saw_invalid_iso_date {
            warnings.push(format!("INVALID_DATE_DETECTED:c{}", col_idx + 1));
        }

        // Track lossless precision per column honestly:
        // - Integers, minor units, dates, booleans, and strings are exact.
        // - Decimal columns are Exact ONLY when every non-empty cell has a lossless ExactDecimal token
        //   (e.g. CSV text token); XLSX IEEE-754 floats remain Approximate.
        let mut all_decimal_exact = col_type == ColumnType::Decimal;
        let mut max_exact_scale: u8 = 0;
        if all_decimal_exact {
            for (_, cells) in &raw_rows {
                match cells.get(col_idx).unwrap_or(&RawCell::Empty) {
                    RawCell::Empty => {}
                    RawCell::Int(_) => {}
                    RawCell::String(s) => match ExactDecimal::parse(s) {
                        Ok(d) => max_exact_scale = max_exact_scale.max(d.scale),
                        Err(_) => {
                            all_decimal_exact = false;
                            break;
                        }
                    },
                    RawCell::Float(_) | RawCell::Bool(_) | RawCell::ExcelDate(_) => {
                        all_decimal_exact = false;
                        break;
                    }
                }
            }
        }
        let (precision, exact_scale) = match col_type {
            ColumnType::Decimal if all_decimal_exact && !has_formulas => {
                (PrecisionStatus::Exact, Some(max_exact_scale))
            }
            ColumnType::Decimal => (PrecisionStatus::Approximate, None),
            ColumnType::IntegerMinorUnits | ColumnType::Integer if has_formulas => {
                (PrecisionStatus::Approximate, None)
            }
            ColumnType::IntegerMinorUnits | ColumnType::Integer => {
                (PrecisionStatus::Exact, Some(0))
            }
            ColumnType::Boolean | ColumnType::Date | ColumnType::String => {
                (PrecisionStatus::Exact, None)
            }
        };

        col_types.push(col_type);
        columns.push(DatasetColumnSchema {
            id: format!("c{}", col_idx + 1),
            original_name: orig_name.clone(),
            col_type,
            unit,
            currency,
            minor_unit_digits,
            nullable: null_count > 0,
            null_count,
            has_formulas,
            formula_status,
            precision,
            exact_scale,
            notes: None,
        });
    }

    for fw in extra_formula_warnings {
        if !warnings.contains(fw) {
            warnings.push(fw.clone());
        }
    }

    if detected_currencies.len() > 1 {
        warnings.push("MIXED_CURRENCY_DETECTED".to_owned());
    }

    let mut typed_rows = Vec::with_capacity(raw_rows.len());
    let mut exact_tokens: BTreeMap<(i64, usize), String> = BTreeMap::new();
    let mut saw_subtotal = false;

    for (row_num, cells) in raw_rows {
        let mut out_cells = Vec::with_capacity(col_count);
        for (col_idx, col_type) in col_types.iter().enumerate() {
            let raw = cells.get(col_idx).unwrap_or(&RawCell::Empty);
            if let RawCell::String(s) = raw {
                let lower = s.to_ascii_lowercase();
                if lower == "total" || lower == "subtotal" || lower == "grand total" {
                    saw_subtotal = true;
                }
            }
            // Capture lossless exact decimal tokens for Exact decimal columns.
            if *col_type == ColumnType::Decimal
                && columns[col_idx].precision == PrecisionStatus::Exact
            {
                match raw {
                    RawCell::String(s) => {
                        if let Ok(d) = ExactDecimal::parse(s) {
                            exact_tokens.insert((row_num, col_idx), d.to_canonical_string());
                        }
                    }
                    RawCell::Int(i) => {
                        exact_tokens.insert((row_num, col_idx), i.to_string());
                    }
                    _ => {}
                }
            }
            let (cell, maybe_warn) = coerce_cell(raw, *col_type, is_1904, col_idx);
            if let Some(w) = maybe_warn
                && !warnings.contains(&w)
            {
                warnings.push(w);
            }
            out_cells.push(cell);
        }
        typed_rows.push((row_num, out_cells));
    }

    if saw_subtotal {
        warnings.push("POSSIBLE_SUBTOTAL_ROW".to_owned());
    }

    let end_col = excel_col_label(col_count);
    let last_row = header_row_num + i64::try_from(typed_rows.len()).unwrap_or(0);
    let range = format!("A{header_row_num}:{end_col}{last_row}");
    let has_formulas = !formula_cols.is_empty();
    let row_count = u64::try_from(typed_rows.len()).unwrap_or(0);

    Ok(ImportedSheet {
        schema: DatasetSheetSchema {
            sheet_id: sheet_id.to_owned(),
            sheet_name: sheet_name.to_owned(),
            range,
            row_count,
            header_row: u32::try_from(header_row_num).unwrap_or(1),
            date_system: date_system.to_owned(),
            has_formulas,
            formula_cell_count,
            formula_discrepancy_count,
            columns,
        },
        warnings,
        rows: typed_rows,
        exact_tokens,
    })
}

fn coerce_cell(
    raw: &RawCell,
    col_type: ColumnType,
    is_1904: bool,
    col_idx: usize,
) -> (SnapshotCell, Option<String>) {
    match (raw, col_type) {
        (RawCell::Empty, _) => (SnapshotCell::Null, None),
        (RawCell::ExcelDate(serial), ColumnType::Date) => {
            match excel_serial_to_iso_date_checked(*serial, is_1904) {
                Ok(iso) => (SnapshotCell::Text(iso), None),
                Err(ExcelDateError::Phantom1900LeapDay) => (
                    SnapshotCell::Null,
                    Some(format!("EXCEL_PHANTOM_1900_LEAP_DAY:c{}", col_idx + 1)),
                ),
                Err(ExcelDateError::InvalidSerial) => (
                    SnapshotCell::Null,
                    Some(format!("INVALID_DATE_DETECTED:c{}", col_idx + 1)),
                ),
            }
        }
        (RawCell::Int(i), ColumnType::IntegerMinorUnits | ColumnType::Integer) => {
            (SnapshotCell::Integer(*i), None)
        }
        (RawCell::Float(f), ColumnType::IntegerMinorUnits | ColumnType::Integer) =>
        {
            #[allow(clippy::cast_possible_truncation)]
            (SnapshotCell::Integer(*f as i64), None)
        }
        (RawCell::String(s), ColumnType::IntegerMinorUnits | ColumnType::Integer) => (
            parse_strict_i64(s).map_or(SnapshotCell::Null, SnapshotCell::Integer),
            None,
        ),
        (RawCell::Int(i), ColumnType::Decimal) => (SnapshotCell::Decimal(*i as f64), None),
        (RawCell::Float(f), ColumnType::Decimal) => (SnapshotCell::Decimal(*f), None),
        (RawCell::String(s), ColumnType::Decimal) => (
            s.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .map_or(SnapshotCell::Null, SnapshotCell::Decimal),
            None,
        ),
        (RawCell::Bool(b), ColumnType::Boolean) => (SnapshotCell::Boolean(*b), None),
        (RawCell::String(s), ColumnType::Boolean) => (
            match s.to_ascii_lowercase().as_str() {
                "true" => SnapshotCell::Boolean(true),
                "false" => SnapshotCell::Boolean(false),
                _ => return (SnapshotCell::Null, None),
            },
            None,
        ),
        (RawCell::String(s), ColumnType::Date) => {
            if parse_strict_iso_date(s).is_some() {
                (SnapshotCell::Text(s.clone()), None)
            } else {
                (
                    SnapshotCell::Null,
                    Some(format!("INVALID_DATE_DETECTED:c{}", col_idx + 1)),
                )
            }
        }
        (RawCell::String(s), ColumnType::String) => (SnapshotCell::Text(s.clone()), None),
        (RawCell::Int(i), ColumnType::Date | ColumnType::String) => {
            (SnapshotCell::Text(i.to_string()), None)
        }
        (RawCell::Float(f), ColumnType::Date | ColumnType::String) => {
            (SnapshotCell::Text(f.to_string()), None)
        }
        (RawCell::Bool(b), ColumnType::Date | ColumnType::String) => {
            (SnapshotCell::Text(b.to_string()), None)
        }
        (RawCell::ExcelDate(serial), ColumnType::String) => {
            match excel_serial_to_iso_date_checked(*serial, is_1904) {
                Ok(iso) => (SnapshotCell::Text(iso), None),
                Err(ExcelDateError::Phantom1900LeapDay) => (
                    SnapshotCell::Null,
                    Some(format!("EXCEL_PHANTOM_1900_LEAP_DAY:c{}", col_idx + 1)),
                ),
                Err(ExcelDateError::InvalidSerial) => (
                    SnapshotCell::Null,
                    Some(format!("INVALID_DATE_DETECTED:c{}", col_idx + 1)),
                ),
            }
        }
        _ => (SnapshotCell::Null, None),
    }
}

fn parse_strict_i64(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() || is_leading_zero_identifier(s) {
        return None;
    }
    s.parse::<i64>().ok()
}

fn is_leading_zero_identifier(raw: &str) -> bool {
    let s = raw.trim();
    let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
    unsigned.len() > 1 && unsigned.starts_with('0') && unsigned.bytes().all(|b| b.is_ascii_digit())
}

fn is_iso_date_shape(raw: &str) -> bool {
    let b = raw.trim().as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn detect_currency_symbol(s: &str) -> Option<&'static str> {
    if s.contains('₹') || s.contains("INR") {
        Some("INR")
    } else if s.contains('$') || s.contains("USD") {
        Some("USD")
    } else if s.contains('€') || s.contains("EUR") {
        Some("EUR")
    } else if s.contains('£') || s.contains("GBP") {
        Some("GBP")
    } else {
        None
    }
}

fn excel_col_label(col_count: usize) -> String {
    let mut n = col_count.max(1);
    let mut chars = Vec::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        chars.push((b'A' + u8::try_from(rem).unwrap_or(0)) as char);
        n = (n - 1) / 26;
    }
    chars.into_iter().rev().collect()
}

/// Build an immutable, verified SQLite snapshot file containing a single sheet table.
pub async fn build_snapshot_sqlite(
    sheet: &ImportedSheet,
) -> Result<SealedSnapshot, AnalyticsError> {
    build_workbook_snapshot_sqlite(std::slice::from_ref(sheet)).await
}
