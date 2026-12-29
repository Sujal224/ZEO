use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use http::{HeaderMap, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;
use zeo_backend::{
    AppConfig, AppState, Database, DatabaseStatus, KnowledgeChunk, KnowledgeError,
    KnowledgeSearchScope, KnowledgeStatus, KnowledgeStore, QdrantKnowledgeStore,
    UnconfiguredKnowledgeStore, build_router,
};
use zeo_engine::port::EngineFuture;
use zeo_engine::{EngineError, EngineHealth, EnginePort, EngineRequest, EngineStreamEvent};
use zeo_security::{OwnerId, Redacted};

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

#[derive(Debug, Default)]
struct MockQdrantState {
    readyz_status: u16,
    collection_exists: bool,
    seen_api_keys: Vec<Option<String>>,
    created_collections: Vec<(String, Value)>,
    indexed_fields: Vec<(String, Value, HashMap<String, String>)>,
    upsert_calls: Vec<(String, Value, HashMap<String, String>)>,
    search_calls: Vec<(String, Value)>,
    delete_calls: Vec<(String, Value, HashMap<String, String>)>,
    search_results: Vec<Value>,
}

async fn mock_readyz(
    State(state): State<Arc<Mutex<MockQdrantState>>>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    let api_key = headers
        .get("api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let status = match state.lock() {
        Ok(mut guard) => {
            guard.seen_api_keys.push(api_key);
            StatusCode::from_u16(guard.readyz_status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE)
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "status": status.as_u16() })))
}

async fn mock_get_collection(
    State(state): State<Arc<Mutex<MockQdrantState>>>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    let api_key = headers
        .get("api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let exists = match state.lock() {
        Ok(mut guard) => {
            guard.seen_api_keys.push(api_key);
            guard.collection_exists
        }
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({}))),
    };
    if exists {
        (
            StatusCode::OK,
            Json(json!({ "result": { "status": "green" } })),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "status": { "error": "not found" } })),
        )
    }
}

async fn mock_put_collection(
    State(state): State<Arc<Mutex<MockQdrantState>>>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    if let Ok(mut guard) = state.lock() {
        guard.collection_exists = true;
        guard.created_collections.push((name, body));
    }
    (StatusCode::OK, Json(json!({ "result": true })))
}

fn parse_query_params(uri: &Uri) -> HashMap<String, String> {
    uri.query()
        .map(|raw| {
            raw.split('&')
                .filter_map(|pair| pair.split_once('='))
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect()
        })
        .unwrap_or_default()
}

async fn mock_put_index(
    State(state): State<Arc<Mutex<MockQdrantState>>>,
    Path(name): Path<String>,
    uri: Uri,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let query = parse_query_params(&uri);
    if let Ok(mut guard) = state.lock() {
        guard.indexed_fields.push((name, body, query));
    }
    (
        StatusCode::OK,
        Json(json!({ "result": { "status": "completed" } })),
    )
}

async fn mock_upsert_points(
    State(state): State<Arc<Mutex<MockQdrantState>>>,
    Path(name): Path<String>,
    uri: Uri,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let query = parse_query_params(&uri);
    if let Ok(mut guard) = state.lock() {
        guard.upsert_calls.push((name, body, query));
    }
    (
        StatusCode::OK,
        Json(json!({ "result": { "status": "completed" } })),
    )
}

async fn mock_search_points(
    State(state): State<Arc<Mutex<MockQdrantState>>>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let results = match state.lock() {
        Ok(mut guard) => {
            guard.search_calls.push((name, body));
            guard.search_results.clone()
        }
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({}))),
    };
    (StatusCode::OK, Json(json!({ "result": results })))
}

async fn mock_delete_points(
    State(state): State<Arc<Mutex<MockQdrantState>>>,
    Path(name): Path<String>,
    uri: Uri,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let query = parse_query_params(&uri);
    if let Ok(mut guard) = state.lock() {
        guard.delete_calls.push((name, body, query));
    }
    (
        StatusCode::OK,
        Json(json!({ "result": { "status": "completed" } })),
    )
}

async fn spawn_mock_qdrant(
    initial: MockQdrantState,
) -> Result<
    (
        String,
        Arc<Mutex<MockQdrantState>>,
        tokio::task::JoinHandle<()>,
    ),
    std::io::Error,
> {
    let shared = Arc::new(Mutex::new(initial));
    let app = Router::new()
        .route("/readyz", get(mock_readyz))
        .route(
            "/collections/{name}",
            get(mock_get_collection).put(mock_put_collection),
        )
        .route("/collections/{name}/index", put(mock_put_index))
        .route("/collections/{name}/points", put(mock_upsert_points))
        .route(
            "/collections/{name}/points/search",
            post(mock_search_points),
        )
        .route(
            "/collections/{name}/points/delete",
            post(mock_delete_points),
        )
        .with_state(Arc::clone(&shared));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), shared, handle))
}

fn config_from_pairs(pairs: &[(&str, &str)]) -> Result<AppConfig, zeo_backend::ConfigError> {
    let mut map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    map.entry("ZEO_ALLOWED_OWNER_SUBJECT".to_owned())
        .or_insert_with(|| "test|owner".to_owned());
    AppConfig::from_lookup(|key| map.get(key).cloned())
}

#[test]
fn config_redacts_qdrant_api_key_and_validates_qdrant_settings()
-> Result<(), Box<dyn std::error::Error>> {
    let cfg = config_from_pairs(&[
        ("ZEO_ENV", "test"),
        ("QDRANT_URL", "http://qdrant.internal:6333"),
        ("QDRANT_API_KEY", "super-secret-qdrant-key"),
        ("QDRANT_COLLECTION", "zeo_docs_768_v1"),
        ("EMBED_DIMENSIONS", "1024"),
        ("QDRANT_TIMEOUT_SECS", "12"),
    ])?;

    assert_eq!(
        cfg.qdrant_url.as_deref(),
        Some("http://qdrant.internal:6333")
    );
    assert_eq!(cfg.qdrant_collection, "zeo_docs_768_v1");
    assert_eq!(cfg.qdrant_vector_size, 1024);
    assert_eq!(cfg.qdrant_timeout_secs, 12);
    assert!(cfg.readiness_require_qdrant);

    let debug = format!("{cfg:?}");
    assert!(!debug.contains("super-secret-qdrant-key"));
    assert!(debug.contains("[REDACTED]"));

    assert!(config_from_pairs(&[("QDRANT_URL", "ftp://qdrant:6333")]).is_err());
    assert!(config_from_pairs(&[("QDRANT_URL", "http://")]).is_err());
    assert!(config_from_pairs(&[("QDRANT_URL", "http://bad host:6333")]).is_err());
    assert!(config_from_pairs(&[("QDRANT_COLLECTION", "bad/name")]).is_err());
    assert!(config_from_pairs(&[("QDRANT_VECTOR_SIZE", "16")]).is_err());
    assert!(config_from_pairs(&[("QDRANT_TIMEOUT_SECS", "0")]).is_err());
    Ok(())
}

#[tokio::test]
async fn unconfigured_knowledge_store_reports_not_configured_and_errors_honestly()
-> Result<(), Box<dyn std::error::Error>> {
    let store = UnconfiguredKnowledgeStore;
    assert_eq!(store.health().await, KnowledgeStatus::NotConfigured);
    assert!(matches!(
        store.ensure_collection().await,
        Err(KnowledgeError::Unavailable { .. })
    ));
    assert!(matches!(
        store.upsert_chunks(Vec::new()).await,
        Err(KnowledgeError::Unavailable { .. })
    ));
    let scope = KnowledgeSearchScope {
        owner_id: OwnerId::generate(),
        revision_ids: vec!["rev_1".to_owned()],
        profile_id: "text-768-v1".to_owned(),
    };
    assert!(matches!(
        store.search(&scope, vec![1.0, 0.0], 5).await,
        Err(KnowledgeError::Unavailable { .. })
    ));
    assert!(matches!(
        store.delete_document(OwnerId::generate(), "doc_1").await,
        Err(KnowledgeError::Unavailable { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn qdrant_health_forwards_api_key_and_tracks_upstream_status()
-> Result<(), Box<dyn std::error::Error>> {
    let (url, shared, handle) = spawn_mock_qdrant(MockQdrantState {
        readyz_status: 200,
        ..MockQdrantState::default()
    })
    .await?;

    let store = QdrantKnowledgeStore::new(
        url,
        "zeo_test_v1",
        4,
        Duration::from_secs(5),
        Some(Redacted::new("secret-qdrant-token".to_owned())),
    )?;

    assert_eq!(store.health().await, KnowledgeStatus::Ready);

    if let Ok(mut guard) = shared.lock() {
        guard.readyz_status = 503;
    }
    assert!(matches!(
        store.health().await,
        KnowledgeStatus::Unavailable { .. }
    ));

    if let Ok(guard) = shared.lock() {
        assert_eq!(
            guard.seen_api_keys,
            vec![
                Some("secret-qdrant-token".to_owned()),
                Some("secret-qdrant-token".to_owned()),
            ]
        );
    }

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn qdrant_ensure_collection_creates_cosine_collection_and_keyword_indexes()
-> Result<(), Box<dyn std::error::Error>> {
    let (url, shared, handle) = spawn_mock_qdrant(MockQdrantState {
        readyz_status: 200,
        collection_exists: false,
        ..MockQdrantState::default()
    })
    .await?;

    let store = QdrantKnowledgeStore::new(url, "zeo_text_4_v1", 4, Duration::from_secs(5), None)?;
    store.ensure_collection().await?;
    // Second call sees collection_exists == true and does not re-PUT the collection
    store.ensure_collection().await?;

    if let Ok(guard) = shared.lock() {
        assert_eq!(guard.created_collections.len(), 1);
        let (name, body) = &guard.created_collections[0];
        assert_eq!(name, "zeo_text_4_v1");
        assert_eq!(body["vectors"]["size"], 4);
        assert_eq!(body["vectors"]["distance"], "Cosine");

        let fields: Vec<String> = guard
            .indexed_fields
            .iter()
            .take(5)
            .filter_map(|(_, b, q)| {
                assert_eq!(q.get("wait").map(String::as_str), Some("true"));
                assert_eq!(b["field_schema"], "keyword");
                b["field_name"].as_str().map(str::to_owned)
            })
            .collect();
        assert_eq!(
            fields,
            vec![
                "owner_id",
                "document_id",
                "revision_id",
                "chunk_id",
                "profile_id"
            ]
        );
    }

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn qdrant_upsert_validates_vectors_and_sends_wait_true()
-> Result<(), Box<dyn std::error::Error>> {
    let (url, shared, handle) = spawn_mock_qdrant(MockQdrantState {
        readyz_status: 200,
        collection_exists: true,
        ..MockQdrantState::default()
    })
    .await?;

    let store = QdrantKnowledgeStore::new(url, "zeo_text_3_v1", 3, Duration::from_secs(5), None)?;
    let owner = OwnerId::generate();
    let make_chunk = |vector: Vec<f32>| KnowledgeChunk {
        point_id: Uuid::new_v4(),
        owner_id: owner,
        document_id: "doc_1".to_owned(),
        revision_id: "rev_1".to_owned(),
        chunk_id: "chk_1".to_owned(),
        profile_id: "text-3-v1".to_owned(),
        ordinal: 0,
        content_text: "Quarterly revenue grew 18% YoY.".to_owned(),
        locator_json: "{\"page\":2}".to_owned(),
        normalized_hash: "sha256:abc".to_owned(),
        token_count: 7,
        vector,
    };

    assert!(matches!(
        store.upsert_chunks(vec![make_chunk(vec![1.0, 0.0])]).await,
        Err(KnowledgeError::DimensionMismatch {
            expected: 3,
            actual: 2
        })
    ));
    assert!(matches!(
        store
            .upsert_chunks(vec![make_chunk(vec![f32::NAN, 1.0, 0.0])])
            .await,
        Err(KnowledgeError::InvalidVector { .. })
    ));
    assert!(matches!(
        store
            .upsert_chunks(vec![make_chunk(vec![f32::INFINITY, 0.0, 0.0])])
            .await,
        Err(KnowledgeError::InvalidVector { .. })
    ));
    assert!(matches!(
        store
            .upsert_chunks(vec![make_chunk(vec![0.0, 0.0, 0.0])])
            .await,
        Err(KnowledgeError::InvalidVector { .. })
    ));

    // None of the invalid vectors should have caused an upstream HTTP write.
    if let Ok(guard) = shared.lock() {
        assert!(guard.upsert_calls.is_empty());
    }

    let valid_chunk = make_chunk(vec![0.2, 0.5, 0.8]);
    let expected_point_id = valid_chunk.point_id.to_string();
    let count = store.upsert_chunks(vec![valid_chunk]).await?;
    assert_eq!(count, 1);

    if let Ok(guard) = shared.lock() {
        assert_eq!(guard.upsert_calls.len(), 1);
        let (name, body, query) = &guard.upsert_calls[0];
        assert_eq!(name, "zeo_text_3_v1");
        assert_eq!(query.get("wait").map(String::as_str), Some("true"));
        assert_eq!(body["points"][0]["id"], expected_point_id);
        assert_eq!(body["points"][0]["payload"]["owner_id"], owner.to_string());
        assert_eq!(
            body["points"][0]["payload"]["content_text"],
            "Quarterly revenue grew 18% YoY."
        );
    }

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn qdrant_search_enforces_scope_and_discards_out_of_scope_hits()
-> Result<(), Box<dyn std::error::Error>> {
    let owner = OwnerId::generate();
    let wrong_owner = OwnerId::generate();

    let (url, shared, handle) = spawn_mock_qdrant(MockQdrantState {
        readyz_status: 200,
        collection_exists: true,
        search_results: vec![
            json!({
                "id": "pt-valid",
                "score": 0.94,
                "payload": {
                    "owner_id": owner.to_string(),
                    "document_id": "doc_1",
                    "revision_id": "rev_1",
                    "chunk_id": "chk_valid",
                    "profile_id": "text-3-v1",
                    "ordinal": 1,
                    "content_text": "Authorized chunk",
                    "locator_json": "{\"page\":1}",
                    "normalized_hash": "h1",
                    "token_count": 3
                }
            }),
            json!({
                "id": "pt-wrong-owner",
                "score": 0.99,
                "payload": {
                    "owner_id": wrong_owner.to_string(),
                    "document_id": "doc_x",
                    "revision_id": "rev_1",
                    "chunk_id": "chk_leak",
                    "profile_id": "text-3-v1",
                    "ordinal": 0,
                    "content_text": "Cross-owner leak",
                    "locator_json": "{}",
                    "normalized_hash": "h2",
                    "token_count": 3
                }
            }),
            json!({
                "id": "pt-wrong-profile",
                "score": 0.95,
                "payload": {
                    "owner_id": owner.to_string(),
                    "document_id": "doc_1",
                    "revision_id": "rev_1",
                    "chunk_id": "chk_bad_profile",
                    "profile_id": "other-profile",
                    "ordinal": 0,
                    "content_text": "Wrong profile",
                    "locator_json": "{}",
                    "normalized_hash": "h3",
                    "token_count": 2
                }
            }),
            json!({
                "id": "pt-wrong-rev",
                "score": 0.93,
                "payload": {
                    "owner_id": owner.to_string(),
                    "document_id": "doc_1",
                    "revision_id": "rev_old",
                    "chunk_id": "chk_stale",
                    "profile_id": "text-3-v1",
                    "ordinal": 0,
                    "content_text": "Stale revision",
                    "locator_json": "{}",
                    "normalized_hash": "h4",
                    "token_count": 2
                }
            }),
        ],
        ..MockQdrantState::default()
    })
    .await?;

    let store = QdrantKnowledgeStore::new(url, "zeo_text_3_v1", 3, Duration::from_secs(5), None)?;

    let empty_revs = KnowledgeSearchScope {
        owner_id: owner,
        revision_ids: vec![],
        profile_id: "text-3-v1".to_owned(),
    };
    assert!(matches!(
        store.search(&empty_revs, vec![1.0, 0.0, 0.0], 5).await,
        Err(KnowledgeError::InvalidScope { .. })
    ));

    let empty_profile = KnowledgeSearchScope {
        owner_id: owner,
        revision_ids: vec!["rev_1".to_owned()],
        profile_id: "  ".to_owned(),
    };
    assert!(matches!(
        store.search(&empty_profile, vec![1.0, 0.0, 0.0], 5).await,
        Err(KnowledgeError::InvalidScope { .. })
    ));

    let valid_scope = KnowledgeSearchScope {
        owner_id: owner,
        revision_ids: vec!["rev_1".to_owned(), "rev_2".to_owned()],
        profile_id: "text-3-v1".to_owned(),
    };
    assert!(matches!(
        store.search(&valid_scope, vec![1.0, 0.0, 0.0], 0).await,
        Err(KnowledgeError::InvalidScope { .. })
    ));
    assert!(matches!(
        store.search(&valid_scope, vec![1.0, 0.0, 0.0], 101).await,
        Err(KnowledgeError::InvalidScope { .. })
    ));

    let hits = store.search(&valid_scope, vec![1.0, 0.0, 0.0], 5).await?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].point_id, "pt-valid");
    assert_eq!(hits[0].chunk_id, "chk_valid");
    assert_eq!(hits[0].content_text, "Authorized chunk");

    if let Ok(guard) = shared.lock() {
        assert_eq!(guard.search_calls.len(), 1);
        let (_, body) = &guard.search_calls[0];
        let must = body["filter"]["must"]
            .as_array()
            .ok_or("missing filter.must array")?;
        assert_eq!(must.len(), 3);
        assert_eq!(must[0]["key"], "owner_id");
        assert_eq!(must[0]["match"]["value"], owner.to_string());
        assert_eq!(must[1]["key"], "profile_id");
        assert_eq!(must[1]["match"]["value"], "text-3-v1");
        assert_eq!(must[2]["key"], "revision_id");
        assert_eq!(must[2]["match"]["any"], json!(["rev_1", "rev_2"]));
    }

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn qdrant_delete_document_scopes_by_owner_and_document()
-> Result<(), Box<dyn std::error::Error>> {
    let (url, shared, handle) = spawn_mock_qdrant(MockQdrantState {
        readyz_status: 200,
        ..MockQdrantState::default()
    })
    .await?;

    let store = QdrantKnowledgeStore::new(url, "zeo_text_3_v1", 3, Duration::from_secs(5), None)?;
    let owner = OwnerId::generate();

    assert!(matches!(
        store.delete_document(owner, "   ").await,
        Err(KnowledgeError::InvalidScope { .. })
    ));

    store.delete_document(owner, "doc_42").await?;
    store.delete_revision(owner, "rev_99").await?;

    if let Ok(guard) = shared.lock() {
        assert_eq!(guard.delete_calls.len(), 2);
        let (name, body, query) = &guard.delete_calls[0];
        assert_eq!(name, "zeo_text_3_v1");
        assert_eq!(query.get("wait").map(String::as_str), Some("true"));
        assert_eq!(
            body["filter"]["must"],
            json!([
                { "key": "owner_id", "match": { "value": owner.to_string() } },
                { "key": "document_id", "match": { "value": "doc_42" } }
            ])
        );
        let (_, rev_body, rev_query) = &guard.delete_calls[1];
        assert_eq!(rev_query.get("wait").map(String::as_str), Some("true"));
        assert_eq!(
            rev_body["filter"]["must"],
            json!([
                { "key": "owner_id", "match": { "value": owner.to_string() } },
                { "key": "revision_id", "match": { "value": "rev_99" } }
            ])
        );
    }

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn ready_endpoint_integrates_live_sqlite_and_live_qdrant_mock()
-> Result<(), Box<dyn std::error::Error>> {
    let file = TempDbFile::new("zeo-ready-qdrant");
    let db = Database::connect(&file.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let (qdrant_url, shared, handle) = spawn_mock_qdrant(MockQdrantState {
        readyz_status: 200,
        ..MockQdrantState::default()
    })
    .await?;

    let qdrant = Arc::new(QdrantKnowledgeStore::new(
        &qdrant_url,
        "zeo_text_768_v1",
        768,
        Duration::from_secs(5),
        None,
    )?);

    let config = Arc::new(config_from_pairs(&[
        ("ZEO_ENV", "test"),
        ("QDRANT_URL", &qdrant_url),
    ])?);

    let state = AppState::new(
        config,
        Arc::new(ReadyStubEngine),
        DatabaseStatus::NotConfigured,
        CancellationToken::new(),
    )
    .with_database(db.clone())
    .with_knowledge(qdrant);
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

    if let Ok(mut guard) = shared.lock() {
        guard.readyz_status = 503;
    }

    let resp = app
        .oneshot(Request::builder().uri("/ready").body(Body::empty())?)
        .await?;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(json["status"], "not_ready");
    assert_eq!(json["components"]["knowledge"]["status"], "unavailable");

    db.close().await;
    handle.abort();
    Ok(())
}
