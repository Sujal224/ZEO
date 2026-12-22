//! Bounded exact grouping and aggregation for calculation graph v1.
//!
//! Uses typed canonical keys so numeric values never sort lexicographically,
//! tracks exact rational sums/averages, enforces `max_groups` and `max_distinct_keys`,
//! and leaves empty `SUM`/`AVG` as `Missing(Blank)` instead of fabricating zero.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use tokio_util::sync::CancellationToken;

use crate::analytics::calculation::expressions::{
    PredicateOutcome, as_exact_rational, eval_expr, eval_predicate,
};
use crate::analytics::calculation::types::{
    AggOp, BoundParameter, DataShape, GraphRow, MeasureDef, NodeTable, SourceCoord,
};
use crate::analytics::calculation::values::{ExactRational, ExactValue, NullReason};
use crate::analytics::error::AnalyticsError;
use crate::analytics::limits::GraphLimits;

/// Typed canonical key element supporting exact numeric ordering (never string sort).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScalarKey {
    Null,
    Bool(bool),
    Int(i64),
    Rational(i128, i128),
    Date(i64),
    Text(String),
}

impl ScalarKey {
    /// Convert an [`ExactValue`] into a canonical [`ScalarKey`].
    #[must_use]
    pub fn from_exact(val: &ExactValue) -> Self {
        match val {
            ExactValue::Int(i) => Self::Int(*i),
            ExactValue::Exact(d) => match d.to_rational() {
                Ok(r) => Self::Rational(r.num(), r.den()),
                Err(_) => Self::Text(d.to_canonical_string()),
            },
            ExactValue::Ratio(r) => Self::Rational(r.num(), r.den()),
            ExactValue::Bool(b) => Self::Bool(*b),
            ExactValue::Date(d) => Self::Date(*d),
            ExactValue::Text(s) => Self::Text(s.clone()),
            ExactValue::Missing(_) | ExactValue::Undefined(_) | ExactValue::Unavailable(_) => {
                Self::Null
            }
        }
    }

    /// Convert back to an [`ExactValue`] for output tables.
    #[must_use]
    pub fn to_exact(&self) -> ExactValue {
        match self {
            Self::Null => ExactValue::Missing(NullReason::Blank),
            Self::Bool(b) => ExactValue::Bool(*b),
            Self::Int(i) => ExactValue::Int(*i),
            Self::Rational(n, d) => ExactRational::new(*n, *d).map_or(
                ExactValue::Missing(NullReason::InvalidNumber),
                ExactValue::Ratio,
            ),
            Self::Date(d) => ExactValue::Date(*d),
            Self::Text(s) => ExactValue::Text(s.clone()),
        }
    }

    fn type_rank(&self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Bool(_) => 1,
            Self::Int(_) | Self::Rational(_, _) => 2,
            Self::Date(_) => 3,
            Self::Text(_) => 4,
        }
    }
}

impl Ord for ScalarKey {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Null, Self::Null) => Ordering::Equal,
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::Int(a), Self::Int(b)) => a.cmp(b),
            (Self::Date(a), Self::Date(b)) => a.cmp(b),
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (Self::Int(a), Self::Rational(bn, bd)) => {
                let lhs = ExactRational::from_i128(i128::from(*a));
                ExactRational::new(*bn, *bd)
                    .ok()
                    .and_then(|rhs| lhs.checked_cmp(rhs).ok())
                    .unwrap_or(Ordering::Equal)
            }
            (Self::Rational(an, ad), Self::Int(b)) => {
                let rhs = ExactRational::from_i128(i128::from(*b));
                ExactRational::new(*an, *ad)
                    .ok()
                    .and_then(|lhs| lhs.checked_cmp(rhs).ok())
                    .unwrap_or(Ordering::Equal)
            }
            (Self::Rational(an, ad), Self::Rational(bn, bd)) => {
                match (ExactRational::new(*an, *ad), ExactRational::new(*bn, *bd)) {
                    (Ok(l), Ok(r)) => l.checked_cmp(r).unwrap_or(Ordering::Equal),
                    _ => (an, ad).cmp(&(bn, bd)),
                }
            }
            _ => self.type_rank().cmp(&other.type_rank()),
        }
    }
}

impl PartialOrd for ScalarKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct GroupAccum {
    key_values: Vec<ScalarKey>,
    coords: Vec<SourceCoord>,
    measures: Vec<MeasureAccum>,
}

enum MeasureAccum {
    Sum(Option<ExactRational>),
    Avg { sum: ExactRational, count: u64 },
    Min(Option<ScalarKey>),
    Max(Option<ScalarKey>),
    CountRows(u64),
    Count(u64),
    CountDistinct(BTreeSet<ScalarKey>),
}

impl MeasureAccum {
    fn new(op: AggOp) -> Self {
        match op {
            AggOp::Sum => Self::Sum(None),
            AggOp::Avg => Self::Avg {
                sum: ExactRational::ZERO,
                count: 0,
            },
            AggOp::Min => Self::Min(None),
            AggOp::Max => Self::Max(None),
            AggOp::CountRows => Self::CountRows(0),
            AggOp::Count => Self::Count(0),
            AggOp::CountDistinct => Self::CountDistinct(BTreeSet::new()),
        }
    }

    fn finalize(self) -> ExactValue {
        match self {
            Self::Sum(Some(r)) => ExactValue::Ratio(r),
            Self::Sum(None) => ExactValue::Missing(NullReason::Blank),
            Self::Avg { sum, count } => {
                if count == 0 {
                    ExactValue::Missing(NullReason::Blank)
                } else {
                    sum.checked_div(ExactRational::from_i128(i128::from(count)))
                        .map_or(
                            ExactValue::Missing(NullReason::InvalidNumber),
                            ExactValue::Ratio,
                        )
                }
            }
            Self::Min(Some(k)) | Self::Max(Some(k)) => k.to_exact(),
            Self::Min(None) | Self::Max(None) => ExactValue::Missing(NullReason::Blank),
            Self::CountRows(c) | Self::Count(c) => {
                ExactValue::Int(i64::try_from(c).unwrap_or(i64::MAX))
            }
            Self::CountDistinct(set) => {
                ExactValue::Int(i64::try_from(set.len()).unwrap_or(i64::MAX))
            }
        }
    }
}

/// Group input rows by typed `keys` and compute exact `measures` under strict budgets.
pub fn execute_group(
    node_id: &str,
    input_rows: &[GraphRow],
    keys: &[String],
    measures: &[MeasureDef],
    params: &BTreeMap<String, BoundParameter>,
    limits: &GraphLimits,
    cancel: &CancellationToken,
) -> Result<NodeTable, AnalyticsError> {
    let mut groups: BTreeMap<Vec<ScalarKey>, GroupAccum> = BTreeMap::new();
    let mut total_distinct_entries: usize = 0;

    for (idx, row) in input_rows.iter().enumerate() {
        if idx % limits.poll_cancel_interval.max(1) == 0 && cancel.is_cancelled() {
            return Err(AnalyticsError::Cancelled);
        }

        let key_tuple: Vec<ScalarKey> = keys
            .iter()
            .map(|k| ScalarKey::from_exact(&lookup_key_value(row, k)))
            .collect();

        if !groups.contains_key(&key_tuple) {
            if groups.len() >= limits.max_groups {
                return Err(AnalyticsError::LimitExceeded {
                    reason: format!(
                        "Group node '{node_id}' exceeded max_groups ({})",
                        limits.max_groups
                    ),
                });
            }
            groups.insert(
                key_tuple.clone(),
                GroupAccum {
                    key_values: key_tuple.clone(),
                    coords: Vec::new(),
                    measures: measures.iter().map(|m| MeasureAccum::new(m.op)).collect(),
                },
            );
        }

        let Some(acc) = groups.get_mut(&key_tuple) else {
            return Err(AnalyticsError::ExecutionFailed {
                reason: "missing group accumulator".to_owned(),
            });
        };
        for c in &row.coords {
            acc.coords.push(c.clone());
        }

        for (m_def, m_acc) in measures.iter().zip(acc.measures.iter_mut()) {
            if let Some(pred) = &m_def.filter {
                match eval_predicate(pred, row, params).map_err(|_| {
                    AnalyticsError::InvalidPlan {
                        reason: format!(
                            "exact arithmetic error in filter for measure '{}'",
                            m_def.field_id
                        ),
                    }
                })? {
                    PredicateOutcome::True => {}
                    PredicateOutcome::False | PredicateOutcome::Unknown(_) => continue,
                }
            }

            match m_acc {
                MeasureAccum::CountRows(c) => *c = c.saturating_add(1),
                MeasureAccum::Count(c) => {
                    if let Some(expr) = &m_def.expr {
                        let v = eval_expr(expr, row, params).map_err(|e| {
                            AnalyticsError::InvalidPlan {
                                reason: format!("exact error in measure '{}': {e}", m_def.field_id),
                            }
                        })?;
                        if !matches!(v, ExactValue::Missing(_)) {
                            *c = c.saturating_add(1);
                        }
                    }
                }
                MeasureAccum::CountDistinct(set) => {
                    if let Some(expr) = &m_def.expr {
                        let v = eval_expr(expr, row, params).map_err(|e| {
                            AnalyticsError::InvalidPlan {
                                reason: format!("exact error in measure '{}': {e}", m_def.field_id),
                            }
                        })?;
                        if !matches!(v, ExactValue::Missing(_)) {
                            let sk = ScalarKey::from_exact(&v);
                            if set.insert(sk) {
                                total_distinct_entries = total_distinct_entries.saturating_add(1);
                                if total_distinct_entries > limits.max_distinct_keys {
                                    return Err(AnalyticsError::LimitExceeded {
                                        reason: format!(
                                            "Group node '{node_id}' exceeded max_distinct_keys ({})",
                                            limits.max_distinct_keys
                                        ),
                                    });
                                }
                            }
                        }
                    }
                }
                MeasureAccum::Sum(slot) => {
                    if let Some(expr) = &m_def.expr {
                        let v = eval_expr(expr, row, params).map_err(|e| {
                            AnalyticsError::InvalidPlan {
                                reason: format!("exact error in measure '{}': {e}", m_def.field_id),
                            }
                        })?;
                        if let Some(r) =
                            as_exact_rational(&v).map_err(|e| AnalyticsError::InvalidPlan {
                                reason: format!("exact error in measure '{}': {e}", m_def.field_id),
                            })?
                        {
                            *slot = Some(match *slot {
                                Some(prev) => prev.checked_add(r).map_err(|e| {
                                    AnalyticsError::LimitExceeded {
                                        reason: format!(
                                            "overflow summing '{}': {e}",
                                            m_def.field_id
                                        ),
                                    }
                                })?,
                                None => r,
                            });
                        }
                    }
                }
                MeasureAccum::Avg { sum, count } => {
                    if let Some(expr) = &m_def.expr {
                        let v = eval_expr(expr, row, params).map_err(|e| {
                            AnalyticsError::InvalidPlan {
                                reason: format!("exact error in measure '{}': {e}", m_def.field_id),
                            }
                        })?;
                        if let Some(r) =
                            as_exact_rational(&v).map_err(|e| AnalyticsError::InvalidPlan {
                                reason: format!("exact error in measure '{}': {e}", m_def.field_id),
                            })?
                        {
                            *sum =
                                sum.checked_add(r)
                                    .map_err(|e| AnalyticsError::LimitExceeded {
                                        reason: format!(
                                            "overflow averaging '{}': {e}",
                                            m_def.field_id
                                        ),
                                    })?;
                            *count = count.saturating_add(1);
                        }
                    }
                }
                MeasureAccum::Min(slot) => {
                    if let Some(expr) = &m_def.expr {
                        let v = eval_expr(expr, row, params).map_err(|e| {
                            AnalyticsError::InvalidPlan {
                                reason: format!("exact error in measure '{}': {e}", m_def.field_id),
                            }
                        })?;
                        if !matches!(v, ExactValue::Missing(_)) {
                            let sk = ScalarKey::from_exact(&v);
                            if slot.as_ref().is_none_or(|prev| sk < *prev) {
                                *slot = Some(sk);
                            }
                        }
                    }
                }
                MeasureAccum::Max(slot) => {
                    if let Some(expr) = &m_def.expr {
                        let v = eval_expr(expr, row, params).map_err(|e| {
                            AnalyticsError::InvalidPlan {
                                reason: format!("exact error in measure '{}': {e}", m_def.field_id),
                            }
                        })?;
                        if !matches!(v, ExactValue::Missing(_)) {
                            let sk = ScalarKey::from_exact(&v);
                            if slot.as_ref().is_none_or(|prev| sk > *prev) {
                                *slot = Some(sk);
                            }
                        }
                    }
                }
            }
        }
    }

    // Ensure global zero-key aggregation emits one row even on empty input.
    if keys.is_empty() && groups.is_empty() {
        groups.insert(
            Vec::new(),
            GroupAccum {
                key_values: Vec::new(),
                coords: Vec::new(),
                measures: measures.iter().map(|m| MeasureAccum::new(m.op)).collect(),
            },
        );
    }

    let mut field_order: Vec<String> = keys.to_vec();
    for m in measures {
        field_order.push(m.field_id.clone());
    }

    let mut out_rows = Vec::with_capacity(groups.len());
    for (_, mut acc) in groups {
        acc.coords.sort();
        acc.coords.dedup();
        let mut fields = BTreeMap::new();
        for (k, kv) in keys.iter().zip(acc.key_values) {
            fields.insert(k.clone(), kv.to_exact());
        }
        for (m_def, m_acc) in measures.iter().zip(acc.measures) {
            fields.insert(m_def.field_id.clone(), m_acc.finalize());
        }
        out_rows.push(GraphRow {
            fields,
            columns: BTreeMap::new(),
            coords: acc.coords,
        });
    }

    Ok(NodeTable {
        node_id: node_id.to_owned(),
        shape: DataShape::Groups {
            keys: keys.to_vec(),
        },
        field_order,
        rows: out_rows,
        selection_meta: None,
    })
}

fn lookup_key_value(row: &GraphRow, key: &str) -> ExactValue {
    if let Some(v) = row.fields.get(key) {
        return v.clone();
    }
    if let Some((sid, cid)) = key.split_once('.')
        && let Some(v) = row.columns.get(&(sid.to_owned(), cid.to_owned()))
    {
        return v.clone();
    }
    ExactValue::Missing(NullReason::Blank)
}
