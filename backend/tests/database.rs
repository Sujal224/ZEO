use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeo_backend::knowledge::KnowledgeFuture;
use zeo_backend::{
    AppConfig, AppState, Database, DatabaseStatus, KnowledgeChunk, KnowledgeError, KnowledgeHit,
    KnowledgeSearchScope, KnowledgeStatus, KnowledgeStore, build_router,
};
use zeo_engine::port::EngineFuture;
use zeo_engine::{EngineError, EngineHealth, EnginePort, EngineRequest, EngineStreamEvent};
use zeo_security::OwnerId;

#[derive(Debug)]
struct ReadyStubKnowledge;

impl KnowledgeStore for ReadyStubKnowledge {
    fn health(&self) -> KnowledgeFuture<'_, KnowledgeStatus> {
        Box::pin(async { KnowledgeStatus::Ready })
    }

    fn ensure_collection(&self) -> KnowledgeFuture<'_, Result<(), KnowledgeError>> {
        Box::pin(async { Ok(()) })
    }

    fn upsert_chunks<'a>(
        &'a self,
        _chunks: Vec<KnowledgeChunk>,
    ) -> KnowledgeFuture<'a, Result<usize, KnowledgeError>> {
        Box::pin(async { Ok(0) })
    }

    fn search<'a>(
        &'a self,
        _scope: &'a KnowledgeSearchScope,
        _query_vector: Vec<f32>,
        _limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn delete_document<'a>(
        &'a self,
        _owner_id: OwnerId,
        _document_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        Box::pin(async { Ok(()) })
    }

    fn delete_revision<'a>(
        &'a self,
        _owner_id: OwnerId,
        _revision_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Debug)]
struct ReadyStubEngine;

impl EnginePort for ReadyStubEngine {
    fn health(&self) -> EngineHealth {
        EngineHealth::Ready
    }

    fn execute<'a>(
        &'a self,
        _request: EngineRequest,
        _cancel: CancellationToken,
    ) -> EngineFuture<'a, Result<Vec<EngineStreamEvent>, EngineError>> {
        Box::pin(async {
            Err(EngineError::Unavailable {
                reason: "test-only".to_owned(),
            })
        })
    }
}

struct TempDbFile {
    path: PathBuf,
}

impl TempDbFile {
    fn new(prefix: &str) -> Self {
        let name = format!("{prefix}-{}.db", OwnerId::generate());
        Self {
            path: std::env::temp_dir().join(name),
        }
    }

    fn sqlite_url(&self) -> String {
        let normalized = self.path.to_string_lossy().replace('\\', "/");
        format!("sqlite://{normalized}")
    }
}

impl Drop for TempDbFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(format!("{}-wal", self.path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", self.path.display()));
    }
}

fn test_config() -> Result<AppConfig, zeo_backend::ConfigError> {
    let map: HashMap<String, String> = [
        ("ZEO_ENV", "test"),
        ("ZEO_BIND_HOST", "127.0.0.1"),
        ("ZEO_BIND_PORT", "8080"),
        ("ZEO_ALLOWED_OWNER_SUBJECT", "test|owner"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    AppConfig::from_lookup(|key| map.get(key).cloned())
}

#[tokio::test]
async fn sqlite_wal_pragmas_migrations_and_schema_tables_work()
-> Result<(), Box<dyn std::error::Error>> {
    let file = TempDbFile::new("zeo-schema");
    let db = Database::connect(&file.sqlite_url(), 3, 5_000).await?;

    // Running migrate twice confirms idempotency.
    db.migrate().await?;
    db.migrate().await?;

    let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(db.pool())
        .await?;
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

    let fk_enabled: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(db.pool())
        .await?;
    assert_eq!(fk_enabled, 1);

    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '_sqlx_%' ORDER BY name",
    )
    .fetch_all(db.pool())
    .await?;

    let expected = [
        "assets",
        "audit_events",
        "conversations",
        "datasets",
        "documents",
        "idempotency",
        "jobs",
        "messages",
        "owners",
        "revisions",
        "run_sources",
        "runs",
        "sessions",
        "usage_records",
        "results",
        "workbooks",
        "formula_cells",
        "formula_approvals",
        "analytics_plans",
        "analytics_result_provenance",
        "workbook_relationships",
    ];
    for table in expected {
        assert!(
            tables.iter().any(|t| t == table),
            "missing expected table: {table}"
        );
    }
    assert!(
        !tables.iter().any(|t| t == "chunks"),
        "chunks table must be removed after migration 0002 (Qdrant owns chunk text & vectors)"
    );

    let revision_cols: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('revisions')")
            .fetch_all(db.pool())
            .await?;
    assert!(revision_cols.iter().any(|c| c == "qdrant_collection"));
    assert!(revision_cols.iter().any(|c| c == "vector_count"));

    let run_source_cols: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('run_sources')")
            .fetch_all(db.pool())
            .await?;
    assert!(run_source_cols.iter().any(|c| c == "qdrant_point_id"));

    let dataset_cols: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('datasets')")
            .fetch_all(db.pool())
            .await?;
    assert!(dataset_cols.iter().any(|c| c == "workbook_id"));
    assert!(dataset_cols.iter().any(|c| c == "sheet_index"));
    assert!(dataset_cols.iter().any(|c| c == "snapshot_format"));

    let workbook_cols: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('workbooks')")
            .fetch_all(db.pool())
            .await?;
    for col in [
        "id",
        "revision_id",
        "owner_id",
        "schema_version",
        "snapshot_format",
        "snapshot_key",
        "snapshot_hash",
        "date_system",
        "sheet_count",
        "hidden_sheet_count",
        "total_row_count",
        "has_formulas",
        "warnings_json",
        "manifest_json",
    ] {
        assert!(
            workbook_cols.iter().any(|c| c == col),
            "missing workbooks column: {col}"
        );
    }

    assert_eq!(db.check_health().await, DatabaseStatus::Ready);
    db.close().await;
    assert!(matches!(
        db.check_health().await,
        DatabaseStatus::Unavailable { .. }
    ));
    Ok(())
}

#[tokio::test]
async fn composite_foreign_keys_block_cross_owner_references_and_invalid_states()
-> Result<(), Box<dyn std::error::Error>> {
    let file = TempDbFile::new("zeo-fk");
    let db = Database::connect(&file.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let now = "2026-12-19T16:00:00Z";
    let owner_a = OwnerId::generate().to_string();
    let owner_b = OwnerId::generate().to_string();

    sqlx::query(
        "INSERT INTO owners (id, external_subject, display_name, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(&owner_a)
    .bind("oidc|alice")
    .bind("Alice")
    .bind(now)
    .execute(db.pool())
    .await?;
    sqlx::query(
        "INSERT INTO owners (id, external_subject, display_name, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(&owner_b)
    .bind("oidc|bob")
    .bind("Bob")
    .bind(now)
    .execute(db.pool())
    .await?;

    // Owner A creates a document
    sqlx::query(
        "INSERT INTO documents (id, owner_id, kind, display_name, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind("doc_a1")
    .bind(&owner_a)
    .bind("pdf")
    .bind("Policy.pdf")
    .bind(now)
    .bind(now)
    .execute(db.pool())
    .await?;

    // Cross-owner revision referencing Owner A's document with Owner B's owner_id MUST fail
    let cross_owner_insert = sqlx::query(
        "INSERT INTO revisions (id, document_id, owner_id, revision_number, content_hash, parser_profile, blob_key, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind("rev_bad")
    .bind("doc_a1")
    .bind(&owner_b)
    .bind(1_i64)
    .bind("hash_1")
    .bind("pdf-v1")
    .bind("blob_opaque_1")
    .bind(now)
    .bind(now)
    .execute(db.pool())
    .await;
    assert!(cross_owner_insert.is_err());

    // Invalid document kind MUST fail CHECK constraint
    let bad_kind = sqlx::query(
        "INSERT INTO documents (id, owner_id, kind, display_name, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind("doc_bad")
    .bind(&owner_a)
    .bind("exe")
    .bind("malware.exe")
    .bind(now)
    .bind(now)
    .execute(db.pool())
    .await;
    assert!(bad_kind.is_err());

    // Duplicate idempotency key for same owner+route MUST fail
    sqlx::query(
        "INSERT INTO idempotency (id, owner_id, route, idempotency_key, request_digest, target_id, expires_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind("idem_1")
    .bind(&owner_a)
    .bind("POST /api/v1/chat")
    .bind("key_1")
    .bind("digest_1")
    .bind("run_1")
    .bind("2026-12-20T16:00:00Z")
    .bind(now)
    .execute(db.pool())
    .await?;

    let duplicate_idem = sqlx::query(
        "INSERT INTO idempotency (id, owner_id, route, idempotency_key, request_digest, target_id, expires_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind("idem_2")
    .bind(&owner_a)
    .bind("POST /api/v1/chat")
    .bind("key_1")
    .bind("digest_2")
    .bind("run_2")
    .bind("2026-12-20T16:00:00Z")
    .bind(now)
    .execute(db.pool())
    .await;
    assert!(duplicate_idem.is_err());

    // Atomic transaction rollback leaves zero partial rows
    let mut tx = db.pool().begin().await?;
    sqlx::query(
        "INSERT INTO conversations (id, owner_id, title, created_at, updated_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind("cv_rollback")
    .bind(&owner_a)
    .bind("Should disappear")
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.rollback().await?;

    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM conversations WHERE id = 'cv_rollback'")
            .fetch_one(db.pool())
            .await?;
    assert_eq!(count, 0);

    db.close().await;
    Ok(())
}

#[tokio::test]
async fn ready_endpoint_tracks_live_sqlite_health() -> Result<(), Box<dyn std::error::Error>> {
    let file = TempDbFile::new("zeo-ready");
    let db = Database::connect(&file.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let config = Arc::new(test_config()?);
    let state = AppState::new(
        config,
        Arc::new(ReadyStubEngine),
        DatabaseStatus::NotConfigured,
        CancellationToken::new(),
    )
    .with_database(db.clone())
    .with_knowledge(Arc::new(ReadyStubKnowledge));
    let app = build_router(state);

    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/ready").body(Body::empty())?)
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(json["status"], "ready");
    assert_eq!(json["components"]["database"]["status"], "ready");
    assert_eq!(json["components"]["knowledge"]["status"], "ready");

    // Closing the live pool immediately transitions /ready to 503
    db.close().await;
    let resp = app
        .oneshot(Request::builder().uri("/ready").body(Body::empty())?)
        .await?;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(json["status"], "not_ready");
    assert_eq!(json["components"]["database"]["status"], "unavailable");
    Ok(())
}
