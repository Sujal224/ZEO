//! Owner-scoped conversation and message history repository.

use serde::Serialize;
use sqlx::{Row, SqlitePool};
use uuid::Uuid;
use zeo_security::OwnerId;

use crate::clock::utc_now_iso8601;
use crate::repositories::{RepoError, next_offset_cursor};

/// Summary entry returned by `GET /api/v1/conversations`.
#[derive(Debug, Clone, Serialize)]
pub struct ConversationSummary {
    pub id: String,
    pub title: Option<String>,
    pub message_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

/// Paged message returned by `GET /api/v1/conversations/{id}`.
#[derive(Debug, Clone, Serialize)]
pub struct MessageRecord {
    pub id: String,
    pub sequence_number: i64,
    pub role: String,
    pub content: String,
    pub outcome: Option<String>,
    pub status: String,
    pub run_id: Option<String>,
    pub citations: Vec<serde_json::Value>,
    pub reports: Vec<serde_json::Value>,
    pub hidden_reason: Option<String>,
    pub created_at: String,
}

/// Conversation detail response with paged messages.
#[derive(Debug, Clone, Serialize)]
pub struct ConversationDetail {
    pub id: String,
    pub title: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub messages: Vec<MessageRecord>,
    pub next_cursor: Option<String>,
}

/// Create a new owner-scoped conversation.
pub async fn create_conversation(
    pool: &SqlitePool,
    owner_id: OwnerId,
    title: Option<&str>,
) -> Result<ConversationSummary, RepoError> {
    let id = format!("cv_{}", Uuid::new_v4().simple());
    let now = utc_now_iso8601();
    let trimmed_title = title.map(str::trim).filter(|s| !s.is_empty());

    sqlx::query(
        "INSERT INTO conversations (id, owner_id, title, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(owner_id.to_string())
    .bind(trimmed_title)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;

    Ok(ConversationSummary {
        id,
        title: trimmed_title.map(str::to_owned),
        message_count: 0,
        created_at: now.clone(),
        updated_at: now,
    })
}

/// List conversations belonging to `owner_id` with cursor pagination.
pub async fn list_conversations(
    pool: &SqlitePool,
    owner_id: OwnerId,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ConversationSummary>, Option<String>), RepoError> {
    let rows = sqlx::query(
        "SELECT c.id, c.title, c.created_at, c.updated_at,
                (SELECT COUNT(*) FROM messages m WHERE m.conversation_id = c.id AND m.owner_id = c.owner_id) AS message_count
         FROM conversations c
         WHERE c.owner_id = ?
         ORDER BY c.updated_at DESC, c.id ASC
         LIMIT ? OFFSET ?",
    )
    .bind(owner_id.to_string())
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(ConversationSummary {
            id: row.try_get("id")?,
            title: row.try_get("title")?,
            message_count: row.try_get("message_count")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        });
    }

    let next_cursor = next_offset_cursor(offset, limit, items.len());
    Ok((items, next_cursor))
}

/// Load a conversation and its paged messages. Hidden messages scrub content.
pub async fn get_conversation_with_messages(
    pool: &SqlitePool,
    owner_id: OwnerId,
    conversation_id: &str,
    limit: i64,
    offset: i64,
) -> Result<ConversationDetail, RepoError> {
    let conv_row = sqlx::query(
        "SELECT id, title, created_at, updated_at
         FROM conversations
         WHERE id = ? AND owner_id = ?
         LIMIT 1",
    )
    .bind(conversation_id)
    .bind(owner_id.to_string())
    .fetch_optional(pool)
    .await?;

    let Some(conv_row) = conv_row else {
        return Err(RepoError::NotFound);
    };

    let msg_rows = sqlx::query(
        "SELECT id, sequence_number, role, content, outcome, status, run_id, hidden_reason, created_at,
          (SELECT json_group_array(json(s.locator_json)) FROM run_sources s
           JOIN documents d ON d.id=s.document_id AND d.owner_id=s.owner_id
           WHERE s.owner_id=m.owner_id AND s.run_id=m.run_id AND d.visibility='active'
           AND m.role='assistant' AND m.hidden_reason IS NULL AND json_extract(s.locator_json,'$.ref') IS NOT NULL) citations,
          (SELECT json_group_array(json(r.provenance_json)) FROM results r
           WHERE r.owner_id=m.owner_id AND r.run_id=m.run_id AND r.result_type='analytics' AND r.blob_key='inline'
           AND m.role='assistant' AND m.hidden_reason IS NULL
           AND NOT EXISTS (
             SELECT 1 FROM run_sources ds
             JOIN documents dd ON dd.id=ds.document_id AND dd.owner_id=ds.owner_id
             WHERE ds.run_id=r.run_id AND ds.owner_id=r.owner_id AND dd.visibility<>'active'
           )) reports
         FROM messages m
         WHERE conversation_id = ? AND owner_id = ?
         ORDER BY sequence_number ASC
         LIMIT ? OFFSET ?",
    )
    .bind(conversation_id)
    .bind(owner_id.to_string())
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    let mut messages = Vec::with_capacity(msg_rows.len());
    for row in msg_rows {
        let hidden_reason: Option<String> = row.try_get("hidden_reason")?;
        let raw_content: String = row.try_get("content")?;
        // Never emit content from assistant messages whose source was tombstoned.
        let content = if hidden_reason.is_some() {
            String::new()
        } else {
            raw_content
        };
        messages.push(MessageRecord {
            id: row.try_get("id")?,
            sequence_number: row.try_get("sequence_number")?,
            role: row.try_get("role")?,
            content,
            outcome: row.try_get("outcome")?,
            status: row.try_get("status")?,
            run_id: row.try_get("run_id")?,
            citations: serde_json::from_str(row.try_get("citations")?).unwrap_or_default(),
            reports: serde_json::from_str(row.try_get("reports")?).unwrap_or_default(),
            hidden_reason,
            created_at: row.try_get("created_at")?,
        });
    }

    let next_cursor = next_offset_cursor(offset, limit, messages.len());
    Ok(ConversationDetail {
        id: conv_row.try_get("id")?,
        title: conv_row.try_get("title")?,
        created_at: conv_row.try_get("created_at")?,
        updated_at: conv_row.try_get("updated_at")?,
        messages,
        next_cursor,
    })
}

/// Delete an owner-scoped conversation (cascades messages and runs via FK).
pub async fn delete_conversation(
    pool: &SqlitePool,
    owner_id: OwnerId,
    conversation_id: &str,
) -> Result<(), RepoError> {
    let result = sqlx::query("DELETE FROM conversations WHERE id = ? AND owner_id = ?")
        .bind(conversation_id)
        .bind(owner_id.to_string())
        .execute(pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(RepoError::NotFound);
    }
    Ok(())
}
