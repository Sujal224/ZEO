//! Exact selection, ranking, contribution share, top-N, and winner-comparison operators.
//!
//! All comparisons and divisions operate on unrounded [`ExactRational`] / [`ScalarKey`]
//! values so equal formatted displays never falsely tie and top-N cuts never alter denominators.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use tokio_util::sync::CancellationToken;

use crate::analytics::calculation::aggregate::ScalarKey;
use crate::analytics::calculation::expressions::as_exact_rational;
use crate::analytics::calculation::types::{
    DataShape, GraphRow, NodeTable, RankMode, SelectionMeta, SetCompareOp, SortDir,
};
use crate::analytics::calculation::values::{
    ExactRational, ExactValue, NullReason, UndefinedReason,
};
use crate::analytics::error::AnalyticsError;
use crate::analytics::limits::GraphLimits;

/// Compute exact fractional contribution share over the complete input population
/// (optionally partitioned by `partition_keys`).
pub fn execute_share(
    node_id: &str,
    input: &NodeTable,
    field_id: &str,
    out_field_id: &str,
    partition_keys: &[String],
    limits: &GraphLimits,
    cancel: &CancellationToken,
) -> Result<NodeTable, AnalyticsError> {
    let mut totals: BTreeMap<Vec<ScalarKey>, Option<ExactRational>> = BTreeMap::new();
    let mut saw_invalid = false;

    for (idx, row) in input.rows.iter().enumerate() {
        if idx % limits.poll_cancel_interval.max(1) == 0 && cancel.is_cancelled() {
            return Err(AnalyticsError::Cancelled);
        }
        let pk: Vec<ScalarKey> = partition_keys
            .iter()
            .map(|k| {
                ScalarKey::from_exact(
                    row.fields
                        .get(k)
                        .unwrap_or(&ExactValue::Missing(NullReason::Blank)),
                )
            })
            .collect();
        let entry = totals.entry(pk).or_insert(None);
        let val = row
            .fields
            .get(field_id)
            .unwrap_or(&ExactValue::Missing(NullReason::Blank));
        match as_exact_rational(val) {
            Ok(Some(r)) => {
                *entry = Some(match *entry {
                    Some(prev) => {
                        prev.checked_add(r)
                            .map_err(|e| AnalyticsError::LimitExceeded {
                                reason: format!(
                                    "overflow summing share denominator '{field_id}': {e}"
                                ),
                            })?
                    }
                    None => r,
                });
            }
            Ok(None) => {
                if !matches!(val, ExactValue::Missing(_)) {
                    saw_invalid = true;
                }
            }
            Err(e) => {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("exact error computing share denominator '{field_id}': {e}"),
                });
            }
        }
    }

    let mut out_rows = Vec::with_capacity(input.rows.len());
    for row in &input.rows {
        let mut next = row.clone();
        let pk: Vec<ScalarKey> = partition_keys
            .iter()
            .map(|k| {
                ScalarKey::from_exact(
                    row.fields
                        .get(k)
                        .unwrap_or(&ExactValue::Missing(NullReason::Blank)),
                )
            })
            .collect();
        let denom = totals.get(&pk).copied().flatten();
        let num = row
            .fields
            .get(field_id)
            .unwrap_or(&ExactValue::Missing(NullReason::Blank));

        let share_val = match (as_exact_rational(num), denom) {
            (Ok(Some(_)), Some(d)) if d.is_zero() => {
                ExactValue::Undefined(UndefinedReason::ZeroDenominator)
            }
            (Ok(Some(n)), Some(d)) if saw_invalid => ExactValue::Unavailable(format!(
                "share denominator incomplete for '{field_id}': {n:?}/{d:?}"
            )),
            (Ok(Some(n)), Some(d)) => n.checked_div(d).map_or(
                ExactValue::Undefined(UndefinedReason::DomainError),
                ExactValue::Ratio,
            ),
            (Ok(None), _) => num.clone(),
            (_, None) => ExactValue::Missing(NullReason::Blank),
            (Err(_), _) => ExactValue::Undefined(UndefinedReason::DomainError),
        };
        next.fields.insert(out_field_id.to_owned(), share_val);
        out_rows.push(next);
    }

    let mut field_order = input.field_order.clone();
    field_order.push(out_field_id.to_owned());
    let scope = if partition_keys.is_empty() {
        "all_groups".to_owned()
    } else {
        format!("partition:{}", partition_keys.join(","))
    };
    let count = out_rows.len();

    Ok(NodeTable {
        node_id: node_id.to_owned(),
        shape: input.shape.clone(),
        field_order,
        rows: out_rows,
        selection_meta: Some(SelectionMeta {
            total_rows: count,
            displayed_rows: count,
            cutoff_tied: false,
            tie_detected: false,
            denominator_scope: Some(scope),
        }),
    })
}

/// Rank rows by exact unrounded `by_field_id` with deterministic key and coordinate tie-breaking.
///
/// Competition ranking (`1, 1, 3`) is the default; dense ranking (`1, 1, 2`) is explicit.
#[allow(clippy::too_many_arguments)]
pub fn execute_rank(
    node_id: &str,
    input: &NodeTable,
    by_field_id: &str,
    direction: SortDir,
    mode: RankMode,
    out_field_id: &str,
    limits: &GraphLimits,
    cancel: &CancellationToken,
) -> Result<NodeTable, AnalyticsError> {
    let mut indexed: Vec<(usize, ScalarKey, Vec<ScalarKey>)> = Vec::with_capacity(input.rows.len());
    for (idx, row) in input.rows.iter().enumerate() {
        if idx % limits.poll_cancel_interval.max(1) == 0 && cancel.is_cancelled() {
            return Err(AnalyticsError::Cancelled);
        }
        let metric_key = ScalarKey::from_exact(
            row.fields
                .get(by_field_id)
                .unwrap_or(&ExactValue::Missing(NullReason::Blank)),
        );
        let tie_keys: Vec<ScalarKey> = input
            .field_order
            .iter()
            .filter(|f| f.as_str() != by_field_id)
            .map(|f| {
                ScalarKey::from_exact(
                    row.fields
                        .get(f)
                        .unwrap_or(&ExactValue::Missing(NullReason::Blank)),
                )
            })
            .collect();
        indexed.push((idx, metric_key, tie_keys));
    }

    indexed.sort_by(|a, b| {
        let ord = compare_nulls_last(&a.1, &b.1, direction);
        ord.then_with(|| a.2.cmp(&b.2))
            .then_with(|| input.rows[a.0].coords.cmp(&input.rows[b.0].coords))
    });

    let mut out_rows = Vec::with_capacity(indexed.len());
    let mut prev_metric: Option<&ScalarKey> = None;
    let mut current_rank: i64 = 0;
    let mut tie_detected = false;

    for (pos, (orig_idx, metric_key, _)) in indexed.iter().enumerate() {
        let mut next = input.rows[*orig_idx].clone();
        let rank_val = if matches!(metric_key, ScalarKey::Null) {
            ExactValue::Missing(NullReason::Blank)
        } else {
            let is_tie = prev_metric.is_some_and(|p| p == metric_key);
            if is_tie {
                tie_detected = true;
            } else {
                current_rank = match mode {
                    RankMode::Competition => i64::try_from(pos + 1).unwrap_or(i64::MAX),
                    RankMode::Dense => current_rank.saturating_add(1),
                };
            }
            prev_metric = Some(metric_key);
            ExactValue::Int(current_rank)
        };
        next.fields.insert(out_field_id.to_owned(), rank_val);
        out_rows.push(next);
    }

    let mut field_order = input.field_order.clone();
    field_order.push(out_field_id.to_owned());
    let count = out_rows.len();

    Ok(NodeTable {
        node_id: node_id.to_owned(),
        shape: input.shape.clone(),
        field_order,
        rows: out_rows,
        selection_meta: Some(SelectionMeta {
            total_rows: count,
            displayed_rows: count,
            cutoff_tied: false,
            tie_detected,
            denominator_scope: input
                .selection_meta
                .as_ref()
                .and_then(|m| m.denominator_scope.clone()),
        }),
    })
}

/// Limit visible rows to `limit` AFTER full-population shares/ranks are computed,
/// recording `cutoff_tied` when an exact tie straddles the cutoff boundary.
pub fn execute_top_n(
    node_id: &str,
    input: &NodeTable,
    by_field_id: &str,
    direction: SortDir,
    limit: usize,
) -> NodeTable {
    let mut indexed: Vec<(usize, ScalarKey)> = input
        .rows
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            (
                idx,
                ScalarKey::from_exact(
                    row.fields
                        .get(by_field_id)
                        .unwrap_or(&ExactValue::Missing(NullReason::Blank)),
                ),
            )
        })
        .collect();

    indexed.sort_by(|a, b| {
        compare_nulls_last(&a.1, &b.1, direction)
            .then_with(|| input.rows[a.0].coords.cmp(&input.rows[b.0].coords))
    });

    let total_rows = indexed.len();
    let take_count = limit.min(total_rows);
    let cutoff_tied = take_count > 0
        && take_count < total_rows
        && indexed[take_count - 1].1 == indexed[take_count].1
        && !matches!(indexed[take_count - 1].1, ScalarKey::Null);

    let rows: Vec<GraphRow> = indexed
        .into_iter()
        .take(take_count)
        .map(|(idx, _)| input.rows[idx].clone())
        .collect();

    NodeTable {
        node_id: node_id.to_owned(),
        shape: input.shape.clone(),
        field_order: input.field_order.clone(),
        rows,
        selection_meta: Some(SelectionMeta {
            total_rows,
            displayed_rows: take_count,
            cutoff_tied,
            tie_detected: cutoff_tied
                || input
                    .selection_meta
                    .as_ref()
                    .is_some_and(|m| m.tie_detected),
            denominator_scope: input
                .selection_meta
                .as_ref()
                .and_then(|m| m.denominator_scope.clone()),
        }),
    }
}

/// Select the complete exact winning key set (`ArgMax` or `ArgMin`), preserving all ties.
pub fn execute_extrema(
    node_id: &str,
    input: &NodeTable,
    by_field_id: &str,
    key_fields: &[String],
    pick_max: bool,
) -> NodeTable {
    let mut best_metric: Option<ScalarKey> = None;
    let mut winners: Vec<GraphRow> = Vec::new();

    for row in &input.rows {
        let mk = ScalarKey::from_exact(
            row.fields
                .get(by_field_id)
                .unwrap_or(&ExactValue::Missing(NullReason::Blank)),
        );
        if matches!(mk, ScalarKey::Null) {
            continue;
        }
        let ord = match &best_metric {
            None => Ordering::Greater,
            Some(cur) => {
                if pick_max {
                    mk.cmp(cur)
                } else {
                    cur.cmp(&mk)
                }
            }
        };
        match ord {
            Ordering::Greater => {
                best_metric = Some(mk);
                winners.clear();
                winners.push(row.clone());
            }
            Ordering::Equal => winners.push(row.clone()),
            Ordering::Less => {}
        }
    }

    winners.sort_by(|a, b| {
        let ka: Vec<ScalarKey> = key_fields
            .iter()
            .map(|k| {
                ScalarKey::from_exact(
                    a.fields
                        .get(k)
                        .unwrap_or(&ExactValue::Missing(NullReason::Blank)),
                )
            })
            .collect();
        let kb: Vec<ScalarKey> = key_fields
            .iter()
            .map(|k| {
                ScalarKey::from_exact(
                    b.fields
                        .get(k)
                        .unwrap_or(&ExactValue::Missing(NullReason::Blank)),
                )
            })
            .collect();
        ka.cmp(&kb).then_with(|| a.coords.cmp(&b.coords))
    });

    let win_count = winners.len();
    NodeTable {
        node_id: node_id.to_owned(),
        shape: DataShape::Selected {
            keys: key_fields.to_vec(),
        },
        field_order: input.field_order.clone(),
        rows: winners,
        selection_meta: Some(SelectionMeta {
            total_rows: input.rows.len(),
            displayed_rows: win_count,
            cutoff_tied: false,
            tie_detected: win_count > 1,
            denominator_scope: None,
        }),
    }
}

/// Compare two `Selected` winning key sets (`SetEqual` or `Overlap`) and emit a `Truth` table.
pub fn execute_compare(
    node_id: &str,
    left: &NodeTable,
    right: &NodeTable,
    op: SetCompareOp,
    out_field_id: &str,
) -> NodeTable {
    let left_keys = extract_key_labels(left);
    let right_keys = extract_key_labels(right);

    let overlap_count = left_keys.intersection(&right_keys).count();
    let result_bool = match op {
        SetCompareOp::SetEqual => !left_keys.is_empty() && left_keys == right_keys,
        SetCompareOp::Overlap => overlap_count > 0,
    };
    let tie_detected = left_keys.len() > 1 || right_keys.len() > 1;

    let mut coords = Vec::new();
    for r in left.rows.iter().chain(right.rows.iter()) {
        coords.extend(r.coords.iter().cloned());
    }
    coords.sort();
    coords.dedup();

    let mut fields = BTreeMap::new();
    fields.insert(out_field_id.to_owned(), ExactValue::Bool(result_bool));
    fields.insert(
        "left_keys".to_owned(),
        ExactValue::Text(left_keys.iter().cloned().collect::<Vec<_>>().join(", ")),
    );
    fields.insert(
        "right_keys".to_owned(),
        ExactValue::Text(right_keys.iter().cloned().collect::<Vec<_>>().join(", ")),
    );
    fields.insert(
        "overlap_count".to_owned(),
        ExactValue::Int(i64::try_from(overlap_count).unwrap_or(i64::MAX)),
    );
    fields.insert("tie_detected".to_owned(), ExactValue::Bool(tie_detected));

    NodeTable {
        node_id: node_id.to_owned(),
        shape: DataShape::Truth,
        field_order: vec![
            out_field_id.to_owned(),
            "left_keys".to_owned(),
            "right_keys".to_owned(),
            "overlap_count".to_owned(),
            "tie_detected".to_owned(),
        ],
        rows: vec![GraphRow {
            fields,
            columns: BTreeMap::new(),
            coords,
        }],
        selection_meta: Some(SelectionMeta {
            total_rows: 1,
            displayed_rows: 1,
            cutoff_tied: false,
            tie_detected,
            denominator_scope: None,
        }),
    }
}

fn extract_key_labels(table: &NodeTable) -> BTreeSet<String> {
    let key_cols: Vec<String> = match &table.shape {
        DataShape::Selected { keys } => keys.clone(),
        DataShape::Groups { keys } => keys.clone(),
        _ => Vec::new(),
    };
    let mut out = BTreeSet::new();
    for row in &table.rows {
        let label = key_cols
            .iter()
            .map(|k| match row.fields.get(k) {
                Some(ExactValue::Text(s)) => s.clone(),
                Some(ExactValue::Int(i)) => i.to_string(),
                Some(ExactValue::Exact(d)) => d.to_canonical_string(),
                Some(ExactValue::Ratio(r)) => r.to_fraction_string(),
                Some(ExactValue::Bool(b)) => b.to_string(),
                _ => "null".to_owned(),
            })
            .collect::<Vec<_>>()
            .join("|");
        out.insert(label);
    }
    out
}

fn compare_nulls_last(a: &ScalarKey, b: &ScalarKey, dir: SortDir) -> Ordering {
    match (matches!(a, ScalarKey::Null), matches!(b, ScalarKey::Null)) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => match dir {
            SortDir::Asc => a.cmp(b),
            SortDir::Desc => b.cmp(a),
        },
    }
}
