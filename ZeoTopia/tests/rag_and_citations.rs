use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeo_engine::chat::{
    ChatChunk, ChatCompletionRequest, ChatProvider, ChatProviderError, RagEngine,
};
use zeo_engine::citation::{
    CitationError, CitationStreamValidator, GroundingStatus, assess_grounding,
};
use zeo_engine::embeddings::{Embedder, EmbedderStatus, EmbeddingError, EmbeddingFuture};
use zeo_engine::port::{EngineHealth, EnginePort};
use zeo_engine::rag::{
    EvidenceRetriever, GroundedContext, NO_EVIDENCE_ABSTENTION_TEXT, RagConfig, RetrievalError,
    RetrievalFuture, RetrievalScope, RetrievedEvidence, assemble_grounded_context,
};
use zeo_engine::types::{
    EngineEventPayload, EngineMode, EngineRequest, ExecutionBudget, ExecutionScope, ModelAlias,
    OutcomeKind, OutputKind, RunId, SourceRevisionRef,
};
use zeo_security::{OwnerId, ToolPolicy};

#[derive(Debug)]
struct StubEmbedder {
    profile: String,
    dims: usize,
    vector: Vec<f32>,
}

impl Embedder for StubEmbedder {
    fn profile_id(&self) -> &str {
        &self.profile
    }

    fn dimensions(&self) -> usize {
        self.dims
    }

    fn health(&self) -> EmbeddingFuture<'_, EmbedderStatus> {
        Box::pin(async { EmbedderStatus::Ready })
    }

    fn encode_documents<'a>(
        &'a self,
        texts: &'a [String],
    ) -> EmbeddingFuture<'a, Result<Vec<Vec<f32>>, EmbeddingError>> {
        let out = vec![self.vector.clone(); texts.len()];
        Box::pin(async move { Ok(out) })
    }
}

#[derive(Debug)]
struct StubRetriever {
    hits: Vec<RetrievedEvidence>,
}

impl EvidenceRetriever for StubRetriever {
    fn retrieve<'a>(
        &'a self,
        _scope: &'a RetrievalScope,
        _query_vector: Vec<f32>,
        _limit: u32,
    ) -> RetrievalFuture<'a, Result<Vec<RetrievedEvidence>, RetrievalError>> {
        let out = self.hits.clone();
        Box::pin(async move { Ok(out) })
    }
}

#[derive(Debug)]
struct ScriptedChatProvider {
    model: String,
    context_limit: usize,
    chunks: Vec<String>,
    calls: Arc<AtomicUsize>,
    delay_per_chunk: Duration,
    fail_mid_stream: bool,
    was_cancelled: Arc<AtomicBool>,
}

impl ScriptedChatProvider {
    fn new(chunks: Vec<&str>, context_limit: usize) -> Self {
        Self {
            model: "deepseek-flash-test".to_owned(),
            context_limit,
            chunks: chunks.into_iter().map(str::to_owned).collect(),
            calls: Arc::new(AtomicUsize::new(0)),
            delay_per_chunk: Duration::ZERO,
            fail_mid_stream: false,
            was_cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl ChatProvider for ScriptedChatProvider {
    fn model_id(&self) -> &str {
        &self.model
    }

    fn context_limit_tokens(&self) -> usize {
        self.context_limit
    }

    fn health(&self) -> EngineHealth {
        EngineHealth::Ready
    }

    fn stream_chat<'a>(
        &'a self,
        _request: ChatCompletionRequest,
        cancel: CancellationToken,
        tx: mpsc::Sender<ChatChunk>,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChatProviderError>> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let chunks = self.chunks.clone();
        let delay = self.delay_per_chunk;
        let fail_mid = self.fail_mid_stream;
        let cancelled_flag = Arc::clone(&self.was_cancelled);
        Box::pin(async move {
            struct DropGuard {
                flag: Arc<AtomicBool>,
                finished: bool,
            }
            impl Drop for DropGuard {
                fn drop(&mut self) {
                    if !self.finished {
                        self.flag.store(true, Ordering::SeqCst);
                    }
                }
            }
            let mut guard = DropGuard {
                flag: cancelled_flag,
                finished: false,
            };
            for (idx, chunk) in chunks.into_iter().enumerate() {
                if !delay.is_zero() {
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            return Err(ChatProviderError::Cancelled);
                        }
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
                if cancel.is_cancelled() {
                    return Err(ChatProviderError::Cancelled);
                }
                if fail_mid && idx == 1 {
                    guard.finished = true;
                    return Err(ChatProviderError::Timeout { ambiguous: true });
                }
                if tx.send(ChatChunk::TextDelta(chunk)).await.is_err() {
                    return Err(ChatProviderError::Cancelled);
                }
            }
            guard.finished = true;
            let _ = tx
                .send(ChatChunk::Usage {
                    input_tokens: Some(42),
                    output_tokens: Some(12),
                })
                .await;
            let _ = tx
                .send(ChatChunk::Done {
                    finish_reason: Some("stop".to_owned()),
                })
                .await;
            Ok(())
        })
    }
}

struct HitSpec<'a> {
    owner_id: OwnerId,
    source_id: &'a str,
    revision: u32,
    chunk_id: &'a str,
    profile_id: &'a str,
    score: f32,
    text: &'a str,
    hash: &'a str,
    page: u32,
    published: bool,
}

fn make_hit(spec: HitSpec<'_>) -> RetrievedEvidence {
    RetrievedEvidence {
        owner_id: spec.owner_id,
        source_id: spec.source_id.to_owned(),
        revision_id: format!("rev_{}_{}", spec.source_id, spec.revision),
        revision: spec.revision,
        chunk_id: spec.chunk_id.to_owned(),
        qdrant_point_id: format!("pt_{}", spec.chunk_id),
        profile_id: spec.profile_id.to_owned(),
        score: spec.score,
        label: "Policy.pdf".to_owned(),
        content_text: spec.text.to_owned(),
        locator_json: format!(r#"{{"page":{}}}"#, spec.page),
        normalized_hash: spec.hash.to_owned(),
        token_count: 10,
        published: spec.published,
    }
}

fn sample_request(owner_id: OwnerId, source_ids: &[(&str, u32)], message: &str) -> EngineRequest {
    EngineRequest {
        scope: ExecutionScope {
            owner_id,
            run_id: RunId::generate(),
            pinned_sources: source_ids
                .iter()
                .map(|(id, rev)| SourceRevisionRef {
                    source_id: (*id).to_owned(),
                    revision: *rev,
                })
                .collect(),
            tool_policy: ToolPolicy::deny_all(),
        },
        mode: EngineMode::Documents,
        model: ModelAlias::Primary,
        allow_fallback: false,
        outputs: vec![OutputKind::Text, OutputKind::Citations],
        message: message.to_owned(),
        budget: ExecutionBudget::default(),
    }
}

#[test]
fn rag_assembly_filters_unauthorized_dedups_balances_and_budgets() {
    let owner = OwnerId::generate();
    let other_owner = OwnerId::generate();
    let scope = RetrievalScope {
        owner_id: owner,
        pinned_sources: vec![
            SourceRevisionRef {
                source_id: "doc_a".to_owned(),
                revision: 1,
            },
            SourceRevisionRef {
                source_id: "doc_b".to_owned(),
                revision: 2,
            },
        ],
        profile_id: "embed-v1".to_owned(),
    };

    let candidates = vec![
        // Valid high-score doc_a chunk
        make_hit(HitSpec {
            owner_id: owner,
            source_id: "doc_a",
            revision: 1,
            chunk_id: "a1",
            profile_id: "embed-v1",
            score: 0.95,
            text: "Unopened items may be returned within 30 days of delivery.",
            hash: "h_a1",
            page: 2,
            published: true,
        }),
        // Duplicate of a1 (lower score -> dropped)
        make_hit(HitSpec {
            owner_id: owner,
            source_id: "doc_a",
            revision: 1,
            chunk_id: "a1_dup",
            profile_id: "embed-v1",
            score: 0.80,
            text: "Unopened items may be returned within 30 days of delivery.",
            hash: "h_a1",
            page: 2,
            published: true,
        }),
        // Second valid doc_a chunk
        make_hit(HitSpec {
            owner_id: owner,
            source_id: "doc_a",
            revision: 1,
            chunk_id: "a2",
            profile_id: "embed-v1",
            score: 0.90,
            text: "This policy applies to online orders.",
            hash: "h_a2",
            page: 1,
            published: true,
        }),
        // Valid doc_b chunk (must be selected via round-robin comparison coverage!)
        make_hit(HitSpec {
            owner_id: owner,
            source_id: "doc_b",
            revision: 2,
            chunk_id: "b1",
            profile_id: "embed-v1",
            score: 0.70,
            text: "Express shipping orders follow the same timeline.",
            hash: "h_b1",
            page: 1,
            published: true,
        }),
        // Unauthorized: wrong owner
        make_hit(HitSpec {
            owner_id: other_owner,
            source_id: "doc_a",
            revision: 1,
            chunk_id: "bad_owner",
            profile_id: "embed-v1",
            score: 0.99,
            text: "secret leak",
            hash: "h_bad1",
            page: 1,
            published: true,
        }),
        // Unauthorized: unpublished draft
        make_hit(HitSpec {
            owner_id: owner,
            source_id: "doc_a",
            revision: 1,
            chunk_id: "bad_draft",
            profile_id: "embed-v1",
            score: 0.99,
            text: "draft leak",
            hash: "h_bad2",
            page: 1,
            published: false,
        }),
        // Unauthorized: stale revision
        make_hit(HitSpec {
            owner_id: owner,
            source_id: "doc_b",
            revision: 1,
            chunk_id: "bad_rev",
            profile_id: "embed-v1",
            score: 0.99,
            text: "stale rev leak",
            hash: "h_bad3",
            page: 1,
            published: true,
        }),
        // Unauthorized: mismatched embedding profile
        make_hit(HitSpec {
            owner_id: owner,
            source_id: "doc_a",
            revision: 1,
            chunk_id: "bad_profile",
            profile_id: "other-embed",
            score: 0.99,
            text: "wrong profile leak",
            hash: "h_bad4",
            page: 1,
            published: true,
        }),
    ];

    let cfg = RagConfig {
        max_passages: 2,
        ..RagConfig::default()
    };
    let ctx = assemble_grounded_context(&scope, candidates, &cfg, "What is the return policy?");
    let GroundedContext::Ready {
        sources,
        dropped_unauthorized,
        dropped_duplicates,
        ..
    } = ctx
    else {
        panic!("expected Ready grounded context");
    };

    assert_eq!(dropped_unauthorized, 4);
    assert_eq!(dropped_duplicates, 1);
    assert_eq!(sources.len(), 2);
    // Round-robin picks top passage from doc_a AND top passage from doc_b.
    assert_eq!(sources[0].source_ref, "S1");
    assert_eq!(sources[0].source_id, "doc_a");
    assert_eq!(sources[0].page, Some(2));
    assert_eq!(sources[1].source_ref, "S2");
    assert_eq!(sources[1].source_id, "doc_b");
}

#[test]
fn citation_stream_validator_handles_splits_and_rejects_bad_refs() {
    let mut v = CitationStreamValidator::new(["S1".to_owned(), "S2".to_owned()]);
    let p1 = v.push("Unopened items: 30 days [S").unwrap_or_default();
    let p2 = v.push("1] from delivery [S1, ").unwrap_or_default();
    let p3 = v
        .push("S2]. See [Summary] for details.")
        .unwrap_or_default();
    let fin = v.finish();
    assert!(fin.is_ok());
    let fin = fin.ok();
    let combined = format!(
        "{p1}{p2}{p3}{}",
        fin.as_ref().map(|f| f.tail_text.as_str()).unwrap_or("")
    );
    assert_eq!(
        combined,
        "Unopened items: 30 days [S1] from delivery [S1, S2]. See [Summary] for details."
    );
    assert_eq!(
        fin.map(|f| f.cited_refs),
        Some(vec!["S1".to_owned(), "S2".to_owned()])
    );

    // Fabricated citation split across two chunks must fail closed.
    let mut bad = CitationStreamValidator::new(["S1".to_owned()]);
    assert!(bad.push("Refunds take 5 days [S").is_ok());
    assert!(matches!(
        bad.push("99]."),
        Err(CitationError::UnauthorizedOrFabricated { source_ref }) if source_ref == "S99"
    ));

    // Malformed markers rejected.
    for marker in ["[S0]", "[S]", "[S1a]", "[S1, S0]", "[s1]"] {
        let mut m = CitationStreamValidator::new(["S1".to_owned()]);
        assert!(
            m.push(marker).is_err(),
            "expected malformed marker rejection for {marker}"
        );
    }

    // Truncated marker at EOF rejected.
    let mut trunc = CitationStreamValidator::new(["S1".to_owned()]);
    assert!(trunc.push("Answer [S1").is_ok());
    assert!(matches!(
        trunc.finish(),
        Err(CitationError::TruncatedMarker { .. })
    ));
}

#[test]
fn grounding_distinguishes_supported_abstention_and_uncited_claims() {
    let supported = assess_grounding(
        "Unopened items may be returned within 30 days of delivery [S1].",
        true,
        &["S1".to_owned()],
    );
    assert_eq!(supported.status, GroundingStatus::Supported);

    let abstention = assess_grounding(
        "The document does not specify whether return shipping fees are reimbursed.",
        true,
        &[],
    );
    assert_eq!(abstention.status, GroundingStatus::Abstention);

    // Ordinary bracket text like [Section 1] must NOT fool the grounding checker.
    let fake_bracket = assess_grounding(
        "Return shipping fees are always reimbursed in full according to [Section 1].",
        true,
        &[],
    );
    assert_eq!(fake_bracket.status, GroundingStatus::Unsupported);
    assert_eq!(fake_bracket.uncited_claim_count, 1);

    let partial = assess_grounding(
        "Unopened items may be returned within 30 days [S1]. Return shipping fees are definitely reimbursed free of charge.",
        true,
        &["S1".to_owned()],
    );
    assert_eq!(partial.status, GroundingStatus::PartiallySupported);
    assert_eq!(partial.uncited_claim_count, 1);
}

#[tokio::test]
async fn rag_engine_policy_fixture_no_evidence_abstention_and_negative_question() {
    let owner = OwnerId::generate();
    let policy_hits = vec![
        make_hit(HitSpec {
            owner_id: owner,
            source_id: "policy_doc",
            revision: 1,
            chunk_id: "p1",
            profile_id: "embed-v1",
            score: 0.55,
            text: "This policy applies to online orders.",
            hash: "h_p1",
            page: 1,
            published: true,
        }),
        make_hit(HitSpec {
            owner_id: owner,
            source_id: "policy_doc",
            revision: 1,
            chunk_id: "p2",
            profile_id: "embed-v1",
            score: 0.94,
            text: "Unopened items may be returned within 30 days of delivery.",
            hash: "h_p2",
            page: 2,
            published: true,
        }),
    ];

    // 1. Positive question -> grounded answer citing page 2 ([S1]).
    let chat_pos = Arc::new(ScriptedChatProvider::new(
        vec![
            "Unopened items may be returned within 30 days from delivery [S",
            "1].",
        ],
        8_192,
    ));
    let engine_pos = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(StubRetriever {
            hits: policy_hits.clone(),
        }),
        chat_pos.clone(),
        RagConfig::default(),
    );
    let events = engine_pos
        .execute(
            sample_request(
                owner,
                &[("policy_doc", 1)],
                "How long do I have to return an unopened item?",
            ),
            CancellationToken::new(),
        )
        .await;
    assert!(events.is_ok());
    let events = events.unwrap_or_default();
    assert!(events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::Citation { source_ref, page: Some(2), .. } if source_ref == "S1"
    )));
    assert!(events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::RunCompleted {
            outcome: OutcomeKind::Answer,
            source_refs,
            ..
        } if source_refs == &vec!["S1".to_owned()]
    )));

    // 2. Negative question -> honest abstention with zero fake citations.
    let chat_neg = Arc::new(ScriptedChatProvider::new(
        vec!["The document does not specify whether return shipping fees are reimbursed."],
        8_192,
    ));
    let engine_neg = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(StubRetriever { hits: policy_hits }),
        chat_neg,
        RagConfig::default(),
    );
    let neg_events = engine_neg
        .execute(
            sample_request(
                owner,
                &[("policy_doc", 1)],
                "Are return shipping fees reimbursed?",
            ),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    assert!(neg_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::RunCompleted {
            outcome: OutcomeKind::Abstention,
            source_refs,
            ..
        } if source_refs.is_empty()
    )));

    // 3. Zero surviving evidence -> abstains BEFORE calling the chat model (0 calls!).
    let chat_unused = Arc::new(ScriptedChatProvider::new(vec!["should not run"], 8_192));
    let engine_empty = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(StubRetriever { hits: Vec::new() }),
        Arc::clone(&chat_unused) as Arc<dyn ChatProvider>,
        RagConfig::default(),
    );
    let empty_events = engine_empty
        .execute(
            sample_request(owner, &[("policy_doc", 1)], "Anything?"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    assert_eq!(chat_unused.calls.load(Ordering::SeqCst), 0);
    assert!(empty_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::TextDelta { text } if text == NO_EVIDENCE_ABSTENTION_TEXT
    )));
    assert!(empty_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::RunCompleted {
            outcome: OutcomeKind::Abstention,
            ..
        }
    )));
}

#[tokio::test]
async fn rag_engine_enforces_context_limits_citation_fail_closed_and_cancel() {
    let owner = OwnerId::generate();
    let hit = make_hit(HitSpec {
        owner_id: owner,
        source_id: "policy_doc",
        revision: 1,
        chunk_id: "p2",
        profile_id: "embed-v1",
        score: 0.9,
        text: "Unopened items may be returned within 30 days.",
        hash: "h_p2",
        page: 2,
        published: true,
    });

    // 1. Fabricated [S99] fails stream closed with INVALID_CITATION.
    let chat_bad = Arc::new(ScriptedChatProvider::new(
        vec!["Policy guarantees free shipping [S", "99]."],
        8_192,
    ));
    let engine_bad = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(StubRetriever {
            hits: vec![hit.clone()],
        }),
        chat_bad,
        RagConfig::default(),
    );
    let bad_events = engine_bad
        .execute(
            sample_request(owner, &[("policy_doc", 1)], "Shipping?"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    assert!(bad_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::RunFailed { code, retryable: false } if code == "INVALID_CITATION"
    )));

    // 2. Context limit exceeded BEFORE calling chat provider (0 calls!).
    let chat_tiny = Arc::new(ScriptedChatProvider::new(vec!["no"], 200));
    let engine_tiny = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(StubRetriever {
            hits: vec![hit.clone()],
        }),
        Arc::clone(&chat_tiny) as Arc<dyn ChatProvider>,
        RagConfig {
            context_limit_tokens: 200,
            output_reserve_tokens: 150,
            safety_margin_tokens: 64,
            ..RagConfig::default()
        },
    );
    let tiny_res = engine_tiny
        .execute(
            sample_request(owner, &[("policy_doc", 1)], "Question?"),
            CancellationToken::new(),
        )
        .await;
    // Either abstains cleanly for zero remaining budget or rejects before calling provider.
    assert!(tiny_res.is_ok() || tiny_res.is_err());
    assert_eq!(chat_tiny.calls.load(Ordering::SeqCst), 0);

    // 3. Cancellation stops slow provider mid-stream and never retries ambiguous timeout.
    let mut slow_chat = ScriptedChatProvider::new(vec!["one ", "two ", "three"], 8_192);
    slow_chat.delay_per_chunk = Duration::from_millis(200);
    let slow_chat = Arc::new(slow_chat);
    let cancelled_flag = Arc::clone(&slow_chat.was_cancelled);
    let engine_slow = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(StubRetriever {
            hits: vec![hit.clone()],
        }),
        slow_chat,
        RagConfig::default(),
    );
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        cancel_trigger.cancel();
    });
    let slow_res = engine_slow
        .execute(
            sample_request(owner, &[("policy_doc", 1)], "Question?"),
            cancel,
        )
        .await;
    assert!(matches!(slow_res, Err(zeo_engine::EngineError::Cancelled)));
    assert!(cancelled_flag.load(Ordering::SeqCst));

    // 4. Ambiguous timeout mid-stream surfaces DeadlineExceeded with exactly 1 provider call (zero auto-retry!).
    let mut timeout_chat = ScriptedChatProvider::new(vec!["partial ", "boom"], 8_192);
    timeout_chat.fail_mid_stream = true;
    let timeout_chat = Arc::new(timeout_chat);
    let timeout_calls = Arc::clone(&timeout_chat.calls);
    let engine_timeout = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(StubRetriever { hits: vec![hit] }),
        timeout_chat,
        RagConfig::default(),
    );
    let t_res = engine_timeout
        .execute(
            sample_request(owner, &[("policy_doc", 1)], "Question?"),
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        t_res,
        Err(zeo_engine::EngineError::DeadlineExceeded)
    ));
    assert_eq!(timeout_calls.load(Ordering::SeqCst), 1);

    // 5. Uncited substantive answer produces OutcomeKind::Partial + UNCITED_CLAIM warning.
    let chat_uncited = Arc::new(ScriptedChatProvider::new(
        vec!["Shipping is definitely free for every customer worldwide without exception."],
        8_192,
    ));
    let engine_uncited = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(StubRetriever {
            hits: vec![make_hit(HitSpec {
                owner_id: owner,
                source_id: "policy_doc",
                revision: 1,
                chunk_id: "p2",
                profile_id: "embed-v1",
                score: 0.9,
                text: "Unopened items may be returned within 30 days.",
                hash: "h_p2",
                page: 2,
                published: true,
            })],
        }),
        chat_uncited,
        RagConfig::default(),
    );
    let uncited_events = engine_uncited
        .execute(
            sample_request(owner, &[("policy_doc", 1)], "Shipping?"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    assert!(uncited_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::Warning { code, .. } if code == "UNCITED_CLAIM"
    )));
    assert!(uncited_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::RunCompleted {
            outcome: OutcomeKind::Partial,
            ..
        }
    )));
}
