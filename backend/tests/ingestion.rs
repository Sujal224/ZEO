use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use lopdf::{
    Dictionary, Document, Object, Stream,
    content::{Content, Operation},
    dictionary,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeo_backend::auth::{CSRF_HEADER_NAME, IDEMPOTENCY_KEY_HEADER, sha256_hex};
use zeo_backend::clock::utc_now_iso8601;
use zeo_backend::embeddings::{EmbedderStatus, EmbeddingError, EmbeddingFuture};
use zeo_backend::ingestion::chunker::{chunk_segments, deterministic_point_id};
use zeo_backend::ingestion::parsers::{parse_docx, parse_pdf, parse_txt};
use zeo_backend::ingestion::{IngestionError, IngestionLimits};
use zeo_backend::ingestion_worker::{
    WorkerStepResult, execute_claimed_job, process_next_job, run_worker_loop,
};
use zeo_backend::knowledge::KnowledgeFuture;
use zeo_backend::repositories::{auth_repo, jobs_repo};
use zeo_backend::{
    AppConfig, AppState, BlobStore, BlobStoreError, Database, DatabaseStatus, Embedder,
    KnowledgeChunk, KnowledgeError, KnowledgeHit, KnowledgeSearchScope, KnowledgeStatus,
    KnowledgeStore, LocalBlobStore, UnconfiguredBlobStore, build_router, generate_blob_key,
    issue_session, validate_blob_key,
};
use zeo_engine::UnavailableEngine;
use zeo_security::OwnerId;
use zip::write::SimpleFileOptions;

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
        let db_path = self.path.join("zeo.db");
        let normalized = db_path.to_string_lossy().replace('\\', "/");
        format!("sqlite://{normalized}")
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

#[derive(Debug)]
struct DeterministicTestEmbedder;

impl Embedder for DeterministicTestEmbedder {
    fn profile_id(&self) -> &str {
        "test-4-v1"
    }

    fn dimensions(&self) -> usize {
        4
    }

    fn health(&self) -> EmbeddingFuture<'_, EmbedderStatus> {
        Box::pin(async { EmbedderStatus::Ready })
    }

    fn encode_documents<'a>(
        &'a self,
        texts: &'a [String],
    ) -> EmbeddingFuture<'a, Result<Vec<Vec<f32>>, EmbeddingError>> {
        Box::pin(async move {
            Ok(texts
                .iter()
                .map(|t| {
                    let lower = t.to_ascii_lowercase();
                    if lower.contains("30 days") {
                        vec![0.0, 1.0, 0.2, 0.1]
                    } else {
                        vec![1.0, 0.1, 0.0, 0.2]
                    }
                })
                .collect())
        })
    }
}

#[derive(Debug, Default)]
struct InMemoryKnowledge {
    deleted_revisions: Mutex<Vec<String>>,
    chunks: Arc<Mutex<Vec<KnowledgeChunk>>>,
    ensured_count: Arc<Mutex<usize>>,
}

impl KnowledgeStore for InMemoryKnowledge {
    fn collection_name(&self) -> &str {
        "test_collection"
    }
    fn health(&self) -> KnowledgeFuture<'_, KnowledgeStatus> {
        Box::pin(async { KnowledgeStatus::Ready })
    }

    fn ensure_collection(&self) -> KnowledgeFuture<'_, Result<(), KnowledgeError>> {
        let count = Arc::clone(&self.ensured_count);
        Box::pin(async move {
            if let Ok(mut guard) = count.lock() {
                *guard += 1;
            }
            Ok(())
        })
    }

    fn upsert_chunks<'a>(
        &'a self,
        batch: Vec<KnowledgeChunk>,
    ) -> KnowledgeFuture<'a, Result<usize, KnowledgeError>> {
        let store = Arc::clone(&self.chunks);
        Box::pin(async move {
            let n = batch.len();
            if let Ok(mut guard) = store.lock() {
                for incoming in batch {
                    if let Some(pos) = guard.iter().position(|c| c.point_id == incoming.point_id) {
                        guard[pos] = incoming;
                    } else {
                        guard.push(incoming);
                    }
                }
            }
            Ok(n)
        })
    }

    fn search<'a>(
        &'a self,
        scope: &'a KnowledgeSearchScope,
        query_vector: Vec<f32>,
        limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        let store = Arc::clone(&self.chunks);
        Box::pin(async move {
            let mut hits = Vec::new();
            if let Ok(guard) = store.lock() {
                for chunk in guard.iter() {
                    if chunk.owner_id != scope.owner_id
                        || chunk.profile_id != scope.profile_id
                        || !scope.revision_ids.contains(&chunk.revision_id)
                    {
                        continue;
                    }
                    let score: f32 = chunk
                        .vector
                        .iter()
                        .zip(&query_vector)
                        .map(|(a, b)| a * b)
                        .sum();
                    hits.push(KnowledgeHit {
                        point_id: chunk.point_id.to_string(),
                        owner_id: chunk.owner_id,
                        document_id: chunk.document_id.clone(),
                        revision_id: chunk.revision_id.clone(),
                        chunk_id: chunk.chunk_id.clone(),
                        profile_id: chunk.profile_id.clone(),
                        score,
                        ordinal: chunk.ordinal,
                        content_text: chunk.content_text.clone(),
                        locator_json: chunk.locator_json.clone(),
                        normalized_hash: chunk.normalized_hash.clone(),
                        token_count: chunk.token_count,
                    });
                }
            }
            hits.sort_by(|a, b| b.score.total_cmp(&a.score));
            hits.truncate(usize::try_from(limit).unwrap_or(5));
            Ok(hits)
        })
    }

    fn delete_document<'a>(
        &'a self,
        owner_id: OwnerId,
        document_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        let doc = document_id.to_owned();
        let store = Arc::clone(&self.chunks);
        Box::pin(async move {
            if let Ok(mut guard) = store.lock() {
                guard.retain(|c| !(c.owner_id == owner_id && c.document_id == doc));
            }
            Ok(())
        })
    }

    fn delete_revision<'a>(
        &'a self,
        owner_id: OwnerId,
        revision_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        let rev = revision_id.to_owned();
        if let Ok(mut deleted) = self.deleted_revisions.lock() {
            deleted.push(rev.clone());
        }
        let store = Arc::clone(&self.chunks);
        Box::pin(async move {
            if let Ok(mut guard) = store.lock() {
                guard.retain(|c| !(c.owner_id == owner_id && c.revision_id == rev));
            }
            Ok(())
        })
    }
}

fn build_test_docx(document_xml: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        zip.start_file("word/document.xml", SimpleFileOptions::default())?;
        zip.write_all(document_xml.as_bytes())?;
        zip.finish()?;
    }
    Ok(cursor.into_inner())
}

fn build_test_pdf(page_texts: &[&str]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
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
    for text in page_texts {
        let content_ops = if text.is_empty() {
            Vec::new()
        } else {
            vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 12.into()]),
                Operation::new("Td", vec![72.into(), 720.into()]),
                Operation::new("Tj", vec![Object::string_literal(*text)]),
                Operation::new("ET", vec![]),
            ]
        };
        let encoded = Content {
            operations: content_ops,
        }
        .encode()?;
        let content_id = doc.add_object(Stream::new(dictionary! {}, encoded));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Contents" => content_id,
        });
        page_ids.push(Object::Reference(page_id));
    }

    let pages = Dictionary::from_iter(vec![
        ("Type", "Pages".into()),
        ("Kids", page_ids.into()),
        ("Count", i64::try_from(page_texts.len()).unwrap_or(0).into()),
    ]);
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

fn multipart_body(boundary: &str, filename: &str, bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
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

async fn read_json(resp: axum::response::Response) -> Result<Value, Box<dyn std::error::Error>> {
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(serde_json::from_slice(&bytes)?)
}

#[tokio::test]
async fn blob_store_validates_opaque_keys_size_and_integrity()
-> Result<(), Box<dyn std::error::Error>> {
    let uncfg = UnconfiguredBlobStore;
    assert!(matches!(
        uncfg.put_bytes("doc_12345678", b"hello", 100).await,
        Err(BlobStoreError::Unavailable { .. })
    ));

    for bad in ["../escape", "sub/dir", "short", "UPPER_CASE", "a\\b"] {
        assert_eq!(validate_blob_key(bad), Err(BlobStoreError::InvalidKey));
    }

    let tmp = TempDirGuard::new("zeo-blob");
    let store = LocalBlobStore::open(tmp.blob_dir())?;
    let key = generate_blob_key("doc");

    assert_eq!(
        store.put_bytes(&key, b"0123456789", 5).await,
        Err(BlobStoreError::TooLarge { max_bytes: 5 })
    );

    let saved = store.put_bytes(&key, b"secret-content", 1024).await?;
    assert_eq!(saved.size_bytes, 14);
    let read_back = store.get_bytes(&key, Some(&saved.sha256_hex), 1024).await?;
    assert_eq!(read_back, b"secret-content");

    assert_eq!(
        store.get_bytes(&key, Some("badhash"), 1024).await,
        Err(BlobStoreError::IntegrityMismatch)
    );

    store.delete(&key).await?;
    store.delete(&key).await?; // idempotent
    assert_eq!(
        store.get_bytes(&key, None, 1024).await,
        Err(BlobStoreError::NotFound)
    );
    Ok(())
}

#[tokio::test]
async fn parsers_and_chunker_extract_txt_docx_pdf_with_strict_limits()
-> Result<(), Box<dyn std::error::Error>> {
    let limits = IngestionLimits::default();

    // TXT preserves 1-based line locators and rejects NUL bytes
    let txt = parse_txt(b"Line one\nLine two\n\nSecond paragraph\n")?;
    assert_eq!(txt.segments.len(), 2);
    assert!(txt.segments[0].locator_json.contains("\"line_start\":1"));
    assert!(txt.segments[0].locator_json.contains("\"line_end\":2"));
    assert!(txt.segments[1].locator_json.contains("\"line_start\":4"));
    assert!(parse_txt(b"bad\0binary").is_err());

    // DOCX extracts paragraphs + table rows with no invented page numbers
    let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
        <w:p><w:r><w:t>Policy Overview</w:t></w:r></w:p>
        <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Item</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>30 days</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
    </w:body></w:document>"#;
    let docx_bytes = build_test_docx(xml)?;
    let docx = parse_docx(&docx_bytes, &limits)?;
    assert_eq!(docx.segments.len(), 2);
    assert_eq!(docx.segments[0].text, "Policy Overview");
    assert!(docx.segments[0].locator_json.contains("\"paragraph\":1"));
    assert!(!docx.segments[0].locator_json.contains("\"page\""));
    assert_eq!(docx.segments[1].text, "Item | 30 days");
    assert!(docx.segments[1].locator_json.contains("\"table\":1"));

    // Deep XML nesting rejected
    let shallow_limits = IngestionLimits {
        max_xml_depth: 2,
        ..IngestionLimits::default()
    };
    assert!(matches!(
        parse_docx(&docx_bytes, &shallow_limits),
        Err(IngestionError::LimitExceeded { .. })
    ));

    // Real 2-page PDF extracts physical pages 1 and 2 (Agent.md §9 fixture!)
    let pdf_bytes = build_test_pdf(&[
        "This policy applies to online orders.",
        "Unopened items may be returned within 30 days of delivery.",
    ])?;
    let pdf = parse_pdf(&pdf_bytes, &limits)?;
    assert_eq!(pdf.page_or_unit_count, 2);
    assert_eq!(pdf.segments.len(), 2);
    assert!(pdf.segments[0].locator_json.contains("\"page\":1"));
    assert!(pdf.segments[1].locator_json.contains("\"page\":2"));
    assert!(pdf.segments[1].text.contains("30 days"));

    // Blank/scan-only PDF returns NeedsOcr -> needs_input
    let blank_pdf = build_test_pdf(&[""])?;
    let ocr_err = parse_pdf(&blank_pdf, &limits);
    assert_eq!(ocr_err.err(), Some(IngestionError::NeedsOcr));
    assert_eq!(IngestionError::NeedsOcr.revision_state(), "needs_input");

    // Deterministic chunk IDs and sliding window overlap
    let owner = OwnerId::generate();
    let long_seg = zeo_backend::ExtractedSegment {
        text: (0..120)
            .map(|i| format!("tok{i}"))
            .collect::<Vec<_>>()
            .join(" "),
        locator_json: "{\"kind\":\"txt\",\"line_start\":1,\"line_end\":1}".to_owned(),
    };
    let chunk_limits = IngestionLimits {
        target_chunk_tokens: 50,
        chunk_overlap_tokens: 10,
        ..IngestionLimits::default()
    };
    let c1 = chunk_segments(
        owner,
        "rev_1",
        "test-4-v1",
        std::slice::from_ref(&long_seg),
        &chunk_limits,
    );
    let c2 = chunk_segments(
        owner,
        "rev_1",
        "test-4-v1",
        std::slice::from_ref(&long_seg),
        &chunk_limits,
    );
    assert_eq!(c1.len(), 3);
    assert_eq!(c1[0].point_id, c2[0].point_id);
    assert_eq!(
        c1[0].point_id,
        deterministic_point_id(owner, "rev_1", "test-4-v1", 0)
    );
    Ok(())
}

#[tokio::test]
async fn upload_ingest_publish_search_reindex_stale_lease_and_assets_work()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDirGuard::new("zeo-pipe");
    let db = Database::connect(&tmp.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let blobs = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let knowledge = Arc::new(InMemoryKnowledge::default());
    let embedder = Arc::new(DeterministicTestEmbedder);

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

    let cfg = Arc::new(config_with(&[
        ("ZEO_ENV", "test"),
        ("ZEO_MAX_UPLOAD_BYTES", "16384"),
    ])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone())
        .with_knowledge(Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>)
        .with_blob_store(Arc::clone(&blobs) as Arc<dyn BlobStore>)
        .with_embedder(Arc::clone(&embedder) as Arc<dyn Embedder>),
    );

    // Session reports honest document_upload: true when BlobStore + DB are ready
    let sess_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/session")
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(
        read_json(sess_resp).await?["features"]["document_upload"],
        true
    );

    // Unsupported extension -> 415
    let boundary = "zeoboundary123";
    let bad_body = multipart_body(boundary, "malware.exe", b"MZ...");
    let bad_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-up-bad-01")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(bad_body))?,
        )
        .await?;
    assert_eq!(bad_resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // Oversized file -> 413
    let huge_body = multipart_body(boundary, "big.txt", &vec![b'a'; 20_000]);
    let huge_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-up-big-01")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(huge_body))?,
        )
        .await?;
    assert_eq!(huge_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // Upload real 2-page policy PDF -> 202 queued
    let pdf_bytes = build_test_pdf(&[
        "This policy applies to online orders.",
        "Unopened items may be returned within 30 days of delivery.",
    ])?;
    let upload_body = multipart_body(boundary, "Policy.pdf", &pdf_bytes);
    let upload_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-up-pdf-01")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(upload_body.clone()))?,
        )
        .await?;
    assert_eq!(upload_resp.status(), StatusCode::ACCEPTED);
    let up_json = read_json(upload_resp).await?;
    let doc_id = up_json["document_id"]
        .as_str()
        .ok_or("missing doc_id")?
        .to_owned();
    let rev_id = up_json["revision_id"]
        .as_str()
        .ok_or("missing rev_id")?
        .to_owned();
    assert_eq!(up_json["stage"], "queued");

    // Replaying exact same idempotency key -> 200 duplicate:true
    let replay_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-up-pdf-01")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(upload_body.clone()))?,
        )
        .await?;
    assert_eq!(replay_resp.status(), StatusCode::OK);
    assert_eq!(read_json(replay_resp).await?["duplicate"], true);

    // Run durable ingestion worker once -> publishes rev 1 to ready + Qdrant!
    let step = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>,
        Arc::clone(&embedder) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(
        step,
        WorkerStepResult::Published {
            vector_count: 2,
            ..
        }
    ));

    // Verify status endpoint reflects Qdrant collection + vector count
    let status_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/documents/{doc_id}/status"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    let status_json = read_json(status_resp).await?;
    assert_eq!(status_json["stage"], "ready");
    assert_eq!(status_json["active_revision"], 1);
    assert_eq!(status_json["vector_count"], 2);
    assert_eq!(status_json["qdrant_collection"], "test_collection");

    // Re-uploading identical bytes under a new key -> 200 duplicate active
    let dup_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-up-pdf-02")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(upload_body))?,
        )
        .await?;
    assert_eq!(dup_resp.status(), StatusCode::OK);
    assert_eq!(read_json(dup_resp).await?["duplicate"], true);

    // Search Qdrant returns page 2 policy passage first for Alice, empty for Bob
    let scope_a = KnowledgeSearchScope {
        owner_id: alice,
        revision_ids: vec![rev_id.clone()],
        profile_id: "test-4-v1".to_owned(),
    };
    let hits = knowledge
        .search(&scope_a, vec![0.0, 1.0, 0.2, 0.1], 5)
        .await?;
    assert_eq!(hits.len(), 2);
    assert!(hits[0].content_text.contains("30 days"));
    assert!(hits[0].locator_json.contains("\"page\":2"));

    let scope_b = KnowledgeSearchScope {
        owner_id: bob,
        revision_ids: vec![rev_id],
        profile_id: "test-4-v1".to_owned(),
    };
    assert!(
        knowledge
            .search(&scope_b, vec![0.0, 1.0, 0.2, 0.1], 5)
            .await?
            .is_empty()
    );

    // Reindex with wrong expected_active_revision -> 409 STALE_REVISION
    let stale_reindex = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/documents/{doc_id}/reindex"))
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-reindex-bad")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"expected_active_revision": 9}).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(stale_reindex.status(), StatusCode::CONFLICT);
    assert_eq!(
        read_json(stale_reindex).await?["error"]["code"],
        "STALE_REVISION"
    );

    // Reindex with correct expected_active_revision -> 202 queued rev 2
    let ok_reindex = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/documents/{doc_id}/reindex"))
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-reindex-ok")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"expected_active_revision": 1}).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(ok_reindex.status(), StatusCode::ACCEPTED);
    let re_json = read_json(ok_reindex).await?;
    assert_eq!(re_json["revision_number"], 2);

    // Simulate stale lease rejection on publish
    let claimed = jobs_repo::claim_next_due_job(db.pool(), 60)
        .await?
        .ok_or("expected claimed job")?;
    let published_stale = jobs_repo::publish_revision_atomic(
        db.pool(),
        jobs_repo::PublishRevisionParams {
            job_id: &claimed.job_id,
            lease_token: "wrong-stale-lease-token",
            owner_id: claimed.owner_id,
            document_id: &claimed.document_id,
            revision_id: &claimed.revision_id,
            revision_number: claimed.revision_number,
            expected_previous_revision: claimed.expected_previous_revision,
            embedding_profile: "test-4-v1",
            qdrant_collection: "profile:test-4-v1",
            vector_count: 2,
            page_or_row_count: 2,
            manifest_hash: "m1",
        },
    )
    .await?;
    assert!(!published_stale);

    // Asset endpoint serves PNG bytes only to owning principal with nosniff
    let png_bytes = b"\x89PNG\r\n\x1a\nfake";
    let asset_key = generate_blob_key("ast");
    blobs.put_bytes(&asset_key, png_bytes, 1024).await?;
    let asset_hash = sha256_hex(png_bytes);
    let now = utc_now_iso8601();
    sqlx::query("INSERT INTO conversations (id, owner_id, title, created_at, updated_at) VALUES ('cv_ast', ?, 't', ?, ?)")
        .bind(alice.to_string())
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await?;
    sqlx::query("INSERT INTO runs (id, owner_id, conversation_id, request_hash, model_alias, mode, state, created_at) VALUES ('run_ast', ?, 'cv_ast', 'h', 'primary', 'image', 'completed', ?)")
        .bind(alice.to_string())
        .bind(&now)
        .execute(db.pool())
        .await?;
    sqlx::query("INSERT INTO assets (id, owner_id, run_id, asset_mime, blob_key, content_hash, alt_text, provenance_json, created_at) VALUES ('ast_1', ?, 'run_ast', 'image/png', ?, ?, 'chart', '{}', ?)")
        .bind(alice.to_string())
        .bind(&asset_key)
        .bind(&asset_hash)
        .bind(&now)
        .execute(db.pool())
        .await?;

    let bob_asset = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/assets/ast_1")
                .header("cookie", &cookie_b)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bob_asset.status(), StatusCode::NOT_FOUND);

    let alice_asset = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/assets/ast_1")
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(alice_asset.status(), StatusCode::OK);
    assert_eq!(
        alice_asset
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(
        alice_asset
            .headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        alice_asset.into_body().collect().await?.to_bytes().as_ref(),
        png_bytes
    );

    let _ = Duration::from_secs(0);
    db.close().await;
    Ok(())
}

#[derive(Debug)]
struct FlakyOrSlowEmbedder {
    fail_mode: Arc<AtomicBool>,
    in_flight: Arc<AtomicUsize>,
    peak_in_flight: Arc<AtomicUsize>,
    delay: Duration,
}

impl Embedder for FlakyOrSlowEmbedder {
    fn profile_id(&self) -> &str {
        "test-4-v1"
    }

    fn dimensions(&self) -> usize {
        4
    }

    fn health(&self) -> EmbeddingFuture<'_, EmbedderStatus> {
        Box::pin(async { EmbedderStatus::Ready })
    }

    fn encode_documents<'a>(
        &'a self,
        texts: &'a [String],
    ) -> EmbeddingFuture<'a, Result<Vec<Vec<f32>>, EmbeddingError>> {
        let fail_mode = Arc::clone(&self.fail_mode);
        let in_flight = Arc::clone(&self.in_flight);
        let peak_in_flight = Arc::clone(&self.peak_in_flight);
        let delay = self.delay;
        let count = texts.len();

        Box::pin(async move {
            let current = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            let mut prev_peak = peak_in_flight.load(Ordering::SeqCst);
            while current > prev_peak {
                match peak_in_flight.compare_exchange(
                    prev_peak,
                    current,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => break,
                    Err(observed) => prev_peak = observed,
                }
            }

            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }

            in_flight.fetch_sub(1, Ordering::SeqCst);

            if fail_mode.load(Ordering::SeqCst) {
                return Err(EmbeddingError::Unavailable {
                    reason: "simulated transient outage".to_owned(),
                });
            }

            Ok(vec![vec![0.5, 0.5, 0.5, 0.5]; count])
        })
    }
}

async fn enqueue_txt_fixture(
    db: &Database,
    blobs: &LocalBlobStore,
    owner_id: OwnerId,
    name: &str,
    content: &[u8],
    idem_key: &str,
) -> Result<(String, String, String), Box<dyn std::error::Error>> {
    let blob_key = generate_blob_key("doc");
    let saved = blobs.put_bytes(&blob_key, content, 16_384).await?;
    let outcome = jobs_repo::enqueue_document_upload(
        db.pool(),
        jobs_repo::EnqueueUploadParams {
            owner_id,
            idempotency_key: idem_key,
            request_digest: &saved.sha256_hex,
            kind: "txt",
            display_name: name,
            content_hash: &saved.sha256_hex,
            parser_profile: "txt-utf8-v1",
            blob_key: &blob_key,
        },
    )
    .await?;
    match outcome {
        jobs_repo::EnqueueUploadOutcome::Created {
            document_id,
            revision_id,
            job_id,
            ..
        } => Ok((document_id, revision_id, job_id)),
        other => Err(format!("expected Created, got {other:?}").into()),
    }
}

#[tokio::test]
async fn verify_lease_expiration_retry_backoff_and_dead_letter_queue()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDirGuard::new("zeo-reliability");
    let db = Database::connect(&tmp.sqlite_url(), 4, 5_000).await?;
    db.migrate().await?;

    let blobs = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let knowledge = Arc::new(InMemoryKnowledge::default());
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
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone())
        .with_knowledge(Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>)
        .with_blob_store(Arc::clone(&blobs) as Arc<dyn BlobStore>),
    );

    // --- #1 JOB LEASE EXPIRATION (recoverable) ---
    let (_doc_rec, _rev_rec, job_rec) = enqueue_txt_fixture(
        &db,
        &blobs,
        alice,
        "recover.txt",
        b"Hello lease recovery",
        "idem-rec-01",
    )
    .await?;
    let first_claim = jobs_repo::claim_next_due_job(db.pool(), 60)
        .await?
        .ok_or("expected first claim")?;
    assert_eq!(first_claim.attempts, 1);

    // Simulate worker crash: expire lease_expires_at into the past while stage='running'.
    sqlx::query("UPDATE jobs SET lease_expires_at = '2000-01-01T00:00:00Z' WHERE id = ?")
        .bind(&job_rec)
        .execute(db.pool())
        .await?;

    let recovered = jobs_repo::claim_next_due_job(db.pool(), 60)
        .await?
        .ok_or("expected expired running lease to be reclaimed")?;
    assert_eq!(recovered.job_id, job_rec);
    assert_eq!(recovered.attempts, 2);
    assert_ne!(recovered.lease_token, first_claim.lease_token);

    // Complete the recovered job cleanly.
    let ok_embedder = Arc::new(DeterministicTestEmbedder);
    let done = execute_claimed_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>,
        ok_embedder,
        &IngestionLimits::default(),
        recovered,
    )
    .await?;
    assert!(matches!(done, WorkerStepResult::Published { .. }));

    // --- #1 JOB LEASE EXPIRATION (exhausted crash-loop -> dead-letter LEASE_EXHAUSTED) ---
    let (_doc_loop, rev_loop, job_loop) = enqueue_txt_fixture(
        &db,
        &blobs,
        alice,
        "crashloop.txt",
        b"Poison doc",
        "idem-loop-01",
    )
    .await?;
    sqlx::query(
        "UPDATE jobs SET stage = 'running', attempts = 3, max_attempts = 3, lease_token = 'old', lease_expires_at = '2000-01-01T00:00:00Z' WHERE id = ?",
    )
    .bind(&job_loop)
    .execute(db.pool())
    .await?;

    // Claiming must reap the exhausted lease straight into failed instead of reclaiming forever.
    assert!(
        jobs_repo::claim_next_due_job(db.pool(), 60)
            .await?
            .is_none()
    );
    let (loop_stage, loop_err): (String, Option<String>) =
        sqlx::query_as("SELECT stage, error_code FROM jobs WHERE id = ?")
            .bind(&job_loop)
            .fetch_one(db.pool())
            .await?;
    assert_eq!(loop_stage, "failed");
    assert_eq!(loop_err.as_deref(), Some("LEASE_EXHAUSTED"));
    let rev_loop_state: String =
        sqlx::query_scalar("SELECT import_state FROM revisions WHERE id = ?")
            .bind(&rev_loop)
            .fetch_one(db.pool())
            .await?;
    assert_eq!(rev_loop_state, "failed");

    // --- #7 RETRY WITH EXPONENTIAL BACKOFF + #8 DEAD-LETTER ISOLATION & REPLAY ---
    assert_eq!(jobs_repo::compute_retry_backoff_secs(1), 10);
    assert_eq!(jobs_repo::compute_retry_backoff_secs(2), 20);
    assert_eq!(jobs_repo::compute_retry_backoff_secs(3), 40);
    assert_eq!(jobs_repo::compute_retry_backoff_secs(10), 300);

    let fail_mode = Arc::new(AtomicBool::new(true));
    let flaky = Arc::new(FlakyOrSlowEmbedder {
        fail_mode: Arc::clone(&fail_mode),
        in_flight: Arc::new(AtomicUsize::new(0)),
        peak_in_flight: Arc::new(AtomicUsize::new(0)),
        delay: Duration::ZERO,
    });

    let (_doc_retry, rev_retry, job_retry) = enqueue_txt_fixture(
        &db,
        &blobs,
        alice,
        "flaky.txt",
        b"Transient failure text",
        "idem-retry-01",
    )
    .await?;

    // Attempt 1 fails -> queued with future next_attempt_at (10s backoff), NOT immediately claimable.
    let res1 = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>,
        Arc::clone(&flaky) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(res1, WorkerStepResult::Failed { .. }));
    let (stage1, attempts1, due1): (String, i64, String) =
        sqlx::query_as("SELECT stage, attempts, next_attempt_at FROM jobs WHERE id = ?")
            .bind(&job_retry)
            .fetch_one(db.pool())
            .await?;
    assert_eq!(stage1, "queued");
    assert_eq!(attempts1, 1);
    assert!(
        jobs_repo::claim_next_due_job(db.pool(), 60)
            .await?
            .is_none()
    );

    // Fast-forward due time, fail attempt 2 -> backoff strictly increases (20s > 10s).
    sqlx::query("UPDATE jobs SET next_attempt_at = '2000-01-01T00:00:00Z' WHERE id = ?")
        .bind(&job_retry)
        .execute(db.pool())
        .await?;
    let _ = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>,
        Arc::clone(&flaky) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    let (stage2, attempts2, due2): (String, i64, String) =
        sqlx::query_as("SELECT stage, attempts, next_attempt_at FROM jobs WHERE id = ?")
            .bind(&job_retry)
            .fetch_one(db.pool())
            .await?;
    assert_eq!(stage2, "queued");
    assert_eq!(attempts2, 2);
    assert!(
        due2 > due1,
        "backoff must push next_attempt_at further out: {due2} vs {due1}"
    );

    assert!(
        knowledge
            .deleted_revisions
            .lock()
            .is_ok_and(|v| !v.contains(&rev_retry))
    );
    // Fast-forward due time, fail attempt 3 (max_attempts = 3) -> terminal dead-letter 'failed'.
    sqlx::query("UPDATE jobs SET next_attempt_at = '2000-01-01T00:00:00Z' WHERE id = ?")
        .bind(&job_retry)
        .execute(db.pool())
        .await?;
    let _ = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>,
        Arc::clone(&flaky) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    let (stage3, attempts3): (String, i64) =
        sqlx::query_as("SELECT stage, attempts FROM jobs WHERE id = ?")
            .bind(&job_retry)
            .fetch_one(db.pool())
            .await?;
    assert_eq!(stage3, "failed");
    assert!(
        knowledge
            .deleted_revisions
            .lock()
            .is_ok_and(|v| v.contains(&rev_retry))
    );
    assert_eq!(attempts3, 3);
    assert!(
        jobs_repo::claim_next_due_job(db.pool(), 60)
            .await?
            .is_none()
    );

    // Dead-letter list API isolates by owner (Alice sees 2 dead-letter jobs; Bob sees 0).
    let alice_dlq = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/jobs/dead-letter")
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(alice_dlq.status(), StatusCode::OK);
    let alice_items = read_json(alice_dlq).await?["items"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(alice_items.len(), 2);

    let bob_dlq = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/jobs/dead-letter")
                .header("cookie", &cookie_b)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(
        read_json(bob_dlq).await?["items"].as_array().map(Vec::len),
        Some(0)
    );

    // Bob cannot replay Alice's dead-letter job -> 404.
    let bob_retry = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/jobs/{job_retry}/retry"))
                .header("cookie", &cookie_b)
                .header(CSRF_HEADER_NAME, &sess_b.csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bob_retry.status(), StatusCode::NOT_FOUND);

    // Alice replays job_retry -> resets attempts=0 & succeeds when embedder recovers!
    fail_mode.store(false, Ordering::SeqCst);
    let alice_retry = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/jobs/{job_retry}/retry"))
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(alice_retry.status(), StatusCode::ACCEPTED);

    let final_step = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>,
        Arc::clone(&flaky) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(final_step, WorkerStepResult::Published { .. }));

    db.close().await;
    Ok(())
}

#[tokio::test]
async fn verify_bounded_worker_concurrency_and_versioned_publish_isolation()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDirGuard::new("zeo-concurrency");
    let db = Database::connect(&tmp.sqlite_url(), 6, 5_000).await?;
    db.migrate().await?;

    let blobs = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let knowledge = Arc::new(InMemoryKnowledge::default());
    let alice = auth_repo::upsert_owner(db.pool(), "oidc|alice", "Alice").await?;

    // --- #4 BOUNDED WORKER CONCURRENCY (4 jobs, max_concurrent_jobs = 2) ---
    let peak = Arc::new(AtomicUsize::new(0));
    let slow_embedder = Arc::new(FlakyOrSlowEmbedder {
        fail_mode: Arc::new(AtomicBool::new(false)),
        in_flight: Arc::new(AtomicUsize::new(0)),
        peak_in_flight: Arc::clone(&peak),
        delay: Duration::from_millis(80),
    });

    for idx in 0..4 {
        let content = format!("Concurrent document payload number {idx}");
        let name = format!("doc_{idx}.txt");
        let key = format!("idem-conc-{idx:02}");
        let _ = enqueue_txt_fixture(&db, &blobs, alice, &name, content.as_bytes(), &key).await?;
    }

    let shutdown = CancellationToken::new();
    let limits = IngestionLimits {
        max_concurrent_jobs: 2,
        ..IngestionLimits::default()
    };
    let worker_handle = tokio::spawn(run_worker_loop(
        db.clone(),
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>,
        Arc::clone(&slow_embedder) as Arc<dyn Embedder>,
        limits,
        Duration::from_millis(15),
        shutdown.clone(),
    ));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let done_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE stage = 'completed'")
                .fetch_one(db.pool())
                .await?;
        if done_count == 4 || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    shutdown.cancel();
    worker_handle.await?;

    let rows: Vec<(String, Option<String>, i64)> =
        sqlx::query_as("SELECT stage, error_code, attempts FROM jobs")
            .fetch_all(db.pool())
            .await?;
    let completed = rows.iter().filter(|(s, _, _)| s == "completed").count();
    assert_eq!(
        completed, 4,
        "expected 4 completed jobs, got rows: {rows:?}"
    );
    let observed_peak = peak.load(Ordering::SeqCst);
    assert!(
        (1..=2).contains(&observed_peak),
        "expected bounded concurrency in 1..=2, observed {observed_peak}"
    );

    // --- #5 VERSIONED PUBLICATION: aborted rev 2 MUST NOT wipe healthy active rev 1 ---
    let (doc_id, rev1_id, _) = enqueue_txt_fixture(
        &db,
        &blobs,
        alice,
        "versioned.txt",
        b"Version one policy",
        "idem-ver-01",
    )
    .await?;
    let pub1 = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::clone(&knowledge) as Arc<dyn KnowledgeStore>,
        Arc::new(DeterministicTestEmbedder),
        &IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(pub1, WorkerStepResult::Published { .. }));

    // Stage rev 2 for reindex and claim it, then steal/overwrite its lease token before publish.
    let (rev2_id, rev2_num, job2_id, _) = jobs_repo::enqueue_reindex(
        db.pool(),
        alice,
        &doc_id,
        Some(1),
        "txt-utf8-v1",
        "idem-ver-02",
        "digest-ver-02",
    )
    .await?;
    assert_eq!(rev2_num, 2);
    let _claimed2 = jobs_repo::claim_next_due_job(db.pool(), 60)
        .await?
        .ok_or("expected rev 2 job claim")?;

    // Upsert a point for rev 2, then simulate lease hijack so publish_revision_atomic returns false.
    let rev2_chunks = vec![KnowledgeChunk {
        point_id: deterministic_point_id(alice, &rev2_id, "test-4-v1", 0),
        owner_id: alice,
        document_id: doc_id.clone(),
        revision_id: rev2_id.clone(),
        chunk_id: "chk_rev2_0".to_owned(),
        profile_id: "test-4-v1".to_owned(),
        ordinal: 0,
        content_text: "Unpublished partial rev 2".to_owned(),
        locator_json: "{}".to_owned(),
        normalized_hash: "h2".to_owned(),
        token_count: 4,
        vector: vec![0.5, 0.5, 0.5, 0.5],
    }];
    knowledge.upsert_chunks(rev2_chunks).await?;

    sqlx::query("UPDATE jobs SET lease_token = 'hijacked-by-other-worker' WHERE id = ?")
        .bind(&job2_id)
        .execute(db.pool())
        .await?;

    let published = jobs_repo::publish_revision_atomic(
        db.pool(),
        jobs_repo::PublishRevisionParams {
            job_id: &job2_id,
            lease_token: "old-stale-token",
            owner_id: alice,
            document_id: &doc_id,
            revision_id: &rev2_id,
            revision_number: 2,
            expected_previous_revision: Some(1),
            embedding_profile: "test-4-v1",
            qdrant_collection: "profile:test-4-v1",
            vector_count: 1,
            page_or_row_count: 1,
            manifest_hash: "m2",
        },
    )
    .await?;
    assert!(!published);
    // Clean up ONLY rev 2 as worker.rs does.
    knowledge.delete_revision(alice, &rev2_id).await?;

    // Rev 1 active pointer and Qdrant vectors MUST remain intact; rev 2 MUST be gone.
    let active_rev: i64 = sqlx::query_scalar("SELECT active_revision FROM documents WHERE id = ?")
        .bind(&doc_id)
        .fetch_one(db.pool())
        .await?;
    assert_eq!(active_rev, 1);

    let scope_rev1 = KnowledgeSearchScope {
        owner_id: alice,
        revision_ids: vec![rev1_id],
        profile_id: "test-4-v1".to_owned(),
    };
    let hits_rev1 = knowledge
        .search(&scope_rev1, vec![1.0, 0.1, 0.0, 0.2], 5)
        .await?;
    assert_eq!(hits_rev1.len(), 1);
    assert!(hits_rev1[0].content_text.contains("Version one policy"));

    let scope_rev2 = KnowledgeSearchScope {
        owner_id: alice,
        revision_ids: vec![rev2_id],
        profile_id: "test-4-v1".to_owned(),
    };
    assert!(
        knowledge
            .search(&scope_rev2, vec![0.5, 0.5, 0.5, 0.5], 5)
            .await?
            .is_empty()
    );

    db.close().await;
    Ok(())
}
