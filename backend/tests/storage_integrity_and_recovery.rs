//! Database integrity, opaque blob storage checks, and backup/restore deletion-replay drill.

use std::path::PathBuf;

use zeo_backend::blob_store::{
    BlobStore, BlobStoreError, LocalBlobStore, generate_blob_key, validate_blob_key,
};
use zeo_backend::clock::utc_now_iso8601;
use zeo_backend::repositories::{auth_repo, documents_repo};
use zeo_backend::{Database, issue_session};
use zeo_security::OwnerId;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct TempStorageDir {
    path: PathBuf,
}

impl TempStorageDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", OwnerId::generate()));
        let _ = std::fs::create_dir_all(&path);
        Self { path }
    }

    fn db_path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn sqlite_url(&self, name: &str) -> String {
        format!(
            "sqlite://{}",
            self.db_path(name).to_string_lossy().replace('\\', "/")
        )
    }

    fn blob_dir(&self) -> PathBuf {
        self.path.join("blobs")
    }
}

impl Drop for TempStorageDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[tokio::test]
async fn sqlite_wal_foreign_keys_and_integrity_check_pass_after_migrations() -> TestResult {
    let tmp = TempStorageDir::new("zeo-integrity");
    let db = Database::connect(&tmp.sqlite_url("zeo.db"), 2, 5_000).await?;
    db.migrate().await?;

    let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(db.pool())
        .await?;
    assert_eq!(journal.to_ascii_lowercase(), "wal");

    let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(db.pool())
        .await?;
    assert_eq!(fk, 1);

    db.verify_integrity().await?;
    db.close().await;
    Ok(())
}

#[tokio::test]
async fn blob_store_blocks_path_traversal_and_verifies_digest_roundtrip() -> TestResult {
    let tmp = TempStorageDir::new("zeo-blobs");
    let store = LocalBlobStore::open(tmp.blob_dir())?;

    for bad_key in [
        "../secret",
        "dir/file",
        "dir\\file",
        "blob.pdf",
        "bad\0key",
        "",
    ] {
        assert_eq!(validate_blob_key(bad_key), Err(BlobStoreError::InvalidKey));
    }

    let payload = b"synthetic-policy-document-bytes".to_vec();
    let blob_key = generate_blob_key("doc");
    let stored = store.put_bytes(&blob_key, &payload, 1024).await?;
    let loaded = store
        .get_bytes(&stored.blob_key, Some(&stored.sha256_hex), 1024)
        .await?;
    assert_eq!(loaded, payload);
    assert_eq!(
        store.get_bytes(&stored.blob_key, Some("0000"), 1024).await,
        Err(BlobStoreError::IntegrityMismatch)
    );
    store.delete(&stored.blob_key).await?;
    assert_eq!(
        store.get_bytes(&stored.blob_key, None, 1024).await,
        Err(BlobStoreError::NotFound)
    );
    Ok(())
}

#[tokio::test]
async fn backup_restore_drill_replays_deletions_without_reviving_content() -> TestResult {
    let tmp = TempStorageDir::new("zeo-restore-drill");
    let live = Database::connect(&tmp.sqlite_url("live.db"), 2, 5_000).await?;
    live.migrate().await?;

    let owner = auth_repo::upsert_owner(live.pool(), "firebase|owner-drill", "Owner").await?;
    let pre_backup_sess = issue_session(&live, owner, 43_200)
        .await
        .map_err(|e| e.to_string())?;
    let now = utc_now_iso8601();

    // Seed an active document before taking the consistent backup.
    sqlx::query(
        "INSERT INTO documents (id, owner_id, kind, display_name, active_revision, visibility, created_at, updated_at)
         VALUES ('doc_pre_backup', ?, 'pdf', 'Contract.pdf', 1, 'active', ?, ?)",
    )
    .bind(owner.to_string())
    .bind(&now)
    .bind(&now)
    .execute(live.pool())
    .await?;

    // Consistent snapshot using SQLite VACUUM INTO (safe online single-file backup).
    let backup_path = tmp
        .db_path("backup.db")
        .to_string_lossy()
        .replace('\\', "/");
    sqlx::query("VACUUM INTO ?1")
        .bind(&backup_path)
        .execute(live.pool())
        .await?;

    // Post-backup deletion recorded in an external deletion ledger.
    let deleted_ids = vec![(owner, "doc_pre_backup".to_owned())];
    documents_repo::tombstone_document(live.pool(), owner, "doc_pre_backup").await?;
    live.close().await;

    // Restore into a separate empty isolated path.
    std::fs::copy(tmp.db_path("backup.db"), tmp.db_path("restored.db"))?;
    let restored = Database::connect(&tmp.sqlite_url("restored.db"), 2, 5_000).await?;
    restored.verify_integrity().await?;

    // Replay post-backup deletions and invalidate all pre-restore sessions before serving traffic.
    for (del_owner, del_doc_id) in deleted_ids {
        documents_repo::tombstone_document(restored.pool(), del_owner, &del_doc_id).await?;
    }
    auth_repo::revoke_all_sessions_for_owner(restored.pool(), owner).await?;

    // Confirm deleted document stays hidden and pre-restore session is revoked.
    let active_docs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM documents WHERE owner_id = ? AND visibility = 'active'",
    )
    .bind(owner.to_string())
    .fetch_one(restored.pool())
    .await?;
    assert_eq!(active_docs, 0);

    let revoked_at: Option<String> =
        sqlx::query_scalar("SELECT revoked_at FROM sessions WHERE id = ?")
            .bind(&pre_backup_sess.session_id)
            .fetch_one(restored.pool())
            .await?;
    assert!(revoked_at.is_some());

    restored.verify_integrity().await?;
    restored.close().await;
    Ok(())
}

#[tokio::test]
async fn foreign_key_violation_is_detected_by_integrity_check() -> TestResult {
    let tmp = TempStorageDir::new("zeo-fk-check");
    let db = Database::connect(&tmp.sqlite_url("corrupt.db"), 2, 5_000).await?;
    db.migrate().await?;

    // Temporarily disable FK enforcement on a single connection to simulate imported corruption.
    let mut conn = db.pool().acquire().await?;
    sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO conversations (id, owner_id, title, created_at, updated_at)
         VALUES ('conv_orphan', '00000000-0000-0000-0000-000000000000', 'Orphan', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut *conn)
        .await?;
    drop(conn);

    assert!(db.verify_integrity().await.is_err());
    db.close().await;
    Ok(())
}
