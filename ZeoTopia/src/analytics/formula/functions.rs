//! Safe formula evaluator covering arithmetic, powers, percentages, logical,
//! aggregation, conditional aggregation, exact lookup, math/rounding, date,
//! and financial functions (delegated to `finance::tvm`).

use std::collections::{BTreeMap, BTreeSet};

use crate::analytics::finance::{DatedCashFlow, investments, tvm};
use crate::analytics::formula::ast::{
    CellCoord, FormulaBinaryOp, FormulaExpression, FormulaUnaryOp, RangeRef,
};
use crate::analytics::formula::graph::{DepError, expand_range, resolve_cell_ref, resolve_sheet};
use crate::util::format_unix_secs;

/// Runtime value produced during safe formula evaluation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EvalValue {
    Empty,
    Number(f64),
    Bool(bool),
    Text(String),
}

/// Evaluation failure categorizing policy blocks vs unsupported-eligible functions vs errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EvalError {
    ForbiddenFunction(String),
    UnsupportedEligible(String),
    HiddenDependency,
    Eval(String),
}

impl From<DepError> for EvalError {
    fn from(value: DepError) -> Self {
        match value {
            DepError::HiddenSheet => Self::HiddenDependency,
            DepError::UnknownSheet => Self::Eval("unknown sheet reference".to_owned()),
            DepError::RangeTooLarge => Self::Eval("range exceeds cell limit".to_owned()),
        }
    }
}

/// Functions explicitly blocked by `ExcelIntelligence.md` (network, macro, VBA, indirection, links).
#[must_use]
pub(crate) fn is_forbidden_function(upper_name: &str) -> bool {
    matches!(
        upper_name,
        "WEBSERVICE"
            | "FILTERXML"
            | "RTD"
            | "HYPERLINK"
            | "CALL"
            | "REGISTER.ID"
            | "INDIRECT"
            | "OFFSET"
            | "EVALUATE"
            | "EXEC"
            | "SQL.REQUEST"
            | "STOCKHISTORY"
            | "CUBEVALUE"
            | "CUBEMEMBER"
            | "INFO"
            | "CELL"
    )
}

/// Static scan of an AST to check if any forbidden function appears anywhere (even in untaken branches).
pub(crate) fn find_forbidden_function(expr: &FormulaExpression) -> Option<String> {
    match expr {
        FormulaExpression::Call { name, args } => {
            if is_forbidden_function(name) {
                return Some(name.clone());
            }
            for arg in args {
                if let Some(found) = find_forbidden_function(arg) {
                    return Some(found);
                }
            }
            None
        }
        FormulaExpression::Unary { expr, .. } => find_forbidden_function(expr),
        FormulaExpression::Binary { left, right, .. } => {
            find_forbidden_function(left).or_else(|| find_forbidden_function(right))
        }
        _ => None,
    }
}

/// Evaluation context holding materialized cell values across all visible sheets.
pub(crate) struct EvalContext<'a> {
    pub current_sheet_idx: usize,
    pub is_1904: bool,
    pub visible_sheet_lookup: &'a BTreeMap<String, usize>,
    pub hidden_sheet_names: &'a BTreeSet<String>,
    pub grid: &'a BTreeMap<CellCoord, EvalValue>,
}

impl EvalContext<'_> {
    pub(crate) fn eval(&self, expr: &FormulaExpression) -> Result<EvalValue, EvalError> {
        match expr {
            FormulaExpression::Number(n) => {
                if n.is_finite() {
                    Ok(EvalValue::Number(*n))
                } else {
                    Err(EvalError::Eval("non-finite number".to_owned()))
                }
            }
            FormulaExpression::String(s) => Ok(EvalValue::Text(s.clone())),
            FormulaExpression::Bool(b) => Ok(EvalValue::Bool(*b)),
            FormulaExpression::Cell(cell_ref) => {
                let coord = resolve_cell_ref(
                    cell_ref,
                    self.current_sheet_idx,
                    self.visible_sheet_lookup,
                    self.hidden_sheet_names,
                )?;
                Ok(self.grid.get(&coord).cloned().unwrap_or(EvalValue::Empty))
            }
            FormulaExpression::Range(_) => Err(EvalError::Eval(
                "range expression cannot be evaluated as a scalar".to_owned(),
            )),
            FormulaExpression::Unary { op, expr } => {
                let val = self.eval(expr)?;
                let num = to_number(&val)?;
                let out = match op {
                    FormulaUnaryOp::Plus => num,
                    FormulaUnaryOp::Minus => -num,
                    FormulaUnaryOp::Percent => num / 100.0,
                };
                if out.is_finite() {
                    Ok(EvalValue::Number(out))
                } else {
                    Err(EvalError::Eval("arithmetic overflow".to_owned()))
                }
            }
            FormulaExpression::Binary { op, left, right } => {
                let lv = self.eval(left)?;
                let rv = self.eval(right)?;
                eval_binary(*op, &lv, &rv)
            }
            FormulaExpression::Call { name, args } => self.eval_call(name, args),
        }
    }

    fn eval_call(&self, name: &str, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if is_forbidden_function(name) {
            return Err(EvalError::ForbiddenFunction(name.to_owned()));
        }
        match name {
            "SUM" => {
                let vals = self.collect_numeric_args(args)?;
                Ok(EvalValue::Number(vals.iter().sum()))
            }
            "AVERAGE" => {
                let vals = self.collect_numeric_args(args)?;
                if vals.is_empty() {
                    return Err(EvalError::Eval("#DIV/0!".to_owned()));
                }
                Ok(EvalValue::Number(
                    vals.iter().sum::<f64>() / (vals.len() as f64),
                ))
            }
            "MIN" => {
                let vals = self.collect_numeric_args(args)?;
                let out = vals.into_iter().reduce(f64::min).unwrap_or(0.0);
                Ok(EvalValue::Number(out))
            }
            "MAX" => {
                let vals = self.collect_numeric_args(args)?;
                let out = vals.into_iter().reduce(f64::max).unwrap_or(0.0);
                Ok(EvalValue::Number(out))
            }
            "COUNT" => {
                let vals = self.collect_numeric_args(args)?;
                Ok(EvalValue::Number(vals.len() as f64))
            }
            "COUNTA" => {
                let mut count = 0usize;
                for arg in args {
                    for val in self.flatten_arg(arg)? {
                        if !matches!(val, EvalValue::Empty) {
                            count += 1;
                        }
                    }
                }
                Ok(EvalValue::Number(count as f64))
            }
            "IF" => {
                if !(2..=3).contains(&args.len()) {
                    return Err(EvalError::Eval("IF requires 2 or 3 arguments".to_owned()));
                }
                let cond = to_bool(&self.eval(&args[0])?)?;
                if cond {
                    self.eval(&args[1])
                } else if args.len() == 3 {
                    self.eval(&args[2])
                } else {
                    Ok(EvalValue::Bool(false))
                }
            }
            "IFERROR" => {
                if args.len() != 2 {
                    return Err(EvalError::Eval("IFERROR requires 2 arguments".to_owned()));
                }
                match self.eval(&args[0]) {
                    Ok(v) => Ok(v),
                    Err(EvalError::Eval(_)) => self.eval(&args[1]),
                    Err(policy_err) => Err(policy_err),
                }
            }
            "AND" => {
                if args.is_empty() {
                    return Err(EvalError::Eval(
                        "AND requires at least 1 argument".to_owned(),
                    ));
                }
                let mut saw_any = false;
                for arg in args {
                    for val in self.flatten_arg(arg)? {
                        if matches!(val, EvalValue::Empty) {
                            continue;
                        }
                        saw_any = true;
                        if !to_bool(&val)? {
                            return Ok(EvalValue::Bool(false));
                        }
                    }
                }
                if !saw_any {
                    return Err(EvalError::Eval("AND received no logical values".to_owned()));
                }
                Ok(EvalValue::Bool(true))
            }
            "OR" => {
                if args.is_empty() {
                    return Err(EvalError::Eval(
                        "OR requires at least 1 argument".to_owned(),
                    ));
                }
                let mut saw_any = false;
                for arg in args {
                    for val in self.flatten_arg(arg)? {
                        if matches!(val, EvalValue::Empty) {
                            continue;
                        }
                        saw_any = true;
                        if to_bool(&val)? {
                            return Ok(EvalValue::Bool(true));
                        }
                    }
                }
                if !saw_any {
                    return Err(EvalError::Eval("OR received no logical values".to_owned()));
                }
                Ok(EvalValue::Bool(false))
            }
            "NOT" => {
                if args.len() != 1 {
                    return Err(EvalError::Eval("NOT requires 1 argument".to_owned()));
                }
                Ok(EvalValue::Bool(!to_bool(&self.eval(&args[0])?)?))
            }
            "SUMIF" => self.eval_sumif(args),
            "SUMIFS" => self.eval_sumifs(args),
            "COUNTIF" => self.eval_countif(args),
            "COUNTIFS" => self.eval_countifs(args),
            "AVERAGEIF" => self.eval_averageif(args),
            "VLOOKUP" => self.eval_vlookup(args),
            "XLOOKUP" => self.eval_xlookup(args),
            "INDEX" => self.eval_index(args),
            "MATCH" => self.eval_match(args),
            "ROUND" => self.eval_round(args, RoundMode::Nearest),
            "ROUNDUP" => self.eval_round(args, RoundMode::Up),
            "ROUNDDOWN" => self.eval_round(args, RoundMode::Down),
            "ABS" => {
                if args.len() != 1 {
                    return Err(EvalError::Eval("ABS requires 1 argument".to_owned()));
                }
                Ok(EvalValue::Number(to_number(&self.eval(&args[0])?)?.abs()))
            }
            "YEAR" | "MONTH" | "DAY" => self.eval_date_part(name, args),
            "DATE" => self.eval_date_construct(args),
            "EOMONTH" => self.eval_eomonth(args),
            "NPV" => {
                if args.len() < 2 {
                    return Err(EvalError::Eval(
                        "NPV requires rate and cash flows".to_owned(),
                    ));
                }
                let rate = to_number(&self.eval(&args[0])?)?;
                let flows = self.collect_numeric_args(&args[1..])?;
                let out = tvm::npv(rate, &flows)
                    .ok_or_else(|| EvalError::Eval("NPV evaluation failed".to_owned()))?;
                Ok(EvalValue::Number(out))
            }
            "IRR" => {
                if !(1..=2).contains(&args.len()) {
                    return Err(EvalError::Eval("IRR requires 1 or 2 arguments".to_owned()));
                }
                let flows = self.collect_numeric_args(&args[0..1])?;
                let guess = if args.len() == 2 {
                    to_number(&self.eval(&args[1])?)?
                } else {
                    0.1
                };
                let out = tvm::irr(&flows, guess)
                    .ok_or_else(|| EvalError::Eval("IRR did not converge".to_owned()))?;
                Ok(EvalValue::Number(out))
            }
            "XNPV" => {
                if args.len() != 3 {
                    return Err(EvalError::Eval(
                        "XNPV requires rate, values, and dates".to_owned(),
                    ));
                }
                let rate = to_number(&self.eval(&args[0])?)?;
                let dated = self.collect_dated_cash_flows(&args[1], &args[2])?;
                let out = investments::xnpv(rate, &dated)
                    .map_err(|err| EvalError::Eval(err.to_string()))?;
                Ok(EvalValue::Number(out))
            }
            "XIRR" => {
                if !(2..=3).contains(&args.len()) {
                    return Err(EvalError::Eval(
                        "XIRR requires values, dates, and optional guess".to_owned(),
                    ));
                }
                let dated = self.collect_dated_cash_flows(&args[0], &args[1])?;
                let guess = if args.len() == 3 {
                    to_number(&self.eval(&args[2])?)?
                } else {
                    0.1
                };
                let out = investments::xirr(&dated, guess)
                    .map_err(|err| EvalError::Eval(err.to_string()))?;
                Ok(EvalValue::Number(out))
            }
            "PV" => {
                if !(3..=5).contains(&args.len()) {
                    return Err(EvalError::Eval("PV requires 3 to 5 arguments".to_owned()));
                }
                let rate = to_number(&self.eval(&args[0])?)?;
                let nper = to_number(&self.eval(&args[1])?)?;
                let pmt_v = to_number(&self.eval(&args[2])?)?;
                let fv_v = if args.len() >= 4 {
                    to_number(&self.eval(&args[3])?)?
                } else {
                    0.0
                };
                let ptype = if args.len() == 5 {
                    to_number(&self.eval(&args[4])?)?
                } else {
                    0.0
                };
                let out = tvm::pv(rate, nper, pmt_v, fv_v, ptype)
                    .ok_or_else(|| EvalError::Eval("PV evaluation failed".to_owned()))?;
                Ok(EvalValue::Number(out))
            }
            "FV" => {
                if !(3..=5).contains(&args.len()) {
                    return Err(EvalError::Eval("FV requires 3 to 5 arguments".to_owned()));
                }
                let rate = to_number(&self.eval(&args[0])?)?;
                let nper = to_number(&self.eval(&args[1])?)?;
                let pmt_v = to_number(&self.eval(&args[2])?)?;
                let pv_v = if args.len() >= 4 {
                    to_number(&self.eval(&args[3])?)?
                } else {
                    0.0
                };
                let ptype = if args.len() == 5 {
                    to_number(&self.eval(&args[4])?)?
                } else {
                    0.0
                };
                let out = tvm::fv(rate, nper, pmt_v, pv_v, ptype)
                    .ok_or_else(|| EvalError::Eval("FV evaluation failed".to_owned()))?;
                Ok(EvalValue::Number(out))
            }
            "PMT" => {
                if !(3..=5).contains(&args.len()) {
                    return Err(EvalError::Eval("PMT requires 3 to 5 arguments".to_owned()));
                }
                let rate = to_number(&self.eval(&args[0])?)?;
                let nper = to_number(&self.eval(&args[1])?)?;
                let pv_v = to_number(&self.eval(&args[2])?)?;
                let fv_v = if args.len() >= 4 {
                    to_number(&self.eval(&args[3])?)?
                } else {
                    0.0
                };
                let ptype = if args.len() == 5 {
                    to_number(&self.eval(&args[4])?)?
                } else {
                    0.0
                };
                let out = tvm::pmt(rate, nper, pv_v, fv_v, ptype)
                    .ok_or_else(|| EvalError::Eval("PMT evaluation failed".to_owned()))?;
                Ok(EvalValue::Number(out))
            }
            other => Err(EvalError::UnsupportedEligible(other.to_owned())),
        }
    }

    fn flatten_arg(&self, expr: &FormulaExpression) -> Result<Vec<EvalValue>, EvalError> {
        match expr {
            FormulaExpression::Range(range_ref) => {
                let coords = expand_range(
                    range_ref,
                    self.current_sheet_idx,
                    self.visible_sheet_lookup,
                    self.hidden_sheet_names,
                )?;
                Ok(coords
                    .into_iter()
                    .map(|c| self.grid.get(&c).cloned().unwrap_or(EvalValue::Empty))
                    .collect())
            }
            other => Ok(vec![self.eval(other)?]),
        }
    }

    fn range_matrix(
        &self,
        expr: &FormulaExpression,
    ) -> Result<(usize, usize, Vec<EvalValue>), EvalError> {
        let FormulaExpression::Range(range_ref) = expr else {
            let v = self.eval(expr)?;
            return Ok((1, 1, vec![v]));
        };
        let sheet_idx = resolve_sheet(
            range_ref.sheet.as_deref(),
            self.current_sheet_idx,
            self.visible_sheet_lookup,
            self.hidden_sheet_names,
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
        let coords = expand_range(
            range_ref,
            self.current_sheet_idx,
            self.visible_sheet_lookup,
            self.hidden_sheet_names,
        )?;
        let _ = sheet_idx;
        let vals = coords
            .into_iter()
            .map(|c| self.grid.get(&c).cloned().unwrap_or(EvalValue::Empty))
            .collect();
        Ok((rows, cols, vals))
    }

    fn collect_dated_cash_flows(
        &self,
        values_expr: &FormulaExpression,
        dates_expr: &FormulaExpression,
    ) -> Result<Vec<DatedCashFlow>, EvalError> {
        let vals = self.flatten_arg(values_expr)?;
        let dates = self.flatten_arg(dates_expr)?;
        if vals.len() != dates.len() {
            return Err(EvalError::Eval(
                "XNPV/XIRR values and dates ranges must have equal length".to_owned(),
            ));
        }
        let mut out = Vec::with_capacity(vals.len());
        for (v, d) in vals.iter().zip(dates.iter()) {
            if matches!(v, EvalValue::Empty) && matches!(d, EvalValue::Empty) {
                continue;
            }
            let amount = to_number(v)?;
            let (y, m, day) = eval_value_to_ymd(d, self.is_1904)
                .ok_or_else(|| EvalError::Eval("#VALUE! invalid date in XNPV/XIRR".to_owned()))?;
            out.push(DatedCashFlow {
                date: format!("{y:04}-{m:02}-{day:02}"),
                amount,
            });
        }
        Ok(out)
    }

    fn collect_numeric_args(&self, args: &[FormulaExpression]) -> Result<Vec<f64>, EvalError> {
        let mut out = Vec::new();
        for arg in args {
            match arg {
                FormulaExpression::Range(_) => {
                    for val in self.flatten_arg(arg)? {
                        if let EvalValue::Number(n) = val {
                            out.push(n);
                        }
                    }
                }
                other => {
                    let val = self.eval(other)?;
                    match val {
                        EvalValue::Number(n) => out.push(n),
                        EvalValue::Bool(b) => out.push(if b { 1.0 } else { 0.0 }),
                        EvalValue::Empty => {}
                        EvalValue::Text(_) => {
                            return Err(EvalError::Eval("non-numeric scalar argument".to_owned()));
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    fn eval_sumif(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if !(2..=3).contains(&args.len()) {
            return Err(EvalError::Eval(
                "SUMIF requires 2 or 3 arguments".to_owned(),
            ));
        }
        let crit_vals = self.flatten_arg(&args[0])?;
        let crit = self.eval(&args[1])?;
        let sum_vals = if args.len() == 3 {
            self.flatten_arg(&args[2])?
        } else {
            crit_vals.clone()
        };
        if crit_vals.len() != sum_vals.len() {
            return Err(EvalError::Eval(
                "SUMIF ranges must have matching size".to_owned(),
            ));
        }
        let mut total = 0.0;
        for (c, s) in crit_vals.iter().zip(sum_vals.iter()) {
            if matches_criteria(c, &crit)
                && let EvalValue::Number(n) = s
            {
                total += n;
            }
        }
        Ok(EvalValue::Number(total))
    }

    fn eval_sumifs(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if args.len() < 3 || !(args.len() - 1).is_multiple_of(2) {
            return Err(EvalError::Eval(
                "SUMIFS requires sum_range + criteria pairs".to_owned(),
            ));
        }
        let sum_vals = self.flatten_arg(&args[0])?;
        let mut pairs = Vec::new();
        let mut i = 1;
        while i < args.len() {
            let r_vals = self.flatten_arg(&args[i])?;
            if r_vals.len() != sum_vals.len() {
                return Err(EvalError::Eval("SUMIFS range size mismatch".to_owned()));
            }
            let c_val = self.eval(&args[i + 1])?;
            pairs.push((r_vals, c_val));
            i += 2;
        }
        let mut total = 0.0;
        for (idx, s) in sum_vals.iter().enumerate() {
            if pairs
                .iter()
                .all(|(rv, crit)| matches_criteria(&rv[idx], crit))
                && let EvalValue::Number(n) = s
            {
                total += n;
            }
        }
        Ok(EvalValue::Number(total))
    }

    fn eval_countif(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if args.len() != 2 {
            return Err(EvalError::Eval("COUNTIF requires 2 arguments".to_owned()));
        }
        let vals = self.flatten_arg(&args[0])?;
        let crit = self.eval(&args[1])?;
        let cnt = vals.iter().filter(|v| matches_criteria(v, &crit)).count();
        Ok(EvalValue::Number(cnt as f64))
    }

    fn eval_countifs(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if args.len() < 2 || !args.len().is_multiple_of(2) {
            return Err(EvalError::Eval(
                "COUNTIFS requires criteria pairs".to_owned(),
            ));
        }
        let mut pairs = Vec::new();
        let mut expected_len = None;
        let mut i = 0;
        while i < args.len() {
            let r_vals = self.flatten_arg(&args[i])?;
            if let Some(len) = expected_len {
                if r_vals.len() != len {
                    return Err(EvalError::Eval("COUNTIFS range size mismatch".to_owned()));
                }
            } else {
                expected_len = Some(r_vals.len());
            }
            let crit = self.eval(&args[i + 1])?;
            pairs.push((r_vals, crit));
            i += 2;
        }
        let len = expected_len.unwrap_or(0);
        let mut cnt = 0usize;
        for idx in 0..len {
            if pairs
                .iter()
                .all(|(rv, crit)| matches_criteria(&rv[idx], crit))
            {
                cnt += 1;
            }
        }
        Ok(EvalValue::Number(cnt as f64))
    }

    fn eval_averageif(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if !(2..=3).contains(&args.len()) {
            return Err(EvalError::Eval(
                "AVERAGEIF requires 2 or 3 arguments".to_owned(),
            ));
        }
        let crit_vals = self.flatten_arg(&args[0])?;
        let crit = self.eval(&args[1])?;
        let avg_vals = if args.len() == 3 {
            self.flatten_arg(&args[2])?
        } else {
            crit_vals.clone()
        };
        if crit_vals.len() != avg_vals.len() {
            return Err(EvalError::Eval("AVERAGEIF range size mismatch".to_owned()));
        }
        let mut total = 0.0;
        let mut cnt = 0usize;
        for (c, v) in crit_vals.iter().zip(avg_vals.iter()) {
            if matches_criteria(c, &crit)
                && let EvalValue::Number(n) = v
            {
                total += n;
                cnt += 1;
            }
        }
        if cnt == 0 {
            return Err(EvalError::Eval("#DIV/0!".to_owned()));
        }
        Ok(EvalValue::Number(total / (cnt as f64)))
    }

    fn eval_vlookup(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if !(3..=4).contains(&args.len()) {
            return Err(EvalError::Eval(
                "VLOOKUP requires 3 or 4 arguments".to_owned(),
            ));
        }
        // Only exact match (`range_lookup = FALSE/0`) is in the safe subset!
        let exact = if args.len() == 4 {
            !to_bool(&self.eval(&args[3])?)?
        } else {
            false
        };
        if !exact {
            return Err(EvalError::UnsupportedEligible(
                "VLOOKUP_APPROXIMATE".to_owned(),
            ));
        }
        let needle = self.eval(&args[0])?;
        let (rows, cols, table) = self.range_matrix(&args[1])?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let col_idx = to_number(&self.eval(&args[2])?)? as isize;
        if col_idx < 1 || (col_idx as usize) > cols {
            return Err(EvalError::Eval("#REF!".to_owned()));
        }
        let target_c = (col_idx as usize) - 1;
        for r in 0..rows {
            if values_equal(&table[r * cols], &needle) {
                return Ok(table[r * cols + target_c].clone());
            }
        }
        Err(EvalError::Eval("#N/A".to_owned()))
    }

    fn eval_xlookup(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if !(3..=5).contains(&args.len()) {
            return Err(EvalError::Eval(
                "XLOOKUP requires 3 to 5 arguments".to_owned(),
            ));
        }
        if args.len() == 5 {
            let mode = to_number(&self.eval(&args[4])?)?;
            if mode.abs() > 1e-12 {
                return Err(EvalError::UnsupportedEligible(
                    "XLOOKUP_NON_EXACT".to_owned(),
                ));
            }
        }
        let needle = self.eval(&args[0])?;
        let lookup = self.flatten_arg(&args[1])?;
        let ret = self.flatten_arg(&args[2])?;
        if lookup.len() != ret.len() {
            return Err(EvalError::Eval("XLOOKUP range length mismatch".to_owned()));
        }
        for (l, r) in lookup.iter().zip(ret.iter()) {
            if values_equal(l, &needle) {
                return Ok(r.clone());
            }
        }
        if args.len() >= 4 {
            self.eval(&args[3])
        } else {
            Err(EvalError::Eval("#N/A".to_owned()))
        }
    }

    fn eval_index(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if !(2..=3).contains(&args.len()) {
            return Err(EvalError::Eval(
                "INDEX requires 2 or 3 arguments".to_owned(),
            ));
        }
        let (rows, cols, table) = self.range_matrix(&args[0])?;
        #[allow(clippy::cast_possible_truncation)]
        let r_arg = to_number(&self.eval(&args[1])?)? as isize;
        let c_arg = if args.len() == 3 {
            #[allow(clippy::cast_possible_truncation)]
            {
                to_number(&self.eval(&args[2])?)? as isize
            }
        } else {
            1
        };
        if rows == 1 && args.len() == 2 && r_arg >= 1 && (r_arg as usize) <= cols {
            return Ok(table[(r_arg as usize) - 1].clone());
        }
        if r_arg < 1 || (r_arg as usize) > rows || c_arg < 1 || (c_arg as usize) > cols {
            return Err(EvalError::Eval("#REF!".to_owned()));
        }
        let r = (r_arg as usize) - 1;
        let c = (c_arg as usize) - 1;
        Ok(table[r * cols + c].clone())
    }

    fn eval_match(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if !(2..=3).contains(&args.len()) {
            return Err(EvalError::Eval(
                "MATCH requires 2 or 3 arguments".to_owned(),
            ));
        }
        let match_type = if args.len() == 3 {
            to_number(&self.eval(&args[2])?)?
        } else {
            1.0
        };
        if match_type.abs() > 1e-12 {
            return Err(EvalError::UnsupportedEligible("MATCH_NON_EXACT".to_owned()));
        }
        let needle = self.eval(&args[0])?;
        let vals = self.flatten_arg(&args[1])?;
        for (idx, v) in vals.iter().enumerate() {
            if values_equal(v, &needle) {
                return Ok(EvalValue::Number((idx + 1) as f64));
            }
        }
        Err(EvalError::Eval("#N/A".to_owned()))
    }

    fn eval_round(
        &self,
        args: &[FormulaExpression],
        mode: RoundMode,
    ) -> Result<EvalValue, EvalError> {
        if args.len() != 2 {
            return Err(EvalError::Eval(
                "ROUND function requires 2 arguments".to_owned(),
            ));
        }
        let num = to_number(&self.eval(&args[0])?)?;
        #[allow(clippy::cast_possible_truncation)]
        let digits = to_number(&self.eval(&args[1])?)?.trunc() as i32;
        if !(-12..=12).contains(&digits) {
            return Err(EvalError::Eval("ROUND digits out of range".to_owned()));
        }
        let factor = 10_f64.powi(digits);
        let scaled = num * factor;
        let rounded = match mode {
            RoundMode::Nearest => {
                // Excel rounds half away from zero.
                if scaled >= 0.0 {
                    (scaled + 0.5).floor()
                } else {
                    (scaled - 0.5).ceil()
                }
            }
            RoundMode::Up => {
                if scaled >= 0.0 {
                    scaled.ceil()
                } else {
                    scaled.floor()
                }
            }
            RoundMode::Down => scaled.trunc(),
        };
        Ok(EvalValue::Number(rounded / factor))
    }

    fn eval_date_part(
        &self,
        name: &str,
        args: &[FormulaExpression],
    ) -> Result<EvalValue, EvalError> {
        if args.len() != 1 {
            return Err(EvalError::Eval(format!("{name} requires 1 argument")));
        }
        let val = self.eval(&args[0])?;
        let (y, m, d) = eval_value_to_ymd(&val, self.is_1904)
            .ok_or_else(|| EvalError::Eval("#VALUE! invalid date".to_owned()))?;
        let out = match name {
            "YEAR" => f64::from(y),
            "MONTH" => f64::from(m),
            "DAY" => f64::from(d),
            _ => 0.0,
        };
        Ok(EvalValue::Number(out))
    }

    fn eval_date_construct(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if args.len() != 3 {
            return Err(EvalError::Eval("DATE requires 3 arguments".to_owned()));
        }
        #[allow(clippy::cast_possible_truncation)]
        let y = to_number(&self.eval(&args[0])?)?.trunc() as i32;
        #[allow(clippy::cast_possible_truncation)]
        let m = to_number(&self.eval(&args[1])?)?.trunc() as i32;
        #[allow(clippy::cast_possible_truncation)]
        let d = to_number(&self.eval(&args[2])?)?.trunc() as i32;
        if !(1900..=9999).contains(&y) {
            return Err(EvalError::Eval("DATE year out of range".to_owned()));
        }
        let total_months = y * 12 + (m - 1);
        let ny = total_months.div_euclid(12);
        let nm = u32::try_from(total_months.rem_euclid(12) + 1).unwrap_or(1);
        let base_days = days_from_civil(ny, nm, 1) + i64::from(d - 1);
        let (fy, fm, fd) = civil_from_days(base_days);
        Ok(EvalValue::Text(format!("{fy:04}-{fm:02}-{fd:02}")))
    }

    fn eval_eomonth(&self, args: &[FormulaExpression]) -> Result<EvalValue, EvalError> {
        if args.len() != 2 {
            return Err(EvalError::Eval("EOMONTH requires 2 arguments".to_owned()));
        }
        let start = self.eval(&args[0])?;
        let (y, m, _) = eval_value_to_ymd(&start, self.is_1904)
            .ok_or_else(|| EvalError::Eval("#VALUE! invalid date".to_owned()))?;
        #[allow(clippy::cast_possible_truncation)]
        let delta = to_number(&self.eval(&args[1])?)?.trunc() as i32;
        let total_months = y * 12 + (i32::try_from(m).unwrap_or(1) - 1) + delta;
        let ny = total_months.div_euclid(12);
        let nm = u32::try_from(total_months.rem_euclid(12) + 1).unwrap_or(1);
        let last_day = days_in_month(ny, nm);
        Ok(EvalValue::Text(format!("{ny:04}-{nm:02}-{last_day:02}")))
    }
}

#[derive(Clone, Copy)]
enum RoundMode {
    Nearest,
    Up,
    Down,
}

fn eval_binary(
    op: FormulaBinaryOp,
    lv: &EvalValue,
    rv: &EvalValue,
) -> Result<EvalValue, EvalError> {
    match op {
        FormulaBinaryOp::Concat => Ok(EvalValue::Text(format!("{}{}", to_text(lv), to_text(rv)))),
        FormulaBinaryOp::Add
        | FormulaBinaryOp::Sub
        | FormulaBinaryOp::Mul
        | FormulaBinaryOp::Div
        | FormulaBinaryOp::Pow => {
            let a = to_number(lv)?;
            let b = to_number(rv)?;
            let res = match op {
                FormulaBinaryOp::Add => a + b,
                FormulaBinaryOp::Sub => a - b,
                FormulaBinaryOp::Mul => a * b,
                FormulaBinaryOp::Div => {
                    if b == 0.0 {
                        return Err(EvalError::Eval("#DIV/0!".to_owned()));
                    }
                    a / b
                }
                FormulaBinaryOp::Pow => a.powf(b),
                _ => 0.0,
            };
            if res.is_finite() {
                Ok(EvalValue::Number(res))
            } else {
                Err(EvalError::Eval("#NUM!".to_owned()))
            }
        }
        FormulaBinaryOp::Eq => Ok(EvalValue::Bool(values_equal(lv, rv))),
        FormulaBinaryOp::Ne => Ok(EvalValue::Bool(!values_equal(lv, rv))),
        FormulaBinaryOp::Lt | FormulaBinaryOp::Lte | FormulaBinaryOp::Gt | FormulaBinaryOp::Gte => {
            let ord = compare_values(lv, rv)?;
            let matched = match op {
                FormulaBinaryOp::Lt => ord.is_lt(),
                FormulaBinaryOp::Lte => ord.is_le(),
                FormulaBinaryOp::Gt => ord.is_gt(),
                FormulaBinaryOp::Gte => ord.is_ge(),
                _ => false,
            };
            Ok(EvalValue::Bool(matched))
        }
    }
}

fn to_number(val: &EvalValue) -> Result<f64, EvalError> {
    match val {
        EvalValue::Empty => Ok(0.0),
        EvalValue::Number(n) => Ok(*n),
        EvalValue::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        EvalValue::Text(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| EvalError::Eval("#VALUE!".to_owned())),
    }
}

fn to_bool(val: &EvalValue) -> Result<bool, EvalError> {
    match val {
        EvalValue::Empty => Ok(false),
        EvalValue::Bool(b) => Ok(*b),
        EvalValue::Number(n) => Ok(*n != 0.0),
        EvalValue::Text(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(EvalError::Eval("#VALUE!".to_owned())),
        },
    }
}

fn to_text(val: &EvalValue) -> String {
    match val {
        EvalValue::Empty => String::new(),
        EvalValue::Number(n) => {
            if n.fract() == 0.0 && n.abs() < 1e15 {
                #[allow(clippy::cast_possible_truncation)]
                let i = *n as i64;
                i.to_string()
            } else {
                n.to_string()
            }
        }
        EvalValue::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_owned(),
        EvalValue::Text(s) => s.clone(),
    }
}

fn values_equal(a: &EvalValue, b: &EvalValue) -> bool {
    match (a, b) {
        (EvalValue::Empty, EvalValue::Empty) => true,
        (EvalValue::Number(x), EvalValue::Number(y)) => (x - y).abs() <= 1e-9,
        (EvalValue::Bool(x), EvalValue::Bool(y)) => x == y,
        (EvalValue::Text(x), EvalValue::Text(y)) => x.eq_ignore_ascii_case(y),
        (EvalValue::Empty, EvalValue::Number(y)) | (EvalValue::Number(y), EvalValue::Empty) => {
            y.abs() <= 1e-9
        }
        (EvalValue::Empty, EvalValue::Text(s)) | (EvalValue::Text(s), EvalValue::Empty) => {
            s.is_empty()
        }
        _ => false,
    }
}

fn compare_values(a: &EvalValue, b: &EvalValue) -> Result<std::cmp::Ordering, EvalError> {
    match (a, b) {
        (EvalValue::Number(x), EvalValue::Number(y)) => x
            .partial_cmp(y)
            .ok_or_else(|| EvalError::Eval("#NUM!".to_owned())),
        (EvalValue::Text(x), EvalValue::Text(y)) => {
            Ok(x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase()))
        }
        (EvalValue::Empty, EvalValue::Number(y)) => 0.0_f64
            .partial_cmp(y)
            .ok_or_else(|| EvalError::Eval("#NUM!".to_owned())),
        (EvalValue::Number(x), EvalValue::Empty) => x
            .partial_cmp(&0.0_f64)
            .ok_or_else(|| EvalError::Eval("#NUM!".to_owned())),
        (EvalValue::Bool(x), EvalValue::Bool(y)) => Ok(x.cmp(y)),
        _ => Err(EvalError::Eval("#VALUE!".to_owned())),
    }
}

fn matches_criteria(cell: &EvalValue, criteria: &EvalValue) -> bool {
    if let EvalValue::Text(raw) = criteria {
        let s = raw.trim();
        let (op, rhs_str) = if let Some(rest) = s.strip_prefix(">=") {
            (">=", rest.trim())
        } else if let Some(rest) = s.strip_prefix("<=") {
            ("<=", rest.trim())
        } else if let Some(rest) = s.strip_prefix("<>") {
            ("<>", rest.trim())
        } else if let Some(rest) = s.strip_prefix('>') {
            (">", rest.trim())
        } else if let Some(rest) = s.strip_prefix('<') {
            ("<", rest.trim())
        } else if let Some(rest) = s.strip_prefix('=') {
            ("=", rest.trim())
        } else {
            return values_equal(cell, criteria);
        };
        let rhs = if let Ok(n) = rhs_str.parse::<f64>() {
            EvalValue::Number(n)
        } else if rhs_str.is_empty() {
            EvalValue::Empty
        } else {
            EvalValue::Text(rhs_str.to_owned())
        };
        return match op {
            "=" => values_equal(cell, &rhs),
            "<>" => !values_equal(cell, &rhs),
            ">" => compare_values(cell, &rhs).is_ok_and(std::cmp::Ordering::is_gt),
            ">=" => compare_values(cell, &rhs).is_ok_and(std::cmp::Ordering::is_ge),
            "<" => compare_values(cell, &rhs).is_ok_and(std::cmp::Ordering::is_lt),
            "<=" => compare_values(cell, &rhs).is_ok_and(std::cmp::Ordering::is_le),
            _ => false,
        };
    }
    values_equal(cell, criteria)
}

fn eval_value_to_ymd(val: &EvalValue, is_1904: bool) -> Option<(i32, u32, u32)> {
    match val {
        EvalValue::Text(s) => crate::analytics::planner::parse_iso_date(s),
        EvalValue::Number(serial) if serial.is_finite() => {
            #[allow(clippy::cast_possible_truncation)]
            let whole = serial.floor() as i64;
            let offset = if is_1904 { 24_107 } else { 25_569 };
            let unix_days = whole - offset;
            let unix_secs = unix_days.max(0).saturating_mul(86_400);
            let iso = format_unix_secs(u64::try_from(unix_secs).unwrap_or(0));
            crate::analytics::planner::parse_iso_date(iso.get(..10).unwrap_or(&iso))
        }
        _ => None,
    }
}

const fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

const fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 30,
    }
}

const fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m_i = m as i64;
    let doy = (153 * (m_i + if m_i > 2 { -3 } else { 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

const fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let final_y = y + if m <= 2 { 1 } else { 0 };
    (final_y as i32, m as u32, d as u32)
}

/// Check if an expression references any range or cell without errors (unused helper placeholder avoided).
pub(crate) const fn _range_ref_marker(_r: &RangeRef) {}
