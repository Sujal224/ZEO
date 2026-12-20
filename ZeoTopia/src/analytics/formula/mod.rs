//! Safe Excel formula evaluation engine: lexer, AST, parser, dependency graph,
//! cycle detection, discrepancy reporting, and cache consent policy (Phase 4.5.4).

mod ast;
mod functions;
mod graph;
mod lexer;
mod parser;

use std::collections::{BTreeMap, BTreeSet};

pub use ast::{
    CellCoord, CellRef, FormulaBinaryOp, FormulaCellRecord, FormulaColumnStatus,
    FormulaDependencyEdge, FormulaDependencyGraph, FormulaEvalStatus, FormulaExpression,
    FormulaUnaryOp, RangeRef, col_index_to_letters, letters_to_col_index,
};

use functions::{EvalContext, EvalError, EvalValue, find_forbidden_function};
use graph::{DepError, extract_dependencies, format_node, sort_formula_graph};
use parser::{ParseError, parse_formula};

/// Input sheet data passed from the XLSX importer into topological formula evaluation.
#[derive(Debug, Clone)]
pub(crate) struct FormulaSheetInput {
    pub sheet_id: String,
    pub sheet_name: String,
    pub start_row: u32,
    pub start_col: u32,
    /// Absolute `(0-based row, 0-based col)` -> cached/static value (if present).
    pub cached_values: BTreeMap<(u32, u32), FormulaCellValue>,
    /// Absolute `(0-based row, 0-based col)` -> raw formula text.
    pub formulas: BTreeMap<(u32, u32), String>,
}

/// Normalized value crossing between importer raw cells and formula evaluation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FormulaCellValue {
    Empty,
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
}

/// Output of evaluating all formulas across all visible sheets in one workbook.
#[derive(Debug, Clone)]
pub(crate) struct WorkbookFormulaOutcome {
    /// Recalculated verified values to materialize into the importer's raw grid BEFORE sealing.
    pub materialized_values: BTreeMap<CellCoord, FormulaCellValue>,
    /// Per-sheet, per-0-based-column-offset worst-case trust status.
    pub column_statuses: BTreeMap<(usize, usize), FormulaColumnStatus>,
    /// Per-sheet structured warning codes (`FORMULA_RECALCULATED:c2`, `FORMULA_CACHE_MISMATCH:c2`, etc.).
    pub sheet_warnings: Vec<Vec<String>>,
    /// Per-sheet formula cell counts.
    pub sheet_formula_counts: Vec<u64>,
    /// Per-sheet cache-discrepancy counts.
    pub sheet_discrepancy_counts: Vec<u64>,
    /// Private operational cell records persisted to SQLite `formula_cells`.
    pub records: Vec<FormulaCellRecord>,
    /// Workbook dependency graph (with any cycles recorded).
    pub graph: FormulaDependencyGraph,
}

/// Topologically evaluate all formulas across visible sheets during import.
///
/// - Prefers recalculated values and flags `FORMULA_CACHE_MISMATCH` discrepancies.
/// - Blocks cycles, hidden-sheet dependencies, external references, forbidden functions,
///   and absent caches on unsupported formulas.
/// - Flags unsupported eligible formulas that have a saved cached value as
///   `RequiresCacheConsent` so explicit revision+plan approval is enforced before querying.
pub(crate) fn evaluate_workbook_formulas(
    sheets: &[FormulaSheetInput],
    hidden_sheet_names: &[String],
    is_1904: bool,
) -> WorkbookFormulaOutcome {
    let sheet_ids: Vec<String> = sheets.iter().map(|s| s.sheet_id.clone()).collect();
    let visible_lookup: BTreeMap<String, usize> = sheets
        .iter()
        .enumerate()
        .map(|(idx, s)| (s.sheet_name.trim().to_ascii_lowercase(), idx))
        .collect();
    let hidden_set: BTreeSet<String> = hidden_sheet_names
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();

    let mut grid: BTreeMap<CellCoord, EvalValue> = BTreeMap::new();
    let mut cached_presence: BTreeMap<CellCoord, bool> = BTreeMap::new();
    let mut cached_orig: BTreeMap<CellCoord, FormulaCellValue> = BTreeMap::new();
    let mut raw_formulas: BTreeMap<CellCoord, String> = BTreeMap::new();

    for (sheet_idx, sheet) in sheets.iter().enumerate() {
        for (&(r, c), val) in &sheet.cached_values {
            let coord = CellCoord {
                sheet_idx,
                row: r,
                col: c,
            };
            let present = !matches!(val, FormulaCellValue::Empty);
            cached_presence.insert(coord, present);
            cached_orig.insert(coord, val.clone());
            grid.insert(coord, to_eval_value(val));
        }
        for (&(r, c), expr) in &sheet.formulas {
            let coord = CellCoord {
                sheet_idx,
                row: r,
                col: c,
            };
            raw_formulas.insert(coord, expr.clone());
            cached_presence.entry(coord).or_insert(false);
        }
    }

    let mut parsed_asts: BTreeMap<CellCoord, FormulaExpression> = BTreeMap::new();
    let mut formula_deps: BTreeMap<CellCoord, BTreeSet<CellCoord>> = BTreeMap::new();
    let mut early_status: BTreeMap<CellCoord, (FormulaEvalStatus, &'static str)> = BTreeMap::new();

    for (&coord, text) in &raw_formulas {
        let ast = match parse_formula(text) {
            Ok(a) => a,
            Err(ParseError::ExternalReference) => {
                early_status.insert(
                    coord,
                    (
                        FormulaEvalStatus::BlockedExternalReference,
                        "FORMULA_BLOCKED_EXTERNAL_REF",
                    ),
                );
                formula_deps.insert(coord, BTreeSet::new());
                continue;
            }
            Err(ParseError::Syntax(_)) => {
                early_status.insert(
                    coord,
                    (
                        FormulaEvalStatus::BlockedEvalError,
                        "FORMULA_BLOCKED_EVAL_ERROR",
                    ),
                );
                formula_deps.insert(coord, BTreeSet::new());
                continue;
            }
        };

        if find_forbidden_function(&ast).is_some() {
            early_status.insert(
                coord,
                (
                    FormulaEvalStatus::BlockedForbiddenFunction,
                    "FORMULA_BLOCKED_FORBIDDEN_FUNCTION",
                ),
            );
            formula_deps.insert(coord, BTreeSet::new());
            continue;
        }

        let mut deps = BTreeSet::new();
        match extract_dependencies(
            &ast,
            coord.sheet_idx,
            &visible_lookup,
            &hidden_set,
            &mut deps,
        ) {
            Ok(()) => {
                formula_deps.insert(coord, deps);
                parsed_asts.insert(coord, ast);
            }
            Err(DepError::HiddenSheet) => {
                early_status.insert(
                    coord,
                    (
                        FormulaEvalStatus::BlockedHiddenDependency,
                        "FORMULA_BLOCKED_HIDDEN_DEPENDENCY",
                    ),
                );
                formula_deps.insert(coord, BTreeSet::new());
            }
            Err(DepError::UnknownSheet | DepError::RangeTooLarge) => {
                early_status.insert(
                    coord,
                    (
                        FormulaEvalStatus::BlockedEvalError,
                        "FORMULA_BLOCKED_EVAL_ERROR",
                    ),
                );
                formula_deps.insert(coord, BTreeSet::new());
            }
        }
    }

    let topo = sort_formula_graph(&formula_deps, &sheet_ids);

    let mut cell_status: BTreeMap<CellCoord, FormulaEvalStatus> = BTreeMap::new();
    let mut cell_warning: BTreeMap<CellCoord, &'static str> = BTreeMap::new();
    let mut materialized_values: BTreeMap<CellCoord, FormulaCellValue> = BTreeMap::new();

    for &coord in &topo.cyclic_cells {
        cell_status.insert(coord, FormulaEvalStatus::BlockedCycle);
        cell_warning.insert(coord, "FORMULA_BLOCKED_CYCLE");
    }

    for &coord in &topo.order {
        if let Some(&(st, warn)) = early_status.get(&coord) {
            cell_status.insert(coord, st);
            cell_warning.insert(coord, warn);
            continue;
        }

        // Propagate blocked/consent dependencies transitively!
        let deps = formula_deps.get(&coord);
        if let Some(dset) = deps {
            if let Some(blocked_dep) = dset.iter().find_map(|d| {
                cell_status
                    .get(d)
                    .copied()
                    .filter(|s| s.is_blocked())
                    .map(|s| {
                        (
                            s,
                            cell_warning
                                .get(d)
                                .copied()
                                .unwrap_or("FORMULA_BLOCKED_EVAL_ERROR"),
                        )
                    })
            }) {
                cell_status.insert(coord, blocked_dep.0);
                cell_warning.insert(coord, blocked_dep.1);
                continue;
            }
        }

        let Some(ast) = parsed_asts.get(&coord) else {
            cell_status.insert(coord, FormulaEvalStatus::BlockedEvalError);
            cell_warning.insert(coord, "FORMULA_BLOCKED_EVAL_ERROR");
            continue;
        };

        let ctx = EvalContext {
            current_sheet_idx: coord.sheet_idx,
            is_1904,
            visible_sheet_lookup: &visible_lookup,
            hidden_sheet_names: &hidden_set,
            grid: &grid,
        };

        let has_cache = cached_presence.get(&coord).copied().unwrap_or(false);
        let depends_on_cached_only = deps.is_some_and(|dset| {
            dset.iter().any(|d| {
                matches!(
                    cell_status.get(d),
                    Some(FormulaEvalStatus::UnsupportedEligibleCached)
                )
            })
        });

        match ctx.eval(ast) {
            Ok(val) => {
                let mat = from_eval_value(&val);
                let discrepancy = has_cache
                    && cached_orig
                        .get(&coord)
                        .is_some_and(|cached| values_disagree(cached, &mat));

                if depends_on_cached_only {
                    // Downstream of an unverified cached formula must also require cache consent.
                    grid.insert(coord, val);
                    materialized_values.insert(coord, mat);
                    cell_status.insert(coord, FormulaEvalStatus::UnsupportedEligibleCached);
                    cell_warning.insert(coord, "FORMULA_CACHE_CONSENT_REQUIRED");
                } else {
                    grid.insert(coord, val);
                    materialized_values.insert(coord, mat);
                    if discrepancy {
                        cell_status.insert(coord, FormulaEvalStatus::RecalculatedMismatch);
                        cell_warning.insert(coord, "FORMULA_CACHE_MISMATCH");
                    } else {
                        cell_status.insert(coord, FormulaEvalStatus::Recalculated);
                        cell_warning.insert(coord, "FORMULA_RECALCULATED");
                    }
                }
            }
            Err(EvalError::ForbiddenFunction(_)) => {
                cell_status.insert(coord, FormulaEvalStatus::BlockedForbiddenFunction);
                cell_warning.insert(coord, "FORMULA_BLOCKED_FORBIDDEN_FUNCTION");
            }
            Err(EvalError::HiddenDependency) => {
                cell_status.insert(coord, FormulaEvalStatus::BlockedHiddenDependency);
                cell_warning.insert(coord, "FORMULA_BLOCKED_HIDDEN_DEPENDENCY");
            }
            Err(EvalError::UnsupportedEligible(_)) => {
                if has_cache {
                    cell_status.insert(coord, FormulaEvalStatus::UnsupportedEligibleCached);
                    cell_warning.insert(coord, "FORMULA_CACHE_CONSENT_REQUIRED");
                } else {
                    cell_status.insert(coord, FormulaEvalStatus::BlockedMissingCache);
                    cell_warning.insert(coord, "FORMULA_BLOCKED_MISSING_CACHE");
                }
            }
            Err(EvalError::Eval(_)) => {
                cell_status.insert(coord, FormulaEvalStatus::BlockedEvalError);
                cell_warning.insert(coord, "FORMULA_BLOCKED_EVAL_ERROR");
            }
        }
    }

    // Aggregate per-sheet warnings, counts, column trust statuses, and private records.
    let mut column_statuses: BTreeMap<(usize, usize), FormulaColumnStatus> = BTreeMap::new();
    let mut sheet_warning_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); sheets.len()];
    let mut sheet_formula_counts = vec![0_u64; sheets.len()];
    let mut sheet_discrepancy_counts = vec![0_u64; sheets.len()];
    let mut records = Vec::with_capacity(raw_formulas.len());

    for (&coord, text) in &raw_formulas {
        let sheet = &sheets[coord.sheet_idx];
        let status = cell_status
            .get(&coord)
            .copied()
            .unwrap_or(FormulaEvalStatus::BlockedEvalError);
        let warn_prefix = cell_warning.get(&coord).copied();
        let has_cache = cached_presence.get(&coord).copied().unwrap_or(false);
        let discrepancy = status == FormulaEvalStatus::RecalculatedMismatch;

        // Only data rows (below header row) affect dataset columns.
        let col_offset = (coord.row > sheet.start_row && coord.col >= sheet.start_col)
            .then_some((coord.col - sheet.start_col) as usize);
        let col_id = col_offset.map(|off| format!("c{}", off + 1));

        sheet_formula_counts[coord.sheet_idx] =
            sheet_formula_counts[coord.sheet_idx].saturating_add(1);
        if discrepancy {
            sheet_discrepancy_counts[coord.sheet_idx] =
                sheet_discrepancy_counts[coord.sheet_idx].saturating_add(1);
        }

        if let Some(off) = col_offset {
            let col_st = map_cell_to_col_status(status);
            let entry = column_statuses
                .entry((coord.sheet_idx, off))
                .or_insert(FormulaColumnStatus::None);
            *entry = merge_col_status(*entry, col_st);

            if let (Some(prefix), Some(cid)) = (warn_prefix, col_id.as_deref()) {
                sheet_warning_sets[coord.sheet_idx].insert(format!("{prefix}:{cid}"));
            }
        } else if let Some(prefix) = warn_prefix {
            sheet_warning_sets[coord.sheet_idx].insert(prefix.to_owned());
        }

        let dep_labels: Vec<String> = formula_deps
            .get(&coord)
            .into_iter()
            .flat_map(|set| set.iter())
            .map(|&d| format_node(d, &sheet_ids))
            .collect();

        records.push(FormulaCellRecord {
            sheet_id: sheet.sheet_id.clone(),
            cell_ref: coord.format_a1(),
            column_id: col_id.clone(),
            formula_text: text.clone(),
            has_cached_value: has_cache,
            dependencies: dep_labels,
            status,
            discrepancy,
            warning_code: warn_prefix.map(|p| match &col_id {
                Some(cid) => format!("{p}:{cid}"),
                None => p.to_owned(),
            }),
        });
    }

    let sheet_warnings = sheet_warning_sets
        .into_iter()
        .map(|set| set.into_iter().collect())
        .collect();

    WorkbookFormulaOutcome {
        materialized_values,
        column_statuses,
        sheet_warnings,
        sheet_formula_counts,
        sheet_discrepancy_counts,
        records,
        graph: topo.graph,
    }
}

fn to_eval_value(v: &FormulaCellValue) -> EvalValue {
    match v {
        FormulaCellValue::Empty => EvalValue::Empty,
        FormulaCellValue::Int(i) => EvalValue::Number(*i as f64),
        FormulaCellValue::Float(f) => EvalValue::Number(*f),
        FormulaCellValue::Bool(b) => EvalValue::Bool(*b),
        FormulaCellValue::String(s) => EvalValue::Text(s.clone()),
    }
}

fn from_eval_value(v: &EvalValue) -> FormulaCellValue {
    match v {
        EvalValue::Empty => FormulaCellValue::Empty,
        EvalValue::Number(n) => {
            if n.is_finite()
                && n.fract().abs() < 1e-11
                && *n >= (i64::MIN as f64)
                && *n <= (i64::MAX as f64)
            {
                #[allow(clippy::cast_possible_truncation)]
                FormulaCellValue::Int(n.round() as i64)
            } else {
                FormulaCellValue::Float(*n)
            }
        }
        EvalValue::Bool(b) => FormulaCellValue::Bool(*b),
        EvalValue::Text(s) => FormulaCellValue::String(s.clone()),
    }
}

fn values_disagree(cached: &FormulaCellValue, recalc: &FormulaCellValue) -> bool {
    match (cached, recalc) {
        (FormulaCellValue::Int(a), FormulaCellValue::Int(b)) => a != b,
        (FormulaCellValue::Int(a), FormulaCellValue::Float(b)) => ((*a as f64) - b).abs() > 1e-6,
        (FormulaCellValue::Float(a), FormulaCellValue::Int(b)) => (a - (*b as f64)).abs() > 1e-6,
        (FormulaCellValue::Float(a), FormulaCellValue::Float(b)) => (a - b).abs() > 1e-6,
        (FormulaCellValue::Bool(a), FormulaCellValue::Bool(b)) => a != b,
        (FormulaCellValue::String(a), FormulaCellValue::String(b)) => !a.eq_ignore_ascii_case(b),
        (FormulaCellValue::Empty, FormulaCellValue::Empty) => false,
        _ => true,
    }
}

const fn map_cell_to_col_status(st: FormulaEvalStatus) -> FormulaColumnStatus {
    match st {
        FormulaEvalStatus::Recalculated | FormulaEvalStatus::RecalculatedMismatch => {
            FormulaColumnStatus::Verified
        }
        FormulaEvalStatus::UnsupportedEligibleCached => FormulaColumnStatus::RequiresCacheConsent,
        FormulaEvalStatus::BlockedCycle
        | FormulaEvalStatus::BlockedHiddenDependency
        | FormulaEvalStatus::BlockedExternalReference
        | FormulaEvalStatus::BlockedForbiddenFunction
        | FormulaEvalStatus::BlockedMissingCache
        | FormulaEvalStatus::BlockedEvalError => FormulaColumnStatus::Blocked,
    }
}

/// Merge column formula statuses strictly conservatively (`Blocked > RequiresCacheConsent > Verified > None`).
const fn merge_col_status(a: FormulaColumnStatus, b: FormulaColumnStatus) -> FormulaColumnStatus {
    use FormulaColumnStatus::{Blocked, None, RequiresCacheConsent, Verified};
    match (a, b) {
        (Blocked, _) | (_, Blocked) => Blocked,
        (RequiresCacheConsent, _) | (_, RequiresCacheConsent) => RequiresCacheConsent,
        (Verified, _) | (_, Verified) => Verified,
        (None, None) => None,
    }
}
