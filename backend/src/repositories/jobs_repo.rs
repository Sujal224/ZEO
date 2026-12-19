//! Durable SQLite ingestion job leases, idempotent upload/reindex enqueue,
//! and atomic revision publish (`Agent.md` §7 & §8).

use serde::Serialize;
use sqlx::{Row, SqlitePool};
use uuid::Uuid;
use zeo_security::OwnerId;

use crate::clock::{utc_now_iso8601, utc_offset_iso8601};
use crate::repositories::{RepoError, next_offset_cursor};

/// Idempotency key TTL for uploads and reindex actions (24 hours).
const UPLOAD_IDEMPOTENCY_TTL_SECS: i64 = 86_400;
/// Maximum retry backoff cap (5 minutes).
const MAX_RETRY_BACKOFF_SECS: i64 = 300;

/// Result of atomically enqueueing a document upload.
#[derive(Debug, Clone)]
pub enum EnqueueUploadOutcome {
    /// Fresh document, staged revision, and queued job created atomically.
    Created {
        document_id: String,
        revision_id: String,
        revision_number: i64,
        job_id: String,
    },
    /// Matching idempotency key already created this upload.
    IdempotentReplay {
        document_id: String,
        revision_id: String,
        revision_number: i64,
        stage: String,
    },
    /// Exact same active ready content already exists for this owner + parser profile.
    DuplicateActive {
        document_id: String,
        revision_id: String,
        revision_number: i64,
    },
}

/// Parameters for atomic upload enqueue.
#[derive(Debug, Clone)]
pub struct EnqueueUploadParams<'a> {
    pub owner_id: OwnerId,
    pub idempotency_key: &'a str,
    pub request_digest: &'a str,
    pub kind: &'a str,
    pub display_name: &'a str,
    pub content_hash: &'a str,
    pub parser_profile: &'a str,
    pub blob_key: &'a str,
}

/// Claimed job record owned exclusively by the worker holding `lease_token`.
#[derive(Debug, Clone)]
pub struct ClaimedJob {
    pub job_id: String,
    pub owner_id: OwnerId,
    pub document_id: String,
    pub revision_id: String,
    pub revision_number: i64,
    pub expected_previous_revision: Option<i64>,
    pub kind: String,
    pub blob_key: String,
    pub content_hash: String,
    pub attempts: i64,
    pub max_attempts: i64,
    pub lease_token: String,
}

/// Parameters for atomic revision publish (`Agent.md` §7 step 5).
#[derive(Debug, Clone)]
pub struct PublishRevisionParams<'a> {
    pub job_id: &'a str,
    pub lease_token: &'a str,
    pub owner_id: OwnerId,
    pub document_id: &'a str,
    pub revision_id: &'a str,
    pub revision_number: i64,
    pub expected_previous_revision: Option<i64>,
    pub embedding_profile: &'a str,
    pub qdrant_collection: &'a str,
    pub vector_count: i64,
    pub page_or_row_count: i64,
    pub manifest_hash: &'a str,
}

/// Enqueue a new document upload, staged revision, job, and idempotency key atomically.
pub async fn enqueue_document_upload(
    pool: &SqlitePool,
    params: EnqueueUploadParams<'_>,
) -> Result<EnqueueUploadOutcome, RepoError> {
    let mut tx = pool.begin().await?;
    let owner_str = params.owner_id.to_string();
    let route = "POST /api/v1/documents";

    // 1. Check idempotency key first.
    let existing = sqlx::query(
        "SELECT request_digest, target_id FROM idempotency
         WHERE owner_id = ? AND route = ? AND idempotency_key = ? LIMIT 1",
    )
    .bind(&owner_str)
    .bind(route)
    .bind(params.idempotency_key)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(row) = existing {
        let saved_digest: String = row.try_get("request_digest")?;
        if saved_digest != params.request_digest {
            return Err(RepoError::KeyConflict);
        }
        let target_doc_id: String = row.try_get("target_id")?;
        let rev_row = sqlx::query(
            "SELECT id, revision_number, import_state FROM revisions
             WHERE document_id = ? AND owner_id = ?
             ORDER BY revision_number DESC LIMIT 1",
        )
        .bind(&target_doc_id)
        .bind(&owner_str)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        let Some(rev) = rev_row else {
            return Err(RepoError::NotFound);
        };
        return Ok(EnqueueUploadOutcome::IdempotentReplay {
            document_id: target_doc_id,
            revision_id: rev.try_get("id")?,
            revision_number: rev.try_get("revision_number")?,
            stage: rev.try_get("import_state")?,
        });
    }

    // 2. Owner-scoped deduplication of active ready content (never leaks other owners).
    let dup = sqlx::query(
        "SELECT d.id AS document_id, r.id AS revision_id, r.revision_number
         FROM documents d
         INNER JOIN revisions r ON r.document_id = d.id AND r.owner_id = d.owner_id
           AND r.revision_number = d.active_revision
         WHERE d.owner_id = ? AND d.visibility = 'active'
           AND r.content_hash = ? AND r.parser_profile = ? AND r.import_state = 'ready'
         LIMIT 1",
    )
    .bind(&owner_str)
    .bind(params.content_hash)
    .bind(params.parser_profile)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(row) = dup {
        tx.commit().await?;
        return Ok(EnqueueUploadOutcome::DuplicateActive {
            document_id: row.try_get("document_id")?,
            revision_id: row.try_get("revision_id")?,
            revision_number: row.try_get("revision_number")?,
        });
    }

    // 3. Create document + staged revision 1 + queued job + idempotency key.
    let now = utc_now_iso8601();
    let expires_at = utc_offset_iso8601(UPLOAD_IDEMPOTENCY_TTL_SECS);
    let doc_id = format!("doc_{}", Uuid::new_v4().simple());
    let rev_id = format!("rev_{}", Uuid::new_v4().simple());
    let job_id = format!("job_{}", Uuid::new_v4().simple());
    let idem_id = format!("idem_{}", Uuid::new_v4().simple());

    sqlx::query(
        "INSERT INTO documents (id, owner_id, kind, display_name, active_revision, visibility, created_at, updated_at)
         VALUES (?, ?, ?, ?, NULL, 'active', ?, ?)",
    )
    .bind(&doc_id)
    .bind(&owner_str)
    .bind(params.kind)
    .bind(params.display_name)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO revisions
         (id, document_id, owner_id, revision_number, content_hash, parser_profile, blob_key, import_state, created_at, updated_at)
         VALUES (?, ?, ?, 1, ?, ?, ?, 'queued', ?, ?)",
    )
    .bind(&rev_id)
    .bind(&doc_id)
    .bind(&owner_str)
    .bind(params.content_hash)
    .bind(params.parser_profile)
    .bind(params.blob_key)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO jobs
         (id, owner_id, job_type, revision_id, stage, attempts, max_attempts, next_attempt_at, created_at, updated_at)
         VALUES (?, ?, 'ingest_document', ?, 'queued', 0, 3, ?, ?, ?)",
    )
    .bind(&job_id)
    .bind(&owner_str)
    .bind(&rev_id)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO idempotency
         (id, owner_id, route, idempotency_key, request_digest, target_id, expires_at, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&idem_id)
    .bind(&owner_str)
    .bind(route)
    .bind(params.idempotency_key)
    .bind(params.request_digest)
    .bind(&doc_id)
    .bind(&expires_at)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(EnqueueUploadOutcome::Created {
        document_id: doc_id,
        revision_id: rev_id,
        revision_number: 1,
        job_id,
    })
}

/// Stage a new revision for reindexing an existing active owner-scoped document.
#[allow(clippy::too_many_arguments)]
pub async fn enqueue_reindex(
    pool: &SqlitePool,
    owner_id: OwnerId,
    document_id: &str,
    expected_active_revision: Option<i64>,
    parser_profile: &str,
    idempotency_key: &str,
    request_digest: &str,
) -> Result<(String, i64, String, bool), RepoError> {
    let mut tx = pool.begin().await?;
    let owner_str = owner_id.to_string();
    let route = "POST /api/v1/documents/reindex";

    let existing = sqlx::query(
        "SELECT request_digest, target_id FROM idempotency
         WHERE owner_id = ? AND route = ? AND idempotency_key = ? LIMIT 1",
    )
    .bind(&owner_str)
    .bind(route)
    .bind(idempotency_key)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(row) = existing {
        let saved_digest: String = row.try_get("request_digest")?;
        if saved_digest != request_digest {
            return Err(RepoError::KeyConflict);
        }
        let rev_id: String = row.try_get("target_id")?;
        let rev_num: i64 = sqlx::query_scalar(
            "SELECT revision_number FROM revisions WHERE id = ? AND owner_id = ? LIMIT 1",
        )
        .bind(&rev_id)
        .bind(&owner_str)
        .fetch_one(&mut *tx)
        .await?;
        let job_id: String = sqlx::query_scalar(
            "SELECT id FROM jobs WHERE revision_id = ? AND owner_id = ? ORDER BY created_at DESC LIMIT 1",
        )
        .bind(&rev_id)
        .bind(&owner_str)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or_default();
        tx.commit().await?;
        return Ok((rev_id, rev_num, job_id, true));
    }

    let doc_row = sqlx::query(
        "SELECT active_revision, visibility FROM documents WHERE id = ? AND owner_id = ? LIMIT 1",
    )
    .bind(document_id)
    .bind(&owner_str)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(doc_row) = doc_row else {
        return Err(RepoError::NotFound);
    };
    let visibility: String = doc_row.try_get("visibility")?;
    if visibility != "active" {
        return Err(RepoError::NotFound);
    }
    let current_active: Option<i64> = doc_row.try_get("active_revision")?;
    if let Some(expected) = expected_active_revision
        && current_active != Some(expected)
    {
        return Err(RepoError::StaleRevision);
    }

    let latest = sqlx::query(
        "SELECT revision_number, content_hash, blob_key FROM revisions
         WHERE document_id = ? AND owner_id = ?
         ORDER BY revision_number DESC LIMIT 1",
    )
    .bind(document_id)
    .bind(&owner_str)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RepoError::NotFound)?;

    let next_rev_num: i64 = latest.try_get::<i64, _>("revision_number")? + 1;
    let content_hash: String = latest.try_get("content_hash")?;
    let blob_key: String = latest.try_get("blob_key")?;
    let now = utc_now_iso8601();
    let expires_at = utc_offset_iso8601(UPLOAD_IDEMPOTENCY_TTL_SECS);
    let rev_id = format!("rev_{}", Uuid::new_v4().simple());
    let job_id = format!("job_{}", Uuid::new_v4().simple());
    let idem_id = format!("idem_{}", Uuid::new_v4().simple());

    sqlx::query(
        "INSERT INTO revisions
         (id, document_id, owner_id, revision_number, content_hash, parser_profile, blob_key, import_state, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, 'queued', ?, ?)",
    )
    .bind(&rev_id)
    .bind(document_id)
    .bind(&owner_str)
    .bind(next_rev_num)
    .bind(&content_hash)
    .bind(parser_profile)
    .bind(&blob_key)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO jobs
         (id, owner_id, job_type, revision_id, stage, attempts, max_attempts, next_attempt_at, created_at, updated_at)
         VALUES (?, ?, 'ingest_document', ?, 'queued', 0, 3, ?, ?, ?)",
    )
    .bind(&job_id)
    .bind(&owner_str)
    .bind(&rev_id)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO idempotency
         (id, owner_id, route, idempotency_key, request_digest, target_id, expires_at, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&idem_id)
    .bind(&owner_str)
    .bind(route)
    .bind(idempotency_key)
    .bind(request_digest)
    .bind(&rev_id)
    .bind(&expires_at)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok((rev_id, next_rev_num, job_id, false))
}

/// Dead-letter job entry isolated in terminal `failed` stage (`Agent.md` §7/§8).
#[derive(Debug, Clone, Serialize)]
pub struct DeadLetterJobView {
    pub job_id: String,
    pub job_type: String,
    pub revision_id: Option<String>,
    pub document_id: Option<String>,
    pub attempts: i64,
    pub max_attempts: i64,
    pub error_code: Option<String>,
    pub updated_at: String,
}

/// Atomically claim the next due queued job (or expired running lease with attempts left).
///
/// First reaps any expired `running` jobs whose `attempts >= max_attempts` straight
/// into terminal dead-letter `failed` (`LEASE_EXHAUSTED`) so crash-looping documents
/// can never be retried forever.
pub async fn claim_next_due_job(
    pool: &SqlitePool,
    lease_secs: u64,
) -> Result<Option<ClaimedJob>, RepoError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let now = utc_now_iso8601();
    let lease_expiry = utc_offset_iso8601(i64::try_from(lease_secs).unwrap_or(60));
    let lease_token = format!("lease_{}", Uuid::new_v4().simple());

    // Dead-letter any abandoned running jobs that already exhausted max_attempts.
    let exhausted_revisions: Vec<String> = sqlx::query_scalar(
        "SELECT revision_id FROM jobs
         WHERE job_type = 'ingest_document'
           AND stage = 'running'
           AND lease_expires_at IS NOT NULL
           AND lease_expires_at <= ?
           AND attempts >= max_attempts
           AND revision_id IS NOT NULL",
    )
    .bind(&now)
    .fetch_all(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE jobs
         SET stage = 'failed', lease_token = NULL, lease_expires_at = NULL, error_code = 'LEASE_EXHAUSTED', updated_at = ?
         WHERE job_type = 'ingest_document'
           AND stage = 'running'
           AND lease_expires_at IS NOT NULL
           AND lease_expires_at <= ?
           AND attempts >= max_attempts",
    )
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    for rev_id in exhausted_revisions {
        sqlx::query(
            "UPDATE revisions
             SET import_state = 'failed', error_code = 'LEASE_EXHAUSTED', updated_at = ?
             WHERE id = ? AND import_state != 'ready'",
        )
        .bind(&now)
        .bind(rev_id)
        .execute(&mut *tx)
        .await?;
    }

    let candidate: Option<String> = sqlx::query_scalar(
        "SELECT id FROM jobs
         WHERE job_type = 'ingest_document'
           AND attempts < max_attempts
           AND (
                (stage = 'queued' AND next_attempt_at <= ?)
                OR (stage = 'running' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?)
           )
         ORDER BY next_attempt_at ASC, created_at ASC
         LIMIT 1",
    )
    .bind(&now)
    .bind(&now)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(job_id) = candidate else {
        tx.commit().await?;
        return Ok(None);
    };

    let updated = sqlx::query(
        "UPDATE jobs
         SET stage = 'running', attempts = attempts + 1, lease_token = ?, lease_expires_at = ?, updated_at = ?
         WHERE id = ?
           AND attempts < max_attempts
           AND (
                (stage = 'queued' AND next_attempt_at <= ?)
                OR (stage = 'running' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?)
           )",
    )
    .bind(&lease_token)
    .bind(&lease_expiry)
    .bind(&now)
    .bind(&job_id)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(None);
    }

    let row = sqlx::query(
        "SELECT j.id, j.owner_id, j.revision_id, j.attempts, j.max_attempts,
                r.document_id, r.revision_number, r.blob_key, r.content_hash,
                d.kind, d.active_revision
         FROM jobs j
         INNER JOIN revisions r ON r.id = j.revision_id AND r.owner_id = j.owner_id
         INNER JOIN documents d ON d.id = r.document_id AND d.owner_id = r.owner_id
         WHERE j.id = ?
         LIMIT 1",
    )
    .bind(&job_id)
    .fetch_optional(&mut *tx)
    .await?;

    tx.commit().await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let owner_raw: String = row.try_get("owner_id")?;
    let owner_id = OwnerId::parse(&owner_raw)
        .map_err(|_| RepoError::InvalidInput("stored owner_id invalid"))?;

    Ok(Some(ClaimedJob {
        job_id: row.try_get("id")?,
        owner_id,
        document_id: row.try_get("document_id")?,
        revision_id: row.try_get("revision_id")?,
        revision_number: row.try_get("revision_number")?,
        expected_previous_revision: row.try_get("active_revision")?,
        kind: row.try_get("kind")?,
        blob_key: row.try_get("blob_key")?,
        content_hash: row.try_get("content_hash")?,
        attempts: row.try_get("attempts")?,
        max_attempts: row.try_get("max_attempts")?,
        lease_token,
    }))
}

/// Extend an active worker lease; returns `false` if another worker reclaimed the job.
pub async fn renew_job_lease(
    pool: &SqlitePool,
    job_id: &str,
    lease_token: &str,
    lease_secs: u64,
) -> Result<bool, RepoError> {
    let now = utc_now_iso8601();
    let expiry = utc_offset_iso8601(i64::try_from(lease_secs).unwrap_or(60));
    let updated = sqlx::query(
        "UPDATE jobs SET lease_expires_at = ?, updated_at = ?
         WHERE id = ? AND lease_token = ? AND stage = 'running'",
    )
    .bind(&expiry)
    .bind(&now)
    .bind(job_id)
    .bind(lease_token)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected() > 0)
}

/// Update revision ingestion stage only if the caller still owns the job lease.
pub async fn update_revision_stage(
    pool: &SqlitePool,
    job_id: &str,
    lease_token: &str,
    revision_id: &str,
    stage: &str,
    page_or_row_count: Option<i64>,
    error_code: Option<&str>,
) -> Result<bool, RepoError> {
    let now = utc_now_iso8601();
    let updated = sqlx::query(
        "UPDATE revisions
         SET import_state = ?,
             page_or_row_count = COALESCE(?, page_or_row_count),
             error_code = ?,
             updated_at = ?
         WHERE id = ?
           AND EXISTS (
               SELECT 1 FROM jobs
               WHERE id = ? AND lease_token = ? AND stage = 'running' AND revision_id = ?
           )",
    )
    .bind(stage)
    .bind(page_or_row_count)
    .bind(error_code)
    .bind(&now)
    .bind(revision_id)
    .bind(job_id)
    .bind(lease_token)
    .bind(revision_id)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected() > 0)
}

/// Mark a job failed (with exponential backoff retry when retryable and attempts remain).
#[allow(clippy::too_many_arguments)]
pub async fn fail_or_retry_job(
    pool: &SqlitePool,
    job_id: &str,
    lease_token: &str,
    revision_id: &str,
    attempts: i64,
    max_attempts: i64,
    error_code: &str,
    retryable: bool,
    terminal_revision_state: &str,
) -> Result<bool, RepoError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let now = utc_now_iso8601();

    let can_retry = retryable && attempts < max_attempts;
    let next_stage = if can_retry { "queued" } else { "failed" };
    let backoff_secs = compute_retry_backoff_secs(attempts);
    let next_attempt_at = if can_retry {
        utc_offset_iso8601(backoff_secs)
    } else {
        now.clone()
    };

    let updated = sqlx::query(
        "UPDATE jobs
         SET stage = ?, lease_token = NULL, lease_expires_at = NULL, next_attempt_at = ?, error_code = ?, updated_at = ?
         WHERE id = ? AND lease_token = ? AND stage = 'running'",
    )
    .bind(next_stage)
    .bind(&next_attempt_at)
    .bind(error_code)
    .bind(&now)
    .bind(job_id)
    .bind(lease_token)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    let rev_state = if can_retry {
        "queued"
    } else {
        terminal_revision_state
    };
    sqlx::query(
        "UPDATE revisions SET import_state = ?, error_code = ?, updated_at = ? WHERE id = ?",
    )
    .bind(rev_state)
    .bind(error_code)
    .bind(&now)
    .bind(revision_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Compute exponential retry backoff in seconds: `5 * 2^attempts`, capped at 300s.
#[must_use]
pub fn compute_retry_backoff_secs(attempts: i64) -> i64 {
    let shift = u32::try_from(attempts.clamp(1, 8)).unwrap_or(1);
    (5_i64.saturating_mul(1_i64 << shift)).min(MAX_RETRY_BACKOFF_SECS)
}

/// List terminal dead-letter (`stage = 'failed'`) jobs for `owner_id`.
pub async fn list_dead_letter_jobs(
    pool: &SqlitePool,
    owner_id: OwnerId,
    limit: i64,
    offset: i64,
) -> Result<(Vec<DeadLetterJobView>, Option<String>), RepoError> {
    let rows = sqlx::query(
        "SELECT j.id, j.job_type, j.revision_id, r.document_id, j.attempts, j.max_attempts, j.error_code, j.updated_at
         FROM jobs j
         LEFT JOIN revisions r ON r.id = j.revision_id AND r.owner_id = j.owner_id
         WHERE j.owner_id = ? AND j.stage = 'failed'
         ORDER BY j.updated_at DESC, j.id ASC
         LIMIT ? OFFSET ?",
    )
    .bind(owner_id.to_string())
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(DeadLetterJobView {
            job_id: row.try_get("id")?,
            job_type: row.try_get("job_type")?,
            revision_id: row.try_get("revision_id")?,
            document_id: row.try_get("document_id")?,
            attempts: row.try_get("attempts")?,
            max_attempts: row.try_get("max_attempts")?,
            error_code: row.try_get("error_code")?,
            updated_at: row.try_get("updated_at")?,
        });
    }

    let next_cursor = next_offset_cursor(offset, limit, items.len());
    Ok((items, next_cursor))
}

/// Requeue one owner-scoped dead-letter (`stage = 'failed'`) job if its document is still active.
pub async fn replay_dead_letter_job(
    pool: &SqlitePool,
    owner_id: OwnerId,
    job_id: &str,
) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;
    let owner_str = owner_id.to_string();
    let now = utc_now_iso8601();

    let row = sqlx::query(
        "SELECT j.stage, j.revision_id, d.visibility, r.import_state
         FROM jobs j
         LEFT JOIN revisions r ON r.id = j.revision_id AND r.owner_id = j.owner_id
         LEFT JOIN documents d ON d.id = r.document_id AND d.owner_id = r.owner_id
         WHERE j.id = ? AND j.owner_id = ?
         LIMIT 1",
    )
    .bind(job_id)
    .bind(&owner_str)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(row) = row else {
        return Err(RepoError::NotFound);
    };
    let stage: String = row.try_get("stage")?;
    if stage != "failed" {
        return Err(RepoError::InvalidInput(
            "job is not in dead-letter failed state",
        ));
    }
    let visibility: Option<String> = row.try_get("visibility")?;
    if visibility.as_deref() == Some("tombstoned") {
        return Err(RepoError::NotFound);
    }
    let rev_id: Option<String> = row.try_get("revision_id")?;

    sqlx::query(
        "UPDATE jobs
         SET stage = 'queued', attempts = 0, lease_token = NULL, lease_expires_at = NULL,
             next_attempt_at = ?, error_code = NULL, updated_at = ?
         WHERE id = ? AND owner_id = ? AND stage = 'failed'",
    )
    .bind(&now)
    .bind(&now)
    .bind(job_id)
    .bind(&owner_str)
    .execute(&mut *tx)
    .await?;

    if let Some(revision_id) = rev_id {
        sqlx::query(
            "UPDATE revisions
             SET import_state = 'queued', error_code = NULL, updated_at = ?
             WHERE id = ? AND owner_id = ? AND import_state != 'ready'",
        )
        .bind(&now)
        .bind(revision_id)
        .bind(&owner_str)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// Atomically publish a ready revision only if the worker holds the lease,
/// the document is still active, and `active_revision` matches `expected_previous_revision`.
pub async fn publish_revision_atomic(
    pool: &SqlitePool,
    params: PublishRevisionParams<'_>,
) -> Result<bool, RepoError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let now = utc_now_iso8601();
    let owner_str = params.owner_id.to_string();

    let lease_ok: Option<String> = sqlx::query_scalar(
        "SELECT id FROM jobs WHERE id = ? AND lease_token = ? AND stage = 'running' AND owner_id = ? LIMIT 1",
    )
    .bind(params.job_id)
    .bind(params.lease_token)
    .bind(&owner_str)
    .fetch_optional(&mut *tx)
    .await?;
    if lease_ok.is_none() {
        tx.commit().await?;
        return Ok(false);
    }

    let doc_updated = match params.expected_previous_revision {
        Some(prev) => {
            sqlx::query(
                "UPDATE documents SET active_revision = ?, updated_at = ?
                 WHERE id = ? AND owner_id = ? AND visibility = 'active' AND active_revision = ?",
            )
            .bind(params.revision_number)
            .bind(&now)
            .bind(params.document_id)
            .bind(&owner_str)
            .bind(prev)
            .execute(&mut *tx)
            .await?
        }
        None => {
            sqlx::query(
                "UPDATE documents SET active_revision = ?, updated_at = ?
                 WHERE id = ? AND owner_id = ? AND visibility = 'active' AND active_revision IS NULL",
            )
            .bind(params.revision_number)
            .bind(&now)
            .bind(params.document_id)
            .bind(&owner_str)
            .execute(&mut *tx)
            .await?
        }
    };

    if doc_updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        "UPDATE revisions
         SET import_state = 'ready',
             embedding_profile = ?,
             qdrant_collection = ?,
             vector_count = ?,
             page_or_row_count = ?,
             manifest_hash = ?,
             error_code = NULL,
             updated_at = ?
         WHERE id = ? AND owner_id = ?",
    )
    .bind(params.embedding_profile)
    .bind(params.qdrant_collection)
    .bind(params.vector_count)
    .bind(params.page_or_row_count)
    .bind(params.manifest_hash)
    .bind(&now)
    .bind(params.revision_id)
    .bind(&owner_str)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE jobs
         SET stage = 'completed', lease_token = NULL, lease_expires_at = NULL, error_code = NULL, updated_at = ?
         WHERE id = ? AND lease_token = ?",
    )
    .bind(&now)
    .bind(params.job_id)
    .bind(params.lease_token)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}
