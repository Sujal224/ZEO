//! Exact runtime expression and predicate evaluator for calculation graph v1.
//!
//! Operates exclusively on [`ExactValue`], [`ExactDecimal`], and [`ExactRational`]
//! with zero floating-point fallback.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use crate::analytics::calculation::dates::parse_iso_date_days;
use crate::analytics::calculation::types::{
    BinaryOp, BoundParameter, CompareOp, Expr, GraphRow, ParamValue, Predicate,
};
use crate::analytics::calculation::values::{
    ExactDecimal, ExactRational, ExactValue, NullReason, UndefinedReason, ValueError,
};

/// Evaluate an [`Expr`] against a single row and bound parameter map.
pub fn eval_expr(
    expr: &Expr,
    row: &GraphRow,
    params: &BTreeMap<String, BoundParameter>,
) -> Result<ExactValue, ValueError> {
    match expr {
        Expr::Column {
            sheet_id,
            column_id,
        } => Ok(row
            .columns
            .get(&(sheet_id.clone(), column_id.clone()))
            .cloned()
            .unwrap_or(ExactValue::Missing(NullReason::Blank))),
        Expr::Field { field_ref } => Ok(row
            .fields
            .get(&field_ref.field_id)
            .cloned()
            .unwrap_or(ExactValue::Missing(NullReason::Blank))),
        Expr::Param { id } => {
            let Some(p) = params.get(id) else {
                return Ok(ExactValue::Unavailable(format!("missing parameter '{id}'")));
            };
            param_to_exact_value(&p.value)
        }
        Expr::Binary { op, left, right } => {
            let lv = eval_expr(left, row, params)?;
            let rv = eval_expr(right, row, params)?;
            eval_binary(*op, lv, rv)
        }
        Expr::If {
            condition,
            then_expr,
            else_expr,
        } => match eval_predicate(condition, row, params)? {
            PredicateOutcome::True => eval_expr(then_expr, row, params),
            PredicateOutcome::False => eval_expr(else_expr, row, params),
            PredicateOutcome::Unknown(reason) => Ok(ExactValue::Missing(reason)),
        },
        Expr::Coalesce { primary, fallback } => {
            let p = eval_expr(primary, row, params)?;
            if matches!(p, ExactValue::Missing(_)) {
                eval_expr(fallback, row, params)
            } else {
                Ok(p)
            }
        }
    }
}

/// Three-valued exact Boolean result preserving unknown membership on missing/invalid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredicateOutcome {
    True,
    False,
    Unknown(NullReason),
}

/// Evaluate a [`Predicate`] with strict typed comparisons and three-valued null logic.
pub fn eval_predicate(
    pred: &Predicate,
    row: &GraphRow,
    params: &BTreeMap<String, BoundParameter>,
) -> Result<PredicateOutcome, ValueError> {
    match pred {
        Predicate::IsNull { expr } => match eval_expr(expr, row, params)? {
            ExactValue::Missing(_) => Ok(PredicateOutcome::True),
            _ => Ok(PredicateOutcome::False),
        },
        Predicate::IsNotNull { expr } => match eval_expr(expr, row, params)? {
            ExactValue::Missing(_) => Ok(PredicateOutcome::False),
            _ => Ok(PredicateOutcome::True),
        },
        Predicate::Compare { op, left, right } => {
            let lv = eval_expr(left, row, params)?;
            let rv = eval_expr(right, row, params)?;
            eval_compare(*op, &lv, &rv)
        }
        Predicate::In { expr, param_id } => {
            let val = eval_expr(expr, row, params)?;
            if let ExactValue::Missing(r) = val {
                return Ok(PredicateOutcome::Unknown(r));
            }
            let Some(p) = params.get(param_id) else {
                return Ok(PredicateOutcome::False);
            };
            let ParamValue::StringList(items) = &p.value else {
                return Ok(PredicateOutcome::False);
            };
            match val {
                ExactValue::Text(s) => Ok(if items.iter().any(|item| item == &s) {
                    PredicateOutcome::True
                } else {
                    PredicateOutcome::False
                }),
                _ => Ok(PredicateOutcome::False),
            }
        }
        Predicate::And { items } => {
            let mut saw_unknown = None;
            for item in items {
                match eval_predicate(item, row, params)? {
                    PredicateOutcome::False => return Ok(PredicateOutcome::False),
                    PredicateOutcome::Unknown(r) => saw_unknown = saw_unknown.or(Some(r)),
                    PredicateOutcome::True => {}
                }
            }
            Ok(saw_unknown.map_or(PredicateOutcome::True, PredicateOutcome::Unknown))
        }
        Predicate::Or { items } => {
            let mut saw_unknown = None;
            for item in items {
                match eval_predicate(item, row, params)? {
                    PredicateOutcome::True => return Ok(PredicateOutcome::True),
                    PredicateOutcome::Unknown(r) => saw_unknown = saw_unknown.or(Some(r)),
                    PredicateOutcome::False => {}
                }
            }
            Ok(saw_unknown.map_or(PredicateOutcome::False, PredicateOutcome::Unknown))
        }
        Predicate::Not { item } => match eval_predicate(item, row, params)? {
            PredicateOutcome::True => Ok(PredicateOutcome::False),
            PredicateOutcome::False => Ok(PredicateOutcome::True),
            PredicateOutcome::Unknown(r) => Ok(PredicateOutcome::Unknown(r)),
        },
    }
}

/// Convert a [`ParamValue`] to an [`ExactValue`].
pub fn param_to_exact_value(value: &ParamValue) -> Result<ExactValue, ValueError> {
    match value {
        ParamValue::String(s) => Ok(ExactValue::Text(s.clone())),
        ParamValue::Int(i) => Ok(ExactValue::Int(*i)),
        ParamValue::Decimal(s) => Ok(ExactValue::Exact(ExactDecimal::parse(s)?)),
        ParamValue::Date(s) => Ok(parse_iso_date_days(s).map_or(
            ExactValue::Missing(NullReason::InvalidDate),
            ExactValue::Date,
        )),
        ParamValue::Bool(b) => Ok(ExactValue::Bool(*b)),
        ParamValue::StringList(_) => Ok(ExactValue::Unavailable(
            "string list cannot be used as scalar expression".to_owned(),
        )),
    }
}

/// Convert a numeric [`ExactValue`] into an exact reduced [`ExactRational`].
pub fn as_exact_rational(val: &ExactValue) -> Result<Option<ExactRational>, ValueError> {
    match val {
        ExactValue::Int(i) => Ok(Some(ExactRational::from_i128(i128::from(*i)))),
        ExactValue::Exact(d) => Ok(Some(d.to_rational()?)),
        ExactValue::Ratio(r) => Ok(Some(*r)),
        _ => Ok(None),
    }
}

fn eval_binary(
    op: BinaryOp,
    left: ExactValue,
    right: ExactValue,
) -> Result<ExactValue, ValueError> {
    // Propagate missing / undefined / unavailable explicitly (never invent 0).
    for side in [&left, &right] {
        match side {
            ExactValue::Missing(r) => return Ok(ExactValue::Missing(*r)),
            ExactValue::Undefined(r) => return Ok(ExactValue::Undefined(*r)),
            ExactValue::Unavailable(msg) => return Ok(ExactValue::Unavailable(msg.clone())),
            _ => {}
        }
    }

    // Fast exact integer/decimal paths before promoting to rational.
    if let (ExactValue::Int(a), ExactValue::Int(b)) = (&left, &right) {
        return match op {
            BinaryOp::Add => Ok(ExactValue::Exact(
                ExactDecimal::from_i64(*a).checked_add(ExactDecimal::from_i64(*b))?,
            )),
            BinaryOp::Sub => Ok(ExactValue::Exact(
                ExactDecimal::from_i64(*a).checked_sub(ExactDecimal::from_i64(*b))?,
            )),
            BinaryOp::Mul => {
                if let Some(p) = a.checked_mul(*b) {
                    Ok(ExactValue::Int(p))
                } else {
                    Ok(ExactValue::Exact(
                        ExactDecimal::from_i64(*a).checked_mul(ExactDecimal::from_i64(*b))?,
                    ))
                }
            }
            BinaryOp::Div => {
                if *b == 0 {
                    Ok(ExactValue::Undefined(UndefinedReason::ZeroDenominator))
                } else {
                    Ok(ExactValue::Ratio(ExactRational::new(
                        i128::from(*a),
                        i128::from(*b),
                    )?))
                }
            }
        };
    }

    let (Some(lr), Some(rr)) = (as_exact_rational(&left)?, as_exact_rational(&right)?) else {
        return Ok(ExactValue::Undefined(UndefinedReason::DomainError));
    };

    match op {
        BinaryOp::Add => Ok(ExactValue::Ratio(lr.checked_add(rr)?)),
        BinaryOp::Sub => Ok(ExactValue::Ratio(lr.checked_sub(rr)?)),
        BinaryOp::Mul => Ok(ExactValue::Ratio(lr.checked_mul(rr)?)),
        BinaryOp::Div => {
            if rr.is_zero() {
                Ok(ExactValue::Undefined(UndefinedReason::ZeroDenominator))
            } else {
                Ok(ExactValue::Ratio(lr.checked_div(rr)?))
            }
        }
    }
}

fn eval_compare(
    op: CompareOp,
    left: &ExactValue,
    right: &ExactValue,
) -> Result<PredicateOutcome, ValueError> {
    if let ExactValue::Missing(r) = left {
        return Ok(PredicateOutcome::Unknown(*r));
    }
    if let ExactValue::Missing(r) = right {
        return Ok(PredicateOutcome::Unknown(*r));
    }
    if matches!(left, ExactValue::Undefined(_) | ExactValue::Unavailable(_))
        || matches!(right, ExactValue::Undefined(_) | ExactValue::Unavailable(_))
    {
        return Ok(PredicateOutcome::Unknown(NullReason::FormulaUnavailable));
    }

    let ord = match (left, right) {
        (ExactValue::Text(a), ExactValue::Text(b)) => a.cmp(b),
        (ExactValue::Bool(a), ExactValue::Bool(b)) => a.cmp(b),
        (ExactValue::Date(a), ExactValue::Date(b)) => a.cmp(b),
        _ => match (as_exact_rational(left)?, as_exact_rational(right)?) {
            (Some(a), Some(b)) => a.checked_cmp(b)?,
            _ => return Ok(PredicateOutcome::Unknown(NullReason::InvalidNumber)),
        },
    };

    let matched = match op {
        CompareOp::Eq => ord == Ordering::Equal,
        CompareOp::Ne => ord != Ordering::Equal,
        CompareOp::Lt => ord == Ordering::Less,
        CompareOp::Le => ord != Ordering::Greater,
        CompareOp::Gt => ord == Ordering::Greater,
        CompareOp::Ge => ord != Ordering::Less,
    };
    Ok(if matched {
        PredicateOutcome::True
    } else {
        PredicateOutcome::False
    })
}
