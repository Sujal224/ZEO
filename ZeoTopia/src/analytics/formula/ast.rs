//! Formula AST, coordinates, evaluation status, dependency graph, and private metadata records.

use serde::{Deserialize, Serialize};

/// 0-based coordinate of a cell within one visible worksheet of a workbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CellCoord {
    pub sheet_idx: usize,
    pub row: u32,
    pub col: u32,
}

impl CellCoord {
    /// Format as standard Excel A1 notation (1-based row, base-26 column).
    #[must_use]
    pub fn format_a1(self) -> String {
        format!("{}{}", col_index_to_letters(self.col), self.row + 1)
    }
}

/// Convert 0-based column index (`0` -> `A`, `25` -> `Z`, `26` -> `AA`) to Excel letters.
#[must_use]
pub fn col_index_to_letters(col: u32) -> String {
    let mut n = col.saturating_add(1);
    let mut chars = Vec::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        chars.push((b'A' + u8::try_from(rem).unwrap_or(0)) as char);
        n = (n - 1) / 26;
    }
    chars.into_iter().rev().collect()
}

/// Parse an Excel column label (`A`, `Z`, `AA`) into a 0-based column index (bounded to XFD = 16383).
#[must_use]
pub fn letters_to_col_index(raw: &str) -> Option<u32> {
    if raw.is_empty() || raw.len() > 3 || !raw.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let mut acc: u32 = 0;
    for b in raw.bytes() {
        let digit = u32::from(b.to_ascii_uppercase() - b'A') + 1;
        acc = acc.checked_mul(26)?.checked_add(digit)?;
    }
    let idx = acc.checked_sub(1)?;
    (idx <= 16_383).then_some(idx)
}

/// Single cell reference parsed from a formula (relative, absolute, or mixed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellRef {
    pub sheet: Option<String>,
    pub row: u32,
    pub col: u32,
    pub abs_row: bool,
    pub abs_col: bool,
}

/// Rectangular range reference (`A1:B10` or `'Q1 Sales'!$A$2:$C$50`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeRef {
    pub sheet: Option<String>,
    pub start: CellRef,
    pub end: CellRef,
}

/// Unary formula operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormulaUnaryOp {
    Plus,
    Minus,
    Percent,
}

/// Binary formula operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormulaBinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Concat,
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
}

/// Typed Abstract Syntax Tree for one parsed Excel formula expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FormulaExpression {
    Number(f64),
    String(String),
    Bool(bool),
    Cell(CellRef),
    Range(RangeRef),
    Unary {
        op: FormulaUnaryOp,
        expr: Box<FormulaExpression>,
    },
    Binary {
        op: FormulaBinaryOp,
        left: Box<FormulaExpression>,
        right: Box<FormulaExpression>,
    },
    Call {
        name: String,
        args: Vec<FormulaExpression>,
    },
}

/// Per-cell formula evaluation outcome tracked privately during import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormulaEvalStatus {
    /// Evaluated in the safe subset and matched cached value (or had no cache to conflict with).
    Recalculated,
    /// Evaluated in the safe subset; differed from saved cache (recalculated value materialized).
    RecalculatedMismatch,
    /// Unsupported non-forbidden function with a saved cached value; requires explicit approval.
    UnsupportedEligibleCached,
    /// Blocked due to a circular reference cycle.
    BlockedCycle,
    /// Blocked because formula references a hidden or very-hidden sheet.
    BlockedHiddenDependency,
    /// Blocked because formula references an external workbook or URL.
    BlockedExternalReference,
    /// Blocked because formula invokes a network, volatile-indirection, or macro function.
    BlockedForbiddenFunction,
    /// Blocked because an unsupported formula has no cached value.
    BlockedMissingCache,
    /// Blocked due to parse error, division by zero, invalid lookup, or range size bound.
    BlockedEvalError,
}

impl FormulaEvalStatus {
    /// True if this cell blocks any column calculation unconditionally (cannot be consented around).
    #[must_use]
    pub const fn is_blocked(self) -> bool {
        matches!(
            self,
            Self::BlockedCycle
                | Self::BlockedHiddenDependency
                | Self::BlockedExternalReference
                | Self::BlockedForbiddenFunction
                | Self::BlockedMissingCache
                | Self::BlockedEvalError
        )
    }

    /// Stable snake_case label stored in SQLite `formula_cells.eval_status`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Recalculated => "recalculated",
            Self::RecalculatedMismatch => "recalculated_mismatch",
            Self::UnsupportedEligibleCached => "unsupported_eligible_cached",
            Self::BlockedCycle => "blocked_cycle",
            Self::BlockedHiddenDependency => "blocked_hidden_dependency",
            Self::BlockedExternalReference => "blocked_external_reference",
            Self::BlockedForbiddenFunction => "blocked_forbidden_function",
            Self::BlockedMissingCache => "blocked_missing_cache",
            Self::BlockedEvalError => "blocked_eval_error",
        }
    }
}

/// Column-level formula trust status stored in `DatasetColumnSchema.formula_status`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormulaColumnStatus {
    /// Column contains only static literal values (or legacy snapshot metadata before Phase 4.5.4).
    #[default]
    None,
    /// Every formula cell in this column was safely recalculated and materialized into the snapshot.
    Verified,
    /// Column contains at least one unsupported eligible formula with saved cache; requires explicit
    /// revision + plan approval (`allow_cached_formulas = true`) before querying.
    RequiresCacheConsent,
    /// Column contains at least one blocked formula (cycle, hidden dep, external ref, forbidden fn,
    /// absent cache, or eval error); querying is unconditionally refused.
    Blocked,
}

/// Private operational record stored in SQLite `formula_cells` per imported formula cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormulaCellRecord {
    pub sheet_id: String,
    pub cell_ref: String,
    pub column_id: Option<String>,
    pub formula_text: String,
    pub has_cached_value: bool,
    pub dependencies: Vec<String>,
    pub status: FormulaEvalStatus,
    pub discrepancy: bool,
    pub warning_code: Option<String>,
}

/// Directed edge (`from` depends on `to`) in `FormulaDependencyGraph`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormulaDependencyEdge {
    pub from: String,
    pub to: String,
}

/// Workbook-level formula dependency DAG + any detected cycles.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormulaDependencyGraph {
    pub nodes: Vec<String>,
    pub edges: Vec<FormulaDependencyEdge>,
    pub cycles: Vec<Vec<String>>,
}
