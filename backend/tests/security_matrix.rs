//! AstraCyber Phase 00 — Security Baseline, Inventory Parity, and Authorization Regression Suite.
//!
//! Independently verifies:
//! 1. 1-to-1 route parity across `contracts/security-matrix.yaml`, `contracts/openapi.yaml`,
//!    and `backend/src/app.rs` (zero unmapped routes, zero stale entries).
//! 2. Unauthenticated denial (`401`), internal-only session establishment (`503`/`401`),
//!    and CSRF enforcement (`403`) on cookie-authenticated mutations.
//! 3. Complete two-owner document journey (session, upload, status, chat, run, source lookup,
//!    result lookup, cancellation, deletion, and post-logout session revocation) with zero
//!    cross-owner data exposure or side effects.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeo_backend::auth::{CSRF_HEADER_NAME, EDGE_SIGNATURE_HEADER, IDEMPOTENCY_KEY_HEADER};
use zeo_backend::clock::current_unix_secs;
use zeo_backend::ingestion_worker::{WorkerStepResult, process_next_job};
use zeo_backend::knowledge::KnowledgeFuture;
use zeo_backend::repositories::auth_repo;
use zeo_backend::{
    AppConfig, AppState, BlobStore, Database, DatabaseStatus, Embedder, KnowledgeChunk,
    KnowledgeError, KnowledgeHit, KnowledgeSearchScope, KnowledgeStatus, KnowledgeStore,
    LocalBlobStore, build_router, issue_session,
};
use zeo_engine::embeddings::{EmbedderStatus, EmbeddingError, EmbeddingFuture};
use zeo_engine::ingestion::IngestionLimits;
use zeo_engine::port::EngineFuture;
use zeo_engine::types::EVENT_SCHEMA_VERSION;
use zeo_engine::{
    EngineError, EngineEventPayload, EngineHealth, EnginePort, EngineRequest, EngineStreamEvent,
    OutcomeKind,
};
use zeo_security::OwnerId;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECURITY_MATRIX_YAML: &str = include_str!("../../contracts/security-matrix.yaml");
const OPENAPI_YAML: &str = include_str!("../../contracts/openapi.yaml");
const APP_RS: &str = include_str!("../src/app.rs");
const RELEASE_EVIDENCE_YAML: &str = include_str!("../../contracts/release-evidence-template.yaml");

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", OwnerId::generate()));
        let _ = std::fs::create_dir_all(&path);
        Self { path }
    }

    fn sqlite_url(&self) -> String {
        let p = self.path.join("zeo.db");
        format!("sqlite://{}", p.to_string_lossy().replace('\\', "/"))
    }

    fn blob_dir(&self) -> PathBuf {
        self.path.join("blobs")
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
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

async fn read_json(resp: axum::response::Response) -> TestResult<Value> {
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(serde_json::from_slice(&bytes)?)
}

fn multipart_body(boundary: &str, filename: &str, bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/pdf\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

fn build_synthetic_two_page_pdf() -> TestResult<Vec<u8>> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });

    let mut page_ids = Vec::new();
    for text in [
        "Page 1 synthetic policy overview.",
        "Page 2 confidential retention rule: keep 30 days.",
    ] {
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 12.into()]),
                Operation::new("Td", vec![72.into(), 720.into()]),
                Operation::new("Tj", vec![Object::string_literal(text)]),
                Operation::new("ET", vec![]),
            ],
        };
        let stream_id = doc.add_object(Stream::new(dictionary! {}, content.encode()?));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => stream_id,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        page_ids.push(page_id);
    }

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => page_ids.into_iter().map(Object::Reference).collect::<Vec<_>>(),
            "Count" => 2,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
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
        chunks: Vec<KnowledgeChunk>,
    ) -> KnowledgeFuture<'a, Result<usize, KnowledgeError>> {
        let n = chunks.len();
        Box::pin(async move { Ok(n) })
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
struct StubEmbedder;

impl Embedder for StubEmbedder {
    fn profile_id(&self) -> &str {
        "stub-768-v1"
    }

    fn dimensions(&self) -> usize {
        768
    }

    fn health(&self) -> EmbeddingFuture<'_, EmbedderStatus> {
        Box::pin(async { EmbedderStatus::Ready })
    }

    fn encode_documents<'a>(
        &'a self,
        texts: &'a [String],
    ) -> EmbeddingFuture<'a, Result<Vec<Vec<f32>>, EmbeddingError>> {
        let count = texts.len();
        Box::pin(async move { Ok(vec![vec![1.0_f32; 768]; count]) })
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
                    payload: EngineEventPayload::TextDelta {
                        text: "Retention rule is 30 days [S1].".to_owned(),
                    },
                },
                EngineStreamEvent {
                    seq: 2,
                    v: EVENT_SCHEMA_VERSION,
                    run_id,
                    payload: EngineEventPayload::Citation {
                        chunk_id: "chunk_phase00".into(),
                        qdrant_point_id: "point_phase00".into(),
                        source_ref: "S1".to_owned(),
                        source_id,
                        revision,
                        page: Some(2),
                        label: "policy.pdf".to_owned(),
                        locator: Some("p. 2".to_owned()),
                        excerpt: Some(
                            "Page 2 confidential retention rule: keep 30 days.".to_owned(),
                        ),
                    },
                },
                EngineStreamEvent {
                    seq: 3,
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

/// Extract `(METHOD, /path)` pairs from `contracts/security-matrix.yaml` under `routes:`.
fn parse_matrix_routes(yaml: &str) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let mut in_routes = false;
    let mut current_method: Option<String> = None;

    for raw_line in yaml.lines() {
        let line = raw_line.trim_end();
        if line == "routes:" {
            in_routes = true;
            continue;
        }
        if in_routes && !line.is_empty() && !line.starts_with(' ') && !line.starts_with('#') {
            break;
        }
        if !in_routes {
            continue;
        }
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("- method:") {
            current_method = Some(rest.trim().to_ascii_uppercase());
        } else if let Some(rest) = trimmed.strip_prefix("path:")
            && let Some(method) = current_method.take()
        {
            out.insert((method, rest.trim().to_owned()));
        }
    }
    out
}

/// Extract `(METHOD, /path)` pairs from `contracts/openapi.yaml` under `paths:`.
fn parse_openapi_routes(yaml: &str) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let mut in_paths = false;
    let mut current_path: Option<String> = None;

    for raw_line in yaml.lines() {
        let line = raw_line.trim_end();
        if line == "paths:" {
            in_paths = true;
            continue;
        }
        if in_paths && !line.is_empty() && !line.starts_with(' ') && !line.starts_with('#') {
            break;
        }
        if !in_paths {
            continue;
        }
        if line.starts_with("  /") && line.ends_with(':') {
            current_path = Some(line.trim().trim_end_matches(':').to_owned());
        } else if let Some(path) = &current_path {
            for method in ["get", "post", "put", "patch", "delete"] {
                if line == format!("    {method}:") {
                    out.insert((method.to_ascii_uppercase(), path.clone()));
                }
            }
        }
    }
    out
}

/// Extract registered `(METHOD, /path)` pairs from `backend/src/app.rs::build_router`.
fn parse_app_rs_routes(src: &str) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let Some(start) = src.find("pub fn build_router") else {
        return out;
    };
    let Some(end) = src[start..].find("pub fn apply_middleware") else {
        return out;
    };
    let body = &src[start..start + end];

    // Normalize whitespace so multiline `.route(\n "/path",\n get(...)\n)` parses cleanly.
    let compact: String = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with("//"))
        .collect::<Vec<_>>()
        .join(" ");

    let mut rest = compact.as_str();
    while let Some(idx) = rest.find(".route(") {
        rest = rest[idx + 7..].trim_start();
        let Some(after_open) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(end_q) = after_open.find('"') else {
            break;
        };
        let raw_path = &after_open[..end_q];
        rest = &after_open[end_q + 1..];

        // Inspect handler expression up to the next `.route(` or `.layer(` or `.fallback(`.
        let next_cut = [
            rest.find(".route("),
            rest.find(".layer("),
            rest.find(".fallback("),
            rest.find(".merge("),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(rest.len());
        let handler_expr = &rest[..next_cut];

        let full_path = if raw_path == "/health" || raw_path == "/ready" {
            raw_path.to_owned()
        } else {
            format!("/api/v1{raw_path}")
        };

        for (needle, method) in [
            ("get(", "GET"),
            ("post(", "POST"),
            ("put(", "PUT"),
            ("patch(", "PATCH"),
            ("delete(", "DELETE"),
        ] {
            if handler_expr.contains(needle) {
                out.insert((method.to_owned(), full_path.clone()));
            }
        }
    }
    out
}

#[test]
fn phase_00_matrix_matches_router_and_openapi_inventory() -> TestResult {
    let matrix_routes = parse_matrix_routes(SECURITY_MATRIX_YAML);
    let openapi_routes = parse_openapi_routes(OPENAPI_YAML);
    let app_routes = parse_app_rs_routes(APP_RS);

    assert_eq!(
        matrix_routes.len(),
        31,
        "expected 31 backend HTTP operations in security-matrix.yaml"
    );
    assert_eq!(
        matrix_routes, app_routes,
        "security-matrix.yaml drifted from backend/src/app.rs::build_router"
    );
    assert_eq!(
        matrix_routes, openapi_routes,
        "security-matrix.yaml drifted from contracts/openapi.yaml"
    );

    // Verify required Phase 00 baseline sections, client BFF dispositions, and migrations exist.
    for required_marker in [
        "TB01",
        "TB06",
        "principal: internal_edge_bridge",
        "/api/session",
        "/api/v1/[...path]",
        "0001_foundation.sql",
        "0005_analytics_persistence.sql",
        "id: R01",
        "id: R12",
        "unresolved_assumptions:",
    ] {
        assert!(
            SECURITY_MATRIX_YAML.contains(required_marker),
            "missing required Phase 00 baseline marker '{required_marker}'"
        );
    }

    // Verify Phase 14 release evidence template is initialized with G01..G12.
    for gate in [
        "G01_inventory_and_build",
        "G03_ownership",
        "G12_human_decision",
    ] {
        assert!(
            RELEASE_EVIDENCE_YAML.contains(gate),
            "missing gate '{gate}' in release-evidence-template.yaml"
        );
    }

    Ok(())
}

#[tokio::test]
async fn phase_00_unauthenticated_and_csrf_guards_enforce_baseline() -> TestResult {
    let tmp = TempDirGuard::new("zeo-phase00-guards");
    let db = Database::connect(&tmp.sqlite_url(), 3, 5_000).await?;
    db.migrate().await?;
    let blobs = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let alice = auth_repo::upsert_owner(db.pool(), "oidc|alice", "Alice").await?;
    let sess_a = issue_session(&db, alice, 3600)
        .await
        .map_err(|e| e.to_string())?;
    let cookie_a = format!("zeo_session={}", sess_a.raw_session_token);

    let cfg = Arc::new(config_with(&[("ZEO_ENV", "test")])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(DeterministicEngine),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone())
        .with_blob_store(Arc::clone(&blobs) as Arc<dyn BlobStore>)
        .with_knowledge(Arc::new(RecordingKnowledge::default()) as Arc<dyn KnowledgeStore>),
    );

    // 1. Public probes and OpenAPI succeed without authentication.
    for uri in ["/health", "/ready", "/api/v1/openapi.yaml"] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty())?)
            .await?;
        assert_eq!(resp.status(), StatusCode::OK, "public route {uri} failed");
    }

    // 2. Protected routes deny unauthenticated callers with 401.
    for (method, uri) in [
        ("GET", "/api/v1/session"),
        ("GET", "/api/v1/models"),
        ("GET", "/api/v1/documents"),
        ("GET", "/api/v1/conversations"),
        ("GET", "/api/v1/jobs/dead-letter"),
        ("GET", "/api/v1/metrics"),
        ("POST", "/api/v1/conversations"),
        ("POST", "/api/v1/session/logout"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "expected 401 on unauthenticated {method} {uri}"
        );
    }

    // 3. Internal-only session establishment is disabled (503) without ZEO_EDGE_ASSERTION_SECRET.
    let est_body = json!({
        "subject": "oidc|alice",
        "display_name": "Alice",
        "timestamp": current_unix_secs(),
        "assertion_id": "asrt-disabled-001",
    });
    let est_disabled = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .header(EDGE_SIGNATURE_HEADER, "deadbeef")
                .body(Body::from(serde_json::to_vec(&est_body)?))?,
        )
        .await?;
    assert_eq!(est_disabled.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 4. Cookie-authenticated mutations without CSRF token fail with 403 CSRF_FAILED.
    let no_csrf = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/conversations")
                .header("cookie", &cookie_a)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"title":"No CSRF"}"#))?,
        )
        .await?;
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);

    let wrong_csrf = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/logout")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, "forged-csrf-token")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(wrong_csrf.status(), StatusCode::FORBIDDEN);

    Ok(())
}

#[tokio::test]
async fn phase_00_complete_document_journey_two_owners_revocation_and_deletion() -> TestResult {
    let tmp = TempDirGuard::new("zeo-phase00-journey");
    let db = Database::connect(&tmp.sqlite_url(), 3, 5_000).await?;
    db.migrate().await?;
    let blobs = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let knowledge = Arc::new(RecordingKnowledge::default());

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

    let cfg = Arc::new(config_with(&[("ZEO_ENV", "test")])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(DeterministicEngine),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone())
        .with_blob_store(Arc::clone(&blobs) as Arc<dyn BlobStore>)
        .with_knowledge(Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>),
    );

    // 1. Owner A inspects session.
    let s_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/session")
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(s_resp.status(), StatusCode::OK);
    let s_json = read_json(s_resp).await?;
    assert_eq!(s_json["display_name"], "Alice");

    // 2. Owner A uploads synthetic 2-page PDF and ingestion publishes revision 1.
    let pdf = build_synthetic_two_page_pdf()?;
    let boundary = "phase00pdf";
    let up_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "p00-upload-1")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart_body(boundary, "policy.pdf", &pdf)))?,
        )
        .await?;
    assert_eq!(up_resp.status(), StatusCode::ACCEPTED);
    let doc_id = read_json(up_resp).await?["document_id"]
        .as_str()
        .ok_or("missing document_id")?
        .to_owned();

    let step = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>,
        Arc::new(StubEmbedder) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(step, WorkerStepResult::Published { .. }));

    // 3. Owner A checks document status -> ready.
    let st_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/documents/{doc_id}/status"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(st_resp.status(), StatusCode::OK);

    // 4. Owner A creates conversation and runs grounded chat.
    let conv_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/conversations")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"title":"Policy Review"}"#))?,
        )
        .await?;
    assert_eq!(conv_resp.status(), StatusCode::CREATED);
    let conv_id = read_json(conv_resp).await?["id"]
        .as_str()
        .ok_or("missing conversation id")?
        .to_owned();

    let chat_payload = json!({
        "conversation_id": conv_id,
        "message": "What is the retention rule?",
        "mode": "documents",
        "source_ids": [doc_id],
    });
    let chat_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "p00-chat-1")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&chat_payload)?))?,
        )
        .await?;
    assert_eq!(chat_resp.status(), StatusCode::OK);
    let sse_text = String::from_utf8(chat_resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(sse_text.contains("Retention rule is 30 days [S1]."));

    // Extract run_id from SSE stream.
    let run_id = sse_text
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
        .find_map(|v| v["run_id"].as_str().map(str::to_owned))
        .ok_or("missing run_id in SSE stream")?;

    // 5. Owner A inspects run, citation source S1, and cancel endpoint (already terminal -> 200).
    let run_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/runs/{run_id}"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(run_resp.status(), StatusCode::OK);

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
    assert_eq!(src_json["available"], true);

    let cancel_a = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/runs/{run_id}/cancel"))
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(cancel_a.status(), StatusCode::OK);

    // 6. Owner B is denied (404) across every Owner A resource without side effects.
    let bob_reads = [
        format!("/api/v1/documents/{doc_id}/status"),
        format!("/api/v1/documents/{doc_id}/schema"),
        format!("/api/v1/conversations/{conv_id}"),
        format!("/api/v1/runs/{run_id}"),
        format!("/api/v1/runs/{run_id}/sources/S1"),
        format!("/api/v1/runs/{run_id}/results/res_nonexistent"),
    ];
    for uri in &bob_reads {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("cookie", &cookie_b)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "Owner B must receive 404 on GET {uri}"
        );
    }

    for (method, uri) in [
        ("DELETE", format!("/api/v1/documents/{doc_id}")),
        ("POST", format!("/api/v1/documents/{doc_id}/reindex")),
        ("DELETE", format!("/api/v1/conversations/{conv_id}")),
        ("POST", format!("/api/v1/runs/{run_id}/cancel")),
    ] {
        let mut builder = Request::builder()
            .method(method)
            .uri(&uri)
            .header("cookie", &cookie_b)
            .header(CSRF_HEADER_NAME, &sess_b.csrf_token);
        if uri.ends_with("/reindex") {
            builder = builder.header(IDEMPOTENCY_KEY_HEADER, "bob-reindex-attempt");
        }
        let resp = app.clone().oneshot(builder.body(Body::empty())?).await?;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "Owner B must receive 404 on {method} {uri}"
        );
    }

    // 7. Owner A deletes document -> document gone (404), knowledge deletion recorded, citation unavailable.
    let del_a = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/documents/{doc_id}"))
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(del_a.status(), StatusCode::ACCEPTED);

    {
        let deleted = knowledge
            .deleted_docs
            .lock()
            .map_err(|_| "recording lock poisoned")?;
        assert!(deleted.iter().any(|(o, d)| *o == alice && d == &doc_id));
    }

    let st_after_del = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/documents/{doc_id}/status"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(st_after_del.status(), StatusCode::NOT_FOUND);

    let src_after_del = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/runs/{run_id}/sources/S1"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(src_after_del.status(), StatusCode::OK);
    let src_after_json = read_json(src_after_del).await?;
    assert_eq!(src_after_json["available"], false);
    assert!(src_after_json["unavailable_reason"].is_string());
    assert!(src_after_json["excerpt"].is_null());

    // 8. Owner A logs out -> revoked cookie is rejected with 401 across all protected routes.
    let logout_a = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/logout")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(logout_a.status(), StatusCode::NO_CONTENT);

    for uri in [
        "/api/v1/session".to_owned(),
        "/api/v1/documents".to_owned(),
        format!("/api/v1/conversations/{conv_id}"),
        format!("/api/v1/runs/{run_id}"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&uri)
                    .header("cookie", &cookie_a)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "revoked session must receive 401 on GET {uri}"
        );
    }

    Ok(())
}
