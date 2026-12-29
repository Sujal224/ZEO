use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use hmac::{Hmac, Mac};
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeo_backend::auth::{CSRF_HEADER_NAME, EDGE_SIGNATURE_HEADER, IDEMPOTENCY_KEY_HEADER};
use zeo_backend::clock::{current_unix_secs, utc_now_iso8601};
use zeo_backend::knowledge::KnowledgeFuture;
use zeo_backend::repositories::auth_repo;
use zeo_backend::{
    AppConfig, AppState, Database, DatabaseStatus, KnowledgeChunk, KnowledgeError, KnowledgeHit,
    KnowledgeSearchScope, KnowledgeStatus, KnowledgeStore, build_router, issue_session,
};
use zeo_engine::port::EngineFuture;
use zeo_engine::types::EVENT_SCHEMA_VERSION;
use zeo_engine::{
    EngineError, EngineEventPayload, EngineHealth, EnginePort, EngineRequest, EngineStreamEvent,
    OutcomeKind, UnavailableEngine,
};
use zeo_security::OwnerId;

type HmacSha256 = Hmac<Sha256>;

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

#[derive(Debug, Default)]
struct RecordingKnowledge {
    deleted_docs: Arc<Mutex<Vec<(OwnerId, String)>>>,
}

impl KnowledgeStore for RecordingKnowledge {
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
        owner_id: OwnerId,
        document_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        let doc = document_id.to_owned();
        let store = Arc::clone(&self.deleted_docs);
        Box::pin(async move {
            if let Ok(mut guard) = store.lock() {
                guard.push((owner_id, doc));
            }
            Ok(())
        })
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
struct DeterministicEngine;

impl EnginePort for DeterministicEngine {
    fn health(&self) -> EngineHealth {
        EngineHealth::Ready
    }

    fn execute<'a>(
        &'a self,
        request: EngineRequest,
        _cancel: CancellationToken,
    ) -> EngineFuture<'a, Result<Vec<EngineStreamEvent>, EngineError>> {
        let run_id = request.scope.run_id;
        let source_id = request
            .scope
            .pinned_sources
            .first()
            .map(|s| s.source_id.clone())
            .unwrap_or_default();
        let revision = request
            .scope
            .pinned_sources
            .first()
            .map(|s| s.revision)
            .unwrap_or(1);
        Box::pin(async move {
            Ok(vec![
                EngineStreamEvent {
                    seq: 1,
                    v: EVENT_SCHEMA_VERSION,
                    run_id,
                    payload: EngineEventPayload::Stage {
                        name: "retrieving".to_owned(),
                    },
                },
                EngineStreamEvent {
                    seq: 2,
                    v: EVENT_SCHEMA_VERSION,
                    run_id,
                    payload: EngineEventPayload::Citation {
                        chunk_id: "chunk_fixture".into(),
                        qdrant_point_id: "point_fixture".into(),
                        source_ref: "S1".to_owned(),
                        source_id,
                        revision,
                        page: Some(2),
                        label: "Policy.pdf".to_owned(),
                        locator: Some("page 2".to_owned()),
                        excerpt: Some("Unopened items return in 30 days.".to_owned()),
                    },
                },
                EngineStreamEvent {
                    seq: 3,
                    v: EVENT_SCHEMA_VERSION,
                    run_id,
                    payload: EngineEventPayload::TextDelta {
                        text: "Unopened items can be returned within 30 days. [S1]".to_owned(),
                    },
                },
                EngineStreamEvent {
                    seq: 4,
                    v: EVENT_SCHEMA_VERSION,
                    run_id,
                    payload: EngineEventPayload::Metrics {
                        retrieval_ms: Some(42),
                        ttft_ms: Some(120),
                        output_tokens: Some(11),
                    },
                },
                EngineStreamEvent {
                    seq: 5,
                    v: EVENT_SCHEMA_VERSION,
                    run_id,
                    payload: EngineEventPayload::RunCompleted {
                        outcome: OutcomeKind::Answer,
                        message_id: "ignored-replaced-by-db".to_owned(),
                        source_refs: vec!["S1".to_owned()],
                    },
                },
            ])
        })
    }
}

#[derive(Debug)]
struct SlowCancelEngine;

impl EnginePort for SlowCancelEngine {
    fn health(&self) -> EngineHealth {
        EngineHealth::Ready
    }

    fn execute<'a>(
        &'a self,
        _request: EngineRequest,
        cancel: CancellationToken,
    ) -> EngineFuture<'a, Result<Vec<EngineStreamEvent>, EngineError>> {
        Box::pin(async move {
            cancel.cancelled().await;
            Err(EngineError::Cancelled)
        })
    }
}

fn config_with(pairs: &[(&str, &str)]) -> Result<AppConfig, zeo_backend::ConfigError> {
    let mut map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    map.entry("ZEO_ALLOWED_OWNER_SUBJECT".to_owned())
        .or_insert_with(|| "test|owner".to_owned());
    AppConfig::from_lookup(|key| map.get(key).cloned())
}

fn sign_edge(
    secret: &str,
    subject: &str,
    display_name: &str,
    ts: u64,
    assertion_id: &str,
) -> String {
    let canonical = format!("v2:{subject}:{display_name}:{ts}:{assertion_id}");
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return String::new();
    };
    mac.update(canonical.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

async fn read_json(resp: axum::response::Response) -> Result<Value, Box<dyn std::error::Error>> {
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(serde_json::from_slice(&bytes)?)
}

fn parse_sse_frames(raw: &str) -> Vec<(u64, String, Value)> {
    let mut out = Vec::new();
    for block in raw.split("\n\n") {
        let trimmed = block.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            continue;
        }
        let mut id = 0u64;
        let mut event = String::new();
        let mut data = String::new();
        for line in trimmed.lines() {
            if let Some(v) = line.strip_prefix("id: ") {
                id = v.parse().unwrap_or(0);
            } else if let Some(v) = line.strip_prefix("event: ") {
                event = v.to_owned();
            } else if let Some(v) = line.strip_prefix("data: ") {
                data = v.to_owned();
            }
        }
        if !data.is_empty()
            && let Ok(json_val) = serde_json::from_str::<Value>(&data)
        {
            out.push((id, event, json_val));
        }
    }
    out
}

async fn seed_ready_doc(
    db: &Database,
    owner_id: OwnerId,
    doc_id: &str,
    rev_id: &str,
    stage: &str,
    active_rev: Option<i64>,
) -> Result<(), sqlx::Error> {
    let now = utc_now_iso8601();
    sqlx::query(
        "INSERT INTO documents (id, owner_id, kind, display_name, active_revision, visibility, created_at, updated_at)
         VALUES (?, ?, 'pdf', 'Policy.pdf', ?, 'active', ?, ?)",
    )
    .bind(doc_id)
    .bind(owner_id.to_string())
    .bind(active_rev)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await?;

    sqlx::query(
        "INSERT INTO revisions (id, document_id, owner_id, revision_number, content_hash, parser_profile, blob_key, import_state, page_or_row_count, qdrant_collection, vector_count, created_at, updated_at)
         VALUES (?, ?, ?, 1, 'sha256:doc', 'pdf-v1', 'blob_opaque_1', ?, 2, 'zeo_text_768_v1', 8, ?, ?)",
    )
    .bind(rev_id)
    .bind(doc_id)
    .bind(owner_id.to_string())
    .bind(stage)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await?;
    Ok(())
}

#[tokio::test]
async fn edge_session_establish_and_logout_enforce_hmac_csrf_and_origin()
-> Result<(), Box<dyn std::error::Error>> {
    let file = TempDbFile::new("zeo-auth");
    let db = Database::connect(&file.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    // Disabled when ZEO_EDGE_ASSERTION_SECRET is unset -> 503
    let cfg_disabled = Arc::new(config_with(&[
        ("ZEO_ENV", "test"),
        ("PUBLIC_ORIGIN", "https://zeo.local"),
    ])?);
    let app_disabled = build_router(
        AppState::new(
            cfg_disabled,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone()),
    );
    let resp = app_disabled
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "subject": "oidc|alice",
                        "display_name": "Alice",
                        "timestamp": current_unix_secs(),
                        "assertion_id": "asrt-disabled-001"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    let secret = "edge-signing-secret-for-tests-only";
    let cfg = Arc::new(config_with(&[
        ("ZEO_ENV", "test"),
        ("PUBLIC_ORIGIN", "https://zeo.local"),
        ("ZEO_EDGE_ASSERTION_SECRET", secret),
        ("ZEO_ALLOWED_OWNER_SUBJECT", "oidc|alice"),
    ])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone())
        .with_knowledge(Arc::new(RecordingKnowledge::default())),
    );

    let now_ts = current_unix_secs();

    // Wrong signature -> 401
    let bad_sig_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .header(EDGE_SIGNATURE_HEADER, "deadbeef")
                .body(Body::from(
                    json!({"subject":"oidc|alice","display_name":"Alice","timestamp":now_ts,"assertion_id":"asrt-bad-sig-001"})
                        .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(bad_sig_resp.status(), StatusCode::UNAUTHORIZED);

    // Non-allowlisted subject -> 401 even with valid HMAC
    let bob_sig = sign_edge(secret, "oidc|bob", "Bob", now_ts, "asrt-bob-001");
    let bob_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .header(EDGE_SIGNATURE_HEADER, bob_sig)
                .body(Body::from(
                    json!({"subject":"oidc|bob","display_name":"Bob","timestamp":now_ts,"assertion_id":"asrt-bob-001"})
                        .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(bob_resp.status(), StatusCode::UNAUTHORIZED);

    // Stale timestamp -> 401
    let stale_ts = now_ts.saturating_sub(300);
    let stale_sig = sign_edge(secret, "oidc|alice", "Alice", stale_ts, "asrt-stale-001");
    let stale_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .header(EDGE_SIGNATURE_HEADER, stale_sig)
                .body(Body::from(
                    json!({"subject":"oidc|alice","display_name":"Alice","timestamp":stale_ts,"assertion_id":"asrt-stale-001"})
                        .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(stale_resp.status(), StatusCode::UNAUTHORIZED);

    // Valid assertion -> 201 + Secure HttpOnly SameSite=Lax cookie
    let sig = sign_edge(secret, "oidc|alice", "Alice", now_ts, "asrt-alice-001");
    let ok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .header(EDGE_SIGNATURE_HEADER, sig)
                .body(Body::from(
                    json!({"subject":"oidc|alice","display_name":"Alice","timestamp":now_ts,"assertion_id":"asrt-alice-001"})
                        .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
    let set_cookie = ok_resp
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .ok_or("missing set-cookie")?
        .to_owned();
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    assert!(set_cookie.contains("Secure"));
    let cookie_pair = set_cookie
        .split(';')
        .next()
        .ok_or("malformed cookie")?
        .to_owned();
    let raw_token = cookie_pair
        .split_once('=')
        .map(|(_, v)| v)
        .ok_or("missing token value")?;

    let body = read_json(ok_resp).await?;
    let csrf_token = body["csrf_token"]
        .as_str()
        .ok_or("missing csrf_token")?
        .to_owned();

    // Ensure raw session & CSRF tokens are NOT stored in SQLite
    let stored_hashes: (String, String) =
        sqlx::query_as("SELECT token_hash, csrf_token_hash FROM sessions LIMIT 1")
            .fetch_one(db.pool())
            .await?;
    assert_ne!(stored_hashes.0, raw_token);
    assert_ne!(stored_hashes.1, csrf_token);

    // GET /session returns the exact same stable CSRF token + honest flags
    let get_sess = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/session")
                .header("cookie", &cookie_pair)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(get_sess.status(), StatusCode::OK);
    let sess_json = read_json(get_sess).await?;
    assert_eq!(sess_json["csrf_token"], csrf_token);
    assert_eq!(sess_json["features"]["knowledge_qdrant"], true);
    assert_eq!(sess_json["features"]["engine_ready"], false);
    assert_eq!(sess_json["features"]["document_upload"], false);

    // Logout without CSRF -> 403 CSRF_FAILED
    let bad_logout = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/logout")
                .header("cookie", &cookie_pair)
                .header("origin", "https://zeo.local")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bad_logout.status(), StatusCode::FORBIDDEN);
    assert_eq!(read_json(bad_logout).await?["error"]["code"], "CSRF_FAILED");

    // Logout with mismatched Origin -> 403 CSRF_FAILED
    let bad_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/logout")
                .header("cookie", &cookie_pair)
                .header("origin", "https://evil.example")
                .header(CSRF_HEADER_NAME, &csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

    // Valid logout -> 204, subsequent GET /session -> 401
    let good_logout = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/logout")
                .header("cookie", &cookie_pair)
                .header("origin", "https://zeo.local")
                .header(CSRF_HEADER_NAME, &csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(good_logout.status(), StatusCode::NO_CONTENT);

    let after_logout = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/session")
                .header("cookie", &cookie_pair)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);

    db.close().await;
    Ok(())
}

#[tokio::test]
async fn cross_owner_isolation_and_document_tombstone_work()
-> Result<(), Box<dyn std::error::Error>> {
    let file = TempDbFile::new("zeo-iso");
    let db = Database::connect(&file.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let alice = auth_repo::upsert_owner(db.pool(), "oidc|alice", "Alice").await?;
    let bob = auth_repo::upsert_owner(db.pool(), "oidc|bob", "Bob").await?;
    let sess_a = issue_session(&db, alice, 3600)
        .await
        .map_err(|e| e.to_string())?;
    let sess_b = issue_session(&db, bob, 3600)
        .await
        .map_err(|e| e.to_string())?;
    let cookie_a = format!("zeo_session={}", sess_a.raw_session_token);
    let cookie_b = format!("zeo_session={}", sess_b.raw_session_token);

    seed_ready_doc(&db, alice, "doc_a1", "rev_a1", "ready", Some(1)).await?;
    let now = utc_now_iso8601();
    sqlx::query(
        "INSERT INTO datasets (id, revision_id, owner_id, sheet_id, sheet_name, schema_json, snapshot_key, snapshot_hash, row_count, warnings_json, created_at)
         VALUES ('ds_1', 'rev_a1', ?, 'sheet_1', 'Revenue', '{\"columns\":[\"month\",\"amount\"]}', 'snap_1', 'hash_1', 12, '[]', ?)",
    )
    .bind(alice.to_string())
    .bind(&now)
    .execute(db.pool())
    .await?;

    let recorder = Arc::new(RecordingKnowledge::default());
    let deleted_log = Arc::clone(&recorder.deleted_docs);
    let cfg = Arc::new(config_with(&[
        ("ZEO_ENV", "test"),
        ("PUBLIC_ORIGIN", "http://127.0.0.1:3000"),
    ])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(DeterministicEngine),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone())
        .with_knowledge(recorder),
    );

    // Owner A creates a conversation and runs a deterministic chat citing doc_a1
    let create_cv = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/conversations")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(json!({"title":"Policy Q&A"}).to_string()))?,
        )
        .await?;
    assert_eq!(create_cv.status(), StatusCode::CREATED);
    let cv_id = read_json(create_cv).await?["id"]
        .as_str()
        .ok_or("missing cv id")?
        .to_owned();

    let chat_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-chat-0001")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": cv_id,
                        "message": "What is the return window?",
                        "mode": "documents",
                        "source_ids": ["doc_a1"],
                        "model": "primary",
                        "output": ["text", "citations"]
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(chat_resp.status(), StatusCode::OK);
    let sse_text = String::from_utf8(chat_resp.into_body().collect().await?.to_bytes().to_vec())?;
    let frames = parse_sse_frames(&sse_text);
    assert!(frames.len() >= 6);
    let run_id = frames[0].2["run_id"]
        .as_str()
        .ok_or("missing run_id")?
        .to_owned();
    assert_eq!(frames.last().map(|f| f.1.as_str()), Some("run.completed"));

    // Owner B cannot see or touch ANY of Owner A's resources (all return 404)
    for (method, path) in [
        ("GET", format!("/api/v1/conversations/{cv_id}")),
        ("DELETE", format!("/api/v1/conversations/{cv_id}")),
        ("GET", "/api/v1/documents/doc_a1/status".to_owned()),
        ("GET", "/api/v1/documents/doc_a1/schema".to_owned()),
        ("DELETE", "/api/v1/documents/doc_a1".to_owned()),
        ("GET", format!("/api/v1/runs/{run_id}")),
        ("POST", format!("/api/v1/runs/{run_id}/cancel")),
        ("GET", format!("/api/v1/runs/{run_id}/sources/S1")),
        ("GET", format!("/api/v1/runs/{run_id}/results/res_none")),
        ("GET", "/api/v1/assets/ast_none".to_owned()),
    ] {
        let mut builder = Request::builder()
            .method(method)
            .uri(&path)
            .header("cookie", &cookie_b);
        if method != "GET" {
            builder = builder.header(CSRF_HEADER_NAME, &sess_b.csrf_token);
        }
        let resp = app.clone().oneshot(builder.body(Body::empty())?).await?;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "leak on {method} {path}"
        );
    }

    // Owner A checks document schema, status, models, metrics, and OpenAPI
    let schema_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/documents/doc_a1/schema")
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(schema_resp.status(), StatusCode::OK);
    assert_eq!(
        read_json(schema_resp).await?["sheets"][0]["sheet_name"],
        "Revenue"
    );

    let metrics_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/metrics")
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(metrics_resp.status(), StatusCode::OK);
    let metrics = read_json(metrics_resp).await?;
    assert_eq!(metrics["documents_active"], 1);
    assert_eq!(metrics["runs_completed"], 1);
    assert_eq!(metrics["total_output_tokens"], 11);

    let models_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/models")
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(models_resp.status(), StatusCode::OK);
    let models_json = read_json(models_resp).await?;
    assert_eq!(models_json["models"].as_array().map(Vec::len), Some(1));
    assert_eq!(models_json["models"][0]["status"], "unavailable");

    // Upload without configured ZEO_BLOB_DIR stays honest (503) while enforcing CSRF + Idempotency-Key
    let upload_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-no-blob-01")
                .header("content-type", "multipart/form-data; boundary=emptyb")
                .body(Body::from("--emptyb--\r\n"))?,
        )
        .await?;
    assert_eq!(upload_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    let history = zeo_backend::repositories::conversations_repo::get_conversation_with_messages(
        db.pool(),
        alice,
        &cv_id,
        20,
        0,
    )
    .await?;
    let citation = &history.messages[1].citations[0];
    assert_eq!(citation["excerpt"], "Unopened items return in 30 days.");
    assert_eq!(citation["locator"], "page 2");
    let source =
        zeo_backend::repositories::runs_repo::get_run_source(db.pool(), alice, &run_id, "S1")
            .await?;
    assert_eq!(source.chunk_id.as_deref(), Some("chunk_fixture"));
    assert_eq!(source.qdrant_point_id.as_deref(), Some("point_fixture"));
    // Owner A deletes doc_a1 -> tombstoned, Qdrant cleanup invoked, assistant msg scrubbed
    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/documents/doc_a1")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(del_resp.status(), StatusCode::ACCEPTED);
    let del_json = read_json(del_resp).await?;
    assert_eq!(del_json["status"], "tombstoned");
    assert_eq!(del_json["qdrant_cleanup_status"], "purged");
    if let Ok(guard) = deleted_log.lock() {
        assert_eq!(guard.as_slice(), &[(alice, "doc_a1".to_owned())]);
    }

    // Citation now returns unavailable=true, assistant message content is scrubbed
    let src_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/runs/{run_id}/sources/S1"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(src_resp.status(), StatusCode::OK);
    let src_json = read_json(src_resp).await?;
    assert_eq!(src_json["available"], false);
    assert_eq!(src_json["unavailable_reason"], "source_deleted");

    let conv_after = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/conversations/{cv_id}"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    let conv_json = read_json(conv_after).await?;
    assert_eq!(conv_json["messages"][1]["content"], "");
    assert_eq!(conv_json["messages"][1]["citations"], json!([]));
    assert_eq!(conv_json["messages"][1]["hidden_reason"], "source_deleted");

    // Repeated DELETE is idempotent
    let del_again = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/documents/doc_a1")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(del_again.status(), StatusCode::ACCEPTED);

    db.close().await;
    Ok(())
}

#[tokio::test]
async fn chat_idempotency_validation_and_unavailable_engine_sse_work()
-> Result<(), Box<dyn std::error::Error>> {
    let file = TempDbFile::new("zeo-chat-idem");
    let db = Database::connect(&file.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let owner = auth_repo::upsert_owner(db.pool(), "oidc|alice", "Alice").await?;
    let sess = issue_session(&db, owner, 3600)
        .await
        .map_err(|e| e.to_string())?;
    let cookie = format!("zeo_session={}", sess.raw_session_token);
    seed_ready_doc(&db, owner, "doc_pending", "rev_p1", "indexing", None).await?;

    let cfg = Arc::new(config_with(&[("ZEO_ENV", "test")])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone()),
    );

    let cv_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/conversations")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &sess.csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    let cv_id = read_json(cv_resp).await?["id"]
        .as_str()
        .ok_or("missing cv_id")?
        .to_owned();

    // Missing Idempotency-Key -> 400
    let no_key = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &sess.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"conversation_id":cv_id,"message":"hi","mode":"chat"}).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(no_key.status(), StatusCode::BAD_REQUEST);

    // Grounded mode without source_ids -> 400
    let no_src = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &sess.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-nosrc-001")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"conversation_id":cv_id,"message":"hi","mode":"documents"}).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(no_src.status(), StatusCode::BAD_REQUEST);

    // chart without table -> 400
    let bad_output = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &sess.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-chart-001")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"conversation_id":cv_id,"message":"plot","mode":"chat","output":["chart"]})
                        .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(bad_output.status(), StatusCode::BAD_REQUEST);

    // Unready doc -> 409 SOURCE_NOT_READY
    let not_ready = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &sess.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-unready-01")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"conversation_id":cv_id,"message":"q","mode":"documents","source_ids":["doc_pending"]})
                        .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(not_ready.status(), StatusCode::CONFLICT);
    assert_eq!(
        read_json(not_ready).await?["error"]["code"],
        "SOURCE_NOT_READY"
    );

    // Valid chat against UnavailableEngine -> honest SSE run.failed
    let payload = json!({
        "conversation_id": cv_id,
        "message": "Hello ZEO",
        "mode": "chat",
        "model": "primary",
        "output": ["text"]
    })
    .to_string();

    let first = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &sess.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-replay-001")
                .header("content-type", "application/json")
                .body(Body::from(payload.clone()))?,
        )
        .await?;
    assert_eq!(first.status(), StatusCode::OK);
    assert!(
        first
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("text/event-stream"))
    );
    assert_eq!(
        first
            .headers()
            .get("x-accel-buffering")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );
    let sse = String::from_utf8(first.into_body().collect().await?.to_bytes().to_vec())?;
    let frames = parse_sse_frames(&sse);
    let ids: Vec<u64> = frames.iter().map(|f| f.0).collect();
    assert_eq!(ids, vec![1, 2, 3]);
    assert_eq!(frames[0].1, "run.started");
    assert_eq!(frames[1].1, "stage");
    assert_eq!(frames[2].1, "run.failed");
    assert_eq!(frames[2].2["code"], "DEPENDENCY_UNAVAILABLE");
    assert_eq!(frames[2].2["retryable"], true);
    let run_id = frames[0].2["run_id"]
        .as_str()
        .ok_or("missing run_id")?
        .to_owned();

    // Replay with same key + same payload -> 200 JSON (no duplicate run!)
    let replay = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &sess.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-replay-001")
                .header("content-type", "application/json")
                .body(Body::from(payload))?,
        )
        .await?;
    assert_eq!(replay.status(), StatusCode::OK);
    let replay_json = read_json(replay).await?;
    assert_eq!(replay_json["run_id"], run_id);
    assert_eq!(replay_json["state"], "failed");
    assert_eq!(replay_json["status_url"], format!("/api/v1/runs/{run_id}"));

    // Replay with same key + DIFFERENT payload -> 409 KEY_CONFLICT
    let conflict = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &sess.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-replay-001")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": cv_id,
                        "message": "Different question!",
                        "mode": "chat",
                        "model": "primary",
                        "output": ["text"]
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(read_json(conflict).await?["error"]["code"], "KEY_CONFLICT");

    db.close().await;
    Ok(())
}

#[tokio::test]
async fn chat_cancel_stops_inflight_run_and_openapi_serves_contract()
-> Result<(), Box<dyn std::error::Error>> {
    let file = TempDbFile::new("zeo-cancel");
    let db = Database::connect(&file.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let owner = auth_repo::upsert_owner(db.pool(), "oidc|alice", "Alice").await?;
    let sess = issue_session(&db, owner, 3600)
        .await
        .map_err(|e| e.to_string())?;
    let cookie = format!("zeo_session={}", sess.raw_session_token);

    let cfg = Arc::new(config_with(&[("ZEO_ENV", "test")])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(SlowCancelEngine),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone()),
    );

    // OpenAPI spec is served and contains key paths
    let spec_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/openapi.yaml")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(spec_resp.status(), StatusCode::OK);
    let spec_text = String::from_utf8(spec_resp.into_body().collect().await?.to_bytes().to_vec())?;
    for path in [
        "/api/v1/session",
        "/api/v1/models",
        "/api/v1/documents",
        "/api/v1/conversations",
        "/api/v1/chat",
        "/api/v1/runs/{id}/cancel",
        "/api/v1/metrics",
    ] {
        assert!(spec_text.contains(path), "openapi.yaml missing path {path}");
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let cv_resp = client
        .post(format!("http://{addr}/api/v1/conversations"))
        .header("cookie", &cookie)
        .header(CSRF_HEADER_NAME, &sess.csrf_token)
        .send()
        .await?;
    let cv_id = cv_resp.json::<Value>().await?["id"]
        .as_str()
        .ok_or("missing cv_id")?
        .to_owned();

    // Start streaming chat
    let mut stream_resp = client
        .post(format!("http://{addr}/api/v1/chat"))
        .header("cookie", &cookie)
        .header(CSRF_HEADER_NAME, &sess.csrf_token)
        .header(IDEMPOTENCY_KEY_HEADER, "idem-cancel-001")
        .json(&json!({"conversation_id": cv_id, "message": "wait forever", "mode": "chat"}))
        .send()
        .await?;
    assert_eq!(stream_resp.status(), reqwest::StatusCode::OK);

    // Read first chunk to extract run_id while engine is still blocked
    let first_chunk = stream_resp
        .chunk()
        .await?
        .ok_or("expected initial SSE chunk")?;
    let first_text = String::from_utf8_lossy(&first_chunk);
    let first_frames = parse_sse_frames(&first_text);
    let run_id = first_frames[0].2["run_id"]
        .as_str()
        .ok_or("missing run_id")?
        .to_owned();

    // Cancel active run -> 202
    let cancel_resp = client
        .post(format!("http://{addr}/api/v1/runs/{run_id}/cancel"))
        .header("cookie", &cookie)
        .header(CSRF_HEADER_NAME, &sess.csrf_token)
        .send()
        .await?;
    assert_eq!(cancel_resp.status(), reqwest::StatusCode::ACCEPTED);
    assert_eq!(cancel_resp.json::<Value>().await?["state"], "cancelled");

    // Repeated cancel -> 200 with terminal state
    let cancel_again = client
        .post(format!("http://{addr}/api/v1/runs/{run_id}/cancel"))
        .header("cookie", &cookie)
        .header(CSRF_HEADER_NAME, &sess.csrf_token)
        .send()
        .await?;
    assert_eq!(cancel_again.status(), reqwest::StatusCode::OK);

    // Collect remaining SSE stream and confirm run.cancelled terminal event arrives
    let mut rest = String::new();
    while let Some(chunk) = stream_resp.chunk().await? {
        rest.push_str(&String::from_utf8_lossy(&chunk));
    }
    let combined = format!("{first_text}{rest}");
    let all_frames = parse_sse_frames(&combined);
    assert_eq!(
        all_frames.last().map(|f| f.1.as_str()),
        Some("run.cancelled")
    );

    server.abort();
    db.close().await;
    Ok(())
}
