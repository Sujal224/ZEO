use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use http::header::CONTENT_TYPE;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeo_backend::auth::{CSRF_HEADER_NAME, IDEMPOTENCY_KEY_HEADER};
use zeo_backend::ingestion_worker::{WorkerStepResult, process_next_job};
use zeo_backend::knowledge::KnowledgeFuture;
use zeo_backend::repositories::{auth_repo, conversations_repo};
use zeo_backend::{
    AppConfig, AppState, BlobStore, Database, DatabaseStatus, HttpChatConfig, HttpChatProvider,
    HttpEmbedder, HttpEmbedderConfig, KnowledgeChunk, KnowledgeError, KnowledgeHit,
    KnowledgeSearchScope, KnowledgeStatus, KnowledgeStore, KnowledgeStoreRetriever, LocalBlobStore,
    build_router, issue_session,
};
use zeo_engine::chat::{
    ChatChunk, ChatCompletionRequest, ChatMessage, ChatProvider, ChatRole, RagEngine,
};
use zeo_engine::rag::{EvidenceRetriever, RagConfig, RetrievalScope};
use zeo_engine::{Embedder, EmbeddingError, SourceRevisionRef};
use zeo_security::{OwnerId, Redacted};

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
        format!(
            "sqlite://{}",
            self.path
                .join("zeo.db")
                .to_string_lossy()
                .replace('\\', "/")
        )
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

async fn spawn_mock_server(app: Router) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{addr}"))
}

fn config_with(pairs: &[(&str, &str)]) -> Result<AppConfig, zeo_backend::ConfigError> {
    let mut map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    map.entry("ZEO_ALLOWED_OWNER_SUBJECT".to_owned())
        .or_insert_with(|| "test|owner".to_owned());
    AppConfig::from_lookup(|k| map.get(k).cloned())
}

fn build_two_page_policy_pdf() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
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

    let p1_content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![72.into(), 720.into()]),
            Operation::new(
                "Tj",
                vec![Object::string_literal(
                    "This policy applies to online orders.",
                )],
            ),
            Operation::new("ET", vec![]),
        ],
    };
    let p1_id = doc.add_object(Stream::new(dictionary! {}, p1_content.encode()?));
    let page1_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => resources_id,
        "Contents" => p1_id,
    });

    let p2_content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![72.into(), 720.into()]),
            Operation::new(
                "Tj",
                vec![Object::string_literal(
                    "Unopened items may be returned within 30 days of delivery.",
                )],
            ),
            Operation::new("ET", vec![]),
        ],
    };
    let p2_id = doc.add_object(Stream::new(dictionary! {}, p2_content.encode()?));
    let page2_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => resources_id,
        "Contents" => p2_id,
    });

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page1_id.into(), page2_id.into()],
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
struct InMemoryKnowledgeStore {
    chunks: std::sync::Mutex<Vec<KnowledgeChunk>>,
}

impl KnowledgeStore for InMemoryKnowledgeStore {
    fn health(&self) -> KnowledgeFuture<'_, KnowledgeStatus> {
        Box::pin(async { KnowledgeStatus::Ready })
    }

    fn ensure_collection(&self) -> KnowledgeFuture<'_, Result<(), KnowledgeError>> {
        Box::pin(async { Ok(()) })
    }

    fn upsert_chunks<'a>(
        &'a self,
        incoming: Vec<KnowledgeChunk>,
    ) -> KnowledgeFuture<'a, Result<usize, KnowledgeError>> {
        let count = incoming.len();
        if let Ok(mut guard) = self.chunks.lock() {
            guard.extend(incoming);
        }
        Box::pin(async move { Ok(count) })
    }

    fn search<'a>(
        &'a self,
        scope: &'a KnowledgeSearchScope,
        _query_vector: Vec<f32>,
        limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        let mut hits = Vec::new();
        if let Ok(guard) = self.chunks.lock() {
            for c in guard.iter() {
                if c.owner_id != scope.owner_id
                    || c.profile_id != scope.profile_id
                    || !scope.revision_ids.contains(&c.revision_id)
                {
                    continue;
                }
                let score = if c.content_text.contains("30 days") {
                    0.96
                } else {
                    0.45
                };
                hits.push(KnowledgeHit {
                    point_id: c.point_id.to_string(),
                    owner_id: c.owner_id,
                    document_id: c.document_id.clone(),
                    revision_id: c.revision_id.clone(),
                    chunk_id: c.chunk_id.clone(),
                    profile_id: c.profile_id.clone(),
                    score,
                    ordinal: c.ordinal,
                    content_text: c.content_text.clone(),
                    locator_json: c.locator_json.clone(),
                    normalized_hash: c.normalized_hash.clone(),
                    token_count: c.token_count,
                });
            }
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(limit as usize);
        Box::pin(async move { Ok(hits) })
    }

    fn delete_document<'a>(
        &'a self,
        owner_id: OwnerId,
        document_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        if let Ok(mut guard) = self.chunks.lock() {
            guard.retain(|c| !(c.owner_id == owner_id && c.document_id == document_id));
        }
        Box::pin(async { Ok(()) })
    }

    fn delete_revision<'a>(
        &'a self,
        owner_id: OwnerId,
        revision_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        if let Ok(mut guard) = self.chunks.lock() {
            guard.retain(|c| !(c.owner_id == owner_id && c.revision_id == revision_id));
        }
        Box::pin(async { Ok(()) })
    }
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

async fn read_json(resp: Response) -> Result<Value, Box<dyn std::error::Error>> {
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(serde_json::from_slice(&bytes)?)
}

fn parse_sse_events(raw: &str) -> Vec<(u64, String, Value)> {
    let mut parsed = Vec::new();
    for block in raw.split("\n\n") {
        let mut id = None;
        let mut event = None;
        let mut data = None;
        for line in block.lines() {
            if let Some(v) = line.strip_prefix("id: ") {
                id = v.parse::<u64>().ok();
            } else if let Some(v) = line.strip_prefix("event: ") {
                event = Some(v.to_owned());
            } else if let Some(v) = line.strip_prefix("data: ") {
                data = serde_json::from_str::<Value>(v).ok();
            }
        }
        if let (Some(i), Some(e), Some(d)) = (id, event, data) {
            parsed.push((i, e, d));
        }
    }
    parsed
}

#[tokio::test]
async fn http_embedder_validates_dims_model_retries_timeout_prefixes_and_redaction()
-> Result<(), Box<dyn std::error::Error>> {
    let retry_attempts = Arc::new(AtomicUsize::new(0));
    let retry_counter = Arc::clone(&retry_attempts);
    let last_input = Arc::new(std::sync::Mutex::new(String::new()));
    let last_input_ref = Arc::clone(&last_input);

    let mock_app = Router::new().route(
        "/v1/embeddings",
        post(move |Json(body): Json<Value>| {
            let counter = Arc::clone(&retry_counter);
            let input_ref = Arc::clone(&last_input_ref);
            async move {
                let first_text = body["input"][0].as_str().unwrap_or_default().to_owned();
                if let Ok(mut g) = input_ref.lock() {
                    *g = first_text.clone();
                }
                if first_text.contains("trigger_400") {
                    return (StatusCode::BAD_REQUEST, Json(json!({"error": "bad"})));
                }
                if first_text.contains("trigger_wrong_model") {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "model": "different-model",
                            "data": [{ "index": 0, "embedding": [0.1, 0.2, 0.3, 0.4] }]
                        })),
                    );
                }
                if first_text.contains("trigger_wrong_dim") {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "model": "gemma-embed-test",
                            "data": [{ "index": 0, "embedding": [0.1, 0.2] }]
                        })),
                    );
                }
                if first_text.contains("trigger_nan") {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "model": "gemma-embed-test",
                            "data": [{ "index": 0, "embedding": [0.0, 0.0, 0.0, 0.0] }]
                        })),
                    );
                }
                if first_text.contains("trigger_timeout") {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                if first_text.contains("trigger_malformed")
                    && counter.fetch_add(1, Ordering::SeqCst) == 0
                {
                    return (StatusCode::OK, Json(json!({"unexpected":true})));
                }
                if first_text.contains("trigger_retry")
                    && counter.fetch_add(1, Ordering::SeqCst) == 0
                {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({"error": "rate"})),
                    );
                }
                // Intentionally return out-of-order indexes to verify re-ordering!
                let mut data = Vec::new();
                if let Some(arr) = body["input"].as_array() {
                    for idx in (0..arr.len()).rev() {
                        data.push(json!({
                            "index": idx,
                            "embedding": [0.5, 0.5, 0.5, 0.5]
                        }));
                    }
                }
                (
                    StatusCode::OK,
                    Json(json!({ "model": "gemma-embed-test", "data": data })),
                )
            }
        }),
    );
    let base_url = spawn_mock_server(mock_app).await?;

    let embedder = HttpEmbedder::new(HttpEmbedderConfig {
        base_url,
        api_key: Some(Redacted::new("sk-super-secret-embed".to_owned())),
        model: "gemma-embed-test".to_owned(),
        profile_id: "gemma-4d-v1".to_owned(),
        dimensions: 4,
        timeout: Duration::from_millis(120),
        max_retries: 2,
        query_prefix: Some("query: ".to_owned()),
        document_prefix: Some("passage: ".to_owned()),
        verify_model_name: true,
        retry_base_backoff: Duration::from_millis(10),
    })?;

    // Secret must never appear in Debug output.
    assert!(!format!("{embedder:?}").contains("sk-super-secret-embed"));

    // Query prefix applied & retry on 429 succeeds on attempt 2.
    let q_vec = embedder.encode_query("trigger_retry").await?;
    assert_eq!(q_vec.len(), 4);
    assert_eq!(retry_attempts.load(Ordering::SeqCst), 2);
    assert!(
        last_input
            .lock()
            .map(|s| s.starts_with("query: "))
            .unwrap_or(false)
    );

    retry_attempts.store(0, Ordering::SeqCst);
    assert_eq!(embedder.encode_query("trigger_malformed").await?.len(), 4);
    assert_eq!(retry_attempts.load(Ordering::SeqCst), 2);
    // Document prefix applied & out-of-order batch reconstructed.
    let docs = vec!["alpha".to_owned(), "beta".to_owned()];
    let d_vecs = embedder.encode_documents(&docs).await?;
    assert_eq!(d_vecs.len(), 2);
    assert!(
        last_input
            .lock()
            .map(|s| s.starts_with("passage: "))
            .unwrap_or(false)
    );

    // 400 client error is NOT retried and never leaks secret.
    let err_400 = embedder.encode_query("trigger_400").await;
    assert!(matches!(err_400, Err(EmbeddingError::Unavailable { .. })));
    assert!(!format!("{err_400:?}").contains("sk-super-secret-embed"));

    // Model mismatch rejected.
    let err_model = embedder.encode_query("trigger_wrong_model").await;
    assert!(matches!(
        err_model,
        Err(EmbeddingError::InvalidVector { .. })
    ));

    // Dimension mismatch rejected.
    let err_dim = embedder.encode_query("trigger_wrong_dim").await;
    assert!(matches!(
        err_dim,
        Err(EmbeddingError::DimensionMismatch {
            expected: 4,
            actual: 2
        })
    ));

    // Zero-norm vector rejected.
    let err_zero = embedder.encode_query("trigger_nan").await;
    assert!(matches!(
        err_zero,
        Err(EmbeddingError::InvalidVector { .. })
    ));

    // Timeout enforced.
    let err_to = embedder.encode_query("trigger_timeout").await;
    assert!(matches!(err_to, Err(EmbeddingError::Unavailable { .. })));

    Ok(())
}

#[tokio::test]
async fn http_chat_streams_strips_reasoning_retries_only_pre_output_and_cancels()
-> Result<(), Box<dyn std::error::Error>> {
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_ref = Arc::clone(&attempts);
    let mid_fail_attempts = Arc::new(AtomicUsize::new(0));
    let mid_fail_ref = Arc::clone(&mid_fail_attempts);

    let mock_chat = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let a = Arc::clone(&attempts_ref);
            let m = Arc::clone(&mid_fail_ref);
            async move {
                let prompt = body["messages"][0]["content"].as_str().unwrap_or_default().to_owned();
                if prompt.contains("pre_503") && a.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Response::builder()
                        .status(StatusCode::SERVICE_UNAVAILABLE)
                        .body(Body::from("busy"))
                        .unwrap_or_else(|_| Response::new(Body::empty()));
                }

                if prompt.contains("mid_corrupt") {
                    m.fetch_add(1, Ordering::SeqCst);
                    let stream_body = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                        "data: {not-valid-json}\n\n"
                    );
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(stream_body))
                        .unwrap_or_else(|_| Response::new(Body::empty()));
                }

                let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(8);
                let slow = prompt.contains("slow_cancel");
                tokio::spawn(async move {
                    let chunks = vec![
                        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"SECRET_THOUGHT\",\"content\":\"Hello \"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"[S\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"1].\"},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
                        "data: [DONE]\n\n",
                    ];
                    for ch in chunks {
                        if slow {
                            tokio::time::sleep(Duration::from_millis(120)).await;
                        }
                        if tx.send(Ok(Bytes::from(ch))).await.is_err() {
                            break;
                        }
                    }
                });
                let stream = futures_util_free_stream(rx);
                Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from_stream(stream))
                    .unwrap_or_else(|_| Response::new(Body::empty()))
            }
        }),
    );
    let base_url = spawn_mock_server(mock_chat).await?;

    let provider = HttpChatProvider::new(HttpChatConfig {
        base_url,
        api_key: Some(Redacted::new("sk-secret-chat".to_owned())),
        model: "deepseek-flash-test".to_owned(),
        context_limit_tokens: 4_096,
        timeout: Duration::from_secs(2),
        max_pre_output_retries: 1,
        retry_base_backoff: Duration::from_millis(10),
    })?;
    assert!(!format!("{provider:?}").contains("sk-secret-chat"));

    // 1. Pre-output 503 retries once, strips reasoning_content, returns usage + deltas.
    let (tx, mut rx) = mpsc::channel(16);
    provider
        .stream_chat(
            ChatCompletionRequest {
                model_alias: "primary".to_owned(),
                messages: vec![ChatMessage {
                    role: ChatRole::User,
                    content: "pre_503".to_owned(),
                }],
                max_output_tokens: 128,
                temperature: 0.0,
            },
            CancellationToken::new(),
            tx,
        )
        .await?;
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    let mut text = String::new();
    let mut got_usage = false;
    while let Some(c) = rx.recv().await {
        match c {
            ChatChunk::TextDelta(t) => text.push_str(&t),
            ChatChunk::Usage {
                output_tokens: Some(5),
                ..
            } => got_usage = true,
            _ => {}
        }
    }
    assert_eq!(text, "Hello [S1].");
    assert!(!text.contains("SECRET_THOUGHT"));
    assert!(got_usage);

    // 2. Mid-stream error NEVER retries (exactly 1 attempt!).
    let (tx2, _rx2) = mpsc::channel(16);
    let err_mid = provider
        .stream_chat(
            ChatCompletionRequest {
                model_alias: "primary".to_owned(),
                messages: vec![ChatMessage {
                    role: ChatRole::User,
                    content: "mid_corrupt".to_owned(),
                }],
                max_output_tokens: 128,
                temperature: 0.0,
            },
            CancellationToken::new(),
            tx2,
        )
        .await;
    assert!(err_mid.is_err());
    assert_eq!(mid_fail_attempts.load(Ordering::SeqCst), 1);

    // 3. Cancellation aborts slow stream mid-flight.
    let (tx3, _rx3) = mpsc::channel(16);
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        trigger.cancel();
    });
    let err_cancel = provider
        .stream_chat(
            ChatCompletionRequest {
                model_alias: "primary".to_owned(),
                messages: vec![ChatMessage {
                    role: ChatRole::User,
                    content: "slow_cancel".to_owned(),
                }],
                max_output_tokens: 128,
                temperature: 0.0,
            },
            cancel,
            tx3,
        )
        .await;
    assert!(matches!(
        err_cancel,
        Err(zeo_engine::chat::ChatProviderError::Cancelled)
    ));

    // 4. Context limit preflight rejects oversized prompt.
    let (tx4, _rx4) = mpsc::channel(16);
    let huge = "a".repeat(20_000);
    let err_ctx = provider
        .stream_chat(
            ChatCompletionRequest {
                model_alias: "primary".to_owned(),
                messages: vec![ChatMessage {
                    role: ChatRole::User,
                    content: huge,
                }],
                max_output_tokens: 128,
                temperature: 0.0,
            },
            CancellationToken::new(),
            tx4,
        )
        .await;
    assert!(matches!(
        err_ctx,
        Err(zeo_engine::chat::ChatProviderError::ContextLimitExceeded { .. })
    ));

    Ok(())
}

struct ChannelByteStream(mpsc::Receiver<Result<Bytes, std::io::Error>>);

impl futures_core::Stream for ChannelByteStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

fn futures_util_free_stream(
    rx: mpsc::Receiver<Result<Bytes, std::io::Error>>,
) -> ChannelByteStream {
    ChannelByteStream(rx)
}

#[tokio::test]
async fn end_to_end_live_rag_sse_auth_citation_rejection_and_disconnect_recovery()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDirGuard::new("zeo-phase-03-6");
    let db = Database::connect(&tmp.sqlite_url(), 4, 5_000).await?;
    db.migrate().await?;

    let blobs: Arc<dyn BlobStore> = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let knowledge: Arc<dyn KnowledgeStore> = Arc::new(InMemoryKnowledgeStore::default());

    let embed_mock = Router::new().route(
        "/v1/embeddings",
        post(|Json(body): Json<Value>| async move {
            let count = body["input"].as_array().map(Vec::len).unwrap_or(0);
            let data: Vec<Value> = (0..count)
                .map(|i| json!({ "index": i, "embedding": [0.2, 0.4, 0.6, 0.8] }))
                .collect();
            Json(json!({ "model": "gemma-embed-e2e", "data": data }))
        }),
    );
    let embed_url = spawn_mock_server(embed_mock).await?;

    let chat_mock = Router::new().route(
        "/v1/chat/completions",
        post(|Json(body): Json<Value>| async move {
            let user_prompt = body["messages"][1]["content"]
                .as_str()
                .unwrap_or_default()
                .to_owned();

            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
            tokio::spawn(async move {
                let payloads: Vec<&str> = if user_prompt.contains("fabricate_citation") {
                    vec![
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Free shipping [S\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"99].\"}}]}\n\n",
                        "data: [DONE]\n\n",
                    ]
                } else if user_prompt.contains("shipping fees reimbursed") {
                    vec![
                        "data: {\"choices\":[{\"delta\":{\"content\":\"The document does not specify whether return shipping fees are reimbursed.\"}}]}\n\n",
                        "data: [DONE]\n\n",
                    ]
                } else if user_prompt.contains("slow_disconnect") {
                    vec![
                        "data: {\"choices\":[{\"delta\":{\"content\":\"First chunk \"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"second chunk \"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"third chunk\"}}]}\n\n",
                        "data: [DONE]\n\n",
                    ]
                } else {
                    vec![
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Unopened items may be returned within 30 days from delivery [S\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"1].\"},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":30,\"completion_tokens\":14}}\n\n",
                        "data: [DONE]\n\n",
                    ]
                };

                for p in payloads {
                    if user_prompt.contains("slow_disconnect") {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                    if tx.send(Ok(Bytes::from(p))).await.is_err() {
                        break;
                    }
                }
            });

            Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(futures_util_free_stream(rx)))
                .unwrap_or_else(|_| Response::new(Body::empty()))
        }),
    );
    let chat_url = spawn_mock_server(chat_mock).await?;

    let embedder: Arc<dyn Embedder> = Arc::new(HttpEmbedder::new(HttpEmbedderConfig {
        base_url: embed_url,
        api_key: None,
        model: "gemma-embed-e2e".to_owned(),
        profile_id: "gemma-e2e-4d".to_owned(),
        dimensions: 4,
        timeout: Duration::from_secs(2),
        max_retries: 1,
        query_prefix: None,
        document_prefix: None,
        verify_model_name: true,
        retry_base_backoff: Duration::from_millis(10),
    })?);

    let chat_provider: Arc<dyn ChatProvider> = Arc::new(HttpChatProvider::new(HttpChatConfig {
        base_url: chat_url,
        api_key: None,
        model: "deepseek-flash-e2e".to_owned(),
        context_limit_tokens: 16_384,
        timeout: Duration::from_secs(2),
        max_pre_output_retries: 1,
        retry_base_backoff: Duration::from_millis(10),
    })?);

    let retriever: Arc<dyn EvidenceRetriever> = Arc::new(KnowledgeStoreRetriever::new(
        db.clone(),
        Arc::clone(&knowledge),
    ));
    let engine = Arc::new(RagEngine::new(
        Arc::clone(&embedder),
        Arc::clone(&retriever),
        chat_provider,
        RagConfig::default(),
    ));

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
        AppState::new(cfg, engine, DatabaseStatus::Ready, CancellationToken::new())
            .with_database(db.clone())
            .with_knowledge(Arc::clone(&knowledge))
            .with_embedder(Arc::clone(&embedder))
            .with_blob_store(Arc::clone(&blobs)),
    );

    // 1. Upload Policy.pdf -> 202 queued (NOT ready yet!)
    let pdf_bytes = build_two_page_policy_pdf()?;
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-policy-001")
                .header("content-type", "multipart/form-data; boundary=policyb1")
                .body(Body::from(multipart_body(
                    "policyb1",
                    "Policy.pdf",
                    &pdf_bytes,
                )))?,
        )
        .await?;
    assert_eq!(up.status(), StatusCode::ACCEPTED);
    let doc_id = read_json(up).await?["document_id"]
        .as_str()
        .ok_or("missing doc_id")?
        .to_owned();

    let conv_a =
        conversations_repo::create_conversation(db.pool(), alice, Some("Policy Chat")).await?;

    // Unpublished document MUST be blocked with 409 SOURCE_NOT_READY.
    let unpub_chat = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-chat-unpub")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": conv_a.id,
                        "message": "How long?",
                        "mode": "documents",
                        "source_ids": [doc_id],
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(unpub_chat.status(), StatusCode::CONFLICT);

    // 2. Run ingestion worker -> embeds via HTTP mock & publishes into in-memory Qdrant.
    let step = process_next_job(
        &db,
        Arc::clone(&blobs),
        Arc::clone(&knowledge),
        Arc::clone(&embedder),
        &zeo_engine::ingestion::IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(step, WorkerStepResult::Published { .. }));

    // 3. Cross-owner access (Bob querying Alice's Policy.pdf) -> 404.
    let conv_b = conversations_repo::create_conversation(db.pool(), bob, Some("Bob Chat")).await?;
    let bob_chat = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie_b)
                .header(CSRF_HEADER_NAME, &sess_b.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-chat-bob")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": conv_b.id,
                        "message": "Steal policy",
                        "mode": "documents",
                        "source_ids": [doc_id],
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(bob_chat.status(), StatusCode::NOT_FOUND);

    // Also verify KnowledgeStoreRetriever denies Bob directly.
    let bob_ret = retriever
        .retrieve(
            &RetrievalScope {
                owner_id: bob,
                pinned_sources: vec![SourceRevisionRef {
                    source_id: doc_id.clone(),
                    revision: 1,
                }],
                profile_id: "gemma-e2e-4d".to_owned(),
            },
            vec![0.2, 0.4, 0.6, 0.8],
            5,
        )
        .await;
    assert!(matches!(
        bob_ret,
        Err(zeo_engine::rag::RetrievalError::UnauthorizedOrMissing)
    ));

    // 4. Positive live SSE answer: monotonic IDs, citation page 2, metrics, DB committed.
    let sse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-chat-ok")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": conv_a.id,
                        "message": "How long do I have to return an unopened item?",
                        "mode": "documents",
                        "source_ids": [doc_id],
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let raw_sse = String::from_utf8(sse_resp.into_body().collect().await?.to_bytes().to_vec())?;
    let events = parse_sse_events(&raw_sse);
    assert!(!events.is_empty());
    // Strict monotonic event ordering!
    for w in events.windows(2) {
        assert!(
            w[1].0 > w[0].0,
            "SSE IDs must strictly increase: {events:?}"
        );
    }
    assert_eq!(events[0].1, "run.started");
    assert!(
        events
            .iter()
            .any(|(_, name, d)| name == "citation" && d["page"] == 2 && d["ref"] == "S1")
    );
    let completed = events
        .iter()
        .find(|(_, name, _)| name == "run.completed")
        .ok_or("missing run.completed")?;
    assert_eq!(completed.2["outcome"], "answer");
    assert_eq!(completed.2["source_refs"], json!(["S1"]));

    let ok_run_id = completed.2["run_id"]
        .as_str()
        .ok_or("missing run_id")?
        .to_owned();
    let run_get = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/runs/{ok_run_id}"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(run_get.status(), StatusCode::OK);
    assert_eq!(read_json(run_get).await?["state"], "completed");

    // 5. Fabricated [S99] mid-stream -> run.failed(INVALID_CITATION), never committed as answer.
    let bad_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-chat-bad-cite")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": conv_a.id,
                        "message": "fabricate_citation",
                        "mode": "documents",
                        "source_ids": [doc_id],
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    let bad_raw = String::from_utf8(bad_resp.into_body().collect().await?.to_bytes().to_vec())?;
    let bad_events = parse_sse_events(&bad_raw);
    let failed = bad_events
        .iter()
        .find(|(_, name, _)| name == "run.failed")
        .ok_or("missing run.failed for INVALID_CITATION")?;
    assert_eq!(failed.2["code"], "INVALID_CITATION");

    let failed_run_id = failed.2["run_id"].as_str().ok_or("missing run_id")?;
    let failed_get = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/runs/{failed_run_id}"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    let failed_json = read_json(failed_get).await?;
    assert_eq!(failed_json["state"], "failed");
    assert_eq!(failed_json["failure_code"], "INVALID_CITATION");

    // 6. Negative question -> honest abstention.
    let neg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-chat-neg")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": conv_a.id,
                        "message": "Are return shipping fees reimbursed?",
                        "mode": "documents",
                        "source_ids": [doc_id],
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    let neg_raw = String::from_utf8(neg_resp.into_body().collect().await?.to_bytes().to_vec())?;
    let neg_events = parse_sse_events(&neg_raw);
    let neg_done = neg_events
        .iter()
        .find(|(_, name, _)| name == "run.completed")
        .ok_or("missing abstention run.completed")?;
    assert_eq!(neg_done.2["outcome"], "abstention");

    // 7. Disconnect recovery: drop SSE body after first frame -> run transitions to cancelled in SQLite.
    let disc_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-chat-disc")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": conv_a.id,
                        "message": "slow_disconnect",
                        "mode": "documents",
                        "source_ids": [doc_id],
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    let mut body = disc_resp.into_body();
    let first_frame = body.frame().await.ok_or("expected initial SSE frame")??;
    let first_text =
        String::from_utf8_lossy(first_frame.data_ref().ok_or("missing bytes")?).to_string();
    let disc_run_id = parse_sse_events(&first_text)[0].2["run_id"]
        .as_str()
        .ok_or("missing run_id")?
        .to_owned();
    drop(body); // Simulate abrupt browser tab close mid-stream!

    // Poll briefly for background task to commit terminal cancelled state.
    let mut recovered_state = String::new();
    for _ in 0..20 {
        let g = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/runs/{disc_run_id}"))
                    .header("cookie", &cookie_a)
                    .body(Body::empty())?,
            )
            .await?;
        let j = read_json(g).await?;
        recovered_state = j["state"].as_str().unwrap_or_default().to_owned();
        if recovered_state == "cancelled" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(recovered_state, "cancelled");

    db.close().await;
    Ok(())
}
