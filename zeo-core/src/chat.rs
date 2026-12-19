//! Provider-neutral streaming chat port and `RagEngine` orchestrator (`Agent.md` §5, §9, §11).
//!
//! Guarantees:
//! - Provider neutrality: zero vendor JSON or HTTP types enter `zeo-engine`.
//! - Pre-flight context budget check prevents overflowing upstream model windows.
//! - Zero-evidence abstention stops BEFORE calling the chat provider.
//! - Live bounded `mpsc` streaming gives real backpressure and immediate cancellation.
//! - Fabricated or unauthorized citation markers fail the stream closed before DB commit.
//! - Paid provider calls are never automatically retried after ambiguous failure or output emission.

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
    EvidenceRetriever, GroundedContext, NO_EVIDENCE_ABSTENTION_TEXT, RagConfig, RetrievalError,
    RetrievalScope, assemble_grounded_context, build_grounded_messages, estimate_tokens,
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

                let hits = tokio::select! {
                    _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                    res = self.retriever.retrieve(&scope, query_vec, self.config.max_candidates) => res.map_err(|e| match e {
                        RetrievalError::UnauthorizedOrMissing => EngineError::PolicyDenied,
                        RetrievalError::SourceNotReady => EngineError::InvalidInput {
                            message: "requested source revision is not ready".to_owned(),
                        },
                        RetrievalError::InvalidScope { reason } => EngineError::InvalidInput { message: reason },
                        RetrievalError::Unavailable { reason } => EngineError::Unavailable { reason },
                    })?,
                };

                let retrieval_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                let context =
                    assemble_grounded_context(&scope, hits, &self.config, &request.message);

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
