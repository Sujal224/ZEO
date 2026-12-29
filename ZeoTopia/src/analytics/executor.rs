//! Isolated read-only SQLite snapshot executor with native SQLite authorizer,
//! single-statement `prepare`, resource limits, and VM progress-handler timeout/cancellation.
//!
//! Zero `unsafe` code: uses `rusqlite`'s safe hooks/limits/modern_sqlite APIs sharing
//! the workspace's single `libsqlite3-sys` C library.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{Connection, ErrorCode as SqliteErrorCode, OpenFlags, params_from_iter};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::analytics::compiler::{BoundParam, CompiledQuery, CompiledWorkbookQuery};
use crate::analytics::sql_validator::{
    AuthorizedSchema, SqlValidationLimits, is_allowed_function, validate_sql,
};
use crate::analytics::{
    AnalyticsError, AnalyticsLimits, AnalyticsPlan, AnalyticsResult, COMPILER_VERSION,
    JS_MAX_SAFE_INTEGER, WORKBOOK_COMPILER_VERSION, WorkbookAnalysisPlan, WorkbookAnalysisResult,
};

struct TempSnapshotFile {
    path: PathBuf,
}

impl TempSnapshotFile {
    async fn create(bytes: &[u8]) -> Result<Self, AnalyticsError> {
        let path =
            std::env::temp_dir().join(format!("zeo-exec-snap-{}.db", Uuid::new_v4().simple()));
        tokio::fs::write(&path, bytes)
            .await
            .map_err(|_| AnalyticsError::ExecutionFailed {
                reason: "failed to materialize read-only snapshot".to_owned(),
            })?;
        Ok(Self { path })
    }
}

impl Drop for TempSnapshotFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(format!("{}-wal", self.path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", self.path.display()));
    }
}

/// Raw validated query output returned by `execute_validated_sql`.
#[derive(Debug, Clone)]
pub struct RawSqlResult {
    pub column_names: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub truncated: bool,
}

/// Execute a compiled parameterized query strictly read-only against a sealed snapshot.
///
/// Preserves the Phase 03.5 public interface while enforcing AST validation,
/// SQLite-native authorizer callbacks, disabled extension loading, resource limits,
/// and VM progress-handler deadlines.
pub async fn execute_compiled_query(
    snapshot_bytes: &[u8],
    plan: &AnalyticsPlan,
    compiled: &CompiledQuery,
    warnings: Vec<String>,
    limits: &AnalyticsLimits,
) -> Result<AnalyticsResult, AnalyticsError> {
    execute_compiled_query_with_cancel(
        snapshot_bytes,
        plan,
        compiled,
        warnings,
        limits,
        CancellationToken::new(),
    )
    .await
}

/// Execute a compiled query with explicit cooperative cancellation support.
pub async fn execute_compiled_query_with_cancel(
    snapshot_bytes: &[u8],
    plan: &AnalyticsPlan,
    compiled: &CompiledQuery,
    warnings: Vec<String>,
    limits: &AnalyticsLimits,
    cancel: CancellationToken,
) -> Result<AnalyticsResult, AnalyticsError> {
    let raw = execute_validated_sql(
        snapshot_bytes,
        &compiled.sql,
        &compiled.params,
        &compiled.authorized_schema,
        compiled.limit,
        limits,
        &SqlValidationLimits::default(),
        cancel,
    )
    .await?;

    let mut rows = Vec::with_capacity(raw.rows.len());
    let mut rows_matched: u64 = 0;

    for row_vals in raw.rows {
        let mut obj = Map::new();
        for (col_idx, col) in compiled.output_columns.iter().enumerate() {
            let cell = row_vals.get(col_idx).cloned().unwrap_or(Value::Null);
            if col.key == "rows_matched"
                && let Some(n) = cell.as_i64()
            {
                rows_matched = rows_matched.saturating_add(u64::try_from(n.max(0)).unwrap_or(0));
            }
            obj.insert(col.key.clone(), cell);
        }
        rows.push(obj);
    }

    let result_id = format!("res_{}", Uuid::new_v4().simple());
    Ok(AnalyticsResult {
        result_id,
        dataset_id: plan.dataset_id.clone(),
        revision: plan.revision,
        sheet_id: plan.sheet_id.clone(),
        plan_hash: compiled.plan_hash.clone(),
        compiler_version: COMPILER_VERSION.to_owned(),
        columns: compiled.output_columns.clone(),
        rows,
        rows_matched,
        truncated: raw.truncated,
        warnings,
    })
}

/// Execute a compiled cross-sheet workbook query strictly read-only against a sealed
/// `workbook-sqlite-v1` snapshot with cooperative cancellation and native authorizer bounds.
pub async fn execute_workbook_query_with_cancel(
    snapshot_bytes: &[u8],
    plan: &WorkbookAnalysisPlan,
    compiled: &CompiledWorkbookQuery,
    limits: &AnalyticsLimits,
    cancel: CancellationToken,
) -> Result<WorkbookAnalysisResult, AnalyticsError> {
    let raw = execute_validated_sql(
        snapshot_bytes,
        &compiled.sql,
        &compiled.params,
        &compiled.authorized_schema,
        compiled.limit,
        limits,
        &SqlValidationLimits::default(),
        cancel,
    )
    .await?;

    let mut rows = Vec::with_capacity(raw.rows.len());
    let mut rows_matched: u64 = 0;
    let has_rows_matched_col = compiled
        .output_columns
        .iter()
        .any(|c| c.key == "rows_matched");

    for row_vals in raw.rows {
        let mut obj = Map::new();
        for (col_idx, col) in compiled.output_columns.iter().enumerate() {
            let cell = row_vals.get(col_idx).cloned().unwrap_or(Value::Null);
            if col.key == "rows_matched"
                && let Some(n) = cell.as_i64()
            {
                rows_matched = rows_matched.saturating_add(u64::try_from(n.max(0)).unwrap_or(0));
            }
            obj.insert(col.key.clone(), cell);
        }
        rows.push(obj);
    }

    if !has_rows_matched_col {
        rows_matched = u64::try_from(rows.len()).unwrap_or(0);
    }

    let result_id = format!("res_{}", Uuid::new_v4().simple());
    Ok(WorkbookAnalysisResult {
        result_id,
        workbook_id: plan.workbook_id.clone(),
        revision: plan.revision,
        operation: compiled.operation.clone(),
        sheet_ids: compiled.sheet_ids.clone(),
        plan_hash: compiled.plan_hash.clone(),
        compiler_version: WORKBOOK_COMPILER_VERSION.to_owned(),
        columns: compiled.output_columns.clone(),
        rows,
        rows_matched,
        truncated: raw.truncated,
        warnings: compiled.warnings.clone(),
        provenance: compiled.provenance.clone(),
    })
}

/// Validate arbitrary SQL strictly through the AST allowlist BEFORE opening SQLite,
/// then execute the canonical single statement inside a locked-down read-only SQLite
/// connection guarded by SQLite's native C authorizer, limits, and progress handler.
///
/// Rejected queries never open or touch the database file.
#[allow(clippy::too_many_arguments)]
pub async fn execute_validated_sql(
    snapshot_bytes: &[u8],
    raw_sql: &str,
    params: &[BoundParam],
    authz: &AuthorizedSchema,
    row_limit: u32,
    limits: &AnalyticsLimits,
    sql_limits: &SqlValidationLimits,
    cancel: CancellationToken,
) -> Result<RawSqlResult, AnalyticsError> {
    if cancel.is_cancelled() {
        return Err(AnalyticsError::Cancelled);
    }

    // Boundary 1: Complete AST validation + single-statement enforcement BEFORE touching SQLite.
    let validated = validate_sql(raw_sql, authz, sql_limits)?;
    if validated.placeholder_count != params.len() {
        return Err(AnalyticsError::InvalidPlan {
            reason: format!(
                "parameter count mismatch: SQL expects {}, got {}",
                validated.placeholder_count,
                params.len()
            ),
        });
    }

    let temp = TempSnapshotFile::create(snapshot_bytes).await?;
    let path = temp.path.clone();
    let sql = validated.sql;
    let bound_params: Vec<SqlValue> = params.iter().map(to_rusqlite_value).collect();
    let authz_owned = authz.clone();
    let timeout = Duration::from_millis(limits.query_timeout_ms);
    let max_sql_bytes = sql_limits.max_sql_bytes;
    let max_ast_depth = sql_limits.max_ast_depth;
    let max_compound = sql_limits.max_compound_branches;

    let result = tokio::task::spawn_blocking(move || {
        run_guarded_sqlite(
            &path,
            &sql,
            &bound_params,
            &authz_owned,
            row_limit,
            timeout,
            max_sql_bytes,
            max_ast_depth,
            max_compound,
            cancel,
        )
    })
    .await
    .map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "analytics execution task panicked".to_owned(),
    })?;

    drop(temp);
    result
}

#[allow(clippy::too_many_arguments)]
fn run_guarded_sqlite(
    path: &std::path::Path,
    sql: &str,
    params: &[SqlValue],
    authz: &AuthorizedSchema,
    row_limit: u32,
    timeout: Duration,
    max_sql_bytes: usize,
    max_ast_depth: usize,
    max_compound: usize,
    cancel: CancellationToken,
) -> Result<RawSqlResult, AnalyticsError> {
    let mut conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "failed to open snapshot read-only".to_owned(),
    })?;

    // Boundary 2: Harden SQLite engine configuration (before preparing untrusted query).
    // Note: `load_extension` feature is intentionally excluded from `rusqlite`, AND the
    // authorizer callback independently denies `load_extension` and all non-allowlisted functions.
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER, false);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false);

    conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to lock read-only SQLite pragmas".to_owned(),
        })?;

    // Boundary 3: Native SQLite VM resource limits.
    let _ = conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0);
    let _ = conn.set_limit(
        Limit::SQLITE_LIMIT_SQL_LENGTH,
        i32::try_from(max_sql_bytes).unwrap_or(16_384),
    );
    let _ = conn.set_limit(
        Limit::SQLITE_LIMIT_EXPR_DEPTH,
        i32::try_from(max_ast_depth.saturating_mul(2)).unwrap_or(32),
    );
    let _ = conn.set_limit(
        Limit::SQLITE_LIMIT_COMPOUND_SELECT,
        i32::try_from(max_compound).unwrap_or(8),
    );
    let _ = conn.set_limit(Limit::SQLITE_LIMIT_VARIABLE_NUMBER, 64);
    let _ = conn.set_limit(Limit::SQLITE_LIMIT_FUNCTION_ARG, 8);
    let _ = conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, 1_048_576);

    // Boundary 4: Native C `sqlite3_set_authorizer` — independent deny-by-default boundary!
    let authz_cb = authz.clone();
    conn.authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Select => Authorization::Allow,
        AuthAction::Read {
            table_name,
            column_name,
        } => {
            if column_name.is_empty() {
                // SQLite emits an empty column_name for row-existence / COUNT(*) scans.
                if authz_cb.is_authorized_table(table_name) {
                    Authorization::Allow
                } else {
                    Authorization::Deny
                }
            } else if authz_cb.is_authorized_column(table_name, column_name) {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        AuthAction::Function { function_name } => {
            if is_allowed_function(function_name) {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        // Deny PRAGMA, ATTACH, DETACH, DDL, DML, transactions, RECURSIVE, vtables, etc.
        _ => Authorization::Deny,
    }))
    .map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "failed to install SQLite authorizer".to_owned(),
    })?;

    // Boundary 5: VM progress handler enforcing wall-clock timeout and cooperative cancellation.
    let deadline = Instant::now() + timeout;
    let cancel_cb = cancel.clone();
    conn.progress_handler(
        1_000,
        Some(move || cancel_cb.is_cancelled() || Instant::now() >= deadline),
    )
    .map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "failed to install SQLite progress handler".to_owned(),
    })?;

    // Boundary 6: Single-statement `prepare` (`sqlite3_prepare_v2`), never batch execution.
    let mut stmt = conn
        .prepare(sql)
        .map_err(|err| map_sqlite_error(err, &cancel))?;

    let column_names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    let col_count = column_names.len();
    let limit_usize = usize::try_from(row_limit).unwrap_or(20);

    let mut rows_iter = stmt
        .query(params_from_iter(params.iter()))
        .map_err(|err| map_sqlite_error(err, &cancel))?;

    let mut out_rows = Vec::with_capacity(limit_usize.min(64));
    let mut truncated = false;

    loop {
        match rows_iter.next() {
            Ok(Some(row)) => {
                if out_rows.len() >= limit_usize {
                    truncated = true;
                    break;
                }
                let mut vals = Vec::with_capacity(col_count);
                for idx in 0..col_count {
                    let v = row
                        .get_ref(idx)
                        .map_err(|err| map_sqlite_error(err, &cancel))?;
                    vals.push(value_ref_to_json(v));
                }
                out_rows.push(vals);
            }
            Ok(None) => break,
            Err(err) => return Err(map_sqlite_error(err, &cancel)),
        }
    }

    drop(rows_iter);
    drop(stmt);
    let _ = conn.progress_handler(0, None::<fn() -> bool>);
    let _ = conn.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);

    Ok(RawSqlResult {
        column_names,
        rows: out_rows,
        truncated,
    })
}

fn to_rusqlite_value(param: &BoundParam) -> SqlValue {
    match param {
        BoundParam::Bool(b) => SqlValue::Integer(*b),
        BoundParam::Integer(i) => SqlValue::Integer(*i),
        BoundParam::Decimal(f) => SqlValue::Real(*f),
        BoundParam::Text(s) => SqlValue::Text(s.clone()),
    }
}

fn value_ref_to_json(val: ValueRef<'_>) -> Value {
    match val {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => {
            if i128::from(i).abs() > JS_MAX_SAFE_INTEGER {
                Value::String(i.to_string())
            } else {
                json!(i)
            }
        }
        ValueRef::Real(f) if f.is_finite() => json!(f),
        ValueRef::Real(_) => Value::Null,
        ValueRef::Text(bytes) => Value::String(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(_) => Value::Null,
    }
}

fn map_sqlite_error(err: rusqlite::Error, cancel: &CancellationToken) -> AnalyticsError {
    if cancel.is_cancelled() {
        return AnalyticsError::Cancelled;
    }
    if let rusqlite::Error::SqliteFailure(ffi, msg) = &err {
        match ffi.code {
            SqliteErrorCode::OperationInterrupted => return AnalyticsError::DeadlineExceeded,
            SqliteErrorCode::AuthorizationForStatementDenied => {
                return AnalyticsError::InvalidPlan {
                    reason: format!(
                        "SQLite authorizer denied statement: {}",
                        msg.as_deref().unwrap_or("unauthorized action")
                    ),
                };
            }
            SqliteErrorCode::ReadOnly => {
                return AnalyticsError::InvalidPlan {
                    reason: "write operation denied on read-only snapshot".to_owned(),
                };
            }
            _ => {}
        }
    }
    AnalyticsError::ExecutionFailed {
        reason: "SQLite execution failed".to_owned(),
    }
}
