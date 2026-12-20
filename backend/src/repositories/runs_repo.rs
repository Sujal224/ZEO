//! Execution runs, idempotency reservation, citations, results, assets, and metrics repository.

use serde::Serialize;
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use uuid::Uuid;
use zeo_security::OwnerId;

use crate::clock::{utc_now_iso8601, utc_offset_iso8601};
use crate::repositories::RepoError;
use crate::repositories::persistence_repo::{self, ResultProvenanceView};

/// TTL for persisted idempotency keys (Agent.md §6: at least 24 hours).
const IDEMPOTENCY_TTL_SECS: i64 = 86_400;

/// Result of atomically reserving a chat run with an `Idempotency-Key`.
#[derive(Debug, Clone)]
pub enum ReserveChatOutcome {
    /// Fresh run + user message + idempotency key reserved together.
    Created {
        run_id: String,
        user_message_id: String,
    },
    /// Matching key + matching canonical digest already existed.
    Existing { run_id: String, state: String },
}

/// Summary view returned by `GET /api/v1/runs/{id}`.
#[derive(Debug, Clone, Serialize)]
pub struct RunView {
    pub id: String,
    pub conversation_id: String,
    pub model_alias: String,
    pub mode: String,
    pub state: String,
    pub outcome: Option<String>,
    pub failure_code: Option<String>,
    pub committed_answer: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cost_micro_usd: Option<i64>,
    pub source_refs: Vec<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

/// Outcome returned by `finish_run_atomic` indicating the winning DB state.
#[derive(Debug, Clone)]
pub struct FinishRunOutcome {
    pub applied: bool,
    pub state: String,
    pub message_id: Option<String>,
}

/// Citation evidence record returned by `GET /api/v1/runs/{id}/sources/{ref}`.
#[derive(Debug, Clone, Serialize)]
pub struct RunSourceView {
    pub run_id: String,
    pub source_ref: String,
    pub document_id: String,
    pub revision_id: String,
    pub chunk_id: Option<String>,
    pub qdrant_point_id: Option<String>,
    pub result_id: Option<String>,
    pub locator: Value,
    pub evidence_hash: String,
    pub available: bool,
    pub unavailable_reason: Option<String>,
}

/// Stored result metadata returned by `GET /api/v1/runs/{id}/results/{result}`.
#[derive(Debug, Clone, Serialize)]
pub struct RunResultView {
    pub id: String,
    pub run_id: String,
    pub result_type: String,
    pub content_hash: String,
    pub provenance: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analytics_provenance: Option<ResultProvenanceView>,
    pub expires_at: Option<String>,
    pub created_at: String,
}

/// Asset metadata needed to authorize `GET /api/v1/assets/{id}`.
#[derive(Debug, Clone)]
pub struct AssetRecord {
    pub id: String,
    pub run_id: String,
    pub asset_mime: String,
    pub blob_key: String,
    pub content_hash: String,
    pub alt_text: String,
}

/// Aggregate owner metrics returned by `GET /api/v1/metrics` (no private content).
#[derive(Debug, Clone, Serialize)]
pub struct OwnerMetricsView {
    pub documents_active: i64,
    pub conversations_total: i64,
    pub runs_total: i64,
    pub runs_completed: i64,
    pub runs_failed: i64,
    pub runs_cancelled: i64,
    pub total_input_tokens: i64,
    pub total_output_tokens: i64,
}

/// Input parameters for recording a citation source row on a run.
#[derive(Debug, Clone)]
pub struct NewRunSource<'a> {
    pub owner_id: OwnerId,
    pub run_id: &'a str,
    pub source_ref: &'a str,
    pub document_id: &'a str,
    pub revision_id: &'a str,
    pub chunk_id: Option<&'a str>,
    pub qdrant_point_id: Option<&'a str>,
    pub result: Option<(&'a str, &'a Value)>,
    pub locator_json: &'a str,
    pub evidence_hash: &'a str,
}

/// Input parameters for atomic terminal run completion.
#[derive(Debug, Clone)]
pub struct FinishRunParams<'a> {
    pub owner_id: OwnerId,
    pub run_id: &'a str,
    pub conversation_id: &'a str,
    pub target_state: &'a str,
    pub outcome: Option<&'a str>,
    pub failure_code: Option<&'a str>,
    pub assistant_content: Option<&'a str>,
    pub message_status: &'a str,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cost_micro_usd: Option<i64>,
    pub model_alias: &'a str,
}

/// Check idempotency key and reserve a run + user message in ONE atomic transaction.
#[allow(clippy::too_many_arguments)]
pub async fn reserve_chat_run(
    pool: &SqlitePool,
    owner_id: OwnerId,
    conversation_id: &str,
    idempotency_key: &str,
    request_digest: &str,
    model_alias: &str,
    mode: &str,
    user_message: &str,
    proposed_run_id: &str,
) -> Result<ReserveChatOutcome, RepoError> {
    let mut tx = pool.begin().await?;
    let owner_str = owner_id.to_string();
    let route = "POST /api/v1/chat";

    // Ensure the conversation exists and belongs to the authenticated owner.
    let conv_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM conversations WHERE id = ? AND owner_id = ? LIMIT 1")
            .bind(conversation_id)
            .bind(&owner_str)
            .fetch_optional(&mut *tx)
            .await?;
    if conv_exists.is_none() {
        return Err(RepoError::NotFound);
    }

    // Check existing idempotency reservation first.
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
        let target_run_id: String = row.try_get("target_id")?;
        let state: String =
            sqlx::query_scalar("SELECT state FROM runs WHERE id = ? AND owner_id = ? LIMIT 1")
                .bind(&target_run_id)
                .bind(&owner_str)
                .fetch_optional(&mut *tx)
                .await?
                .unwrap_or_else(|| "unknown".to_owned());
        tx.commit().await?;
        return Ok(ReserveChatOutcome::Existing {
            run_id: target_run_id,
            state,
        });
    }

    let now = utc_now_iso8601();
    let expires_at = utc_offset_iso8601(IDEMPOTENCY_TTL_SECS);
    let user_msg_id = format!("msg_{}", Uuid::new_v4().simple());
    let idem_id = format!("idem_{}", Uuid::new_v4().simple());

    sqlx::query(
        "INSERT INTO runs
         (id, owner_id, conversation_id, request_hash, model_alias, mode, state, created_at, started_at)
         VALUES (?, ?, ?, ?, ?, ?, 'accepted', ?, ?)",
    )
    .bind(proposed_run_id)
    .bind(&owner_str)
    .bind(conversation_id)
    .bind(request_digest)
    .bind(model_alias)
    .bind(mode)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    let next_seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(sequence_number), 0) + 1 FROM messages WHERE conversation_id = ? AND owner_id = ?",
    )
    .bind(conversation_id)
    .bind(&owner_str)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO messages
         (id, owner_id, conversation_id, sequence_number, role, content, status, run_id, created_at)
         VALUES (?, ?, ?, ?, 'user', ?, 'complete', ?, ?)",
    )
    .bind(&user_msg_id)
    .bind(&owner_str)
    .bind(conversation_id)
    .bind(next_seq)
    .bind(user_message)
    .bind(proposed_run_id)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE conversations SET updated_at = ? WHERE id = ? AND owner_id = ?")
        .bind(&now)
        .bind(conversation_id)
        .bind(&owner_str)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        "INSERT INTO idempotency
         (id, owner_id, route, idempotency_key, request_digest, target_id, expires_at, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(idem_id)
    .bind(&owner_str)
    .bind(route)
    .bind(idempotency_key)
    .bind(request_digest)
    .bind(proposed_run_id)
    .bind(&expires_at)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(ReserveChatOutcome::Created {
        run_id: proposed_run_id.to_owned(),
        user_message_id: user_msg_id,
    })
}

/// Transition an active run to a non-terminal state (ignores already-terminal runs).
pub async fn transition_run_state(
    pool: &SqlitePool,
    owner_id: OwnerId,
    run_id: &str,
    next_state: &str,
) -> Result<bool, RepoError> {
    let updated = sqlx::query(
        "UPDATE runs
         SET state = ?
         WHERE id = ? AND owner_id = ?
           AND state NOT IN ('completed', 'failed', 'cancelled', 'interrupted')",
    )
    .bind(next_state)
    .bind(run_id)
    .bind(owner_id.to_string())
    .execute(pool)
    .await?;
    Ok(updated.rows_affected() > 0)
}

/// Persist a run-scoped citation source record (including `qdrant_point_id`).
pub async fn record_run_source(pool: &SqlitePool, src: NewRunSource<'_>) -> Result<(), RepoError> {
    let id = format!("rsrc_{}", Uuid::new_v4().simple());
    let now = utc_now_iso8601();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let active:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM documents d JOIN revisions r ON r.document_id=d.id AND r.owner_id=d.owner_id
        WHERE d.id=? AND d.owner_id=? AND d.visibility='active' AND r.id=? AND r.revision_number=d.active_revision AND r.import_state='ready')")
        .bind(src.document_id).bind(src.owner_id.to_string()).bind(src.revision_id).fetch_one(&mut *tx).await?;
    if !active {
        return Err(RepoError::StaleRevision);
    }
    // Small bounded reports are inline in the result envelope, never a client-supplied path.
    if let Some((result_id, report)) = src.result {
        let body = report.to_string();
        sqlx::query("INSERT INTO results(id,owner_id,run_id,result_type,blob_key,content_hash,provenance_json,created_at)
            VALUES(?,?,?,'analytics','inline',?,?,?)")
            .bind(result_id).bind(src.owner_id.to_string()).bind(src.run_id)
            .bind(crate::auth::sha256_hex(body.as_bytes())).bind(body).bind(&now).execute(&mut *tx).await?;
    }
    sqlx::query(
        "INSERT INTO run_sources
         (id, owner_id, run_id, source_ref, document_id, revision_id, chunk_id, result_id, locator_json, evidence_hash, qdrant_point_id, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(src.owner_id.to_string())
    .bind(src.run_id)
    .bind(src.source_ref)
    .bind(src.document_id)
    .bind(src.revision_id)
    .bind(src.chunk_id)
    .bind(src.result.map(|r|r.0))
    .bind(src.locator_json)
    .bind(src.evidence_hash)
    .bind(src.qdrant_point_id)
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Atomically apply the single winning terminal state, optional assistant message, and usage record.
pub async fn finish_run_atomic(
    pool: &SqlitePool,
    params: FinishRunParams<'_>,
) -> Result<FinishRunOutcome, RepoError> {
    let mut tx = pool.begin().await?;
    let owner_str = params.owner_id.to_string();
    let now = utc_now_iso8601();

    let updated = sqlx::query(
        "UPDATE runs
         SET state = ?, outcome = ?, failure_code = ?, input_tokens = ?, output_tokens = ?, cost_micro_usd = ?, finished_at = ?
         WHERE id = ? AND owner_id = ?
           AND state NOT IN ('completed', 'failed', 'cancelled', 'interrupted')",
    )
    .bind(params.target_state)
    .bind(params.outcome)
    .bind(params.failure_code)
    .bind(params.input_tokens)
    .bind(params.output_tokens)
    .bind(params.cost_micro_usd)
    .bind(&now)
    .bind(params.run_id)
    .bind(&owner_str)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        let existing_state: String =
            sqlx::query_scalar("SELECT state FROM runs WHERE id = ? AND owner_id = ? LIMIT 1")
                .bind(params.run_id)
                .bind(&owner_str)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(RepoError::NotFound)?;
        tx.commit().await?;
        return Ok(FinishRunOutcome {
            applied: false,
            state: existing_state,
            message_id: None,
        });
    }

    let mut message_id = None;
    if let Some(content) = params.assistant_content {
        let msg_id = format!("msg_{}", Uuid::new_v4().simple());
        let next_seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sequence_number), 0) + 1 FROM messages WHERE conversation_id = ? AND owner_id = ?",
        )
        .bind(params.conversation_id)
        .bind(&owner_str)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO messages
             (id, owner_id, conversation_id, sequence_number, role, content, outcome, status, run_id, created_at)
             VALUES (?, ?, ?, ?, 'assistant', ?, ?, ?, ?, ?)",
        )
        .bind(&msg_id)
        .bind(&owner_str)
        .bind(params.conversation_id)
        .bind(next_seq)
        .bind(content)
        .bind(params.outcome)
        .bind(params.message_status)
        .bind(params.run_id)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        sqlx::query("UPDATE conversations SET updated_at = ? WHERE id = ? AND owner_id = ?")
            .bind(&now)
            .bind(params.conversation_id)
            .bind(&owner_str)
            .execute(&mut *tx)
            .await?;

        message_id = Some(msg_id);
    }

    if params.input_tokens.is_some()
        || params.output_tokens.is_some()
        || params.cost_micro_usd.is_some()
    {
        let usage_id = format!("use_{}", Uuid::new_v4().simple());
        sqlx::query(
            "INSERT INTO usage_records
             (id, owner_id, run_id, provider_alias, input_tokens, output_tokens, estimated_cost_micro_usd, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(usage_id)
        .bind(&owner_str)
        .bind(params.run_id)
        .bind(params.model_alias)
        .bind(params.input_tokens)
        .bind(params.output_tokens)
        .bind(params.cost_micro_usd)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(FinishRunOutcome {
        applied: true,
        state: params.target_state.to_owned(),
        message_id,
    })
}

/// Request cancellation for an owner-scoped run. Returns `(newly_cancelled, state)`.
pub async fn cancel_run(
    pool: &SqlitePool,
    owner_id: OwnerId,
    run_id: &str,
) -> Result<(bool, String), RepoError> {
    let owner_str = owner_id.to_string();
    let now = utc_now_iso8601();

    let updated = sqlx::query(
        "UPDATE runs
         SET state = 'cancelled', failure_code = 'CANCELLED_BY_USER', finished_at = ?
         WHERE id = ? AND owner_id = ?
           AND state NOT IN ('completed', 'failed', 'cancelled', 'interrupted')",
    )
    .bind(&now)
    .bind(run_id)
    .bind(&owner_str)
    .execute(pool)
    .await?;

    if updated.rows_affected() > 0 {
        return Ok((true, "cancelled".to_owned()));
    }

    let state: String =
        sqlx::query_scalar("SELECT state FROM runs WHERE id = ? AND owner_id = ? LIMIT 1")
            .bind(run_id)
            .bind(&owner_str)
            .fetch_optional(pool)
            .await?
            .ok_or(RepoError::NotFound)?;

    Ok((false, state))
}

/// Fetch one owner-scoped run status and committed answer if available.
pub async fn get_run(
    pool: &SqlitePool,
    owner_id: OwnerId,
    run_id: &str,
) -> Result<RunView, RepoError> {
    let owner_str = owner_id.to_string();
    let row = sqlx::query(
        "SELECT id, conversation_id, model_alias, mode, state, outcome, failure_code,
                input_tokens, output_tokens, cost_micro_usd, created_at, started_at, finished_at
         FROM runs
         WHERE id = ? AND owner_id = ?
         LIMIT 1",
    )
    .bind(run_id)
    .bind(&owner_str)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Err(RepoError::NotFound);
    };

    let answer_row = sqlx::query(
        "SELECT content, hidden_reason FROM messages
         WHERE run_id = ? AND owner_id = ? AND role = 'assistant'
         LIMIT 1",
    )
    .bind(run_id)
    .bind(&owner_str)
    .fetch_optional(pool)
    .await?;

    let committed_answer = match answer_row {
        Some(m) => {
            let hidden: Option<String> = m.try_get("hidden_reason")?;
            if hidden.is_some() {
                None
            } else {
                Some(m.try_get::<String, _>("content")?)
            }
        }
        None => None,
    };

    let source_refs: Vec<String> = sqlx::query_scalar(
        "SELECT source_ref FROM run_sources
         WHERE run_id = ? AND owner_id = ?
         ORDER BY source_ref ASC",
    )
    .bind(run_id)
    .bind(&owner_str)
    .fetch_all(pool)
    .await?;

    Ok(RunView {
        id: row.try_get("id")?,
        conversation_id: row.try_get("conversation_id")?,
        model_alias: row.try_get("model_alias")?,
        mode: row.try_get("mode")?,
        state: row.try_get("state")?,
        outcome: row.try_get("outcome")?,
        failure_code: row.try_get("failure_code")?,
        committed_answer,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        cost_micro_usd: row.try_get("cost_micro_usd")?,
        source_refs,
        created_at: row.try_get("created_at")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
    })
}

/// Fetch one run-scoped source citation (returns unavailable marker if doc was tombstoned).
pub async fn get_run_source(
    pool: &SqlitePool,
    owner_id: OwnerId,
    run_id: &str,
    source_ref: &str,
) -> Result<RunSourceView, RepoError> {
    let row = sqlx::query(
        "SELECT rs.run_id, rs.source_ref, rs.document_id, rs.revision_id,
                rs.chunk_id, rs.qdrant_point_id, rs.result_id, rs.locator_json, rs.evidence_hash,
                d.visibility
         FROM run_sources rs
         INNER JOIN documents d ON d.id = rs.document_id AND d.owner_id = rs.owner_id
         WHERE rs.run_id = ? AND rs.source_ref = ? AND rs.owner_id = ?
         LIMIT 1",
    )
    .bind(run_id)
    .bind(source_ref)
    .bind(owner_id.to_string())
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Err(RepoError::NotFound);
    };

    let visibility: String = row.try_get("visibility")?;
    let available = visibility == "active";
    let locator_str: String = row.try_get("locator_json")?;

    Ok(RunSourceView {
        run_id: row.try_get("run_id")?,
        source_ref: row.try_get("source_ref")?,
        document_id: row.try_get("document_id")?,
        revision_id: row.try_get("revision_id")?,
        chunk_id: row.try_get("chunk_id")?,
        qdrant_point_id: row.try_get("qdrant_point_id")?,
        result_id: row.try_get("result_id")?,
        locator: if available {
            serde_json::from_str(&locator_str).unwrap_or(Value::Null)
        } else {
            Value::Null
        },
        evidence_hash: row.try_get("evidence_hash")?,
        available,
        unavailable_reason: if available {
            None
        } else {
            Some("source_deleted".to_owned())
        },
    })
}

/// Fetch metadata for an owner-scoped run result.
pub async fn get_run_result(
    pool: &SqlitePool,
    owner_id: OwnerId,
    run_id: &str,
    result_id: &str,
) -> Result<RunResultView, RepoError> {
    let row = sqlx::query(
        "SELECT id, run_id, result_type, content_hash, provenance_json, expires_at, created_at
         FROM results
         WHERE id = ? AND run_id = ? AND owner_id = ?
         AND EXISTS (SELECT 1 FROM runs r WHERE r.id=results.run_id AND r.owner_id=results.owner_id AND r.state='completed')
         AND NOT EXISTS (SELECT 1 FROM run_sources s JOIN documents d ON d.id=s.document_id AND d.owner_id=s.owner_id WHERE s.run_id=results.run_id AND d.visibility<>'active')
         LIMIT 1",
    )
    .bind(result_id)
    .bind(run_id)
    .bind(owner_id.to_string())
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Err(RepoError::NotFound);
    };

    let prov_str: String = row.try_get("provenance_json")?;
    let analytics_provenance =
        persistence_repo::get_result_provenance(pool, owner_id, result_id).await?;
    Ok(RunResultView {
        id: row.try_get("id")?,
        run_id: row.try_get("run_id")?,
        result_type: row.try_get("result_type")?,
        content_hash: row.try_get("content_hash")?,
        provenance: serde_json::from_str(&prov_str).unwrap_or(Value::Null),
        analytics_provenance,
        expires_at: row.try_get("expires_at")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Fetch owner-scoped asset metadata.
pub async fn get_asset(
    pool: &SqlitePool,
    owner_id: OwnerId,
    asset_id: &str,
) -> Result<AssetRecord, RepoError> {
    let row = sqlx::query(
        "SELECT id, run_id, asset_mime, blob_key, content_hash, alt_text
         FROM assets
         WHERE id = ? AND owner_id = ?
         LIMIT 1",
    )
    .bind(asset_id)
    .bind(owner_id.to_string())
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Err(RepoError::NotFound);
    };

    Ok(AssetRecord {
        id: row.try_get("id")?,
        run_id: row.try_get("run_id")?,
        asset_mime: row.try_get("asset_mime")?,
        blob_key: row.try_get("blob_key")?,
        content_hash: row.try_get("content_hash")?,
        alt_text: row.try_get("alt_text")?,
    })
}

/// Compute aggregate operational counts and token totals for `owner_id` (no private content).
pub async fn get_owner_metrics(
    pool: &SqlitePool,
    owner_id: OwnerId,
) -> Result<OwnerMetricsView, RepoError> {
    let owner_str = owner_id.to_string();

    let documents_active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM documents WHERE owner_id = ? AND visibility = 'active'",
    )
    .bind(&owner_str)
    .fetch_one(pool)
    .await?;

    let conversations_total: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM conversations WHERE owner_id = ?")
            .bind(&owner_str)
            .fetch_one(pool)
            .await?;

    let runs_row = sqlx::query(
        "SELECT COUNT(*) AS total,
                COALESCE(SUM(CASE WHEN state = 'completed' THEN 1 ELSE 0 END), 0) AS completed,
                COALESCE(SUM(CASE WHEN state = 'failed' THEN 1 ELSE 0 END), 0) AS failed,
                COALESCE(SUM(CASE WHEN state = 'cancelled' THEN 1 ELSE 0 END), 0) AS cancelled,
                COALESCE(SUM(COALESCE(input_tokens, 0)), 0) AS input_tokens,
                COALESCE(SUM(COALESCE(output_tokens, 0)), 0) AS output_tokens
         FROM runs
         WHERE owner_id = ?",
    )
    .bind(&owner_str)
    .fetch_one(pool)
    .await?;

    Ok(OwnerMetricsView {
        documents_active,
        conversations_total,
        runs_total: runs_row.try_get("total")?,
        runs_completed: runs_row.try_get("completed")?,
        runs_failed: runs_row.try_get("failed")?,
        runs_cancelled: runs_row.try_get("cancelled")?,
        total_input_tokens: runs_row.try_get("input_tokens")?,
        total_output_tokens: runs_row.try_get("output_tokens")?,
    })
}
