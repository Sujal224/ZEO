use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use http::StatusCode;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use zeo_backend::knowledge::KnowledgeFuture;
use zeo_backend::{
    AppConfig, Database, KnowledgeChunk, KnowledgeError, KnowledgeHit, KnowledgeSearchScope,
    KnowledgeStatus, KnowledgeStore, KnowledgeStoreRetriever, QdrantKnowledgeStore,
    UnconfiguredKnowledgeStore,
};
use zeo_engine::SourceRevisionRef;
use zeo_engine::rag::{EvidenceRetriever, RetrievalError, RetrievalScope};
use zeo_security::OwnerId;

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
struct MockScrollState {
    collection_exists: bool,
    indexed_fields: Vec<Value>,
    scroll_requests: Vec<Value>,
    scroll_pages: Vec<Value>,
    scroll_call_idx: usize,
    looping_offset: bool,
}

async fn mock_get_collection(
    State(state): State<Arc<Mutex<MockScrollState>>>,
) -> (StatusCode, Json<Value>) {
    let exists = state.lock().map(|g| g.collection_exists).unwrap_or(false);
    if exists {
        (
            StatusCode::OK,
            Json(json!({ "result": { "status": "green" } })),
        )
    } else {
        (StatusCode::NOT_FOUND, Json(json!({})))
    }
}

async fn mock_put_collection(
    State(state): State<Arc<Mutex<MockScrollState>>>,
    Path(_name): Path<String>,
) -> (StatusCode, Json<Value>) {
    if let Ok(mut g) = state.lock() {
        g.collection_exists = true;
    }
    (StatusCode::OK, Json(json!({ "result": true })))
}

async fn mock_put_index(
    State(state): State<Arc<Mutex<MockScrollState>>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    if let Ok(mut g) = state.lock() {
        g.indexed_fields.push(body);
    }
    (
        StatusCode::OK,
        Json(json!({ "result": { "status": "completed" } })),
    )
}

async fn mock_scroll_points(
    State(state): State<Arc<Mutex<MockScrollState>>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let resp = match state.lock() {
        Ok(mut g) => {
            g.scroll_requests.push(body);
            if g.looping_offset {
                json!({
                    "result": {
                        "points": [],
                        "next_page_offset": "stuck-cursor"
                    }
                })
            } else {
                let idx = g.scroll_call_idx;
                g.scroll_call_idx += 1;
                g.scroll_pages.get(idx).cloned().unwrap_or_else(
                    || json!({ "result": { "points": [], "next_page_offset": null } }),
                )
            }
        }
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({}))),
    };
    (StatusCode::OK, Json(resp))
}

async fn spawn_mock_qdrant(
    initial: MockScrollState,
) -> Result<
    (
        String,
        Arc<Mutex<MockScrollState>>,
        tokio::task::JoinHandle<()>,
    ),
    std::io::Error,
> {
    let shared = Arc::new(Mutex::new(initial));
    let app = Router::new()
        .route(
            "/collections/{name}",
            get(mock_get_collection).put(mock_put_collection),
        )
        .route("/collections/{name}/index", put(mock_put_index))
        .route(
            "/collections/{name}/points/scroll",
            post(mock_scroll_points),
        )
        .with_state(Arc::clone(&shared));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), shared, handle))
}

fn point_json(
    owner_id: OwnerId,
    doc_id: &str,
    rev_id: &str,
    profile_id: &str,
    ordinal: u32,
    text: &str,
) -> Value {
    json!({
        "id": format!("pt-{doc_id}-{ordinal}"),
        "payload": {
            "owner_id": owner_id.to_string(),
            "document_id": doc_id,
            "revision_id": rev_id,
            "chunk_id": format!("chk_{rev_id}_{ordinal}"),
            "profile_id": profile_id,
            "ordinal": ordinal,
            "content_text": text,
            "locator_json": format!(r#"{{"page":{}}}"#, ordinal + 1),
            "normalized_hash": format!("h_{doc_id}_{ordinal}"),
            "token_count": 10
        }
    })
}

#[tokio::test]
async fn ensure_collection_creates_ordinal_integer_index_after_keyword_indexes()
-> Result<(), Box<dyn std::error::Error>> {
    let (url, shared, handle) = spawn_mock_qdrant(MockScrollState::default()).await?;
    let store = QdrantKnowledgeStore::new(url, "zeo_idx_v1", 4, Duration::from_secs(5), None)?;
    store.ensure_collection().await?;

    let fields = shared
        .lock()
        .map(|g| g.indexed_fields.clone())
        .unwrap_or_default();
    assert_eq!(fields.len(), 6);
    assert_eq!(fields[5]["field_name"], "ordinal");
    assert_eq!(fields[5]["field_schema"], "integer");

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn qdrant_scroll_scope_paginates_filters_sorts_and_guards_cursor_loops()
-> Result<(), Box<dyn std::error::Error>> {
    let owner = OwnerId::generate();
    let foreign = OwnerId::generate();
    let (url, shared, handle) = spawn_mock_qdrant(MockScrollState {
        collection_exists: true,
        scroll_pages: vec![
            json!({
                "result": {
                    "points": [
                        point_json(owner, "doc_a", "rev_1", "prof-v1", 2, "chunk two"),
                        point_json(foreign, "doc_a", "rev_1", "prof-v1", 1, "foreign leak"),
                        point_json(owner, "doc_a", "rev_old", "prof-v1", 3, "stale rev leak"),
                        point_json(owner, "doc_a", "rev_1", "other-prof", 4, "wrong profile leak")
                    ],
                    "next_page_offset": "cursor-page-2"
                }
            }),
            json!({
                "result": {
                    "points": [
                        point_json(owner, "doc_a", "rev_1", "prof-v1", 0, "chunk zero")
                    ],
                    "next_page_offset": null
                }
            }),
        ],
        ..MockScrollState::default()
    })
    .await?;

    let store = QdrantKnowledgeStore::new(url, "zeo_scroll_v1", 4, Duration::from_secs(5), None)?;
    let scope = KnowledgeSearchScope {
        owner_id: owner,
        revision_ids: vec!["rev_1".to_owned()],
        profile_id: "prof-v1".to_owned(),
    };

    assert!(matches!(
        store.scroll_scope(&scope, 0).await,
        Err(KnowledgeError::InvalidScope { .. })
    ));
    assert!(matches!(
        store.scroll_scope(&scope, 2_001).await,
        Err(KnowledgeError::InvalidScope { .. })
    ));

    let hits = store.scroll_scope(&scope, 50).await?;
    assert_eq!(hits.len(), 2);
    // Sorted ascending by ordinal (0 before 2).
    assert_eq!(hits[0].ordinal, 0);
    assert_eq!(hits[1].ordinal, 2);

    let reqs = shared
        .lock()
        .map(|g| g.scroll_requests.clone())
        .unwrap_or_default();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0]["with_vector"], false);
    assert_eq!(reqs[1]["offset"], "cursor-page-2");

    // Stuck cursor loop must terminate cleanly.
    if let Ok(mut g) = shared.lock() {
        g.looping_offset = true;
    }
    let empty = store.scroll_scope(&scope, 50).await?;
    assert!(empty.is_empty());

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn qdrant_scroll_ordinals_batches_filters_and_rejects_unscoped_revisions()
-> Result<(), Box<dyn std::error::Error>> {
    let owner = OwnerId::generate();
    let (url, shared, handle) = spawn_mock_qdrant(MockScrollState {
        collection_exists: true,
        scroll_pages: vec![
            json!({
                "result": {
                    "points": [
                        point_json(owner, "doc_a", "rev_1", "prof-v1", 4, "valid 4"),
                        // Unrequested ordinal 99 must be discarded!
                        point_json(owner, "doc_a", "rev_1", "prof-v1", 99, "unexpected 99")
                    ]
                }
            }),
            json!({
                "result": {
                    "points": [
                        point_json(owner, "doc_a", "rev_1", "prof-v1", 65, "valid 65")
                    ]
                }
            }),
        ],
        ..MockScrollState::default()
    })
    .await?;

    let store = QdrantKnowledgeStore::new(url, "zeo_ord_v1", 4, Duration::from_secs(5), None)?;
    let scope = KnowledgeSearchScope {
        owner_id: owner,
        revision_ids: vec!["rev_1".to_owned()],
        profile_id: "prof-v1".to_owned(),
    };

    assert!(
        store
            .scroll_ordinals(&scope, "rev_1", &[])
            .await?
            .is_empty()
    );
    assert!(matches!(
        store.scroll_ordinals(&scope, "rev_foreign", &[1]).await,
        Err(KnowledgeError::InvalidScope { .. })
    ));

    // Request 66 unique ordinals (4..=69) to exercise >64 batching.
    let ords: Vec<u32> = (4..70).collect();
    let hits = store.scroll_ordinals(&scope, "rev_1", &ords).await?;
    let got_ords: Vec<u32> = hits.into_iter().map(|h| h.ordinal).collect();
    assert_eq!(got_ords, vec![4, 65]);

    let reqs = shared
        .lock()
        .map(|g| g.scroll_requests.clone())
        .unwrap_or_default();
    assert_eq!(reqs.len(), 2);

    // Unconfigured store must return Unavailable honestly.
    let uncfg = UnconfiguredKnowledgeStore;
    assert!(matches!(
        uncfg.scroll_scope(&scope, 10).await,
        Err(KnowledgeError::Unavailable { .. })
    ));
    assert!(matches!(
        uncfg.scroll_ordinals(&scope, "rev_1", &[0]).await,
        Err(KnowledgeError::Unavailable { .. })
    ));

    handle.abort();
    Ok(())
}

#[derive(Debug, Default)]
struct FakeScrollKnowledge {
    by_rev: HashMap<String, Vec<KnowledgeHit>>,
}

impl KnowledgeStore for FakeScrollKnowledge {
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
        scope: &'a KnowledgeSearchScope,
        _query_vector: Vec<f32>,
        limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        let mut out = Vec::new();
        for rev in &scope.revision_ids {
            if let Some(items) = self.by_rev.get(rev) {
                out.extend(items.iter().cloned());
            }
        }
        out.truncate(limit as usize);
        Box::pin(async move { Ok(out) })
    }

    fn scroll_scope<'a>(
        &'a self,
        scope: &'a KnowledgeSearchScope,
        limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        let mut out = Vec::new();
        for rev in &scope.revision_ids {
            if let Some(items) = self.by_rev.get(rev) {
                out.extend(items.iter().cloned());
            }
        }
        out.truncate(limit as usize);
        Box::pin(async move { Ok(out) })
    }

    fn scroll_ordinals<'a>(
        &'a self,
        _scope: &'a KnowledgeSearchScope,
        revision_id: &'a str,
        ordinals: &'a [u32],
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        let out = self
            .by_rev
            .get(revision_id)
            .map(|items| {
                items
                    .iter()
                    .filter(|h| ordinals.contains(&h.ordinal))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        Box::pin(async move { Ok(out) })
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

#[tokio::test]
async fn knowledge_retriever_shares_coverage_budget_fairly_and_checks_sqlite_auth()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDbFile::new("zeo-adaptive-ret");
    let db = Database::connect(&tmp.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let owner =
        zeo_backend::repositories::auth_repo::upsert_owner(db.pool(), "oidc|alice", "Alice")
            .await?;

    for (doc_id, rev_id, name, state) in [
        ("doc_big", "rev_big", "Big.pdf", "ready"),
        ("doc_small", "rev_small", "Small.pdf", "ready"),
        ("doc_draft", "rev_draft", "Draft.pdf", "indexing"),
    ] {
        sqlx::query(
            "INSERT INTO documents (id, owner_id, display_name, kind, visibility, active_revision, created_at, updated_at)
             VALUES (?, ?, ?, 'pdf', 'active', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .bind(doc_id)
        .bind(owner.to_string())
        .bind(name)
        .execute(db.pool())
        .await?;
        sqlx::query(
            "INSERT INTO revisions (id, document_id, owner_id, revision_number, import_state, content_hash, parser_profile, blob_key, created_at, updated_at)
             VALUES (?, ?, ?, 1, ?, 'hash', 'pdf-lopdf-v1', 'blob', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .bind(rev_id)
        .bind(doc_id)
        .bind(owner.to_string())
        .bind(state)
        .execute(db.pool())
        .await?;
    }

    let make_hit = |doc_id: &str, rev_id: &str, ord: u32| KnowledgeHit {
        point_id: format!("pt-{doc_id}-{ord}"),
        owner_id: owner,
        document_id: doc_id.to_owned(),
        revision_id: rev_id.to_owned(),
        chunk_id: format!("chk_{rev_id}_{ord}"),
        profile_id: "prof-v1".to_owned(),
        score: 0.9,
        ordinal: ord,
        content_text: format!("{doc_id} chunk {ord}"),
        locator_json: format!(r#"{{"page":{}}}"#, ord + 1),
        normalized_hash: format!("h_{doc_id}_{ord}"),
        token_count: 8,
    };

    let mut fake = FakeScrollKnowledge::default();
    fake.by_rev.insert(
        "rev_big".to_owned(),
        (0..20).map(|i| make_hit("doc_big", "rev_big", i)).collect(),
    );
    fake.by_rev.insert(
        "rev_small".to_owned(),
        (0..2)
            .map(|i| make_hit("doc_small", "rev_small", i))
            .collect(),
    );

    let retriever = KnowledgeStoreRetriever::new(db.clone(), Arc::new(fake));
    let scope = RetrievalScope {
        owner_id: owner,
        pinned_sources: vec![
            SourceRevisionRef {
                source_id: "doc_big".to_owned(),
                revision: 1,
            },
            SourceRevisionRef {
                source_id: "doc_small".to_owned(),
                revision: 1,
            },
        ],
        profile_id: "prof-v1".to_owned(),
    };

    // Total limit = 10: doc_big gets 5, doc_small gets 2 (carry-over leaves unused slots safely).
    let cov = retriever.retrieve_coverage(&scope, 10).await?;
    let big_count = cov
        .iter()
        .filter(|i| i.evidence.source_id == "doc_big")
        .count();
    let small_count = cov
        .iter()
        .filter(|i| i.evidence.source_id == "doc_small")
        .count();
    assert_eq!(big_count, 5);
    assert_eq!(small_count, 2);

    let indexed = retriever
        .retrieve_indexed(&scope, vec![1.0, 0.0], 5)
        .await?;
    assert!(indexed.iter().all(|i| i.ordinal.is_some()));

    // Unauthorized revision_id rejected before calling knowledge store.
    assert!(matches!(
        retriever
            .retrieve_neighbors(&scope, "rev_unpinned", &[0])
            .await,
        Err(RetrievalError::UnauthorizedOrMissing)
    ));

    // Valid neighbor fetch succeeds with exact ordinal preserved.
    let nbrs = retriever
        .retrieve_neighbors(&scope, "rev_big", &[3, 5])
        .await?;
    let nbr_ords: Vec<Option<u32>> = nbrs.into_iter().map(|i| i.ordinal).collect();
    assert_eq!(nbr_ords, vec![Some(3), Some(5)]);

    // Unready draft revision fails closed.
    let draft_scope = RetrievalScope {
        owner_id: owner,
        pinned_sources: vec![SourceRevisionRef {
            source_id: "doc_draft".to_owned(),
            revision: 1,
        }],
        profile_id: "prof-v1".to_owned(),
    };
    assert!(matches!(
        retriever.retrieve_coverage(&draft_scope, 10).await,
        Err(RetrievalError::SourceNotReady)
    ));

    db.close().await;
    Ok(())
}

#[test]
fn config_parses_and_validates_rag_coverage_and_hybrid_settings()
-> Result<(), Box<dyn std::error::Error>> {
    let default_cfg = AppConfig::from_lookup(|k| {
        (k == "ZEO_ALLOWED_OWNER_SUBJECT").then(|| "test|owner".to_owned())
    })?;
    assert_eq!(default_cfg.rag_max_candidates, 40);
    assert_eq!(default_cfg.rag_max_passages, 12);
    assert_eq!(default_cfg.rag_broad_max_passages, 18);
    assert_eq!(default_cfg.rag_evidence_token_budget, 6_000);
    assert_eq!(default_cfg.rag_neighbor_window, 1);
    assert_eq!(default_cfg.rag_max_neighbor_seeds, 3);
    assert!(default_cfg.rag_hybrid_enabled);
    assert_eq!(default_cfg.rag_max_lexical_scan_chunks, 1_000);
    assert!(default_cfg.rag_adaptive_enabled);

    let pairs = [
        ("RAG_MAX_CANDIDATES", "60"),
        ("RAG_MAX_PASSAGES", "16"),
        ("RAG_BROAD_MAX_PASSAGES", "24"),
        ("RAG_EVIDENCE_TOKEN_BUDGET", "8192"),
        ("RAG_NEIGHBOR_WINDOW", "2"),
        ("RAG_MAX_NEIGHBOR_SEEDS", "4"),
        ("RAG_HYBRID_ENABLED", "false"),
        ("RAG_MAX_LEXICAL_SCAN_CHUNKS", "500"),
        ("RAG_ADAPTIVE_ENABLED", "false"),
        ("ZEO_ALLOWED_OWNER_SUBJECT", "test|owner"),
    ];
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let custom = AppConfig::from_lookup(|k| map.get(k).cloned())?;
    assert_eq!(custom.rag_max_candidates, 60);
    assert_eq!(custom.rag_max_passages, 16);
    assert_eq!(custom.rag_broad_max_passages, 24);
    assert_eq!(custom.rag_evidence_token_budget, 8_192);
    assert_eq!(custom.rag_neighbor_window, 2);
    assert_eq!(custom.rag_max_neighbor_seeds, 4);
    assert!(!custom.rag_hybrid_enabled);
    assert_eq!(custom.rag_max_lexical_scan_chunks, 500);
    assert!(!custom.rag_adaptive_enabled);

    assert!(
        AppConfig::from_lookup(|k| (k == "RAG_MAX_CANDIDATES").then(|| "101".to_owned())).is_err()
    );
    assert!(AppConfig::from_lookup(|k| (k == "RAG_MAX_PASSAGES").then(|| "0".to_owned())).is_err());
    assert!(
        AppConfig::from_lookup(|k| (k == "RAG_MAX_LEXICAL_SCAN_CHUNKS").then(|| "2001".to_owned()))
            .is_err()
    );

    // EMBED_QUERY_PREFIX / EMBED_DOCUMENT_PREFIX must preserve intentional trailing spaces.
    let prefix_cfg = AppConfig::from_lookup(|k| match k {
        "ZEO_ALLOWED_OWNER_SUBJECT" => Some("test|owner".to_owned()),
        "EMBED_QUERY_PREFIX" => {
            Some("Represent this sentence for searching relevant passages: \r\n".to_owned())
        }
        "EMBED_DOCUMENT_PREFIX" => Some("passage: ".to_owned()),
        _ => None,
    })?;
    assert_eq!(
        prefix_cfg.embed_query_prefix.as_deref(),
        Some("Represent this sentence for searching relevant passages: ")
    );
    assert_eq!(
        prefix_cfg.embed_document_prefix.as_deref(),
        Some("passage: ")
    );
    let blank_prefix_cfg = AppConfig::from_lookup(|k| match k {
        "ZEO_ALLOWED_OWNER_SUBJECT" => Some("test|owner".to_owned()),
        "EMBED_QUERY_PREFIX" => Some("   ".to_owned()),
        _ => None,
    })?;
    assert_eq!(blank_prefix_cfg.embed_query_prefix, None);
    Ok(())
}

#[tokio::test]
async fn knowledge_retriever_waterfills_using_vector_count_and_reports_exact_truncation()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDbFile::new("zeo-waterfill");
    let db = Database::connect(&tmp.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let owner =
        zeo_backend::repositories::auth_repo::upsert_owner(db.pool(), "oidc|bob", "Bob").await?;

    // rev_a sorts alphabetically BEFORE rev_z, yet rev_a is much larger (8 chunks vs 2 chunks).
    for (doc_id, rev_id, name, count) in [
        ("doc_a", "rev_a", "Large.pdf", 8_i64),
        ("doc_z", "rev_z", "Small.pdf", 2_i64),
    ] {
        sqlx::query(
            "INSERT INTO documents (id, owner_id, display_name, kind, visibility, active_revision, created_at, updated_at)
             VALUES (?, ?, ?, 'pdf', 'active', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .bind(doc_id)
        .bind(owner.to_string())
        .bind(name)
        .execute(db.pool())
        .await?;
        sqlx::query(
            "INSERT INTO revisions (id, document_id, owner_id, revision_number, import_state, content_hash, parser_profile, blob_key, vector_count, created_at, updated_at)
             VALUES (?, ?, ?, 1, 'ready', 'hash', 'pdf-lopdf-v1', 'blob', ?, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .bind(rev_id)
        .bind(doc_id)
        .bind(owner.to_string())
        .bind(count)
        .execute(db.pool())
        .await?;
    }

    let make_hit = |doc_id: &str, rev_id: &str, ord: u32| KnowledgeHit {
        point_id: format!("pt-{doc_id}-{ord}"),
        owner_id: owner,
        document_id: doc_id.to_owned(),
        revision_id: rev_id.to_owned(),
        chunk_id: format!("chk_{rev_id}_{ord}"),
        profile_id: "prof-v1".to_owned(),
        score: 0.9,
        ordinal: ord,
        content_text: format!("{doc_id} chunk {ord}"),
        locator_json: format!(r#"{{"page":{}}}"#, ord + 1),
        normalized_hash: format!("h_{doc_id}_{ord}"),
        token_count: 8,
    };

    let mut fake = FakeScrollKnowledge::default();
    fake.by_rev.insert(
        "rev_a".to_owned(),
        (0..8).map(|i| make_hit("doc_a", "rev_a", i)).collect(),
    );
    fake.by_rev.insert(
        "rev_z".to_owned(),
        (0..2).map(|i| make_hit("doc_z", "rev_z", i)).collect(),
    );

    let retriever = KnowledgeStoreRetriever::new(db.clone(), Arc::new(fake));
    let scope = RetrievalScope {
        owner_id: owner,
        pinned_sources: vec![
            SourceRevisionRef {
                source_id: "doc_a".to_owned(),
                revision: 1,
            },
            SourceRevisionRef {
                source_id: "doc_z".to_owned(),
                revision: 1,
            },
        ],
        profile_id: "prof-v1".to_owned(),
    };

    // Exact fit (limit 10 == 8 + 2): rev_z runs first, unused budget carries over to rev_a, truncated = false!
    let full = retriever.retrieve_coverage_with_meta(&scope, 10).await?;
    assert_eq!(full.chunks.len(), 10);
    assert!(!full.truncated);

    // Tight limit 7 (rev_z gets 2, rev_a gets 5 < 8): truncated = true even if raw_len == 7!
    let partial = retriever.retrieve_coverage_with_meta(&scope, 7).await?;
    let small_n = partial
        .chunks
        .iter()
        .filter(|i| i.evidence.source_id == "doc_z")
        .count();
    let big_n = partial
        .chunks
        .iter()
        .filter(|i| i.evidence.source_id == "doc_a")
        .count();
    assert_eq!(small_n, 2);
    assert_eq!(big_n, 5);
    assert!(partial.truncated);

    // Single exact-cap doc (vector_count = 8, limit = 8) must NOT report truncated = true.
    let single_scope = RetrievalScope {
        owner_id: owner,
        pinned_sources: vec![SourceRevisionRef {
            source_id: "doc_a".to_owned(),
            revision: 1,
        }],
        profile_id: "prof-v1".to_owned(),
    };
    let exact_single = retriever
        .retrieve_coverage_with_meta(&single_scope, 8)
        .await?;
    assert_eq!(exact_single.chunks.len(), 8);
    assert!(!exact_single.truncated);

    db.close().await;
    Ok(())
}
