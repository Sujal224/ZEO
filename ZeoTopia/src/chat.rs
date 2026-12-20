//! Provider-neutral streaming chat port and `RagEngine` orchestrator (`Agent.md` §5, §9, §11).
//!
//! Guarantees:
//! - Provider neutrality: zero vendor JSON or HTTP types enter `zeo-engine`.
//! - Pre-flight context budget check prevents overflowing upstream model windows.
//! - Zero-evidence abstention stops BEFORE calling the chat provider.
//! - Live bounded `mpsc` streaming gives real backpressure and immediate cancellation.
//! - Fabricated or unauthorized citation markers fail the stream closed before DB commit.
//! - Paid provider calls are never automatically retried after ambiguous failure or output emission.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::citation::{CitationStreamValidator, GroundingStatus, assess_grounding};
use crate::embeddings::{Embedder, validate_embedding_query};
use crate::error::EngineError;
use crate::port::{EngineFuture, EngineHealth, EnginePort};
use crate::rag::{
    AssemblyOptions, EvidenceRetriever, GroundedContext, IndexedEvidence,
    NO_EVIDENCE_ABSTENTION_TEXT, RagConfig, RetrievalError, RetrievalScope,
    assemble_grounded_context_indexed, build_grounded_messages, estimate_tokens,
    interleave_by_source_scored, is_authorized_evidence,
};
use crate::retrieval::{
    RetrievalStrategy, bm25_search, chunk_identity, compare_optional_ordinal,
    compute_missing_neighbors, count_unique_chunks, order_neighbors_by_seed_priority,
    plan_retrieval, reciprocal_rank_fusion, select_coverage_and_hybrid, select_seed_hits,
    stratified_sample_chunks,
};
use crate::types::{
    EVENT_SCHEMA_VERSION, EngineEventPayload, EngineMode, EngineRequest, EngineStreamEvent,
    OutcomeKind, RunId,
};

/// Bounded internal channel capacity between the upstream chat provider and citation validator.
pub const CHAT_STREAM_CAPACITY: usize = 32;

/// Role of one chat message sent to a `ChatProvider`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    System,
    User,
    Assistant,
}

/// Provider-neutral chat message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
}

/// Provider-neutral streaming completion request.
#[derive(Debug, Clone)]
pub struct ChatCompletionRequest {
    pub model_alias: String,
    pub messages: Vec<ChatMessage>,
    pub max_output_tokens: u32,
    pub temperature: f32,
}

/// Normalized streaming chunk emitted by a `ChatProvider`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatChunk {
    /// Incremental visible answer text (private vendor reasoning must already be stripped).
    TextDelta(String),
    /// Optional provider usage metadata.
    Usage {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    },
    /// Clean upstream completion marker.
    Done { finish_reason: Option<String> },
}

/// Typed failures raised by a `ChatProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ChatProviderError {
    #[error("chat provider is unavailable: {reason}")]
    Unavailable {
        reason: String,
        /// `true` only when no request bytes succeeded / no output delta was emitted.
        retryable_pre_output: bool,
    },

    #[error("chat request exceeds model context limit ({estimated_tokens} > {limit_tokens})")]
    ContextLimitExceeded {
        estimated_tokens: usize,
        limit_tokens: usize,
    },

    #[error("chat provider request timed out")]
    Timeout {
        /// Timeout after sending request is ambiguous — NEVER auto-retry paid inference.
        ambiguous: bool,
    },

    #[error("chat stream cancelled")]
    Cancelled,

    #[error("chat provider rejected request (status {status}): {reason}")]
    Rejected { status: u16, reason: String },

    #[error("chat provider returned invalid stream payload: {reason}")]
    InvalidStream { reason: String },
}

impl ChatProviderError {
    /// True only when retrying could not double-bill or merge two partial responses.
    #[must_use]
    pub const fn is_safe_to_retry(&self) -> bool {
        matches!(
            self,
            Self::Unavailable {
                retryable_pre_output: true,
                ..
            }
        )
    }
}

/// Object-safe streaming chat provider boundary independent of any specific vendor SDK.
pub trait ChatProvider: Send + Sync + fmt::Debug {
    /// Display/model identifier recorded in `run.started` (never includes API keys).
    fn model_id(&self) -> &str;

    /// Verified total context window size in tokens.
    fn context_limit_tokens(&self) -> usize;

    /// Report readiness without initiating billable inference.
    fn health(&self) -> EngineHealth;

    /// Stream normalized chat chunks into bounded `tx`, honoring `cancel`.
    fn stream_chat<'a>(
        &'a self,
        request: ChatCompletionRequest,
        cancel: CancellationToken,
        tx: mpsc::Sender<ChatChunk>,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChatProviderError>> + Send + 'a>>;
}

/// Provider-neutral RAG + grounded streaming engine implementing `EnginePort`.
#[derive(Debug, Clone)]
pub struct RagEngine {
    embedder: Arc<dyn Embedder>,
    retriever: Arc<dyn EvidenceRetriever>,
    chat: Arc<dyn ChatProvider>,
    config: RagConfig,
}

impl RagEngine {
    /// Construct a `RagEngine` composing provider-neutral ports.
    #[must_use]
    pub fn new(
        embedder: Arc<dyn Embedder>,
        retriever: Arc<dyn EvidenceRetriever>,
        chat: Arc<dyn ChatProvider>,
        mut config: RagConfig,
    ) -> Self {
        let provider_limit = chat.context_limit_tokens();
        if provider_limit > 0 && config.context_limit_tokens > provider_limit {
            config.context_limit_tokens = provider_limit;
        }
        Self {
            embedder,
            retriever,
            chat,
            config,
        }
    }

    async fn emit(
        tx: &mpsc::Sender<EngineStreamEvent>,
        seq: &mut u64,
        run_id: RunId,
        payload: EngineEventPayload,
    ) -> Result<(), EngineError> {
        *seq += 1;
        let event = EngineStreamEvent {
            seq: *seq,
            v: EVENT_SCHEMA_VERSION,
            run_id,
            payload,
        };
        tx.send(event).await.map_err(|_| EngineError::Cancelled)
    }

    fn map_retrieval_err(err: RetrievalError) -> EngineError {
        match err {
            RetrievalError::UnauthorizedOrMissing => EngineError::PolicyDenied,
            RetrievalError::SourceNotReady => EngineError::InvalidInput {
                message: "requested source revision is not ready".to_owned(),
            },
            RetrievalError::InvalidScope { reason } => {
                EngineError::InvalidInput { message: reason }
            }
            RetrievalError::Unavailable { reason } => EngineError::Unavailable { reason },
        }
    }

    async fn retrieve_adaptive_context(
        &self,
        scope: &RetrievalScope,
        question: &str,
        query_vec: Vec<f32>,
        cancel: &CancellationToken,
    ) -> Result<
        (
            GroundedContext,
            Option<(usize, bool)>,
            Vec<(String, String)>,
        ),
        EngineError,
    > {
        let plan = plan_retrieval(question, &scope.pinned_sources, &self.config);
        let allowed_revisions: BTreeMap<&str, u32> = scope
            .pinned_sources
            .iter()
            .map(|s| (s.source_id.as_str(), s.revision))
            .collect();
        let mut warnings: Vec<(String, String)> = Vec::new();

        // 1. Dense vector retrieval (per-source fan-out when comparing 2..=12 sources so one
        // large document cannot crowd out smaller pinned documents). All dense hits are merged
        // into ONE cosine-ranked list before RRF so cross-source similarity ordering is preserved.
        let mut rank_lists: Vec<(f32, Vec<IndexedEvidence>)> = Vec::new();
        let mut dense_hits: Vec<IndexedEvidence> = Vec::new();

        if plan.per_source_dense {
            let source_count = u32::try_from(scope.pinned_sources.len())
                .unwrap_or(1)
                .max(1);
            let per_source_limit = plan.dense_limit.div_ceil(source_count).clamp(5, 100);
            for src in &scope.pinned_sources {
                let single_scope = RetrievalScope {
                    owner_id: scope.owner_id,
                    pinned_sources: vec![src.clone()],
                    profile_id: scope.profile_id.clone(),
                };
                let raw = tokio::select! {
                    _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                    res = self.retriever.retrieve_indexed(&single_scope, query_vec.clone(), per_source_limit) => {
                        res.map_err(Self::map_retrieval_err)?
                    }
                };
                dense_hits.extend(
                    raw.into_iter()
                        .filter(|item| {
                            is_authorized_evidence(&item.evidence, scope, &allowed_revisions)
                        })
                        .filter(|item| {
                            self.config
                                .min_relevance_score
                                .is_none_or(|floor| item.evidence.score >= floor)
                        }),
                );
            }
        } else {
            let raw = tokio::select! {
                _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                res = self.retriever.retrieve_indexed(scope, query_vec, plan.dense_limit) => {
                    res.map_err(Self::map_retrieval_err)?
                }
            };
            dense_hits.extend(
                raw.into_iter()
                    .filter(|item| {
                        is_authorized_evidence(&item.evidence, scope, &allowed_revisions)
                    })
                    .filter(|item| {
                        self.config
                            .min_relevance_score
                            .is_none_or(|floor| item.evidence.score >= floor)
                    }),
            );
        }

        dense_hits.sort_by(|a, b| {
            b.evidence
                .score
                .total_cmp(&a.evidence.score)
                .then_with(|| a.evidence.source_id.cmp(&b.evidence.source_id))
                .then_with(|| compare_optional_ordinal(a.ordinal, b.ordinal))
                .then_with(|| a.evidence.chunk_id.cmp(&b.evidence.chunk_id))
        });
        let mut seen_dense = BTreeSet::new();
        dense_hits.retain(|item| seen_dense.insert(chunk_identity(&item.evidence)));
        let dense_hit_count = dense_hits.len();
        if !dense_hits.is_empty() {
            rank_lists.push((plan.dense_weight, dense_hits));
        }

        // 2. Bounded scoped corpus scan for full-document stratified coverage & BM25 hybrid search.
        let need_corpus = self.config.max_lexical_scan_chunks > 0
            && (plan.strategy == RetrievalStrategy::BroadCoverage || self.config.hybrid_enabled);
        let mut corpus_chunks: Vec<IndexedEvidence> = Vec::new();
        let mut corpus_truncated = false;
        if need_corpus {
            let corpus_res = tokio::select! {
                _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                res = self.retriever.retrieve_coverage_with_meta(scope, self.config.max_lexical_scan_chunks) => res,
            };
            match corpus_res {
                Ok(batch) => {
                    corpus_truncated = batch.truncated;
                    corpus_chunks = batch
                        .chunks
                        .into_iter()
                        .filter(|item| {
                            is_authorized_evidence(&item.evidence, scope, &allowed_revisions)
                        })
                        .collect();
                }
                Err(RetrievalError::Unavailable { reason }) => {
                    if plan.strategy == RetrievalStrategy::BroadCoverage && dense_hit_count == 0 {
                        return Err(EngineError::Unavailable { reason });
                    }
                    warnings.push((
                        "HYBRID_DEGRADED".to_owned(),
                        "Lexical/coverage scan was unavailable; fell back to vector search."
                            .to_owned(),
                    ));
                    if plan.strategy == RetrievalStrategy::BroadCoverage {
                        warnings.push((
                            "COVERAGE_PARTIAL".to_owned(),
                            "Full-document coverage scan was unavailable; summary used top vector matches only and may omit sections."
                                .to_owned(),
                        ));
                    }
                }
                Err(other) => return Err(Self::map_retrieval_err(other)),
            }
        }

        // 3. Lexical BM25 search over authorized corpus chunks (positive matches only).
        if self.config.hybrid_enabled && !corpus_chunks.is_empty() {
            let lex_limit = usize::try_from(plan.dense_limit)
                .unwrap_or(40)
                .max(plan.target_passages);
            let lexical_hits = bm25_search(question, &corpus_chunks, lex_limit);
            if !lexical_hits.is_empty() {
                rank_lists.push((plan.lexical_weight, lexical_hits));
            }
        }

        // 4. Fuse dense + lexical rank lists via rank-only Reciprocal Rank Fusion.
        let hybrid_ranked = match rank_lists.len() {
            0 => Vec::new(),
            1 => rank_lists.pop().map(|(_, list)| list).unwrap_or_default(),
            _ => reciprocal_rank_fusion(&rank_lists, self.config.rrf_k),
        };

        // 5. Coverage-first combination for broad summaries/overviews.
        let (primary, preserve_primary_order, coverage_meta) =
            if plan.strategy == RetrievalStrategy::BroadCoverage && !corpus_chunks.is_empty() {
                let total_unique = count_unique_chunks(&corpus_chunks);
                let primary_strat = stratified_sample_chunks(&corpus_chunks, plan.coverage_slots);
                let backfill_strat = stratified_sample_chunks(&corpus_chunks, plan.target_passages);
                let balanced_hybrid = interleave_by_source_scored(hybrid_ranked);
                let combined = select_coverage_and_hybrid(
                    primary_strat,
                    backfill_strat,
                    balanced_hybrid,
                    plan.target_passages,
                );
                (combined, true, Some((total_unique, corpus_truncated)))
            } else {
                (hybrid_ranked, false, None)
            };

        // 6. Adjacent neighbor-chunk expansion around top seeds ordered by (distance, seed rank).
        let mut neighbors: Vec<IndexedEvidence> = Vec::new();
        if plan.neighbor_window > 0 && plan.max_neighbor_seeds > 0 && !primary.is_empty() {
            let seeds = select_seed_hits(&primary, plan.max_neighbor_seeds);

            let mut known_ordinals: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
            let mut primary_keys: BTreeSet<(String, String, String)> = BTreeSet::new();
            for item in &primary {
                primary_keys.insert(chunk_identity(&item.evidence));
                if let Some(ord) = item.ordinal {
                    known_ordinals
                        .entry(item.evidence.revision_id.clone())
                        .or_default()
                        .insert(ord);
                }
            }
            for item in &corpus_chunks {
                if let Some(ord) = item.ordinal {
                    known_ordinals
                        .entry(item.evidence.revision_id.clone())
                        .or_default()
                        .insert(ord);
                }
            }

            let mut remote_neighbors: Vec<IndexedEvidence> = Vec::new();
            let missing = compute_missing_neighbors(&seeds, &known_ordinals, plan.neighbor_window);
            for (rev_id, ordinals) in missing {
                let res = tokio::select! {
                    _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                    r = self.retriever.retrieve_neighbors(scope, &rev_id, &ordinals) => r,
                };
                match res {
                    Ok(fetched) => {
                        for item in fetched {
                            if is_authorized_evidence(&item.evidence, scope, &allowed_revisions) {
                                remote_neighbors.push(item);
                            }
                        }
                    }
                    Err(RetrievalError::Unavailable { .. }) => {
                        // Optional neighbor enrichment degrades cleanly without failing the answer.
                        continue;
                    }
                    Err(other) => return Err(Self::map_retrieval_err(other)),
                }
            }

            neighbors = order_neighbors_by_seed_priority(
                &seeds,
                &corpus_chunks,
                &remote_neighbors,
                &primary_keys,
                plan.neighbor_window,
            );
        }

        let context = assemble_grounded_context_indexed(
            scope,
            primary,
            neighbors,
            &self.config,
            AssemblyOptions {
                target_passages: plan.target_passages,
                max_neighbor_seeds: plan.max_neighbor_seeds,
                preserve_primary_order,
                order_by_ordinal: plan.order_by_ordinal,
            },
            question,
        );

        Ok((context, coverage_meta, warnings))
    }
}

impl EnginePort for RagEngine {
    fn health(&self) -> EngineHealth {
        self.chat.health()
    }

    fn execute<'a>(
        &'a self,
        request: EngineRequest,
        cancel: CancellationToken,
    ) -> EngineFuture<'a, Result<Vec<EngineStreamEvent>, EngineError>> {
        Box::pin(async move {
            let (tx, mut rx) = mpsc::channel(CHAT_STREAM_CAPACITY);
            let run_future = self.execute_stream(request, cancel, tx);
            let collect_future = async {
                let mut collected = Vec::new();
                while let Some(ev) = rx.recv().await {
                    collected.push(ev);
                }
                collected
            };
            let (res, collected) = tokio::join!(run_future, collect_future);
            res?;
            Ok(collected)
        })
    }

    fn execute_stream<'a>(
        &'a self,
        request: EngineRequest,
        cancel: CancellationToken,
        tx: mpsc::Sender<EngineStreamEvent>,
    ) -> EngineFuture<'a, Result<(), EngineError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(EngineError::Cancelled);
            }

            let run_id = request.scope.run_id;
            let mut seq = 0u64;
            let start = Instant::now();

            Self::emit(
                &tx,
                &mut seq,
                run_id,
                EngineEventPayload::RunStarted {
                    model: self.chat.model_id().to_owned(),
                    mode: request.mode,
                },
            )
            .await?;

            let requires_retrieval = !request.scope.pinned_sources.is_empty()
                || matches!(request.mode, EngineMode::Documents | EngineMode::Mixed);

            let (messages, allowed_refs, had_evidence, retrieval_ms) = if requires_retrieval {
                if request.scope.pinned_sources.is_empty() {
                    return Err(EngineError::InvalidInput {
                        message: "document mode requires at least one authorized source".to_owned(),
                    });
                }

                Self::emit(
                    &tx,
                    &mut seq,
                    run_id,
                    EngineEventPayload::Stage {
                        name: "retrieving".to_owned(),
                    },
                )
                .await?;

                let query_vec = tokio::select! {
                    _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                    res = self.embedder.encode_query(&request.message) => res.map_err(|e| EngineError::Unavailable {
                        reason: e.to_string(),
                    })?,
                };

                validate_embedding_query(self.embedder.dimensions(), &query_vec).map_err(|e| {
                    EngineError::Unavailable {
                        reason: e.to_string(),
                    }
                })?;

                let scope = RetrievalScope {
                    owner_id: request.scope.owner_id,
                    pinned_sources: request.scope.pinned_sources.clone(),
                    profile_id: self.embedder.profile_id().to_owned(),
                };

                let (context, coverage_meta, retrieval_warnings) = self
                    .retrieve_adaptive_context(&scope, &request.message, query_vec, &cancel)
                    .await?;
                let retrieval_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

                for (code, message) in retrieval_warnings {
                    Self::emit(
                        &tx,
                        &mut seq,
                        run_id,
                        EngineEventPayload::Warning { code, message },
                    )
                    .await?;
                }

                match context {
                    GroundedContext::NoEvidence { reason } => {
                        Self::emit(
                            &tx,
                            &mut seq,
                            run_id,
                            EngineEventPayload::Warning {
                                code: "NO_EVIDENCE".to_owned(),
                                message: reason,
                            },
                        )
                        .await?;
                        Self::emit(
                            &tx,
                            &mut seq,
                            run_id,
                            EngineEventPayload::TextDelta {
                                text: NO_EVIDENCE_ABSTENTION_TEXT.to_owned(),
                            },
                        )
                        .await?;
                        Self::emit(
                            &tx,
                            &mut seq,
                            run_id,
                            EngineEventPayload::Metrics {
                                retrieval_ms: Some(retrieval_ms),
                                ttft_ms: Some(0),
                                output_tokens: None,
                            },
                        )
                        .await?;
                        Self::emit(
                            &tx,
                            &mut seq,
                            run_id,
                            EngineEventPayload::RunCompleted {
                                outcome: OutcomeKind::Abstention,
                                message_id: String::new(),
                                source_refs: Vec::new(),
                            },
                        )
                        .await?;
                        return Ok(());
                    }
                    GroundedContext::Ready {
                        sources,
                        truncated_for_budget,
                        ..
                    } => {
                        if let Some((total_unique, hit_scan_cap)) = coverage_meta
                            && (sources.len() < total_unique || hit_scan_cap)
                        {
                            let total_label = if hit_scan_cap {
                                format!("at least {total_unique}")
                            } else {
                                total_unique.to_string()
                            };
                            Self::emit(
                                &tx,
                                &mut seq,
                                run_id,
                                EngineEventPayload::Warning {
                                    code: "COVERAGE_PARTIAL".to_owned(),
                                    message: format!(
                                        "Sampled {} of {total_label} passages across the selected source(s) to fit the evidence budget; ask about a specific section or page range for deeper detail.",
                                        sources.len()
                                    ),
                                },
                            )
                            .await?;
                        }
                        if truncated_for_budget {
                            Self::emit(
                                &tx,
                                &mut seq,
                                run_id,
                                EngineEventPayload::Warning {
                                    code: "CONTEXT_TRUNCATED".to_owned(),
                                    message: "Some lower-ranked passages were omitted to fit the context budget.".to_owned(),
                                },
                            )
                            .await?;
                        }
                        let mut refs = Vec::with_capacity(sources.len());
                        for src in &sources {
                            refs.push(src.source_ref.clone());
                            Self::emit(
                                &tx,
                                &mut seq,
                                run_id,
                                EngineEventPayload::Citation {
                                    source_ref: src.source_ref.clone(),
                                    source_id: src.source_id.clone(),
                                    revision: src.revision,
                                    chunk_id: src.chunk_id.clone(),
                                    qdrant_point_id: src.qdrant_point_id.clone(),
                                    page: src.page,
                                    label: src.label.clone(),
                                    locator: src.locator.clone(),
                                    excerpt: Some(src.excerpt.clone()),
                                },
                            )
                            .await?;
                        }
                        let msgs = build_grounded_messages(&sources, &request.message);
                        (msgs, refs, true, Some(retrieval_ms))
                    }
                }
            } else {
                let msgs = vec![
                    ChatMessage {
                        role: ChatRole::System,
                        content: "You are ZEO. Answer concisely and clearly. Never fabricate sources or citations.".to_owned(),
                    },
                    ChatMessage {
                        role: ChatRole::User,
                        content: request.message.clone(),
                    },
                ];
                (msgs, Vec::new(), false, None)
            };

            // Enforce context limit BEFORE initiating any billable upstream chat request.
            let prompt_tokens: usize = messages
                .iter()
                .map(|m| estimate_tokens(&m.content).saturating_add(8))
                .sum();
            let total_needed = prompt_tokens
                .saturating_add(self.config.output_reserve_tokens)
                .saturating_add(self.config.safety_margin_tokens);
            let limit = self
                .chat
                .context_limit_tokens()
                .min(self.config.context_limit_tokens);
            if total_needed > limit {
                return Err(EngineError::InvalidInput {
                    message: format!(
                        "prompt exceeds chat context limit ({total_needed} > {limit} tokens)"
                    ),
                });
            }

            Self::emit(
                &tx,
                &mut seq,
                run_id,
                EngineEventPayload::Stage {
                    name: "generating".to_owned(),
                },
            )
            .await?;

            let chat_req = ChatCompletionRequest {
                model_alias: self.chat.model_id().to_owned(),
                messages,
                max_output_tokens: u32::try_from(self.config.output_reserve_tokens)
                    .unwrap_or(1_024),
                temperature: 0.0,
            };

            let (chunk_tx, mut chunk_rx) = mpsc::channel(CHAT_STREAM_CAPACITY);
            let provider_cancel = cancel.child_token();
            let provider_fut = self
                .chat
                .stream_chat(chat_req, provider_cancel.clone(), chunk_tx);
            tokio::pin!(provider_fut);

            let mut validator = CitationStreamValidator::new(allowed_refs);
            let mut full_text = String::new();
            let mut output_tokens: Option<u64> = None;
            let mut finish_reason: Option<String> = None;
            let mut ttft_ms: Option<u64> = None;
            let mut provider_done = false;
            let mut provider_err: Option<ChatProviderError> = None;

            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        provider_cancel.cancel();
                        return Err(EngineError::Cancelled);
                    }
                    res = &mut provider_fut, if !provider_done => {
                        provider_done = true;
                        if let Err(err) = res {
                            provider_err = Some(err);
                        }
                    }
                    maybe_chunk = chunk_rx.recv() => {
                        match maybe_chunk {
                            Some(ChatChunk::TextDelta(delta)) => {
                                if ttft_ms.is_none() && !delta.is_empty() {
                                    ttft_ms = Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX));
                                }
                                match validator.push(&delta) {
                                    Ok(safe_text) => {
                                        if !safe_text.is_empty() {
                                            full_text.push_str(&safe_text);
                                            Self::emit(
                                                &tx,
                                                &mut seq,
                                                run_id,
                                                EngineEventPayload::TextDelta { text: safe_text },
                                            )
                                            .await?;
                                        }
                                    }
                                    Err(cite_err) => {
                                        provider_cancel.cancel();
                                        Self::emit(
                                            &tx,
                                            &mut seq,
                                            run_id,
                                            EngineEventPayload::Warning {
                                                code: "INVALID_CITATION".to_owned(),
                                                message: cite_err.to_string(),
                                            },
                                        )
                                        .await?;
                                        Self::emit(
                                            &tx,
                                            &mut seq,
                                            run_id,
                                            EngineEventPayload::RunFailed {
                                                code: "INVALID_CITATION".to_owned(),
                                                retryable: false,
                                            },
                                        )
                                        .await?;
                                        return Ok(());
                                    }
                                }
                            }
                            Some(ChatChunk::Usage { output_tokens: ot, .. }) => {
                                if ot.is_some() {
                                    output_tokens = ot;
                                }
                            }
                            Some(ChatChunk::Done { finish_reason: fr }) => {
                                if fr.is_some() {
                                    finish_reason = fr;
                                }
                            }
                            None => {
                                if provider_done {
                                    break;
                                }
                            }
                        }
                    }
                }
            }

            if let Some(err) = provider_err {
                return match err {
                    ChatProviderError::Cancelled => Err(EngineError::Cancelled),
                    ChatProviderError::Timeout { .. } => Err(EngineError::DeadlineExceeded),
                    ChatProviderError::ContextLimitExceeded { .. } => {
                        Err(EngineError::InvalidInput {
                            message: err.to_string(),
                        })
                    }
                    ChatProviderError::Unavailable { reason, .. } => {
                        Err(EngineError::Unavailable { reason })
                    }
                    ChatProviderError::Rejected { reason, .. }
                    | ChatProviderError::InvalidStream { reason } => {
                        Err(EngineError::Unavailable { reason })
                    }
                };
            }

            let finished = match validator.finish() {
                Ok(done) => done,
                Err(cite_err) => {
                    Self::emit(
                        &tx,
                        &mut seq,
                        run_id,
                        EngineEventPayload::Warning {
                            code: "INVALID_CITATION".to_owned(),
                            message: cite_err.to_string(),
                        },
                    )
                    .await?;
                    Self::emit(
                        &tx,
                        &mut seq,
                        run_id,
                        EngineEventPayload::RunFailed {
                            code: "INVALID_CITATION".to_owned(),
                            retryable: false,
                        },
                    )
                    .await?;
                    return Ok(());
                }
            };

            if !finished.tail_text.is_empty() {
                full_text.push_str(&finished.tail_text);
                Self::emit(
                    &tx,
                    &mut seq,
                    run_id,
                    EngineEventPayload::TextDelta {
                        text: finished.tail_text,
                    },
                )
                .await?;
            }

            let hit_length_limit = finish_reason.as_deref() == Some("length")
                || output_tokens.is_some_and(|t| {
                    t >= u64::try_from(self.config.output_reserve_tokens).unwrap_or(u64::MAX)
                });
            if full_text.trim().is_empty() && hit_length_limit {
                Self::emit(
                    &tx,
                    &mut seq,
                    run_id,
                    EngineEventPayload::RunFailed {
                        code: "OUTPUT_TRUNCATED".to_owned(),
                        retryable: true,
                    },
                )
                .await?;
                return Ok(());
            }

            let outcome = if had_evidence {
                let report = assess_grounding(&full_text, had_evidence, &finished.cited_refs);
                match report.status {
                    GroundingStatus::Abstention => OutcomeKind::Abstention,
                    GroundingStatus::Supported => OutcomeKind::Answer,
                    GroundingStatus::PartiallySupported => {
                        Self::emit(
                            &tx,
                            &mut seq,
                            run_id,
                            EngineEventPayload::Warning {
                                code: "UNCITED_CLAIM".to_owned(),
                                message: format!(
                                    "{} substantive statement(s) lacked an inline source citation.",
                                    report.uncited_claim_count
                                ),
                            },
                        )
                        .await?;
                        OutcomeKind::Answer
                    }
                    GroundingStatus::Unsupported => {
                        Self::emit(
                            &tx,
                            &mut seq,
                            run_id,
                            EngineEventPayload::Warning {
                                code: "UNCITED_CLAIM".to_owned(),
                                message: "Answer lacked valid citations to the supplied sources and may be unsupported.".to_owned(),
                            },
                        )
                        .await?;
                        OutcomeKind::Partial
                    }
                }
            } else {
                OutcomeKind::Answer
            };

            Self::emit(
                &tx,
                &mut seq,
                run_id,
                EngineEventPayload::Metrics {
                    retrieval_ms,
                    ttft_ms,
                    output_tokens,
                },
            )
            .await?;

            Self::emit(
                &tx,
                &mut seq,
                run_id,
                EngineEventPayload::RunCompleted {
                    outcome,
                    message_id: String::new(),
                    source_refs: finished.cited_refs,
                },
            )
            .await?;

            Ok(())
        })
    }
}
