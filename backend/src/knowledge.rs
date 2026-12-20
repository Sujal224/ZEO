//! Primary knowledge & retrieval layer backed by Qdrant (REST/HTTP API).
//!
//! Architectural invariant:
//! - Qdrant is the primary vector + chunk knowledge store for ZEO.
//! - SQLite remains the authorization authority: callers must resolve `owner_id`
//!   and active/pinned `revision_ids` from SQLite BEFORE calling `search`.
//! - Every search and delete request is strictly scoped by `owner_id`.
//! - Returned hits are re-checked against the requested scope (defense in depth).

use std::collections::BTreeSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use uuid::Uuid;
use zeo_security::{OwnerId, Redacted};

/// Boxed `Send` future alias keeping `KnowledgeStore` object-safe.
pub type KnowledgeFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Honest readiness status for the Qdrant primary knowledge layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnowledgeStatus {
    /// `QDRANT_URL` is not configured.
    NotConfigured,
    /// Qdrant responded healthy to `/readyz`.
    Ready,
    /// Qdrant is unreachable or returned an unhealthy status.
    Unavailable { reason: String },
}

/// Typed failures emitted by the knowledge & retrieval layer.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KnowledgeError {
    #[error("knowledge store is unavailable: {reason}")]
    Unavailable { reason: String },

    #[error("invalid retrieval scope: {reason}")]
    InvalidScope { reason: String },

    #[error("invalid vector: {reason}")]
    InvalidVector { reason: String },

    #[error("vector dimension mismatch: expected {expected}, got {actual}")]
    DimensionMismatch { expected: usize, actual: usize },

    #[error("upstream knowledge store rejected request (status {status})")]
    UpstreamRejected { status: u16 },

    #[error("invalid upstream knowledge store response: {reason}")]
    InvalidResponse { reason: String },
}

/// Mandatory authorization scope passed into every Qdrant retrieval query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnowledgeSearchScope {
    pub owner_id: OwnerId,
    pub revision_ids: Vec<String>,
    pub profile_id: String,
}

/// Knowledge chunk stored in Qdrant (vector + retrieval payload).
#[derive(Debug, Clone)]
pub struct KnowledgeChunk {
    pub point_id: Uuid,
    pub owner_id: OwnerId,
    pub document_id: String,
    pub revision_id: String,
    pub chunk_id: String,
    pub profile_id: String,
    pub ordinal: u32,
    pub content_text: String,
    pub locator_json: String,
    pub normalized_hash: String,
    pub token_count: u32,
    pub vector: Vec<f32>,
}

/// Authorized hit hydrated directly from Qdrant payload.
#[derive(Debug, Clone, PartialEq)]
pub struct KnowledgeHit {
    pub point_id: String,
    pub owner_id: OwnerId,
    pub document_id: String,
    pub revision_id: String,
    pub chunk_id: String,
    pub profile_id: String,
    pub score: f32,
    pub ordinal: u32,
    pub content_text: String,
    pub locator_json: String,
    pub normalized_hash: String,
    pub token_count: u32,
}

/// Object-safe contract for ZEO's primary knowledge & retrieval store.
pub trait KnowledgeStore: Send + Sync + fmt::Debug {
    fn collection_name(&self) -> &str {
        "unconfigured"
    }
    /// Report live readiness without mutating collections.
    fn health(&self) -> KnowledgeFuture<'_, KnowledgeStatus>;

    /// Ensure the target cosine collection and keyword filter indexes exist.
    fn ensure_collection(&self) -> KnowledgeFuture<'_, Result<(), KnowledgeError>>;

    /// Upsert validated knowledge chunks into the collection (`wait=true`).
    fn upsert_chunks<'a>(
        &'a self,
        chunks: Vec<KnowledgeChunk>,
    ) -> KnowledgeFuture<'a, Result<usize, KnowledgeError>>;

    /// Execute a strictly owner- and revision-scoped vector search.
    fn search<'a>(
        &'a self,
        scope: &'a KnowledgeSearchScope,
        query_vector: Vec<f32>,
        limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>>;

    /// Scroll bounded authorized chunks across `scope` without fetching vectors.
    ///
    /// Used for full-document stratified coverage and scoped BM25 hybrid retrieval.
    /// Default returns an empty list so minimal test stubs degrade cleanly to dense-only.
    fn scroll_scope<'a>(
        &'a self,
        _scope: &'a KnowledgeSearchScope,
        _limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Fetch specific authorized chunk ordinals belonging to one `revision_id` in `scope`.
    ///
    /// Default returns an empty list when neighbor expansion is unavailable.
    fn scroll_ordinals<'a>(
        &'a self,
        _scope: &'a KnowledgeSearchScope,
        _revision_id: &'a str,
        _ordinals: &'a [u32],
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Purge all knowledge points belonging to `owner_id` and `document_id`.
    fn delete_document<'a>(
        &'a self,
        owner_id: OwnerId,
        document_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>>;

    /// Purge knowledge points belonging ONLY to `owner_id` and one staged `revision_id`
    /// (preserves any healthy active revision of the same document).
    fn delete_revision<'a>(
        &'a self,
        owner_id: OwnerId,
        revision_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>>;
}

/// Honest fallback when `QDRANT_URL` is not configured. Never fabricates search hits.
#[derive(Debug, Clone, Default)]
pub struct UnconfiguredKnowledgeStore;

impl KnowledgeStore for UnconfiguredKnowledgeStore {
    fn health(&self) -> KnowledgeFuture<'_, KnowledgeStatus> {
        Box::pin(async { KnowledgeStatus::NotConfigured })
    }

    fn ensure_collection(&self) -> KnowledgeFuture<'_, Result<(), KnowledgeError>> {
        Box::pin(async {
            Err(KnowledgeError::Unavailable {
                reason: "QDRANT_URL is not configured".to_owned(),
            })
        })
    }

    fn upsert_chunks<'a>(
        &'a self,
        _chunks: Vec<KnowledgeChunk>,
    ) -> KnowledgeFuture<'a, Result<usize, KnowledgeError>> {
        Box::pin(async {
            Err(KnowledgeError::Unavailable {
                reason: "QDRANT_URL is not configured".to_owned(),
            })
        })
    }

    fn search<'a>(
        &'a self,
        _scope: &'a KnowledgeSearchScope,
        _query_vector: Vec<f32>,
        _limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        Box::pin(async {
            Err(KnowledgeError::Unavailable {
                reason: "QDRANT_URL is not configured".to_owned(),
            })
        })
    }

    fn scroll_scope<'a>(
        &'a self,
        _scope: &'a KnowledgeSearchScope,
        _limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        Box::pin(async {
            Err(KnowledgeError::Unavailable {
                reason: "QDRANT_URL is not configured".to_owned(),
            })
        })
    }

    fn scroll_ordinals<'a>(
        &'a self,
        _scope: &'a KnowledgeSearchScope,
        _revision_id: &'a str,
        _ordinals: &'a [u32],
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        Box::pin(async {
            Err(KnowledgeError::Unavailable {
                reason: "QDRANT_URL is not configured".to_owned(),
            })
        })
    }

    fn delete_document<'a>(
        &'a self,
        _owner_id: OwnerId,
        _document_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        Box::pin(async {
            Err(KnowledgeError::Unavailable {
                reason: "QDRANT_URL is not configured".to_owned(),
            })
        })
    }

    fn delete_revision<'a>(
        &'a self,
        _owner_id: OwnerId,
        _revision_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        Box::pin(async {
            Err(KnowledgeError::Unavailable {
                reason: "QDRANT_URL is not configured".to_owned(),
            })
        })
    }
}

/// Qdrant REST/HTTP adapter keeping dependencies lightweight (no `protoc` required).
#[derive(Clone)]
pub struct QdrantKnowledgeStore {
    client: Client,
    base_url: String,
    collection: String,
    vector_size: usize,
    api_key: Option<Redacted<String>>,
}

impl fmt::Debug for QdrantKnowledgeStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QdrantKnowledgeStore")
            .field("base_url", &self.base_url)
            .field("collection", &self.collection)
            .field("vector_size", &self.vector_size)
            .field("api_key", &self.api_key)
            .finish()
    }
}

impl QdrantKnowledgeStore {
    /// Construct a Qdrant REST client with bounded connect and request timeouts.
    pub fn new(
        base_url: impl Into<String>,
        collection: impl Into<String>,
        vector_size: usize,
        timeout: Duration,
        api_key: Option<Redacted<String>>,
    ) -> Result<Self, KnowledgeError> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(5).min(timeout))
            .timeout(timeout)
            .build()
            .map_err(|_| KnowledgeError::Unavailable {
                reason: "failed to construct HTTP client for Qdrant".to_owned(),
            })?;

        let trimmed = base_url.into().trim_end_matches('/').to_owned();
        let after_scheme = trimmed
            .strip_prefix("https://")
            .or_else(|| trimmed.strip_prefix("http://"));
        let host = after_scheme
            .and_then(|rest| rest.split(['/', '?', '#']).next())
            .unwrap_or_default();
        if host.is_empty() || trimmed.chars().any(char::is_whitespace) {
            return Err(KnowledgeError::InvalidScope {
                reason: "QDRANT_URL must use http:// or https:// with a non-empty host".to_owned(),
            });
        }

        if vector_size == 0 {
            return Err(KnowledgeError::InvalidScope {
                reason: "vector_size must be greater than 0".to_owned(),
            });
        }

        let collection = collection.into();
        if collection.trim().is_empty()
            || !collection
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(KnowledgeError::InvalidScope {
                reason: "collection name must be alphanumeric with _ or -".to_owned(),
            });
        }

        Ok(Self {
            client,
            base_url: trimmed,
            collection,
            vector_size,
            api_key,
        })
    }

    /// Return the configured collection name.
    #[must_use]
    pub fn collection(&self) -> &str {
        &self.collection
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.api_key {
            Some(key) => req.header("api-key", key.expose()),
            None => req,
        }
    }

    fn validate_vector(&self, vector: &[f32]) -> Result<(), KnowledgeError> {
        if vector.len() != self.vector_size {
            return Err(KnowledgeError::DimensionMismatch {
                expected: self.vector_size,
                actual: vector.len(),
            });
        }
        let mut norm_sq: f64 = 0.0;
        for &x in vector {
            if !x.is_finite() {
                return Err(KnowledgeError::InvalidVector {
                    reason: "vector contains NaN or infinity".to_owned(),
                });
            }
            norm_sq += f64::from(x) * f64::from(x);
        }
        if norm_sq == 0.0 {
            return Err(KnowledgeError::InvalidVector {
                reason: "vector must not be zero-norm".to_owned(),
            });
        }
        Ok(())
    }
}

fn validate_scope(scope: &KnowledgeSearchScope) -> Result<BTreeSet<String>, KnowledgeError> {
    if scope.profile_id.trim().is_empty() {
        return Err(KnowledgeError::InvalidScope {
            reason: "profile_id must not be empty".to_owned(),
        });
    }
    let allowed: BTreeSet<String> = scope
        .revision_ids
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if allowed.is_empty() {
        return Err(KnowledgeError::InvalidScope {
            reason: "at least one authorized revision_id is required".to_owned(),
        });
    }
    Ok(allowed)
}

#[derive(Serialize)]
struct QdrantPointPayload<'a> {
    owner_id: String,
    document_id: &'a str,
    revision_id: &'a str,
    chunk_id: &'a str,
    profile_id: &'a str,
    ordinal: u32,
    content_text: &'a str,
    locator_json: &'a str,
    normalized_hash: &'a str,
    token_count: u32,
}

#[derive(Deserialize)]
struct QdrantSearchResponse {
    result: Vec<QdrantScoredPoint>,
}

#[derive(Deserialize)]
struct QdrantScrollResponse {
    result: QdrantScrollResult,
}

#[derive(Deserialize)]
struct QdrantScrollResult {
    points: Vec<QdrantScrollPoint>,
    #[serde(default)]
    next_page_offset: Option<Value>,
}

#[derive(Deserialize)]
struct QdrantScrollPoint {
    id: Value,
    payload: Option<QdrantHitPayload>,
}

#[derive(Deserialize)]
struct QdrantScoredPoint {
    id: Value,
    score: f32,
    payload: Option<QdrantHitPayload>,
}

fn map_verified_point(
    point_id_val: Value,
    score: f32,
    payload: Option<QdrantHitPayload>,
    scope: &KnowledgeSearchScope,
    owner_str: &str,
    allowed_revisions: &BTreeSet<String>,
) -> Option<KnowledgeHit> {
    let payload = payload?;
    if payload.owner_id != owner_str
        || payload.profile_id != scope.profile_id
        || !allowed_revisions.contains(&payload.revision_id)
    {
        tracing::warn!(
            point_id = %point_id_val,
            "discarded out-of-scope Qdrant hit"
        );
        return None;
    }
    let point_id = match point_id_val {
        Value::String(s) => s,
        other => other.to_string(),
    };
    Some(KnowledgeHit {
        point_id,
        owner_id: scope.owner_id,
        document_id: payload.document_id,
        revision_id: payload.revision_id,
        chunk_id: payload.chunk_id,
        profile_id: payload.profile_id,
        score,
        ordinal: payload.ordinal,
        content_text: payload.content_text,
        locator_json: payload.locator_json,
        normalized_hash: payload.normalized_hash,
        token_count: payload.token_count,
    })
}

#[derive(Deserialize)]
struct QdrantHitPayload {
    owner_id: String,
    document_id: String,
    revision_id: String,
    chunk_id: String,
    profile_id: String,
    ordinal: u32,
    content_text: String,
    locator_json: String,
    normalized_hash: String,
    token_count: u32,
}

impl KnowledgeStore for QdrantKnowledgeStore {
    fn collection_name(&self) -> &str {
        self.collection()
    }
    fn health(&self) -> KnowledgeFuture<'_, KnowledgeStatus> {
        let url = format!("{}/readyz", self.base_url);
        let req = self.apply_auth(self.client.get(url));
        Box::pin(async move {
            match req.send().await {
                Ok(resp) if resp.status().is_success() => KnowledgeStatus::Ready,
                Ok(resp) => KnowledgeStatus::Unavailable {
                    reason: format!("Qdrant /readyz returned status {}", resp.status().as_u16()),
                },
                Err(err) => {
                    tracing::warn!(error = %err, "Qdrant readiness probe failed");
                    KnowledgeStatus::Unavailable {
                        reason: "Qdrant is unreachable".to_owned(),
                    }
                }
            }
        })
    }

    fn ensure_collection(&self) -> KnowledgeFuture<'_, Result<(), KnowledgeError>> {
        let check_url = format!("{}/collections/{}", self.base_url, self.collection);
        let check_req = self.apply_auth(self.client.get(&check_url));
        let create_req = self.apply_auth(self.client.put(&check_url).json(&json!({
            "vectors": {
                "size": self.vector_size,
                "distance": "Cosine"
            }
        })));
        let base_url = self.base_url.clone();
        let collection = self.collection.clone();
        let store = self.clone();

        Box::pin(async move {
            let existing = check_req
                .send()
                .await
                .map_err(|_| KnowledgeError::Unavailable {
                    reason: "failed to reach Qdrant collections endpoint".to_owned(),
                })?;

            if existing.status() == reqwest::StatusCode::NOT_FOUND {
                let created = create_req
                    .send()
                    .await
                    .map_err(|_| KnowledgeError::Unavailable {
                        reason: "failed to create Qdrant collection".to_owned(),
                    })?;
                if !created.status().is_success() {
                    return Err(KnowledgeError::UpstreamRejected {
                        status: created.status().as_u16(),
                    });
                }
            } else if !existing.status().is_success() {
                return Err(KnowledgeError::UpstreamRejected {
                    status: existing.status().as_u16(),
                });
            }

            // Ensure keyword payload indexes for fast scoped filtering (Agent.md §8).
            let index_url = format!("{base_url}/collections/{collection}/index?wait=true");
            for field in [
                "owner_id",
                "document_id",
                "revision_id",
                "chunk_id",
                "profile_id",
            ] {
                let resp = store
                    .apply_auth(store.client.put(&index_url).json(&json!({
                        "field_name": field,
                        "field_schema": "keyword"
                    })))
                    .send()
                    .await
                    .map_err(|_| KnowledgeError::Unavailable {
                        reason: "failed to create Qdrant payload index".to_owned(),
                    })?;
                if !resp.status().is_success() {
                    return Err(KnowledgeError::UpstreamRejected {
                        status: resp.status().as_u16(),
                    });
                }
            }

            // Ensure integer payload index for fast exact neighbor-chunk (`ordinal ± window`) lookup.
            let ordinal_resp = store
                .apply_auth(store.client.put(&index_url).json(&json!({
                    "field_name": "ordinal",
                    "field_schema": "integer"
                })))
                .send()
                .await
                .map_err(|_| KnowledgeError::Unavailable {
                    reason: "failed to create Qdrant ordinal payload index".to_owned(),
                })?;
            if !ordinal_resp.status().is_success() {
                return Err(KnowledgeError::UpstreamRejected {
                    status: ordinal_resp.status().as_u16(),
                });
            }

            Ok(())
        })
    }

    fn upsert_chunks<'a>(
        &'a self,
        chunks: Vec<KnowledgeChunk>,
    ) -> KnowledgeFuture<'a, Result<usize, KnowledgeError>> {
        Box::pin(async move {
            if chunks.is_empty() {
                return Ok(0);
            }
            for chunk in &chunks {
                self.validate_vector(&chunk.vector)?;
            }

            let points: Vec<Value> = chunks
                .iter()
                .map(|c| {
                    json!({
                        "id": c.point_id.to_string(),
                        "vector": c.vector,
                        "payload": QdrantPointPayload {
                            owner_id: c.owner_id.to_string(),
                            document_id: &c.document_id,
                            revision_id: &c.revision_id,
                            chunk_id: &c.chunk_id,
                            profile_id: &c.profile_id,
                            ordinal: c.ordinal,
                            content_text: &c.content_text,
                            locator_json: &c.locator_json,
                            normalized_hash: &c.normalized_hash,
                            token_count: c.token_count,
                        }
                    })
                })
                .collect();
            let count = points.len();

            let url = format!(
                "{}/collections/{}/points?wait=true",
                self.base_url, self.collection
            );
            let resp = self
                .apply_auth(self.client.put(url).json(&json!({ "points": points })))
                .send()
                .await
                .map_err(|_| KnowledgeError::Unavailable {
                    reason: "failed to upsert points to Qdrant".to_owned(),
                })?;

            if !resp.status().is_success() {
                return Err(KnowledgeError::UpstreamRejected {
                    status: resp.status().as_u16(),
                });
            }

            Ok(count)
        })
    }

    fn search<'a>(
        &'a self,
        scope: &'a KnowledgeSearchScope,
        query_vector: Vec<f32>,
        limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        Box::pin(async move {
            let allowed_revisions = validate_scope(scope)?;
            self.validate_vector(&query_vector)?;
            if limit == 0 || limit > 100 {
                return Err(KnowledgeError::InvalidScope {
                    reason: "limit must be between 1 and 100".to_owned(),
                });
            }

            let revision_list: Vec<&str> = allowed_revisions.iter().map(String::as_str).collect();
            let owner_str = scope.owner_id.to_string();

            let body = json!({
                "vector": query_vector,
                "limit": limit,
                "with_payload": true,
                "with_vector": false,
                "filter": {
                    "must": [
                        { "key": "owner_id", "match": { "value": owner_str } },
                        { "key": "profile_id", "match": { "value": scope.profile_id } },
                        { "key": "revision_id", "match": { "any": revision_list } }
                    ]
                }
            });

            let url = format!(
                "{}/collections/{}/points/search",
                self.base_url, self.collection
            );
            let resp = self
                .apply_auth(self.client.post(url).json(&body))
                .send()
                .await
                .map_err(|_| KnowledgeError::Unavailable {
                    reason: "failed to query Qdrant search endpoint".to_owned(),
                })?;

            if !resp.status().is_success() {
                return Err(KnowledgeError::UpstreamRejected {
                    status: resp.status().as_u16(),
                });
            }

            let parsed: QdrantSearchResponse =
                resp.json()
                    .await
                    .map_err(|_| KnowledgeError::InvalidResponse {
                        reason: "could not parse Qdrant search JSON".to_owned(),
                    })?;

            // Defense in depth: verify every returned hit strictly matches requested scope.
            let mut hits = Vec::with_capacity(parsed.result.len());
            for point in parsed.result {
                if let Some(hit) = map_verified_point(
                    point.id,
                    point.score,
                    point.payload,
                    scope,
                    &owner_str,
                    &allowed_revisions,
                ) {
                    hits.push(hit);
                }
            }

            Ok(hits)
        })
    }

    fn scroll_scope<'a>(
        &'a self,
        scope: &'a KnowledgeSearchScope,
        limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        Box::pin(async move {
            let allowed_revisions = validate_scope(scope)?;
            if limit == 0 || limit > 2_000 {
                return Err(KnowledgeError::InvalidScope {
                    reason: "scroll limit must be between 1 and 2000".to_owned(),
                });
            }

            let revision_list: Vec<&str> = allowed_revisions.iter().map(String::as_str).collect();
            let owner_str = scope.owner_id.to_string();
            let url = format!(
                "{}/collections/{}/points/scroll",
                self.base_url, self.collection
            );

            let max_points = limit as usize;
            let mut hits = Vec::new();
            let mut offset: Option<Value> = None;
            let mut seen_offsets: BTreeSet<String> = BTreeSet::new();

            for _ in 0..32 {
                if hits.len() >= max_points {
                    break;
                }
                let page_limit = (max_points - hits.len()).min(256);
                let mut body = json!({
                    "limit": page_limit,
                    "with_payload": true,
                    "with_vector": false,
                    "filter": {
                        "must": [
                            { "key": "owner_id", "match": { "value": owner_str } },
                            { "key": "profile_id", "match": { "value": scope.profile_id } },
                            { "key": "revision_id", "match": { "any": revision_list } }
                        ]
                    }
                });
                if let Some(off) = &offset {
                    body["offset"] = off.clone();
                }

                let resp = self
                    .apply_auth(self.client.post(&url).json(&body))
                    .send()
                    .await
                    .map_err(|_| KnowledgeError::Unavailable {
                        reason: "failed to scroll Qdrant points".to_owned(),
                    })?;

                if !resp.status().is_success() {
                    return Err(KnowledgeError::UpstreamRejected {
                        status: resp.status().as_u16(),
                    });
                }

                let parsed: QdrantScrollResponse =
                    resp.json()
                        .await
                        .map_err(|_| KnowledgeError::InvalidResponse {
                            reason: "could not parse Qdrant scroll JSON".to_owned(),
                        })?;

                let page_empty = parsed.result.points.is_empty();
                for point in parsed.result.points {
                    if let Some(hit) = map_verified_point(
                        point.id,
                        0.0,
                        point.payload,
                        scope,
                        &owner_str,
                        &allowed_revisions,
                    ) {
                        hits.push(hit);
                    }
                }

                match parsed.result.next_page_offset {
                    Some(next) if !next.is_null() && !page_empty => {
                        let key = next.to_string();
                        if !seen_offsets.insert(key) {
                            break;
                        }
                        offset = Some(next);
                    }
                    _ => break,
                }
            }

            hits.sort_by(|a, b| {
                a.document_id
                    .cmp(&b.document_id)
                    .then_with(|| a.ordinal.cmp(&b.ordinal))
                    .then_with(|| a.chunk_id.cmp(&b.chunk_id))
            });
            hits.truncate(max_points);
            Ok(hits)
        })
    }

    fn scroll_ordinals<'a>(
        &'a self,
        scope: &'a KnowledgeSearchScope,
        revision_id: &'a str,
        ordinals: &'a [u32],
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        Box::pin(async move {
            let allowed_revisions = validate_scope(scope)?;
            let rev = revision_id.trim();
            if rev.is_empty() || !allowed_revisions.contains(rev) {
                return Err(KnowledgeError::InvalidScope {
                    reason: "requested revision_id is not in authorized scope".to_owned(),
                });
            }
            if ordinals.is_empty() {
                return Ok(Vec::new());
            }

            let unique_ords: BTreeSet<u32> = ordinals.iter().copied().collect();
            let ord_vec: Vec<u32> = unique_ords.iter().copied().collect();
            let single_allowed: BTreeSet<String> = [rev.to_owned()].into_iter().collect();
            let owner_str = scope.owner_id.to_string();
            let url = format!(
                "{}/collections/{}/points/scroll",
                self.base_url, self.collection
            );

            let mut hits = Vec::new();
            for chunk in ord_vec.chunks(64) {
                let body = json!({
                    "limit": chunk.len(),
                    "with_payload": true,
                    "with_vector": false,
                    "filter": {
                        "must": [
                            { "key": "owner_id", "match": { "value": owner_str } },
                            { "key": "profile_id", "match": { "value": scope.profile_id } },
                            { "key": "revision_id", "match": { "value": rev } },
                            { "key": "ordinal", "match": { "any": chunk } }
                        ]
                    }
                });

                let resp = self
                    .apply_auth(self.client.post(&url).json(&body))
                    .send()
                    .await
                    .map_err(|_| KnowledgeError::Unavailable {
                        reason: "failed to scroll Qdrant neighbor ordinals".to_owned(),
                    })?;

                if !resp.status().is_success() {
                    return Err(KnowledgeError::UpstreamRejected {
                        status: resp.status().as_u16(),
                    });
                }

                let parsed: QdrantScrollResponse =
                    resp.json()
                        .await
                        .map_err(|_| KnowledgeError::InvalidResponse {
                            reason: "could not parse Qdrant neighbor scroll JSON".to_owned(),
                        })?;

                for point in parsed.result.points {
                    if let Some(hit) = map_verified_point(
                        point.id,
                        0.0,
                        point.payload,
                        scope,
                        &owner_str,
                        &single_allowed,
                    ) && unique_ords.contains(&hit.ordinal)
                    {
                        hits.push(hit);
                    }
                }
            }

            hits.sort_by(|a, b| {
                a.document_id
                    .cmp(&b.document_id)
                    .then_with(|| a.ordinal.cmp(&b.ordinal))
                    .then_with(|| a.chunk_id.cmp(&b.chunk_id))
            });
            Ok(hits)
        })
    }

    fn delete_document<'a>(
        &'a self,
        owner_id: OwnerId,
        document_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        Box::pin(async move {
            if document_id.trim().is_empty() {
                return Err(KnowledgeError::InvalidScope {
                    reason: "document_id must not be empty".to_owned(),
                });
            }
            let url = format!(
                "{}/collections/{}/points/delete?wait=true",
                self.base_url, self.collection
            );
            let resp = self
                .apply_auth(self.client.post(url).json(&json!({
                    "filter": {
                        "must": [
                            { "key": "owner_id", "match": { "value": owner_id.to_string() } },
                            { "key": "document_id", "match": { "value": document_id } }
                        ]
                    }
                })))
                .send()
                .await
                .map_err(|_| KnowledgeError::Unavailable {
                    reason: "failed to delete document points from Qdrant".to_owned(),
                })?;

            if !resp.status().is_success() {
                return Err(KnowledgeError::UpstreamRejected {
                    status: resp.status().as_u16(),
                });
            }

            Ok(())
        })
    }

    fn delete_revision<'a>(
        &'a self,
        owner_id: OwnerId,
        revision_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        Box::pin(async move {
            if revision_id.trim().is_empty() {
                return Err(KnowledgeError::InvalidScope {
                    reason: "revision_id must not be empty".to_owned(),
                });
            }
            let url = format!(
                "{}/collections/{}/points/delete?wait=true",
                self.base_url, self.collection
            );
            let resp = self
                .apply_auth(self.client.post(url).json(&json!({
                    "filter": {
                        "must": [
                            { "key": "owner_id", "match": { "value": owner_id.to_string() } },
                            { "key": "revision_id", "match": { "value": revision_id } }
                        ]
                    }
                })))
                .send()
                .await
                .map_err(|_| KnowledgeError::Unavailable {
                    reason: "failed to delete revision points from Qdrant".to_owned(),
                })?;

            if !resp.status().is_success() {
                return Err(KnowledgeError::UpstreamRejected {
                    status: resp.status().as_u16(),
                });
            }

            Ok(())
        })
    }
}
