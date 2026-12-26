//! AstraCyber Phase 02 — Authorization, tenant isolation, and revocation-linked
//! stream cancellation regression suite.

use std::path::PathBuf;

use tokio_util::sync::CancellationToken;
use zeo_backend::clock::{utc_now_iso8601, utc_offset_iso8601};
use zeo_backend::repositories::{auth_repo, conversations_repo, runs_repo};
use zeo_backend::streaming::ActiveRuns;
use zeo_backend::{Database, issue_session};
use zeo_security::OwnerId;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct TempDbDir {
    path: PathBuf,
}

impl TempDbDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", OwnerId::generate()));
        let _ = std::fs::create_dir_all(&path);
        Self { path }
    }

    fn sqlite_url(&self) -> String {
        format!(
            "sqlite://{}",
            self.path
                .join("zeo.db")
                .to_string_lossy()
                .replace('\\', "/")
        )
    }
}

impl Drop for TempDbDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn phase_02_active_runs_cancel_owner_only_touches_target_owner() {
    let shutdown = CancellationToken::new();
    let registry = ActiveRuns::default();
    let alice = OwnerId::generate();
    let bob = OwnerId::generate();

    let alice_run_1 = registry.register_owned("run-a1", alice, &shutdown);
    let alice_run_2 = registry.register_owned("run-a2", alice, &shutdown);
    let bob_run = registry.register_owned("run-b1", bob, &shutdown);

    assert_eq!(registry.cancel_owner(alice), 2);
    assert!(alice_run_1.is_cancelled());
    assert!(alice_run_2.is_cancelled());
    assert!(
        !bob_run.is_cancelled(),
        "cancelling Alice's runs must never cancel Bob's run"
    );
}

#[tokio::test]
async fn phase_02_session_revocation_marks_session_inactive_immediately() -> TestResult {
    let tmp = TempDbDir::new("zeo-p02-revocation");
    let db = Database::connect(&tmp.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let alice = auth_repo::upsert_owner(db.pool(), "firebase|alice", "Alice").await?;
    let bob = auth_repo::upsert_owner(db.pool(), "firebase|bob", "Bob").await?;
    let sess_a = issue_session(&db, alice, 43_200)
        .await
        .map_err(|e| e.to_string())?;
    let sess_b = issue_session(&db, bob, 43_200)
        .await
        .map_err(|e| e.to_string())?;

    let now = utc_now_iso8601();
    let idle_cutoff = utc_offset_iso8601(-1_800);

    assert!(
        auth_repo::is_session_active(db.pool(), &sess_a.session_id, alice, &now, &idle_cutoff)
            .await?
    );
    // Cross-owner check must never report active.
    assert!(
        !auth_repo::is_session_active(db.pool(), &sess_a.session_id, bob, &now, &idle_cutoff)
            .await?
    );

    // Revoking Alice invalidates Alice without affecting Bob.
    let revoked = auth_repo::revoke_all_sessions_for_owner(db.pool(), alice).await?;
    assert_eq!(revoked, 1);
    assert!(
        !auth_repo::is_session_active(db.pool(), &sess_a.session_id, alice, &now, &idle_cutoff)
            .await?
    );
    assert!(
        auth_repo::is_session_active(db.pool(), &sess_b.session_id, bob, &now, &idle_cutoff)
            .await?
    );

    Ok(())
}

#[tokio::test]
async fn phase_02_conversations_and_metrics_are_strictly_owner_scoped() -> TestResult {
    let tmp = TempDbDir::new("zeo-p02-repos");
    let db = Database::connect(&tmp.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let alice = auth_repo::upsert_owner(db.pool(), "firebase|alice", "Alice").await?;
    let bob = auth_repo::upsert_owner(db.pool(), "firebase|bob", "Bob").await?;

    let conv =
        conversations_repo::create_conversation(db.pool(), alice, Some("Alice Private")).await?;

    // Bob cannot read or delete Alice's conversation.
    assert!(matches!(
        conversations_repo::get_conversation_with_messages(db.pool(), bob, &conv.id, 20, 0).await,
        Err(zeo_backend::repositories::RepoError::NotFound)
    ));
    assert!(matches!(
        conversations_repo::delete_conversation(db.pool(), bob, &conv.id).await,
        Err(zeo_backend::repositories::RepoError::NotFound)
    ));

    // Metrics reflect only each owner's own rows.
    let alice_metrics = runs_repo::get_owner_metrics(db.pool(), alice).await?;
    let bob_metrics = runs_repo::get_owner_metrics(db.pool(), bob).await?;
    assert_eq!(alice_metrics.conversations_total, 1);
    assert_eq!(bob_metrics.conversations_total, 0);

    // Alice can still delete her own conversation.
    conversations_repo::delete_conversation(db.pool(), alice, &conv.id).await?;
    Ok(())
}
