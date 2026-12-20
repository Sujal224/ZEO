//! Bridge connecting `zeo_engine::rag::EvidenceRetriever` to SQLite authorization + Qdrant.
//!
//! Security invariant:
//! - SQLite is queried FIRST to confirm every pinned document belongs to `scope.owner_id`,
//!   has `visibility = 'active'`, `import_state = 'ready'`, and matches the exact pinned
//!   `revision_number`. Unpublished, failed, tombstoned, or foreign documents are rejected.
//! - Every returned Qdrant hit is matched back against the authorized `(revision_id, doc_id)`
//!   map before being returned with `published = true` and the document's human title label.

use std::collections::HashMap;
use std::sync::Arc;

use sqlx::Row;
use zeo_engine::rag::{
    CoverageBatch, EvidenceRetriever, IndexedEvidence, RetrievalError, RetrievalFuture,
    RetrievalScope, RetrievedEvidence,
};

use crate::db::Database;
use crate::knowledge::{KnowledgeError, KnowledgeHit, KnowledgeSearchScope, KnowledgeStore};

/// Concrete `EvidenceRetriever` backed by SQLite authorization + Qdrant vector storage.
#[derive(Debug, Clone)]
pub struct KnowledgeStoreRetriever {
    db: Database,
    knowledge: Arc<dyn KnowledgeStore>,
}

impl KnowledgeStoreRetriever {
    /// Construct a retriever bound to the operational SQLite DB and Qdrant knowledge store.
    #[must_use]
    pub fn new(db: Database, knowledge: Arc<dyn KnowledgeStore>) -> Self {
        Self { db, knowledge }
    }

    /// SQLite authorization gate: active + ready + exact owner + exact pinned revision.
    async fn authorize_pinned_sources(
        &self,
        scope: &RetrievalScope,
    ) -> Result<(Vec<String>, HashMap<String, PinnedMeta>), RetrievalError> {
        let owner_str = scope.owner_id.to_string();
        let mut by_rev_id: HashMap<String, PinnedMeta> =
            HashMap::with_capacity(scope.pinned_sources.len());
        let mut revision_ids: Vec<String> = Vec::with_capacity(scope.pinned_sources.len());

        for src in &scope.pinned_sources {
            let row = sqlx::query(
                "SELECT d.id, d.display_name, d.visibility, r.id AS revision_id, r.revision_number, r.import_state, r.vector_count
                 FROM documents d
                 INNER JOIN revisions r
                   ON r.document_id = d.id AND r.owner_id = d.owner_id
                 WHERE d.id = ?
                   AND d.owner_id = ?
                   AND r.revision_number = ?
                 LIMIT 1",
            )
            .bind(&src.source_id)
            .bind(&owner_str)
            .bind(i64::from(src.revision))
            .fetch_optional(self.db.pool())
            .await
            .map_err(|err| RetrievalError::Unavailable {
                reason: format!("database authorization error: {err}"),
            })?;

            let Some(row) = row else {
                return Err(RetrievalError::UnauthorizedOrMissing);
            };

            let visibility: String =
                row.try_get("visibility")
                    .map_err(|err| RetrievalError::Unavailable {
                        reason: err.to_string(),
                    })?;
            if visibility != "active" {
                return Err(RetrievalError::UnauthorizedOrMissing);
            }

            let import_state: String =
                row.try_get("import_state")
                    .map_err(|err| RetrievalError::Unavailable {
                        reason: err.to_string(),
                    })?;
            if import_state != "ready" {
                return Err(RetrievalError::SourceNotReady);
            }

            let revision_id: String =
                row.try_get("revision_id")
                    .map_err(|err| RetrievalError::Unavailable {
                        reason: err.to_string(),
                    })?;
            let title: String =
                row.try_get("display_name")
                    .map_err(|err| RetrievalError::Unavailable {
                        reason: err.to_string(),
                    })?;
            let raw_vector_count: Option<i64> =
                row.try_get("vector_count")
                    .map_err(|err| RetrievalError::Unavailable {
                        reason: err.to_string(),
                    })?;
            let vector_count = raw_vector_count
                .and_then(|n| (n > 0).then(|| usize::try_from(n).unwrap_or(usize::MAX)));

            if !by_rev_id.contains_key(&revision_id) {
                revision_ids.push(revision_id.clone());
                by_rev_id.insert(
                    revision_id.clone(),
                    PinnedMeta {
                        document_id: src.source_id.clone(),
                        revision_id,
                        revision_number: src.revision,
                        title,
                        vector_count,
                    },
                );
            }
        }

        revision_ids.sort();
        Ok((revision_ids, by_rev_id))
    }
}

struct PinnedMeta {
    document_id: String,
    revision_id: String,
    revision_number: u32,
    title: String,
    vector_count: Option<usize>,
}

fn map_knowledge_error(err: KnowledgeError) -> RetrievalError {
    match err {
        KnowledgeError::InvalidScope { reason } => RetrievalError::InvalidScope { reason },
        other => RetrievalError::Unavailable {
            reason: other.to_string(),
        },
    }
}

fn map_hit_to_indexed(
    hit: KnowledgeHit,
    scope: &RetrievalScope,
    by_rev_id: &HashMap<String, PinnedMeta>,
) -> Option<IndexedEvidence> {
    let meta = by_rev_id.get(&hit.revision_id)?;
    if hit.owner_id != scope.owner_id
        || hit.document_id != meta.document_id
        || hit.profile_id != scope.profile_id
    {
        return None;
    }
    Some(IndexedEvidence {
        ordinal: Some(hit.ordinal),
        evidence: RetrievedEvidence {
            owner_id: hit.owner_id,
            source_id: meta.document_id.clone(),
            revision_id: meta.revision_id.clone(),
            revision: meta.revision_number,
            chunk_id: hit.chunk_id,
            qdrant_point_id: hit.point_id,
            profile_id: hit.profile_id,
            score: hit.score,
            label: meta.title.clone(),
            content_text: hit.content_text,
            locator_json: hit.locator_json,
            normalized_hash: hit.normalized_hash,
            token_count: hit.token_count,
            published: true,
        },
    })
}

impl EvidenceRetriever for KnowledgeStoreRetriever {
    fn retrieve<'a>(
        &'a self,
        scope: &'a RetrievalScope,
        query_vector: Vec<f32>,
        limit: u32,
    ) -> RetrievalFuture<'a, Result<Vec<RetrievedEvidence>, RetrievalError>> {
        Box::pin(async move {
            let indexed = self.retrieve_indexed(scope, query_vector, limit).await?;
            Ok(indexed.into_iter().map(|i| i.evidence).collect())
        })
    }

    fn retrieve_indexed<'a>(
        &'a self,
        scope: &'a RetrievalScope,
        query_vector: Vec<f32>,
        limit: u32,
    ) -> RetrievalFuture<'a, Result<Vec<IndexedEvidence>, RetrievalError>> {
        Box::pin(async move {
            if scope.pinned_sources.is_empty() {
                return Ok(Vec::new());
            }

            let (revision_ids, by_rev_id) = self.authorize_pinned_sources(scope).await?;
            let qdrant_scope = KnowledgeSearchScope {
                owner_id: scope.owner_id,
                revision_ids,
                profile_id: scope.profile_id.clone(),
            };

            let hits = self
                .knowledge
                .search(&qdrant_scope, query_vector, limit)
                .await
                .map_err(map_knowledge_error)?;

            let mut results = Vec::with_capacity(hits.len());
            for hit in hits {
                if let Some(mapped) = map_hit_to_indexed(hit, scope, &by_rev_id) {
                    results.push(mapped);
                }
            }
            Ok(results)
        })
    }

    fn retrieve_coverage<'a>(
        &'a self,
        scope: &'a RetrievalScope,
        limit: u32,
    ) -> RetrievalFuture<'a, Result<Vec<IndexedEvidence>, RetrievalError>> {
        Box::pin(async move {
            let batch = self.retrieve_coverage_with_meta(scope, limit).await?;
            Ok(batch.chunks)
        })
    }

    fn retrieve_coverage_with_meta<'a>(
        &'a self,
        scope: &'a RetrievalScope,
        limit: u32,
    ) -> RetrievalFuture<'a, Result<CoverageBatch, RetrievalError>> {
        Box::pin(async move {
            if scope.pinned_sources.is_empty() || limit == 0 {
                return Ok(CoverageBatch {
                    chunks: Vec::new(),
                    truncated: false,
                });
            }

            let (mut revision_ids, by_rev_id) = self.authorize_pinned_sources(scope).await?;
            // Scroll smallest known revisions first so unused slots always carry over to larger docs
            // regardless of UUID/alphabetical ordering.
            revision_ids.sort_by(|a, b| {
                let ca = by_rev_id
                    .get(a)
                    .and_then(|m| m.vector_count)
                    .unwrap_or(usize::MAX);
                let cb = by_rev_id
                    .get(b)
                    .and_then(|m| m.vector_count)
                    .unwrap_or(usize::MAX);
                ca.cmp(&cb).then_with(|| a.cmp(b))
            });

            let mut results = Vec::new();
            let mut remaining = (limit.min(2_000)) as usize;
            let mut truncated = false;

            for (idx, rev_id) in revision_ids.iter().enumerate() {
                if remaining == 0 {
                    truncated = true;
                    break;
                }
                let sources_left = revision_ids.len() - idx;
                let alloc = remaining.div_ceil(sources_left).clamp(1, 2_000);
                let single_scope = KnowledgeSearchScope {
                    owner_id: scope.owner_id,
                    revision_ids: vec![rev_id.clone()],
                    profile_id: scope.profile_id.clone(),
                };
                let hits = self
                    .knowledge
                    .scroll_scope(&single_scope, u32::try_from(alloc).unwrap_or(2_000))
                    .await
                    .map_err(map_knowledge_error)?;

                let taken = hits.len();
                let known_total = by_rev_id.get(rev_id).and_then(|m| m.vector_count);
                let rev_truncated = match known_total {
                    Some(total) => alloc < total,
                    None => taken >= alloc,
                };
                if rev_truncated {
                    truncated = true;
                }

                for hit in hits {
                    if let Some(mapped) = map_hit_to_indexed(hit, scope, &by_rev_id) {
                        results.push(mapped);
                    }
                }
                remaining = remaining.saturating_sub(taken);
            }

            Ok(CoverageBatch {
                chunks: results,
                truncated,
            })
        })
    }

    fn retrieve_neighbors<'a>(
        &'a self,
        scope: &'a RetrievalScope,
        revision_id: &'a str,
        ordinals: &'a [u32],
    ) -> RetrievalFuture<'a, Result<Vec<IndexedEvidence>, RetrievalError>> {
        Box::pin(async move {
            if scope.pinned_sources.is_empty() || ordinals.is_empty() {
                return Ok(Vec::new());
            }

            let (revision_ids, by_rev_id) = self.authorize_pinned_sources(scope).await?;
            let rev = revision_id.trim();
            if !by_rev_id.contains_key(rev) {
                return Err(RetrievalError::UnauthorizedOrMissing);
            }

            let qdrant_scope = KnowledgeSearchScope {
                owner_id: scope.owner_id,
                revision_ids,
                profile_id: scope.profile_id.clone(),
            };

            let hits = self
                .knowledge
                .scroll_ordinals(&qdrant_scope, rev, ordinals)
                .await
                .map_err(map_knowledge_error)?;

            let mut results = Vec::with_capacity(hits.len());
            for hit in hits {
                if let Some(mapped) = map_hit_to_indexed(hit, scope, &by_rev_id) {
                    results.push(mapped);
                }
            }
            Ok(results)
        })
    }
}
