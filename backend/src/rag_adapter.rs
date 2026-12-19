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
    EvidenceRetriever, RetrievalError, RetrievalFuture, RetrievalScope, RetrievedEvidence,
};

use crate::db::Database;
use crate::knowledge::{KnowledgeError, KnowledgeSearchScope, KnowledgeStore};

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
}

struct PinnedMeta {
    document_id: String,
    revision_id: String,
    revision_number: u32,
    title: String,
}

impl EvidenceRetriever for KnowledgeStoreRetriever {
    fn retrieve<'a>(
        &'a self,
        scope: &'a RetrievalScope,
        query_vector: Vec<f32>,
        limit: u32,
    ) -> RetrievalFuture<'a, Result<Vec<RetrievedEvidence>, RetrievalError>> {
        Box::pin(async move {
            if scope.pinned_sources.is_empty() {
                return Ok(Vec::new());
            }

            let owner_str = scope.owner_id.to_string();
            let mut by_rev_id: HashMap<String, PinnedMeta> =
                HashMap::with_capacity(scope.pinned_sources.len());
            let mut revision_ids: Vec<String> = Vec::with_capacity(scope.pinned_sources.len());

            // 1. SQLite authorization gate: active + ready + exact owner + exact pinned revision.
            for src in &scope.pinned_sources {
                let row = sqlx::query(
                    "SELECT d.id, d.display_name, d.visibility, r.id AS revision_id, r.revision_number, r.import_state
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

                revision_ids.push(revision_id.clone());
                by_rev_id.insert(
                    revision_id.clone(),
                    PinnedMeta {
                        document_id: src.source_id.clone(),
                        revision_id,
                        revision_number: src.revision,
                        title,
                    },
                );
            }

            // 2. Scoped Qdrant vector search filtered strictly by owner_id + revision_ids + profile_id.
            let qdrant_scope = KnowledgeSearchScope {
                owner_id: scope.owner_id,
                revision_ids,
                profile_id: scope.profile_id.clone(),
            };

            let hits = self
                .knowledge
                .search(&qdrant_scope, query_vector, limit)
                .await
                .map_err(|err| match err {
                    KnowledgeError::InvalidScope { reason } => {
                        RetrievalError::InvalidScope { reason }
                    }
                    other => RetrievalError::Unavailable {
                        reason: other.to_string(),
                    },
                })?;

            // 3. Re-map hits strictly against authorized SQLite metadata (defense in depth).
            let mut results = Vec::with_capacity(hits.len());
            for hit in hits {
                let Some(meta) = by_rev_id.get(&hit.revision_id) else {
                    continue;
                };
                if hit.owner_id != scope.owner_id
                    || hit.document_id != meta.document_id
                    || hit.profile_id != scope.profile_id
                {
                    continue;
                }
                results.push(RetrievedEvidence {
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
                });
            }

            Ok(results)
        })
    }
}
