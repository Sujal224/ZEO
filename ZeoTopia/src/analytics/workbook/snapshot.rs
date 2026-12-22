//! Sealed versioned SQLite workbook snapshot builder and read-only verifier.
//!
//! All populated visible sheets of one workbook revision are materialized into a single
//! immutable SQLite database containing tables `s1`, `s2`, ..., `sN`, then reopened
//! read-only to verify exact tables, columns, and row counts before publication.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags, params_from_iter};
use uuid::Uuid;

use crate::analytics::importer::SealedSnapshot;
use crate::analytics::{AnalyticsError, DatasetSheetSchema, ImportedSheet, SnapshotCell};
use crate::util::sha256_hex;

/// Internal sidecar table storing lossless decimal text tokens alongside typed SQLite tables.
/// Never authorized for user or model SQL queries.
pub const EXACT_TOKENS_TABLE: &str = "_zeo_exact_tokens";

struct TempDbGuard {
    path: PathBuf,
}

impl TempDbGuard {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}.db", Uuid::new_v4().simple()));
        Self { path }
    }
}

impl Drop for TempDbGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(format!("{}-wal", self.path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", self.path.display()));
    }
}

/// Build ONE immutable SQLite snapshot database containing all visible sheets (`s1`, `s2`, ...)
/// and verify every sheet's table, columns, and row count after reopening read-only.
pub async fn build_workbook_snapshot_sqlite(
    sheets: &[ImportedSheet],
) -> Result<SealedSnapshot, AnalyticsError> {
    if sheets.is_empty() {
        return Err(AnalyticsError::MalformedSpreadsheet {
            reason: "cannot seal snapshot for empty workbook".to_owned(),
        });
    }

    let mut seen_ids = BTreeSet::new();
    for sheet in sheets {
        validate_sheet_identifiers(&sheet.schema)?;
        if !seen_ids.insert(sheet.schema.sheet_id.as_str()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "duplicate sheet_id in workbook snapshot".to_owned(),
            });
        }
    }

    let owned_sheets = sheets.to_vec();
    let sqlite_bytes =
        tokio::task::spawn_blocking(move || build_and_verify_blocking(&owned_sheets))
            .await
            .map_err(|_| AnalyticsError::ExecutionFailed {
                reason: "workbook snapshot builder task panicked".to_owned(),
            })??;

    let digest = sha256_hex(&sqlite_bytes);
    let size_bytes = u64::try_from(sqlite_bytes.len()).unwrap_or(0);

    Ok(SealedSnapshot {
        sqlite_bytes,
        sha256_hex: digest,
        size_bytes,
    })
}

/// Reopen an existing snapshot byte buffer read-only and verify exact tables, columns,
/// and row counts for every expected sheet schema.
pub async fn verify_workbook_snapshot(
    snapshot_bytes: &[u8],
    schemas: &[DatasetSheetSchema],
) -> Result<(), AnalyticsError> {
    if schemas.is_empty() {
        return Err(AnalyticsError::MalformedSpreadsheet {
            reason: "expected at least one sheet schema to verify".to_owned(),
        });
    }
    for schema in schemas {
        validate_sheet_identifiers(schema)?;
    }

    let bytes = snapshot_bytes.to_vec();
    let owned_schemas = schemas.to_vec();
    tokio::task::spawn_blocking(move || {
        let guard = TempDbGuard::new("zeo-wb-verify");
        std::fs::write(&guard.path, &bytes).map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to write temporary snapshot for verification".to_owned(),
        })?;
        verify_snapshot_file_read_only(&guard.path, &owned_schemas)
    })
    .await
    .map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "workbook snapshot verifier task panicked".to_owned(),
    })?
}

fn build_and_verify_blocking(sheets: &[ImportedSheet]) -> Result<Vec<u8>, AnalyticsError> {
    let guard = TempDbGuard::new("zeo-wb-snap");

    {
        let mut conn =
            Connection::open(&guard.path).map_err(|_| AnalyticsError::ExecutionFailed {
                reason: "failed to create workbook snapshot SQLite database".to_owned(),
            })?;

        let tx = conn
            .transaction()
            .map_err(|_| AnalyticsError::ExecutionFailed {
                reason: "failed to begin workbook snapshot transaction".to_owned(),
            })?;

        for sheet in sheets {
            write_sheet_table(&tx, sheet)?;
        }

        let total_exact_tokens: usize = sheets.iter().map(|s| s.exact_tokens.len()).sum();
        if total_exact_tokens > 0 {
            write_exact_tokens_table(&tx, sheets)?;
        }

        tx.commit().map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to commit workbook snapshot transaction".to_owned(),
        })?;
    }

    let schemas: Vec<DatasetSheetSchema> = sheets.iter().map(|s| s.schema.clone()).collect();
    verify_snapshot_file_read_only(&guard.path, &schemas)?;

    std::fs::read(&guard.path).map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "failed to read sealed workbook snapshot bytes".to_owned(),
    })
}

fn write_exact_tokens_table(
    tx: &rusqlite::Transaction<'_>,
    sheets: &[ImportedSheet],
) -> Result<(), AnalyticsError> {
    let create_sql = format!(
        "CREATE TABLE {EXACT_TOKENS_TABLE} (
            sheet_id TEXT NOT NULL,
            row_num INTEGER NOT NULL,
            col_id TEXT NOT NULL,
            token TEXT NOT NULL,
            PRIMARY KEY (sheet_id, row_num, col_id)
        ) WITHOUT ROWID"
    );
    tx.execute(&create_sql, [])
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to create exact tokens sidecar table".to_owned(),
        })?;

    let insert_sql = format!(
        "INSERT INTO {EXACT_TOKENS_TABLE} (sheet_id, row_num, col_id, token) VALUES (?, ?, ?, ?)"
    );
    let mut stmt = tx
        .prepare(&insert_sql)
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to prepare exact token insert".to_owned(),
        })?;

    for sheet in sheets {
        for (&(row_num, col_idx), token) in &sheet.exact_tokens {
            let Some(col) = sheet.schema.columns.get(col_idx) else {
                continue;
            };
            stmt.execute(rusqlite::params![
                sheet.schema.sheet_id,
                row_num,
                col.id,
                token
            ])
            .map_err(|_| AnalyticsError::ExecutionFailed {
                reason: "failed to insert exact decimal token".to_owned(),
            })?;
        }
    }

    Ok(())
}

/// Read lossless decimal tokens for one `(sheet_id, col_id)` from a sealed snapshot.
/// Returns an empty map for legacy snapshots without the `_zeo_exact_tokens` sidecar.
pub fn read_exact_tokens(
    snapshot_bytes: &[u8],
    sheet_id: &str,
    col_id: &str,
) -> Result<BTreeMap<i64, String>, AnalyticsError> {
    let guard = TempDbGuard::new("zeo-wb-tokens");
    std::fs::write(&guard.path, snapshot_bytes).map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "failed to materialize snapshot for exact token read".to_owned(),
    })?;
    let conn = Connection::open_with_flags(
        &guard.path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "failed to open snapshot read-only for exact tokens".to_owned(),
    })?;
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to enforce query_only for exact tokens".to_owned(),
        })?;

    let has_table: bool =
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [EXACT_TOKENS_TABLE],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed checking exact token sidecar".to_owned(),
        })? != 0;
    if !has_table {
        return Ok(BTreeMap::new());
    }

    let sql = format!(
        "SELECT row_num, token FROM {EXACT_TOKENS_TABLE} WHERE sheet_id = ?1 AND col_id = ?2 ORDER BY row_num ASC"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed preparing exact token read".to_owned(),
        })?;
    let mut out = BTreeMap::new();
    let rows = stmt
        .query_map(rusqlite::params![sheet_id, col_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed reading exact tokens".to_owned(),
        })?;
    for pair in rows {
        let (rn, tok) = pair.map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed decoding exact token row".to_owned(),
        })?;
        out.insert(rn, tok);
    }
    Ok(out)
}

fn write_sheet_table(
    tx: &rusqlite::Transaction<'_>,
    sheet: &ImportedSheet,
) -> Result<(), AnalyticsError> {
    let mut col_defs = vec!["_row_num INTEGER NOT NULL PRIMARY KEY".to_owned()];
    let mut col_names = vec!["_row_num".to_owned()];
    for col in &sheet.schema.columns {
        col_defs.push(format!("{} {}", col.id, col.col_type.sqlite_type()));
        col_names.push(col.id.clone());
    }

    let create_sql = format!(
        "CREATE TABLE {} ({})",
        sheet.schema.sheet_id,
        col_defs.join(", ")
    );
    tx.execute(&create_sql, [])
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to create worksheet table".to_owned(),
        })?;

    let placeholders: Vec<&str> = std::iter::repeat_n("?", col_names.len()).collect();
    let insert_sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        sheet.schema.sheet_id,
        col_names.join(", "),
        placeholders.join(", ")
    );

    let mut stmt = tx
        .prepare(&insert_sql)
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to prepare worksheet insert".to_owned(),
        })?;

    for (row_num, cells) in &sheet.rows {
        let mut params = Vec::with_capacity(cells.len() + 1);
        params.push(SqlValue::Integer(*row_num));
        for cell in cells {
            let val = match cell {
                SnapshotCell::Null => SqlValue::Null,
                SnapshotCell::Integer(i) => SqlValue::Integer(*i),
                SnapshotCell::Decimal(f) => SqlValue::Real(*f),
                SnapshotCell::Text(s) => SqlValue::Text(s.clone()),
                SnapshotCell::Boolean(b) => SqlValue::Integer(if *b { 1 } else { 0 }),
            };
            params.push(val);
        }
        stmt.execute(params_from_iter(params.iter())).map_err(|_| {
            AnalyticsError::ExecutionFailed {
                reason: "failed to insert worksheet row".to_owned(),
            }
        })?;
    }

    Ok(())
}

fn verify_snapshot_file_read_only(
    path: &Path,
    schemas: &[DatasetSheetSchema],
) -> Result<(), AnalyticsError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| AnalyticsError::ExecutionFailed {
        reason: "failed to reopen sealed workbook snapshot read-only".to_owned(),
    })?;

    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to enforce read-only pragma during verification".to_owned(),
        })?;

    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to inspect snapshot tables".to_owned(),
        })?;
    let mut actual_tables: BTreeSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to read snapshot table list".to_owned(),
        })?
        .collect::<Result<BTreeSet<_>, _>>()
        .map_err(|_| AnalyticsError::ExecutionFailed {
            reason: "failed to collect snapshot table list".to_owned(),
        })?;
    // Allow optional internal lossless-token sidecar without exposing it as a sheet table.
    let _has_exact_sidecar = actual_tables.remove(EXACT_TOKENS_TABLE);

    let expected_tables: BTreeSet<String> = schemas.iter().map(|s| s.sheet_id.clone()).collect();
    if actual_tables != expected_tables {
        return Err(AnalyticsError::ExecutionFailed {
            reason: "sealed snapshot tables do not match workbook manifest".to_owned(),
        });
    }

    for schema in schemas {
        let info_sql = format!("PRAGMA table_info({})", schema.sheet_id);
        let mut info_stmt =
            conn.prepare(&info_sql)
                .map_err(|_| AnalyticsError::ExecutionFailed {
                    reason: "failed to verify worksheet columns".to_owned(),
                })?;
        let actual_cols: Vec<String> = info_stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|_| AnalyticsError::ExecutionFailed {
                reason: "failed to read worksheet columns".to_owned(),
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| AnalyticsError::ExecutionFailed {
                reason: "failed to collect worksheet columns".to_owned(),
            })?;

        let mut expected_cols = Vec::with_capacity(schema.columns.len() + 1);
        expected_cols.push("_row_num".to_owned());
        for col in &schema.columns {
            expected_cols.push(col.id.clone());
        }
        if actual_cols != expected_cols {
            return Err(AnalyticsError::ExecutionFailed {
                reason: format!(
                    "sealed snapshot columns mismatch for sheet {}",
                    schema.sheet_id
                ),
            });
        }

        let count_sql = format!("SELECT COUNT(*) FROM {}", schema.sheet_id);
        let actual_rows: i64 = conn
            .query_row(&count_sql, [], |row| row.get(0))
            .map_err(|_| AnalyticsError::ExecutionFailed {
                reason: format!("failed counting rows in sheet {}", schema.sheet_id),
            })?;
        let expected_rows = i64::try_from(schema.row_count).unwrap_or(i64::MAX);
        if actual_rows != expected_rows {
            return Err(AnalyticsError::ExecutionFailed {
                reason: format!(
                    "sealed snapshot row count mismatch for sheet {}",
                    schema.sheet_id
                ),
            });
        }
    }

    Ok(())
}

fn validate_sheet_identifiers(schema: &DatasetSheetSchema) -> Result<(), AnalyticsError> {
    if !schema
        .sheet_id
        .strip_prefix('s')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(AnalyticsError::InvalidPlan {
            reason: "invalid worksheet identifier for snapshot".to_owned(),
        });
    }
    let mut seen_cols = BTreeSet::new();
    for col in &schema.columns {
        if !col
            .id
            .strip_prefix('c')
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
            || !seen_cols.insert(col.id.as_str())
        {
            return Err(AnalyticsError::InvalidPlan {
                reason: "invalid or duplicate column identifier for snapshot".to_owned(),
            });
        }
    }
    Ok(())
}
