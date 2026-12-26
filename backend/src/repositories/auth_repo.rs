//! Owner, session, and audit-event SQLite persistence.

use sqlx::{Row, SqlitePool};
use uuid::Uuid;
use zeo_security::OwnerId;

use crate::clock::utc_now_iso8601;
use crate::repositories::RepoError;

/// Authenticated owner + active session row loaded from SQLite.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub session_id: String,
    pub owner_id: OwnerId,
    pub external_subject: String,
    pub display_name: String,
    pub csrf_token_hash: String,
    pub expires_at: String,
}

/// Ensure an owner exists for `external_subject` and return its canonical `OwnerId`.
pub async fn upsert_owner(
    pool: &SqlitePool,
    external_subject: &str,
    display_name: &str,
) -> Result<OwnerId, RepoError> {
    if external_subject.trim().is_empty() || display_name.trim().is_empty() {
        return Err(RepoError::InvalidInput(
            "subject and display_name must not be empty",
        ));
    }
    let now = utc_now_iso8601();
    let candidate_id = OwnerId::generate();

    sqlx::query(
        "INSERT INTO owners (id, external_subject, display_name, created_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT(external_subject) DO UPDATE SET display_name = excluded.display_name",
    )
    .bind(candidate_id.to_string())
    .bind(external_subject.trim())
    .bind(display_name.trim())
    .bind(&now)
    .execute(pool)
    .await?;

    let id_str: String =
        sqlx::query_scalar("SELECT id FROM owners WHERE external_subject = ? LIMIT 1")
            .bind(external_subject.trim())
            .fetch_one(pool)
            .await?;

    OwnerId::parse(&id_str).map_err(|_| RepoError::InvalidInput("stored owner_id is invalid UUID"))
}

/// Store a new server-side session row (hashes only — never raw tokens).
pub async fn create_session(
    pool: &SqlitePool,
    owner_id: OwnerId,
    token_hash: &str,
    csrf_token_hash: &str,
    expires_at: &str,
) -> Result<String, RepoError> {
    let session_id = format!("sess_{}", Uuid::new_v4().simple());
    let now = utc_now_iso8601();

    sqlx::query(
        "INSERT INTO sessions (id, owner_id, token_hash, csrf_token_hash, expires_at, revoked_at, last_seen_at, created_at)
         VALUES (?, ?, ?, ?, ?, NULL, ?, ?)",
    )
    .bind(&session_id)
    .bind(owner_id.to_string())
    .bind(token_hash)
    .bind(csrf_token_hash)
    .bind(expires_at)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;

    Ok(session_id)
}

/// Look up an active, non-revoked, non-expired, non-idle session by SHA-256 token hash.
pub async fn find_active_session_by_token_hash(
    pool: &SqlitePool,
    token_hash: &str,
    now_iso: &str,
    idle_cutoff_iso: &str,
) -> Result<Option<SessionRecord>, RepoError> {
    let row = sqlx::query(
        "SELECT s.id, s.owner_id, o.external_subject, o.display_name, s.csrf_token_hash, s.expires_at
         FROM sessions s
         INNER JOIN owners o ON o.id = s.owner_id
         WHERE s.token_hash = ?
           AND s.revoked_at IS NULL
           AND s.expires_at > ?
           AND s.last_seen_at > ?
         LIMIT 1",
    )
    .bind(token_hash)
    .bind(now_iso)
    .bind(idle_cutoff_iso)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let owner_raw: String = row.try_get("owner_id")?;
    let owner_id = OwnerId::parse(&owner_raw)
        .map_err(|_| RepoError::InvalidInput("stored owner_id is invalid UUID"))?;

    Ok(Some(SessionRecord {
        session_id: row.try_get("id")?,
        owner_id,
        external_subject: row.try_get("external_subject")?,
        display_name: row.try_get("display_name")?,
        csrf_token_hash: row.try_get("csrf_token_hash")?,
        expires_at: row.try_get("expires_at")?,
    }))
}

/// Update `last_seen_at` on an active session.
pub async fn touch_session(
    pool: &SqlitePool,
    session_id: &str,
    owner_id: OwnerId,
) -> Result<(), RepoError> {
    let now = utc_now_iso8601();
    sqlx::query("UPDATE sessions SET last_seen_at = ? WHERE id = ? AND owner_id = ?")
        .bind(&now)
        .bind(session_id)
        .bind(owner_id.to_string())
        .execute(pool)
        .await?;
    Ok(())
}

/// Check whether a specific session is still active (not revoked, not expired, not idle).
pub async fn is_session_active(
    pool: &SqlitePool,
    session_id: &str,
    owner_id: OwnerId,
    now_iso: &str,
    idle_cutoff_iso: &str,
) -> Result<bool, RepoError> {
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM sessions
            WHERE id = ? AND owner_id = ?
              AND revoked_at IS NULL
              AND expires_at > ?
              AND last_seen_at > ?
        )",
    )
    .bind(session_id)
    .bind(owner_id.to_string())
    .bind(now_iso)
    .bind(idle_cutoff_iso)
    .fetch_one(pool)
    .await?;
    Ok(active)
}

/// Revoke every active session belonging to `owner_id` (used for logout-all / recovery).
pub async fn revoke_all_sessions_for_owner(
    pool: &SqlitePool,
    owner_id: OwnerId,
) -> Result<u64, RepoError> {
    let now = utc_now_iso8601();
    let result = sqlx::query(
        "UPDATE sessions SET revoked_at = COALESCE(revoked_at, ?) WHERE owner_id = ? AND revoked_at IS NULL",
    )
    .bind(&now)
    .bind(owner_id.to_string())
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// Atomically consume a one-use edge assertion ID (`true` if newly consumed, `false` if replayed).
pub async fn consume_edge_assertion(
    pool: &SqlitePool,
    assertion_id: &str,
    subject: &str,
    expires_at: &str,
    now_iso: &str,
) -> Result<bool, RepoError> {
    // Bounded cleanup of already-expired assertion IDs keeps the table small.
    let _ = sqlx::query("DELETE FROM used_edge_assertions WHERE expires_at <= ?")
        .bind(now_iso)
        .execute(pool)
        .await;

    let res = sqlx::query(
        "INSERT OR IGNORE INTO used_edge_assertions (assertion_id, subject, expires_at, created_at)
         VALUES (?, ?, ?, ?)",
    )
    .bind(assertion_id.trim())
    .bind(subject.trim())
    .bind(expires_at)
    .bind(now_iso)
    .execute(pool)
    .await?;

    Ok(res.rows_affected() == 1)
}

/// Revoke a session idempotently within owner scope.
pub async fn revoke_session(
    pool: &SqlitePool,
    session_id: &str,
    owner_id: OwnerId,
) -> Result<(), RepoError> {
    let now = utc_now_iso8601();
    sqlx::query(
        "UPDATE sessions SET revoked_at = COALESCE(revoked_at, ?) WHERE id = ? AND owner_id = ?",
    )
    .bind(&now)
    .bind(session_id)
    .bind(owner_id.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

/// Append a redacted operational audit event (never pass raw secrets or doc contents).
#[allow(clippy::too_many_arguments)]
pub async fn write_audit_event(
    pool: &SqlitePool,
    owner_id: Option<OwnerId>,
    request_id: Option<&str>,
    event_type: &str,
    resource_type: Option<&str>,
    resource_id: Option<&str>,
    outcome: &str,
    metadata_json: &str,
) -> Result<(), RepoError> {
    let id = format!("aud_{}", Uuid::new_v4().simple());
    let now = utc_now_iso8601();
    sqlx::query(
        "INSERT INTO audit_events
         (id, owner_id, request_id, event_type, resource_type, resource_id, outcome, metadata_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(owner_id.map(|o| o.to_string()))
    .bind(request_id)
    .bind(event_type)
    .bind(resource_type)
    .bind(resource_id)
    .bind(outcome)
    .bind(metadata_json)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(())
}
