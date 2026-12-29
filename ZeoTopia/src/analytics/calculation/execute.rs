//! Bounded read-only executor for validated calculation graphs (`Astra.md` §5).
//!
//! Streams required columns directly from the sealed SQLite snapshot inside a locked-down
//! read-only connection (with `query_only = ON`, authorizer, and progress handler),
//! merges lossless `_zeo_exact_tokens` sidecar values, and evaluates nodes in exact Rust.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::analytics::calculation::aggregate::{ScalarKey, execute_group};
use crate::analytics::calculation::dates::parse_iso_date_days;
use crate::analytics::calculation::expressions::{PredicateOutcome, eval_expr, eval_predicate};
use crate::analytics::calculation::select::{
    execute_compare, execute_extrema, execute_rank, execute_share, execute_top_n,
};
use crate::analytics::calculation::types::{
    DataShape, GRAPH_ENGINE_VERSION, GraphExecutionResult, GraphJoinType, GraphNodeOp, GraphRow,
    JoinStats, MissingLookupPolicy, NodeTable, SourceCoord, ValidatedGraph,
};
use crate::analytics::calculation::values::{
    ExactDecimal, ExactValue, NullReason, PrecisionStatus,
};
use crate::analytics::error::AnalyticsError;
use crate::analytics::types::{ColumnType, DatasetSheetSchema};
use crate::analytics::workbook::snapshot::EXACT_TOKENS_TABLE;

struct TempGraphSnapshot {
    path: PathBuf,
}

impl TempGraphSnapshot {
    async fn create(bytes: &[u8]) -> Result<Self, AnalyticsError> {
        let path =
            std::env::temp_dir().join(format!("zeo-graph-snap-{}.db", Uuid::new_v4().simple()));
        tokio::fs::write(&path, bytes)
            .await
            .map_err(|_| AnalyticsError::ExecutionFailed {
                reason: "failed to materialize snapshot for graph execution".to_owned(),
            })?;
        Ok(Self { path })
    }
}

impl Drop for TempGraphSnapshot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(format!("{}-wal", self.path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", self.path.display()));
    }
}

/// Execute a sealed [`ValidatedGraph`] read-only against a snapshot byte buffer.
///
/// Only a graph produced by [`super::validate::validate_graph`] can reach this function,
/// guaranteeing invalid graphs never open or scan SQLite.
pub async fn execute_graph(
    snapshot_bytes: &[u8],
    graph: &ValidatedGraph,
    cancel: CancellationToken,
) -> Result<GraphExecutionResult, AnalyticsError> {
    if cancel.is_cancelled() {
        return Err(AnalyticsError::Cancelled);
    }

    let temp = TempGraphSnapshot::create(snapshot_bytes).await?;
    let path = temp.path.clone();
    let graph_owned = graph.clone();

    let result =
        tokio::task::spawn_blocking(move || run_graph_blocking(&path, &graph_owned, cancel))
            .await
            .map_err(|_| AnalyticsError::ExecutionFailed {
                reason: "calculation graph execution task panicked".to_owned(),
            })?;

    drop(temp);
    result
}

fn run_graph_blocking(
    snapshot_path: &std::path::Path,
    graph: &ValidatedGraph,
    cancel: CancellationToken,
) -> Result<GraphExecutionResult, AnalyticsError> {
    let deadline = Instant::now() + Duration::from_millis(graph.limits.execution_timeout_ms);
    let node_by_id: HashMap<&str, _> = graph
        .proposal
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n))
        .collect();
    let sheet_by_id: HashMap<&str, &DatasetSheetSchema> = graph
        .scope
        .sheets
        .iter()
        .map(|s| (s.sheet_id.as_str(), s))
        .collect();

    let mut tables: BTreeMap<String, NodeTable> = BTreeMap::new();
    let mut join_stats: Vec<JoinStats> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut total_row_visits: usize = 0;

    for node_id in &graph.topo_order {
        if cancel.is_cancelled() {
            return Err(AnalyticsError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(AnalyticsError::DeadlineExceeded);
        }

        let Some(node) = node_by_id.get(node_id.as_str()) else {
            return Err(AnalyticsError::ExecutionFailed {
                reason: format!("missing validated node '{node_id}'"),
            });
        };

        let table = match &node.op {
            GraphNodeOp::Source { sheet_id, columns } => {
                let sheet = sheet_by_id.get(sheet_id.as_str()).ok_or_else(|| {
                    AnalyticsError::InvalidPlan {
                        reason: format!("unauthorized sheet '{sheet_id}'"),
                    }
                })?;
                let rows = stream_source_sheet(
                    snapshot_path,
                    sheet,
                    columns,
                    deadline,
                    &cancel,
                    graph.limits.max_joined_rows_per_stage,
                )?;
                track_visits(
                    &mut total_row_visits,
                    rows.len(),
                    graph.limits.max_total_row_visits,
                )?;
                let field_order: Vec<String> =
                    columns.iter().map(|c| format!("{sheet_id}.{c}")).collect();
                NodeTable {
                    node_id: node.id.clone(),
                    shape: DataShape::Rows,
                    field_order,
                    rows,
                    selection_meta: None,
                }
            }
            GraphNodeOp::Filter { predicate } => {
                let inp =
                    tables
                        .get(&node.inputs[0])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: format!("missing input table for filter '{}'", node.id),
                        })?;
                let mut kept = Vec::new();
                for (idx, row) in inp.rows.iter().enumerate() {
                    check_loop_bounds(idx, graph.limits.poll_cancel_interval, deadline, &cancel)?;
                    match eval_predicate(predicate, row, &graph.parameters).map_err(|e| {
                        AnalyticsError::InvalidPlan {
                            reason: format!("exact error in filter '{}': {e}", node.id),
                        }
                    })? {
                        PredicateOutcome::True => kept.push(row.clone()),
                        PredicateOutcome::False | PredicateOutcome::Unknown(_) => {}
                    }
                }
                track_visits(
                    &mut total_row_visits,
                    kept.len(),
                    graph.limits.max_total_row_visits,
                )?;
                NodeTable {
                    node_id: node.id.clone(),
                    shape: inp.shape.clone(),
                    field_order: inp.field_order.clone(),
                    rows: kept,
                    selection_meta: None,
                }
            }
            GraphNodeOp::Join {
                join_type,
                relationship_id,
                missing_lookup,
            } => {
                let binding = graph
                    .scope
                    .confirmed_joins
                    .get(relationship_id)
                    .ok_or_else(|| AnalyticsError::InvalidPlan {
                        reason: format!("unconfirmed relationship '{relationship_id}'"),
                    })?;
                let left =
                    tables
                        .get(&node.inputs[0])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: "missing left join table".to_owned(),
                        })?;
                let right =
                    tables
                        .get(&node.inputs[1])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: "missing right join table".to_owned(),
                        })?;

                // Build unique lookup hash map on right side — rejects 1:N / M:N fan-out!
                let mut right_index: BTreeMap<Vec<ScalarKey>, &GraphRow> = BTreeMap::new();
                let mut saw_null_right_key = false;
                for (idx, rrow) in right.rows.iter().enumerate() {
                    check_loop_bounds(idx, graph.limits.poll_cancel_interval, deadline, &cancel)?;
                    let rkey = join_key_tuple(rrow, &binding.right_sheet_id, &binding.right_keys);
                    if rkey.iter().any(|k| matches!(k, ScalarKey::Null)) {
                        saw_null_right_key = true;
                        continue;
                    }
                    if right_index.insert(rkey, rrow).is_some() {
                        return Err(AnalyticsError::InvalidPlan {
                            reason: format!(
                                "join fan-out blocked: duplicate right key in relationship '{relationship_id}'"
                            ),
                        });
                    }
                }
                if saw_null_right_key {
                    warnings.push(format!("JOIN_NULL_RIGHT_KEY:{relationship_id}"));
                }

                let mut joined_rows = Vec::with_capacity(left.rows.len());
                let mut matched_rows = 0usize;
                let mut unmatched_left_rows = 0usize;

                for (idx, lrow) in left.rows.iter().enumerate() {
                    check_loop_bounds(idx, graph.limits.poll_cancel_interval, deadline, &cancel)?;
                    let lkey = join_key_tuple(lrow, &binding.left_sheet_id, &binding.left_keys);
                    let lookup = if lkey.iter().any(|k| matches!(k, ScalarKey::Null)) {
                        None
                    } else {
                        right_index.get(&lkey).copied()
                    };

                    match (lookup, join_type) {
                        (Some(rrow), _) => {
                            matched_rows += 1;
                            let mut merged_cols = lrow.columns.clone();
                            let mut merged_fields = lrow.fields.clone();
                            let mut merged_coords = lrow.coords.clone();
                            for (k, v) in &rrow.columns {
                                merged_cols.insert(k.clone(), v.clone());
                            }
                            for (k, v) in &rrow.fields {
                                merged_fields.insert(k.clone(), v.clone());
                            }
                            merged_coords.extend(rrow.coords.iter().cloned());
                            merged_coords.sort();
                            merged_coords.dedup();
                            joined_rows.push(GraphRow {
                                fields: merged_fields,
                                columns: merged_cols,
                                coords: merged_coords,
                            });
                        }
                        (None, GraphJoinType::Left) => {
                            unmatched_left_rows += 1;
                            if *missing_lookup == MissingLookupPolicy::RequireCompleteLookup {
                                return Err(AnalyticsError::InvalidPlan {
                                    reason: format!(
                                        "incomplete join lookup in '{relationship_id}': unmatched left row"
                                    ),
                                });
                            }
                            let mut merged_cols = lrow.columns.clone();
                            let mut merged_fields = lrow.fields.clone();
                            for f in &right.field_order {
                                merged_fields
                                    .entry(f.clone())
                                    .or_insert(ExactValue::Missing(NullReason::MissingLookup));
                                if let Some((sid, cid)) = f.split_once('.') {
                                    merged_cols
                                        .entry((sid.to_owned(), cid.to_owned()))
                                        .or_insert(ExactValue::Missing(NullReason::MissingLookup));
                                }
                            }
                            joined_rows.push(GraphRow {
                                fields: merged_fields,
                                columns: merged_cols,
                                coords: lrow.coords.clone(),
                            });
                        }
                        (None, GraphJoinType::Inner) => {
                            unmatched_left_rows += 1;
                            if *missing_lookup == MissingLookupPolicy::RequireCompleteLookup {
                                return Err(AnalyticsError::InvalidPlan {
                                    reason: format!(
                                        "incomplete inner join lookup in '{relationship_id}': unmatched left row"
                                    ),
                                });
                            }
                        }
                    }

                    if joined_rows.len() > graph.limits.max_joined_rows_per_stage {
                        return Err(AnalyticsError::LimitExceeded {
                            reason: format!(
                                "Join node '{}' exceeded max_joined_rows_per_stage ({})",
                                node.id, graph.limits.max_joined_rows_per_stage
                            ),
                        });
                    }
                }

                track_visits(
                    &mut total_row_visits,
                    joined_rows.len(),
                    graph.limits.max_total_row_visits,
                )?;
                join_stats.push(JoinStats {
                    node_id: node.id.clone(),
                    relationship_id: relationship_id.clone(),
                    left_rows: left.rows.len(),
                    matched_rows,
                    unmatched_left_rows,
                });

                let mut field_order = left.field_order.clone();
                for f in &right.field_order {
                    if !field_order.contains(f) {
                        field_order.push(f.clone());
                    }
                }
                NodeTable {
                    node_id: node.id.clone(),
                    shape: DataShape::Rows,
                    field_order,
                    rows: joined_rows,
                    selection_meta: None,
                }
            }
            GraphNodeOp::Map { fields } | GraphNodeOp::Derive { fields } => {
                let inp =
                    tables
                        .get(&node.inputs[0])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: format!("missing input table for computed node '{}'", node.id),
                        })?;
                let mut out_rows = Vec::with_capacity(inp.rows.len());
                for (idx, row) in inp.rows.iter().enumerate() {
                    check_loop_bounds(idx, graph.limits.poll_cancel_interval, deadline, &cancel)?;
                    let mut next = row.clone();
                    for def in fields {
                        let val = eval_expr(&def.expr, &next, &graph.parameters).map_err(|e| {
                            AnalyticsError::InvalidPlan {
                                reason: format!("exact error computing '{}': {e}", def.field_id),
                            }
                        })?;
                        next.fields.insert(def.field_id.clone(), val);
                    }
                    out_rows.push(next);
                }
                track_visits(
                    &mut total_row_visits,
                    out_rows.len(),
                    graph.limits.max_total_row_visits,
                )?;
                let mut field_order = inp.field_order.clone();
                for def in fields {
                    field_order.push(def.field_id.clone());
                }
                NodeTable {
                    node_id: node.id.clone(),
                    shape: inp.shape.clone(),
                    field_order,
                    rows: out_rows,
                    selection_meta: inp.selection_meta.clone(),
                }
            }
            GraphNodeOp::Group { keys, measures } => {
                let inp =
                    tables
                        .get(&node.inputs[0])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: format!("missing input table for group '{}'", node.id),
                        })?;
                let table = execute_group(
                    &node.id,
                    &inp.rows,
                    keys,
                    measures,
                    &graph.parameters,
                    &graph.limits,
                    &cancel,
                )?;
                track_visits(
                    &mut total_row_visits,
                    table.rows.len(),
                    graph.limits.max_total_row_visits,
                )?;
                table
            }
            GraphNodeOp::Share {
                field_id,
                out_field_id,
                partition_keys,
            } => {
                let inp =
                    tables
                        .get(&node.inputs[0])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: format!("missing input table for share '{}'", node.id),
                        })?;
                let table = execute_share(
                    &node.id,
                    inp,
                    field_id,
                    out_field_id,
                    partition_keys,
                    &graph.limits,
                    &cancel,
                )?;
                track_visits(
                    &mut total_row_visits,
                    table.rows.len(),
                    graph.limits.max_total_row_visits,
                )?;
                table
            }
            GraphNodeOp::Rank {
                by_field_id,
                direction,
                mode,
                out_field_id,
            } => {
                let inp =
                    tables
                        .get(&node.inputs[0])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: format!("missing input table for rank '{}'", node.id),
                        })?;
                let table = execute_rank(
                    &node.id,
                    inp,
                    by_field_id,
                    *direction,
                    *mode,
                    out_field_id,
                    &graph.limits,
                    &cancel,
                )?;
                track_visits(
                    &mut total_row_visits,
                    table.rows.len(),
                    graph.limits.max_total_row_visits,
                )?;
                table
            }
            GraphNodeOp::TopN {
                by_field_id,
                direction,
                limit,
            } => {
                let inp =
                    tables
                        .get(&node.inputs[0])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: format!("missing input table for top_n '{}'", node.id),
                        })?;
                let table = execute_top_n(&node.id, inp, by_field_id, *direction, *limit);
                track_visits(
                    &mut total_row_visits,
                    table.rows.len(),
                    graph.limits.max_total_row_visits,
                )?;
                table
            }
            GraphNodeOp::ArgMax {
                by_field_id,
                key_fields,
            } => {
                let inp =
                    tables
                        .get(&node.inputs[0])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: format!("missing input table for argmax '{}'", node.id),
                        })?;
                execute_extrema(&node.id, inp, by_field_id, key_fields, true)
            }
            GraphNodeOp::ArgMin {
                by_field_id,
                key_fields,
            } => {
                let inp =
                    tables
                        .get(&node.inputs[0])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: format!("missing input table for argmin '{}'", node.id),
                        })?;
                execute_extrema(&node.id, inp, by_field_id, key_fields, false)
            }
            GraphNodeOp::Compare {
                compare_op,
                out_field_id,
            } => {
                let left =
                    tables
                        .get(&node.inputs[0])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: format!("missing left input for compare '{}'", node.id),
                        })?;
                let right =
                    tables
                        .get(&node.inputs[1])
                        .ok_or_else(|| AnalyticsError::ExecutionFailed {
                            reason: format!("missing right input for compare '{}'", node.id),
                        })?;
                execute_compare(&node.id, left, right, *compare_op, out_field_id)
            }
        };

        tables.insert(node.id.clone(), table);
    }

    Ok(GraphExecutionResult {
        graph_hash: graph.graph_hash.clone(),
        engine_version: GRAPH_ENGINE_VERSION.to_owned(),
        dataset_id: graph.scope.dataset_id.clone(),
        revision: graph.scope.revision,
        snapshot_digest: graph.scope.snapshot_digest.clone(),
        tables,
        join_stats,
        total_row_visits,
        warnings,
    })
}

fn stream_source_sheet(
    snapshot_path: &std::path::Path,
    sheet: &DatasetSheetSchema,
    columns: &[String],
    deadline: Instant,
    cancel: &CancellationToken,
    max_rows: usize,
) -> Result<Vec<GraphRow>, AnalyticsError> {
    let mut conn = Connection::open_with_flags(
        snapshot_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "failed to open sealed snapshot read-only".to_owned(),
    })?;

    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER, false);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false);
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to enforce read-only pragmas".to_owned(),
        })?;
    let _ = conn.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_ATTACHED, 0);
    let _ = conn.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_FUNCTION_ARG, 8);
    let _ = conn.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH, 1_048_576);

    // Deny-by-default authorizer scoped strictly to this sheet's requested columns + sidecar.
    let sheet_id_owned = sheet.sheet_id.clone();
    let allowed_cols: Vec<String> = columns.to_vec();
    conn.authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Select => Authorization::Allow,
        AuthAction::Read {
            table_name,
            column_name,
        } => {
            let allowed_sheet_col = table_name == sheet_id_owned
                && (column_name.is_empty()
                    || column_name == "_row_num"
                    || allowed_cols.iter().any(|c| c == column_name));
            let allowed_meta = table_name == EXACT_TOKENS_TABLE
                || table_name == "sqlite_master"
                || table_name == "sqlite_schema";
            if allowed_sheet_col || allowed_meta {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        AuthAction::Function { function_name } if function_name.eq_ignore_ascii_case("exists") => {
            Authorization::Allow
        }
        _ => Authorization::Deny,
    }))
    .map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "failed to install SQLite authorizer".to_owned(),
    })?;

    let cancel_cb = cancel.clone();
    conn.progress_handler(
        1_000,
        Some(move || cancel_cb.is_cancelled() || Instant::now() >= deadline),
    )
    .map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "failed to install SQLite progress handler".to_owned(),
    })?;

    // Load lossless sidecar tokens for exact decimal columns if present.
    // Never silently swallow read/decode errors (which would fall back to lossy REAL).
    let mut exact_sidecar: BTreeMap<(i64, String), String> = BTreeMap::new();
    let has_exact_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [EXACT_TOKENS_TABLE],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|err| map_sqlite_scan_error(err, cancel, "failed checking exact token sidecar"))?
        != 0;
    if has_exact_table {
        let sql_tok =
            format!("SELECT row_num, col_id, token FROM {EXACT_TOKENS_TABLE} WHERE sheet_id = ?1");
        let mut stmt_tok = conn.prepare(&sql_tok).map_err(|err| {
            map_sqlite_scan_error(err, cancel, "failed preparing exact token scan")
        })?;
        let rows_tok = stmt_tok
            .query_map([&sheet.sheet_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|err| {
                map_sqlite_scan_error(err, cancel, "failed querying exact token sidecar")
            })?;
        for item in rows_tok {
            let (rn, cid, tok) = item.map_err(|err| {
                map_sqlite_scan_error(err, cancel, "failed decoding exact token sidecar row")
            })?;
            exact_sidecar.insert((rn, cid), tok);
        }
    }

    let select_list = std::iter::once("_row_num".to_owned())
        .chain(columns.iter().cloned())
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT {select_list} FROM {} ORDER BY _row_num ASC",
        sheet.sheet_id
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed preparing guarded source scan".to_owned(),
        })?;

    let col_meta: Vec<(&str, ColumnType, PrecisionStatus)> = columns
        .iter()
        .map(|cid| {
            let meta = sheet.columns.iter().find(|c| c.id == *cid);
            (
                cid.as_str(),
                meta.map_or(ColumnType::String, |c| c.col_type),
                meta.map_or(PrecisionStatus::LegacyFloat, |c| c.precision),
            )
        })
        .collect();

    let mut rows_iter = stmt
        .query([])
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed querying sealed snapshot".to_owned(),
        })?;

    let mut out = Vec::new();
    while let Some(row) = rows_iter
        .next()
        .map_err(|err| map_sqlite_scan_error(err, cancel, "snapshot scan failed"))?
    {
        if out.len() >= max_rows {
            return Err(AnalyticsError::LimitExceeded {
                reason: format!("source scan exceeded max_joined_rows_per_stage ({max_rows})"),
            });
        }
        let row_num: i64 = row.get(0).map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed reading _row_num".to_owned(),
        })?;
        let mut col_map = BTreeMap::new();
        let mut field_map = BTreeMap::new();

        for (i, &(cid, ctype, prec)) in col_meta.iter().enumerate() {
            let vref = row
                .get_ref(i + 1)
                .map_err(|_| AnalyticsError::ExecutionFailed {
                    reason: "failed reading snapshot cell".to_owned(),
                })?;
            let val = if let Some(tok) = exact_sidecar.get(&(row_num, cid.to_owned())) {
                ExactDecimal::parse(tok).map_or(
                    ExactValue::Missing(NullReason::InvalidNumber),
                    ExactValue::Exact,
                )
            } else {
                decode_cell(vref, ctype, prec)
            };
            col_map.insert((sheet.sheet_id.clone(), cid.to_owned()), val.clone());
            field_map.insert(format!("{}.{cid}", sheet.sheet_id), val);
        }

        out.push(GraphRow {
            fields: field_map,
            columns: col_map,
            coords: vec![SourceCoord {
                sheet_id: sheet.sheet_id.clone(),
                row_num,
            }],
        });
    }

    drop(rows_iter);
    drop(stmt);
    let _ = conn.progress_handler(0, None::<fn() -> bool>);
    let _ = conn.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
    Ok(out)
}

fn decode_cell(vref: ValueRef<'_>, ctype: ColumnType, _prec: PrecisionStatus) -> ExactValue {
    match vref {
        ValueRef::Null => ExactValue::Missing(NullReason::Blank),
        ValueRef::Integer(i) => {
            if ctype == ColumnType::Boolean {
                ExactValue::Bool(i != 0)
            } else {
                ExactValue::Int(i)
            }
        }
        ValueRef::Real(f) => {
            if !f.is_finite() {
                return ExactValue::Missing(NullReason::InvalidNumber);
            }
            ExactDecimal::parse(&format!("{f}")).map_or(
                ExactValue::Missing(NullReason::InvalidNumber),
                ExactValue::Exact,
            )
        }
        ValueRef::Text(bytes) => {
            let s = String::from_utf8_lossy(bytes).into_owned();
            if ctype == ColumnType::Date {
                parse_iso_date_days(&s).map_or(
                    ExactValue::Missing(NullReason::InvalidDate),
                    ExactValue::Date,
                )
            } else {
                ExactValue::Text(s)
            }
        }
        ValueRef::Blob(_) => ExactValue::Missing(NullReason::InvalidNumber),
    }
}

fn join_key_tuple(row: &GraphRow, sheet_id: &str, keys: &[String]) -> Vec<ScalarKey> {
    keys.iter()
        .map(|col| {
            let val = row
                .columns
                .get(&(sheet_id.to_owned(), col.clone()))
                .unwrap_or(&ExactValue::Missing(NullReason::Blank));
            ScalarKey::from_exact(val)
        })
        .collect()
}

fn map_sqlite_scan_error(
    err: rusqlite::Error,
    cancel: &CancellationToken,
    context: &str,
) -> AnalyticsError {
    if cancel.is_cancelled() {
        AnalyticsError::Cancelled
    } else if matches!(
        err,
        rusqlite::Error::SqliteFailure(ffi, _)
            if ffi.code == rusqlite::ErrorCode::OperationInterrupted
    ) {
        AnalyticsError::DeadlineExceeded
    } else {
        AnalyticsError::ExecutionFailed {
            reason: context.to_owned(),
        }
    }
}

fn check_loop_bounds(
    idx: usize,
    poll_interval: usize,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(), AnalyticsError> {
    if idx.is_multiple_of(poll_interval.max(1)) {
        if cancel.is_cancelled() {
            return Err(AnalyticsError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(AnalyticsError::DeadlineExceeded);
        }
    }
    Ok(())
}

fn track_visits(total: &mut usize, added: usize, max_visits: usize) -> Result<(), AnalyticsError> {
    *total = total
        .checked_add(added)
        .ok_or_else(|| AnalyticsError::LimitExceeded {
            reason: "row visit counter overflow".to_owned(),
        })?;
    if *total > max_visits {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!("execution exceeded max_total_row_visits ({max_visits})"),
        });
    }
    Ok(())
}
