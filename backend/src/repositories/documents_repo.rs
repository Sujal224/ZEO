//! Document metadata, revision authorization, dataset schema, and tombstone repository.

use serde::Serialize;
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use zeo_security::OwnerId;

use crate::clock::utc_now_iso8601;
use crate::repositories::{RepoError, next_offset_cursor};

/// Authorized document summary returned by `GET /api/v1/documents`.
#[derive(Debug, Clone, Serialize)]
pub struct DocumentSummary {
    pub id: String,
    pub kind: String,
    pub display_name: String,
    pub active_revision: Option<i64>,
    pub visibility: String,
    pub import_state: Option<String>,
    pub page_or_row_count: Option<i64>,
    pub qdrant_collection: Option<String>,
    pub vector_count: Option<i64>,
    pub error_code: Option<String>,
    pub updated_at: String,
}

/// Detailed document import status returned by `GET /api/v1/documents/{id}/status`.
#[derive(Debug, Clone, Serialize)]
pub struct DocumentStatusView {
    pub id: String,
    pub kind: String,
    pub display_name: String,
    pub visibility: String,
    pub active_revision: Option<i64>,
    pub latest_revision_id: Option<String>,
    pub latest_revision_number: Option<i64>,
    pub stage: Option<String>,
    pub page_or_row_count: Option<i64>,
    pub vector_count: Option<i64>,
    pub qdrant_collection: Option<String>,
    pub error_code: Option<String>,
    pub updated_at: String,
}

/// Workbook-level discovery metadata returned by `GET /api/v1/documents/{id}/schema`.
#[derive(Debug, Clone, Serialize)]
pub struct WorkbookMetadataView {
    pub workbook_id: Option<String>,
    pub revision_id: String,
    pub revision_number: i64,
    pub schema_version: i64,
    pub snapshot_format: String,
    pub date_system: String,
    pub sheet_count: i64,
    pub hidden_sheet_count: i64,
    pub total_row_count: i64,
    pub has_formulas: bool,
    pub warnings: Vec<String>,
    pub legacy_upgrade_available: bool,
}

/// Complete active-revision schema discovery bundle returned to routes and chat services.
#[derive(Debug, Clone)]
pub struct DocumentSchemaBundle {
    pub workbook: Option<WorkbookMetadataView>,
    pub sheets: Vec<DatasetSchemaView>,
    pub warnings: Vec<String>,
}

/// Dataset sheet schema preview returned by `GET /api/v1/documents/{id}/schema`.
#[derive(Debug, Clone, Serialize)]
pub struct DatasetSchemaView {
    pub dataset_id: String,
    pub document_id: String,
    pub revision_id: String,
    pub workbook_id: Option<String>,
    pub sheet_id: String,
    pub sheet_index: i64,
    pub sheet_name: String,
    pub snapshot_format: String,
    pub row_count: i64,
    pub schema: Value,
    pub warnings: Value,
}

/// Pinned immutable revision authorized for a run before calling Qdrant/engine.
#[derive(Debug, Clone)]
pub struct AuthorizedRevision {
    pub kind: String,
    pub display_name: String,
    pub document_id: String,
    pub revision_id: String,
    pub revision_number: u32,
    pub qdrant_collection: Option<String>,
}

/// List owner-scoped documents with cursor pagination.
pub async fn list_documents(
    pool: &SqlitePool,
    owner_id: OwnerId,
    state_filter: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<DocumentSummary>, Option<String>), RepoError> {
    let rows = match state_filter {
        Some(stage) if !stage.trim().is_empty() => {
            sqlx::query(
                "SELECT d.id, d.kind, d.display_name, d.active_revision, d.visibility, d.updated_at,
                        r.import_state, r.page_or_row_count, r.qdrant_collection, r.vector_count, r.error_code
                 FROM documents d
                 LEFT JOIN revisions r
                   ON r.document_id = d.id AND r.owner_id = d.owner_id
                  AND r.revision_number = COALESCE(
                        d.active_revision,
                        (SELECT MAX(r2.revision_number) FROM revisions r2 WHERE r2.document_id = d.id AND r2.owner_id = d.owner_id)
                  )
                 WHERE d.owner_id = ? AND d.visibility = 'active' AND r.import_state = ?
                 ORDER BY d.updated_at DESC, d.id ASC
                 LIMIT ? OFFSET ?",
            )
            .bind(owner_id.to_string())
            .bind(stage.trim())
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?
        }
        _ => {
            sqlx::query(
                "SELECT d.id, d.kind, d.display_name, d.active_revision, d.visibility, d.updated_at,
                        r.import_state, r.page_or_row_count, r.qdrant_collection, r.vector_count, r.error_code
                 FROM documents d
                 LEFT JOIN revisions r
                   ON r.document_id = d.id AND r.owner_id = d.owner_id
                  AND r.revision_number = COALESCE(
                        d.active_revision,
                        (SELECT MAX(r2.revision_number) FROM revisions r2 WHERE r2.document_id = d.id AND r2.owner_id = d.owner_id)
                  )
                 WHERE d.owner_id = ? AND d.visibility = 'active'
                 ORDER BY d.updated_at DESC, d.id ASC
                 LIMIT ? OFFSET ?",
            )
            .bind(owner_id.to_string())
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?
        }
    };

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(DocumentSummary {
            id: row.try_get("id")?,
            kind: row.try_get("kind")?,
            display_name: row.try_get("display_name")?,
            active_revision: row.try_get("active_revision")?,
            visibility: row.try_get("visibility")?,
            import_state: row.try_get("import_state")?,
            page_or_row_count: row.try_get("page_or_row_count")?,
            qdrant_collection: row.try_get("qdrant_collection")?,
            vector_count: row.try_get("vector_count")?,
            error_code: row.try_get("error_code")?,
            updated_at: row.try_get("updated_at")?,
        });
    }

    let next_cursor = next_offset_cursor(offset, limit, items.len());
    Ok((items, next_cursor))
}

/// Fetch detailed import status for one owner-scoped active document.
pub async fn get_document_status(
    pool: &SqlitePool,
    owner_id: OwnerId,
    document_id: &str,
) -> Result<DocumentStatusView, RepoError> {
    let row = sqlx::query(
        "SELECT d.id, d.kind, d.display_name, d.visibility, d.active_revision, d.updated_at,
                r.id AS latest_revision_id, r.revision_number AS latest_revision_number,
                r.import_state, r.page_or_row_count, r.vector_count, r.qdrant_collection, r.error_code
         FROM documents d
         LEFT JOIN revisions r
           ON r.document_id = d.id AND r.owner_id = d.owner_id
          AND r.revision_number = (
                SELECT MAX(r2.revision_number) FROM revisions r2
                WHERE r2.document_id = d.id AND r2.owner_id = d.owner_id
          )
         WHERE d.id = ? AND d.owner_id = ? AND d.visibility = 'active'
         LIMIT 1",
    )
    .bind(document_id)
    .bind(owner_id.to_string())
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Err(RepoError::NotFound);
    };

    Ok(DocumentStatusView {
        id: row.try_get("id")?,
        kind: row.try_get("kind")?,
        display_name: row.try_get("display_name")?,
        visibility: row.try_get("visibility")?,
        active_revision: row.try_get("active_revision")?,
        latest_revision_id: row.try_get("latest_revision_id")?,
        latest_revision_number: row.try_get("latest_revision_number")?,
        stage: row.try_get("import_state")?,
        page_or_row_count: row.try_get("page_or_row_count")?,
        vector_count: row.try_get("vector_count")?,
        qdrant_collection: row.try_get("qdrant_collection")?,
        error_code: row.try_get("error_code")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Fetch dataset schemas for the active revision of an owner-scoped document.
pub async fn get_dataset_schemas(
    pool: &SqlitePool,
    owner_id: OwnerId,
    document_id: &str,
) -> Result<Vec<DatasetSchemaView>, RepoError> {
    get_document_schema_bundle(pool, owner_id, document_id)
        .await
        .map(|bundle| bundle.sheets)
}

/// Fetch workbook metadata, ordered sheet schemas, and warnings for the active revision.
pub async fn get_document_schema_bundle(
    pool: &SqlitePool,
    owner_id: OwnerId,
    document_id: &str,
) -> Result<DocumentSchemaBundle, RepoError> {
    let owner_str = owner_id.to_string();
    let doc_row = sqlx::query(
        "SELECT d.kind, d.active_revision, r.id AS revision_id
         FROM documents d
         LEFT JOIN revisions r
           ON r.document_id = d.id AND r.owner_id = d.owner_id AND r.revision_number = d.active_revision
         WHERE d.id = ? AND d.owner_id = ? AND d.visibility = 'active'
         LIMIT 1",
    )
    .bind(document_id)
    .bind(&owner_str)
    .fetch_optional(pool)
    .await?;

    let Some(doc_row) = doc_row else {
        return Err(RepoError::NotFound);
    };

    let kind: String = doc_row.try_get("kind")?;
    let active_revision: Option<i64> = doc_row.try_get("active_revision")?;
    let revision_id: Option<String> = doc_row.try_get("revision_id")?;
    let (Some(revision_number), Some(revision_id)) = (active_revision, revision_id) else {
        return Err(RepoError::SourceNotReady);
    };

    let rows = sqlx::query(
        "SELECT id, workbook_id, sheet_id, sheet_index, sheet_name, snapshot_format,
                schema_json, warnings_json, row_count
         FROM datasets
         WHERE revision_id = ? AND owner_id = ?
         ORDER BY sheet_index ASC, sheet_id ASC",
    )
    .bind(&revision_id)
    .bind(&owner_str)
    .fetch_all(pool)
    .await?;

    let mut sheets = Vec::with_capacity(rows.len());
    for row in rows {
        let schema_str: String = row.try_get("schema_json")?;
        let warnings_str: String = row.try_get("warnings_json")?;
        sheets.push(DatasetSchemaView {
            dataset_id: row.try_get("id")?,
            document_id: document_id.to_owned(),
            revision_id: revision_id.clone(),
            workbook_id: row.try_get("workbook_id")?,
            sheet_id: row.try_get("sheet_id")?,
            sheet_index: row.try_get("sheet_index")?,
            sheet_name: row.try_get("sheet_name")?,
            snapshot_format: row.try_get("snapshot_format")?,
            row_count: row.try_get("row_count")?,
            schema: serde_json::from_str(&schema_str).unwrap_or(Value::Null),
            warnings: serde_json::from_str(&warnings_str).unwrap_or_else(|_| Value::Array(vec![])),
        });
    }

    let wb_row = sqlx::query(
        "SELECT id, schema_version, snapshot_format, date_system, sheet_count,
                hidden_sheet_count, total_row_count, has_formulas, warnings_json
         FROM workbooks
         WHERE revision_id = ? AND owner_id = ?
         LIMIT 1",
    )
    .bind(&revision_id)
    .bind(&owner_str)
    .fetch_optional(pool)
    .await?;

    let (workbook, warnings) = if let Some(wb) = wb_row {
        let snapshot_format: String = wb.try_get("snapshot_format")?;
        let warnings_raw: String = wb.try_get("warnings_json")?;
        let warnings: Vec<String> = serde_json::from_str(&warnings_raw).unwrap_or_default();
        let legacy_upgrade_available = snapshot_format != "workbook-sqlite-v1"
            || sheets
                .iter()
                .any(|s| s.snapshot_format != "workbook-sqlite-v1");
        let meta = WorkbookMetadataView {
            workbook_id: Some(wb.try_get("id")?),
            revision_id,
            revision_number,
            schema_version: wb.try_get("schema_version")?,
            snapshot_format,
            date_system: wb.try_get("date_system")?,
            sheet_count: wb.try_get("sheet_count")?,
            hidden_sheet_count: wb.try_get("hidden_sheet_count")?,
            total_row_count: wb.try_get("total_row_count")?,
            has_formulas: wb.try_get::<i64, _>("has_formulas")? != 0,
            warnings: warnings.clone(),
            legacy_upgrade_available,
        };
        (Some(meta), warnings)
    } else if matches!(kind.as_str(), "csv" | "xlsx") && !sheets.is_empty() {
        let total_row_count = sheets.iter().map(|s| s.row_count).sum();
        let has_formulas = sheets
            .iter()
            .any(|s| s.schema["has_formulas"].as_bool() == Some(true));
        let date_system = sheets[0].schema["date_system"]
            .as_str()
            .unwrap_or("unknown")
            .to_owned();
        let meta = WorkbookMetadataView {
            workbook_id: None,
            revision_id,
            revision_number,
            schema_version: 1,
            snapshot_format: "legacy-single-sheet-v1".to_owned(),
            date_system,
            sheet_count: i64::try_from(sheets.len()).unwrap_or(0),
            hidden_sheet_count: 0,
            total_row_count,
            has_formulas,
            warnings: Vec::new(),
            legacy_upgrade_available: true,
        };
        (Some(meta), Vec::new())
    } else {
        (None, Vec::new())
    };

    Ok(DocumentSchemaBundle {
        workbook,
        sheets,
        warnings,
    })
}

/// Parameters for persisting one sheet dataset inside a workbook revision transaction.
#[derive(Debug, Clone)]
pub struct SaveDatasetSheetParams<'a> {
    pub dataset_id: &'a str,
    pub sheet_id: &'a str,
    pub sheet_index: i64,
    pub sheet_name: &'a str,
    pub schema_json: &'a str,
    pub row_count: i64,
    pub warnings_json: &'a str,
}

/// Parameters for atomically persisting a sealed workbook manifest and all its sheet datasets.
#[derive(Debug, Clone)]
pub struct SaveWorkbookRevisionParams<'a> {
    pub workbook_id: &'a str,
    pub revision_id: &'a str,
    pub owner_id: OwnerId,
    pub schema_version: i64,
    pub snapshot_format: &'a str,
    pub snapshot_key: &'a str,
    pub snapshot_hash: &'a str,
    pub date_system: &'a str,
    pub hidden_sheet_count: i64,
    pub total_row_count: i64,
    pub has_formulas: bool,
    pub warnings_json: &'a str,
    pub manifest_json: &'a str,
    pub sheets: &'a [SaveDatasetSheetParams<'a>],
}

/// Atomically persist the `workbooks` manifest and every linked `datasets` row sharing
/// the revision's single sealed `snapshot_key` and `snapshot_hash`.
pub async fn save_workbook_revision_datasets(
    pool: &SqlitePool,
    params: SaveWorkbookRevisionParams<'_>,
) -> Result<(), RepoError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let owner_str = params.owner_id.to_string();
    let now = utc_now_iso8601();
    let sheet_count = i64::try_from(params.sheets.len()).unwrap_or(0);
    let has_formulas_i64 = i64::from(params.has_formulas);

    sqlx::query(
        "INSERT INTO workbooks
         (id, revision_id, owner_id, schema_version, snapshot_format, snapshot_key, snapshot_hash,
          date_system, sheet_count, hidden_sheet_count, total_row_count, has_formulas,
          warnings_json, manifest_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(revision_id) DO UPDATE SET
           id = excluded.id,
           schema_version = excluded.schema_version,
           snapshot_format = excluded.snapshot_format,
           snapshot_key = excluded.snapshot_key,
           snapshot_hash = excluded.snapshot_hash,
           date_system = excluded.date_system,
           sheet_count = excluded.sheet_count,
           hidden_sheet_count = excluded.hidden_sheet_count,
           total_row_count = excluded.total_row_count,
           has_formulas = excluded.has_formulas,
           warnings_json = excluded.warnings_json,
           manifest_json = excluded.manifest_json",
    )
    .bind(params.workbook_id)
    .bind(params.revision_id)
    .bind(&owner_str)
    .bind(params.schema_version)
    .bind(params.snapshot_format)
    .bind(params.snapshot_key)
    .bind(params.snapshot_hash)
    .bind(params.date_system)
    .bind(sheet_count)
    .bind(params.hidden_sheet_count)
    .bind(params.total_row_count)
    .bind(has_formulas_i64)
    .bind(params.warnings_json)
    .bind(params.manifest_json)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    // Remove any stale dataset rows from an earlier failed attempt on this same staged revision.
    sqlx::query("DELETE FROM datasets WHERE revision_id = ? AND owner_id = ?")
        .bind(params.revision_id)
        .bind(&owner_str)
        .execute(&mut *tx)
        .await?;

    for sheet in params.sheets {
        sqlx::query(
            "INSERT INTO datasets
             (id, revision_id, owner_id, workbook_id, sheet_id, sheet_index, sheet_name,
              snapshot_format, schema_json, snapshot_key, snapshot_hash, row_count, warnings_json, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(sheet.dataset_id)
        .bind(params.revision_id)
        .bind(&owner_str)
        .bind(params.workbook_id)
        .bind(sheet.sheet_id)
        .bind(sheet.sheet_index)
        .bind(sheet.sheet_name)
        .bind(params.snapshot_format)
        .bind(sheet.schema_json)
        .bind(params.snapshot_key)
        .bind(params.snapshot_hash)
        .bind(sheet.row_count)
        .bind(sheet.warnings_json)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// Tombstone an owner-scoped document idempotently and cancel dependent active runs.
///
/// Returns `Ok(affected_run_ids)` on success, or `Err(RepoError::NotFound)` if absent/cross-owner.
pub async fn tombstone_document(
    pool: &SqlitePool,
    owner_id: OwnerId,
    document_id: &str,
) -> Result<Vec<String>, RepoError> {
    let mut tx = pool.begin().await?;
    let owner_str = owner_id.to_string();
    let now = utc_now_iso8601();

    let exists: Option<String> = sqlx::query_scalar(
        "SELECT visibility FROM documents WHERE id = ? AND owner_id = ? LIMIT 1",
    )
    .bind(document_id)
    .bind(&owner_str)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(visibility) = exists else {
        return Err(RepoError::NotFound);
    };

    if visibility == "active" {
        sqlx::query(
            "UPDATE documents
             SET visibility = 'tombstoned', deleted_at = ?, updated_at = ?
             WHERE id = ? AND owner_id = ?",
        )
        .bind(&now)
        .bind(&now)
        .bind(document_id)
        .bind(&owner_str)
        .execute(&mut *tx)
        .await?;
    }

    // Cancel any active runs referencing this document.
    let active_runs: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT rs.run_id
         FROM run_sources rs
         INNER JOIN runs r ON r.id = rs.run_id AND r.owner_id = rs.owner_id
         WHERE rs.document_id = ? AND rs.owner_id = ?
           AND r.state NOT IN ('completed', 'failed', 'cancelled', 'interrupted')",
    )
    .bind(document_id)
    .bind(&owner_str)
    .fetch_all(&mut *tx)
    .await?;

    for run_id in &active_runs {
        sqlx::query(
            "UPDATE runs
             SET state = 'cancelled', failure_code = 'SOURCE_DELETED', finished_at = ?
             WHERE id = ? AND owner_id = ?
               AND state NOT IN ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .bind(&now)
        .bind(run_id)
        .bind(&owner_str)
        .execute(&mut *tx)
        .await?;
    }

    // Hide assistant messages that depend on the deleted document (Agent.md §7).
    sqlx::query(
        "UPDATE messages
         SET hidden_reason = 'source_deleted'
         WHERE owner_id = ?
           AND role = 'assistant'
           AND run_id IN (
               SELECT DISTINCT run_id FROM run_sources
               WHERE document_id = ? AND owner_id = ?
           )",
    )
    .bind(&owner_str)
    .bind(document_id)
    .bind(&owner_str)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(active_runs)
}

/// Resolve and pin authorized, ready revisions for `source_ids` inside SQLite.
///
/// Missing or cross-owner documents fail with `NotFound` (never leaking existence).
/// Active documents without a ready revision fail with `SourceNotReady`.
pub async fn resolve_authorized_revisions(
    pool: &SqlitePool,
    owner_id: OwnerId,
    source_ids: &[String],
) -> Result<Vec<AuthorizedRevision>, RepoError> {
    let mut pinned = Vec::with_capacity(source_ids.len());
    let owner_str = owner_id.to_string();

    for doc_id in source_ids {
        let row = sqlx::query(
            "SELECT d.id, d.kind, d.display_name, d.visibility, d.active_revision, r.id AS revision_id, r.import_state, r.qdrant_collection
             FROM documents d
             LEFT JOIN revisions r
               ON r.document_id = d.id AND r.owner_id = d.owner_id AND r.revision_number = d.active_revision
             WHERE d.id = ? AND d.owner_id = ?
             LIMIT 1",
        )
        .bind(doc_id)
        .bind(&owner_str)
        .fetch_optional(pool)
        .await?;

        let Some(row) = row else {
            return Err(RepoError::NotFound);
        };

        let visibility: String = row.try_get("visibility")?;
        if visibility != "active" {
            return Err(RepoError::NotFound);
        }

        let active_rev: Option<i64> = row.try_get("active_revision")?;
        let rev_id: Option<String> = row.try_get("revision_id")?;
        let import_state: Option<String> = row.try_get("import_state")?;

        let (Some(rev_num), Some(revision_id), Some(state)) = (active_rev, rev_id, import_state)
        else {
            return Err(RepoError::SourceNotReady);
        };

        if state != "ready" {
            return Err(RepoError::SourceNotReady);
        }

        let revision_number = u32::try_from(rev_num)
            .map_err(|_| RepoError::InvalidInput("revision_number out of range"))?;

        pinned.push(AuthorizedRevision {
            kind: row.try_get("kind")?,
            display_name: row.try_get("display_name")?,
            document_id: doc_id.clone(),
            revision_id,
            revision_number,
            qdrant_collection: row.try_get("qdrant_collection")?,
        });
    }

    Ok(pinned)
}

/// Authorized dataset snapshot metadata and schema required for read-only query execution.
#[derive(Debug, Clone)]
pub struct AuthorizedDatasetSnapshot {
    pub document_id: String,
    pub revision_id: String,
    pub workbook_id: Option<String>,
    pub snapshot_format: String,
    pub schema_json: String,
    pub snapshot_key: String,
    pub snapshot_hash: String,
    pub warnings_json: String,
}

/// Authorize a dataset snapshot strictly by `owner_id`, active document, and ready `revision_number`.
///
/// Missing or cross-owner datasets fail with `RepoError::NotFound`.
pub async fn get_authorized_dataset_snapshot(
    pool: &SqlitePool,
    owner_id: OwnerId,
    dataset_id: &str,
    sheet_id: &str,
    revision_number: u32,
) -> Result<AuthorizedDatasetSnapshot, RepoError> {
    let row = sqlx::query(
        "SELECT d.id AS document_id, ds.revision_id, ds.workbook_id, ds.snapshot_format,
                ds.schema_json, ds.snapshot_key, ds.snapshot_hash, ds.warnings_json
         FROM datasets ds
         INNER JOIN revisions r ON r.id = ds.revision_id AND r.owner_id = ds.owner_id
         INNER JOIN documents d ON d.id = r.document_id AND d.owner_id = r.owner_id
         WHERE ds.id = ?
           AND ds.owner_id = ?
           AND ds.sheet_id = ?
           AND r.revision_number = ?
           AND r.import_state = 'ready'
           AND d.visibility = 'active' AND d.active_revision = r.revision_number
         LIMIT 1",
    )
    .bind(dataset_id)
    .bind(owner_id.to_string())
    .bind(sheet_id)
    .bind(i64::from(revision_number))
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Err(RepoError::NotFound);
    };

    Ok(AuthorizedDatasetSnapshot {
        document_id: row.try_get("document_id")?,
        revision_id: row.try_get("revision_id")?,
        workbook_id: row.try_get("workbook_id")?,
        snapshot_format: row.try_get("snapshot_format")?,
        schema_json: row.try_get("schema_json")?,
        snapshot_key: row.try_get("snapshot_key")?,
        snapshot_hash: row.try_get("snapshot_hash")?,
        warnings_json: row.try_get("warnings_json")?,
    })
}

/// Authorized sealed `workbook-sqlite-v1` snapshot and visible sheet schemas for cross-sheet queries.
#[derive(Debug, Clone)]
pub struct AuthorizedWorkbookSnapshot {
    pub document_id: String,
    pub workbook_id: String,
    pub revision_id: String,
    pub snapshot_format: String,
    pub snapshot_key: String,
    pub snapshot_hash: String,
    pub sheet_schemas_json: Vec<String>,
    pub warnings_json: String,
}

/// Authorize a sealed multi-sheet workbook strictly by `owner_id`, active document,
/// ready `revision_number`, and `workbook-sqlite-v1` snapshot format.
pub async fn get_authorized_workbook_snapshot(
    pool: &SqlitePool,
    owner_id: OwnerId,
    workbook_id: &str,
    revision_number: u32,
) -> Result<AuthorizedWorkbookSnapshot, RepoError> {
    let owner_str = owner_id.to_string();
    let row = sqlx::query(
        "SELECT d.id AS document_id, w.id, w.revision_id, w.snapshot_format,
                w.snapshot_key, w.snapshot_hash, w.warnings_json
         FROM workbooks w
         INNER JOIN revisions r ON r.id = w.revision_id AND r.owner_id = w.owner_id
         INNER JOIN documents d ON d.id = r.document_id AND d.owner_id = r.owner_id
         WHERE w.id = ?
           AND w.owner_id = ?
           AND r.revision_number = ?
           AND r.import_state = 'ready'
           AND d.visibility = 'active' AND d.active_revision = r.revision_number
           AND w.snapshot_format = 'workbook-sqlite-v1'
         LIMIT 1",
    )
    .bind(workbook_id)
    .bind(&owner_str)
    .bind(i64::from(revision_number))
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Err(RepoError::NotFound);
    };

    let document_id: String = row.try_get("document_id")?;
    let revision_id: String = row.try_get("revision_id")?;
    let snapshot_key: Option<String> = row.try_get("snapshot_key")?;
    let snapshot_hash: Option<String> = row.try_get("snapshot_hash")?;
    let (Some(snapshot_key), Some(snapshot_hash)) = (snapshot_key, snapshot_hash) else {
        return Err(RepoError::SourceNotReady);
    };

    let ds_rows = sqlx::query(
        "SELECT schema_json FROM datasets
         WHERE revision_id = ? AND owner_id = ? AND workbook_id = ?
         ORDER BY sheet_index ASC, sheet_id ASC",
    )
    .bind(&revision_id)
    .bind(&owner_str)
    .bind(workbook_id)
    .fetch_all(pool)
    .await?;

    let mut sheet_schemas_json = Vec::with_capacity(ds_rows.len());
    for ds_row in ds_rows {
        sheet_schemas_json.push(ds_row.try_get("schema_json")?);
    }

    Ok(AuthorizedWorkbookSnapshot {
        document_id,
        workbook_id: row.try_get("id")?,
        revision_id,
        snapshot_format: row.try_get("snapshot_format")?,
        snapshot_key,
        snapshot_hash,
        sheet_schemas_json,
        warnings_json: row.try_get("warnings_json")?,
    })
}

/// Private operational persistence of evaluated formula cells for one staged revision.
pub async fn save_formula_cells(
    pool: &SqlitePool,
    owner_id: OwnerId,
    revision_id: &str,
    records: &[zeo_engine::analytics::FormulaCellRecord],
) -> Result<(), RepoError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let owner_str = owner_id.to_string();
    let now = utc_now_iso8601();

    sqlx::query("DELETE FROM formula_cells WHERE revision_id = ? AND owner_id = ?")
        .bind(revision_id)
        .bind(&owner_str)
        .execute(&mut *tx)
        .await?;

    for rec in records {
        let cell_id = format!("fc_{}", uuid::Uuid::new_v4().simple());
        let deps_json =
            serde_json::to_string(&rec.dependencies).unwrap_or_else(|_| "[]".to_owned());
        sqlx::query(
            "INSERT INTO formula_cells
             (id, revision_id, owner_id, sheet_id, cell_ref, column_id, formula_text,
              has_cached_value, dependencies_json, eval_status, discrepancy, warning_code, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&cell_id)
        .bind(revision_id)
        .bind(&owner_str)
        .bind(&rec.sheet_id)
        .bind(&rec.cell_ref)
        .bind(&rec.column_id)
        .bind(&rec.formula_text)
        .bind(i64::from(rec.has_cached_value))
        .bind(&deps_json)
        .bind(rec.status.as_str())
        .bind(i64::from(rec.discrepancy))
        .bind(&rec.warning_code)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// Record explicit owner approval to use saved cached values for a specific `(revision_id, plan_hash)`.
pub async fn record_formula_approval(
    pool: &SqlitePool,
    owner_id: OwnerId,
    document_id: &str,
    revision_id: &str,
    plan_hash: &str,
    approved_columns: &[String],
) -> Result<String, RepoError> {
    let approval_id = format!("fap_{}", uuid::Uuid::new_v4().simple());
    let owner_str = owner_id.to_string();
    let cols_json = serde_json::to_string(approved_columns).unwrap_or_else(|_| "[]".to_owned());
    let now = utc_now_iso8601();

    sqlx::query(
        "INSERT INTO formula_approvals
         (id, owner_id, document_id, revision_id, plan_hash, approved_columns_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(owner_id, revision_id, plan_hash) DO UPDATE SET
           approved_columns_json = excluded.approved_columns_json",
    )
    .bind(&approval_id)
    .bind(&owner_str)
    .bind(document_id)
    .bind(revision_id)
    .bind(plan_hash)
    .bind(&cols_json)
    .bind(&now)
    .execute(pool)
    .await?;

    let saved_id: String = sqlx::query_scalar(
        "SELECT id FROM formula_approvals
         WHERE owner_id = ? AND revision_id = ? AND plan_hash = ? LIMIT 1",
    )
    .bind(&owner_str)
    .bind(revision_id)
    .bind(plan_hash)
    .fetch_one(pool)
    .await?;

    Ok(saved_id)
}

/// Check whether an explicit owner-scoped approval exists for `(revision_id, plan_hash)`.
pub async fn has_formula_approval(
    pool: &SqlitePool,
    owner_id: OwnerId,
    revision_id: &str,
    plan_hash: &str,
) -> Result<bool, RepoError> {
    let exists: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM formula_approvals
         WHERE owner_id = ? AND revision_id = ? AND plan_hash = ? LIMIT 1",
    )
    .bind(owner_id.to_string())
    .bind(revision_id)
    .bind(plan_hash)
    .fetch_optional(pool)
    .await?;
    Ok(exists.is_some())
}
