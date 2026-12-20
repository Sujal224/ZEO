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

/// Dataset sheet schema preview returned by `GET /api/v1/documents/{id}/schema`.
#[derive(Debug, Clone, Serialize)]
pub struct DatasetSchemaView {
    pub dataset_id: String,
    pub document_id: String,
    pub revision_id: String,
    pub sheet_id: String,
    pub sheet_name: String,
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
    let doc_row = sqlx::query(
        "SELECT d.active_revision, r.id AS revision_id
         FROM documents d
         LEFT JOIN revisions r
           ON r.document_id = d.id AND r.owner_id = d.owner_id AND r.revision_number = d.active_revision
         WHERE d.id = ? AND d.owner_id = ? AND d.visibility = 'active'
         LIMIT 1",
    )
    .bind(document_id)
    .bind(owner_id.to_string())
    .fetch_optional(pool)
    .await?;

    let Some(doc_row) = doc_row else {
        return Err(RepoError::NotFound);
    };

    let revision_id: Option<String> = doc_row.try_get("revision_id")?;
    let Some(revision_id) = revision_id else {
        return Err(RepoError::SourceNotReady);
    };

    let rows = sqlx::query(
        "SELECT id, sheet_id, sheet_name, schema_json, warnings_json, row_count
         FROM datasets
         WHERE revision_id = ? AND owner_id = ?
         ORDER BY sheet_id ASC",
    )
    .bind(&revision_id)
    .bind(owner_id.to_string())
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let schema_str: String = row.try_get("schema_json")?;
        let warnings_str: String = row.try_get("warnings_json")?;
        out.push(DatasetSchemaView {
            dataset_id: row.try_get("id")?,
            document_id: document_id.to_owned(),
            revision_id: revision_id.clone(),
            sheet_id: row.try_get("sheet_id")?,
            sheet_name: row.try_get("sheet_name")?,
            row_count: row.try_get("row_count")?,
            schema: serde_json::from_str(&schema_str).unwrap_or(Value::Null),
            warnings: serde_json::from_str(&warnings_str).unwrap_or_else(|_| Value::Array(vec![])),
        });
    }

    Ok(out)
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
        "SELECT ds.schema_json, ds.snapshot_key, ds.snapshot_hash, ds.warnings_json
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
        schema_json: row.try_get("schema_json")?,
        snapshot_key: row.try_get("snapshot_key")?,
        snapshot_hash: row.try_get("snapshot_hash")?,
        warnings_json: row.try_get("warnings_json")?,
    })
}
