//! Workbook formula dependency graph builder, bounded range expansion,
//! hidden-sheet reference detection, and deterministic topological sort / cycle detection.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::analytics::formula::ast::{
    CellCoord, CellRef, FormulaDependencyEdge, FormulaDependencyGraph, FormulaExpression, RangeRef,
};

pub(crate) const MAX_RANGE_CELLS: usize = 100_000;

/// Failure during static dependency extraction for one formula cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DepError {
    HiddenSheet,
    UnknownSheet,
    RangeTooLarge,
}

/// Resolve all direct cell dependencies referenced by `expr` starting from `current_sheet_idx`.
pub(crate) fn extract_dependencies(
    expr: &FormulaExpression,
    current_sheet_idx: usize,
    visible_sheet_lookup: &BTreeMap<String, usize>,
    hidden_sheet_names: &BTreeSet<String>,
    out_deps: &mut BTreeSet<CellCoord>,
) -> Result<(), DepError> {
    match expr {
        FormulaExpression::Number(_)
        | FormulaExpression::String(_)
        | FormulaExpression::Bool(_) => Ok(()),
        FormulaExpression::Cell(cell_ref) => {
            let target_sheet = resolve_sheet(
                cell_ref.sheet.as_deref(),
                current_sheet_idx,
                visible_sheet_lookup,
                hidden_sheet_names,
            )?;
            out_deps.insert(CellCoord {
                sheet_idx: target_sheet,
                row: cell_ref.row,
                col: cell_ref.col,
            });
            Ok(())
        }
        FormulaExpression::Range(range_ref) => {
            let coords = expand_range(
                range_ref,
                current_sheet_idx,
                visible_sheet_lookup,
                hidden_sheet_names,
            )?;
            for coord in coords {
                out_deps.insert(coord);
            }
            Ok(())
        }
        FormulaExpression::Unary { expr, .. } => extract_dependencies(
            expr,
            current_sheet_idx,
            visible_sheet_lookup,
            hidden_sheet_names,
            out_deps,
        ),
        FormulaExpression::Binary { left, right, .. } => {
            extract_dependencies(
                left,
                current_sheet_idx,
                visible_sheet_lookup,
                hidden_sheet_names,
                out_deps,
            )?;
            extract_dependencies(
                right,
                current_sheet_idx,
                visible_sheet_lookup,
                hidden_sheet_names,
                out_deps,
            )
        }
        FormulaExpression::Call { args, .. } => {
            for arg in args {
                extract_dependencies(
                    arg,
                    current_sheet_idx,
                    visible_sheet_lookup,
                    hidden_sheet_names,
                    out_deps,
                )?;
            }
            Ok(())
        }
    }
}

pub(crate) fn resolve_sheet(
    sheet_name: Option<&str>,
    current_sheet_idx: usize,
    visible_sheet_lookup: &BTreeMap<String, usize>,
    hidden_sheet_names: &BTreeSet<String>,
) -> Result<usize, DepError> {
    let Some(raw) = sheet_name else {
        return Ok(current_sheet_idx);
    };
    let key = raw.trim().to_ascii_lowercase();
    if hidden_sheet_names.contains(&key) {
        return Err(DepError::HiddenSheet);
    }
    visible_sheet_lookup
        .get(&key)
        .copied()
        .ok_or(DepError::UnknownSheet)
}

pub(crate) fn resolve_cell_ref(
    cell_ref: &CellRef,
    current_sheet_idx: usize,
    visible_sheet_lookup: &BTreeMap<String, usize>,
    hidden_sheet_names: &BTreeSet<String>,
) -> Result<CellCoord, DepError> {
    let sheet_idx = resolve_sheet(
        cell_ref.sheet.as_deref(),
        current_sheet_idx,
        visible_sheet_lookup,
        hidden_sheet_names,
    )?;
    Ok(CellCoord {
        sheet_idx,
        row: cell_ref.row,
        col: cell_ref.col,
    })
}

pub(crate) fn expand_range(
    range_ref: &RangeRef,
    current_sheet_idx: usize,
    visible_sheet_lookup: &BTreeMap<String, usize>,
    hidden_sheet_names: &BTreeSet<String>,
) -> Result<Vec<CellCoord>, DepError> {
    let sheet_idx = resolve_sheet(
        range_ref.sheet.as_deref(),
        current_sheet_idx,
        visible_sheet_lookup,
        hidden_sheet_names,
    )?;
    let r_lo = range_ref.start.row.min(range_ref.end.row);
    let r_hi = range_ref.start.row.max(range_ref.end.row);
    let c_lo = range_ref.start.col.min(range_ref.end.col);
    let c_hi = range_ref.start.col.max(range_ref.end.col);

    let rows = usize::try_from(r_hi - r_lo)
        .unwrap_or(usize::MAX)
        .saturating_add(1);
    let cols = usize::try_from(c_hi - c_lo)
        .unwrap_or(usize::MAX)
        .saturating_add(1);
    if rows.saturating_mul(cols) > MAX_RANGE_CELLS {
        return Err(DepError::RangeTooLarge);
    }

    let mut out = Vec::with_capacity(rows * cols);
    for r in r_lo..=r_hi {
        for c in c_lo..=c_hi {
            out.push(CellCoord {
                sheet_idx,
                row: r,
                col: c,
            });
        }
    }
    Ok(out)
}

/// Topological sort output separating acyclic evaluation order from cyclic formula cells.
#[derive(Debug, Clone)]
pub(crate) struct TopoOrder {
    /// Formula cells in safe dependency-first evaluation order.
    pub order: Vec<CellCoord>,
    /// Formula cells participating in or transitively depending on any cycle.
    pub cyclic_cells: BTreeSet<CellCoord>,
    /// Serializable graph summary for provenance & diagnostics.
    pub graph: FormulaDependencyGraph,
}

/// Compute a deterministic Kahn's topological order over all formula cells and identify cycles.
pub(crate) fn sort_formula_graph(
    formula_deps: &BTreeMap<CellCoord, BTreeSet<CellCoord>>,
    sheet_ids: &[String],
) -> TopoOrder {
    let formula_set: BTreeSet<CellCoord> = formula_deps.keys().copied().collect();
    let mut indegree: BTreeMap<CellCoord, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<CellCoord, Vec<CellCoord>> = BTreeMap::new();

    let mut nodes = Vec::with_capacity(formula_deps.len());
    let mut edges = Vec::new();

    for (&node, deps) in formula_deps {
        nodes.push(format_node(node, sheet_ids));
        let mut count = 0usize;
        for &dep in deps {
            if formula_set.contains(&dep) {
                count += 1;
                dependents.entry(dep).or_default().push(node);
                edges.push(FormulaDependencyEdge {
                    from: format_node(node, sheet_ids),
                    to: format_node(dep, sheet_ids),
                });
            }
        }
        indegree.insert(node, count);
    }

    let mut queue: VecDeque<CellCoord> = indegree
        .iter()
        .filter_map(|(&node, &deg)| (deg == 0).then_some(node))
        .collect();

    let mut order = Vec::with_capacity(formula_deps.len());
    while let Some(curr) = queue.pop_front() {
        order.push(curr);
        if let Some(children) = dependents.get(&curr) {
            for &child in children {
                if let Some(deg) = indegree.get_mut(&child) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        queue.push_back(child);
                    }
                }
            }
        }
    }

    let visited: BTreeSet<CellCoord> = order.iter().copied().collect();
    let cyclic_cells: BTreeSet<CellCoord> = formula_set.difference(&visited).copied().collect();
    let cycles = if cyclic_cells.is_empty() {
        Vec::new()
    } else {
        vec![
            cyclic_cells
                .iter()
                .map(|&c| format_node(c, sheet_ids))
                .collect(),
        ]
    };

    TopoOrder {
        order,
        cyclic_cells,
        graph: FormulaDependencyGraph {
            nodes,
            edges,
            cycles,
        },
    }
}

pub(crate) fn format_node(coord: CellCoord, sheet_ids: &[String]) -> String {
    let sid = sheet_ids.get(coord.sheet_idx).map_or("s?", String::as_str);
    format!("{sid}!{}", coord.format_a1())
}
