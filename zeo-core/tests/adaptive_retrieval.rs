use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeo_engine::chat::{
    ChatChunk, ChatCompletionRequest, ChatProvider, ChatProviderError, RagEngine,
};
use zeo_engine::embeddings::{Embedder, EmbedderStatus, EmbeddingError, EmbeddingFuture};
use zeo_engine::port::{EngineHealth, EnginePort};
use zeo_engine::rag::{
    AssemblyOptions, EvidenceRetriever, GroundedContext, IndexedEvidence,
    NO_EVIDENCE_ABSTENTION_TEXT, RagConfig, RetrievalError, RetrievalFuture, RetrievalScope,
    RetrievedEvidence, assemble_grounded_context_indexed,
};
use zeo_engine::retrieval::{
    RetrievalStrategy, bm25_search, classify_query_strategy, collect_local_neighbors,
    compute_missing_neighbors, plan_retrieval, reciprocal_rank_fusion, select_coverage_and_hybrid,
    stratified_sample_chunks,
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

type RecordedDenseScopes = Arc<Mutex<Vec<(Vec<String>, u32)>>>;
type RecordedNeighborCalls = Arc<Mutex<Vec<(String, Vec<u32>)>>>;

#[derive(Debug, Default)]
struct ConfigurableRetriever {
    dense_hits: Vec<IndexedEvidence>,
    coverage_hits: Vec<IndexedEvidence>,
    neighbor_hits: Vec<IndexedEvidence>,
    coverage_error: Option<RetrievalError>,
    neighbor_error: Option<RetrievalError>,
    recorded_dense_scopes: RecordedDenseScopes,
    recorded_neighbor_calls: RecordedNeighborCalls,
}

impl EvidenceRetriever for ConfigurableRetriever {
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
        _query_vector: Vec<f32>,
        limit: u32,
    ) -> RetrievalFuture<'a, Result<Vec<IndexedEvidence>, RetrievalError>> {
        let allowed_ids: Vec<String> = scope
            .pinned_sources
            .iter()
            .map(|s| s.source_id.clone())
            .collect();
        if let Ok(mut guard) = self.recorded_dense_scopes.lock() {
            guard.push((allowed_ids.clone(), limit));
        }
        let mut out: Vec<IndexedEvidence> = self
            .dense_hits
            .iter()
            .filter(|item| allowed_ids.contains(&item.evidence.source_id))
            .cloned()
            .collect();
        out.sort_by(|a, b| b.evidence.score.total_cmp(&a.evidence.score));
        out.truncate(limit as usize);
        Box::pin(async move { Ok(out) })
    }

    fn retrieve_coverage<'a>(
        &'a self,
        _scope: &'a RetrievalScope,
        limit: u32,
    ) -> RetrievalFuture<'a, Result<Vec<IndexedEvidence>, RetrievalError>> {
        if let Some(err) = self.coverage_error.clone() {
            return Box::pin(async move { Err(err) });
        }
        let mut out = self.coverage_hits.clone();
        out.truncate(limit as usize);
        Box::pin(async move { Ok(out) })
    }

    fn retrieve_neighbors<'a>(
        &'a self,
        _scope: &'a RetrievalScope,
        revision_id: &'a str,
        ordinals: &'a [u32],
    ) -> RetrievalFuture<'a, Result<Vec<IndexedEvidence>, RetrievalError>> {
        if let Ok(mut guard) = self.recorded_neighbor_calls.lock() {
            guard.push((revision_id.to_owned(), ordinals.to_vec()));
        }
        if let Some(err) = self.neighbor_error.clone() {
            return Box::pin(async move { Err(err) });
        }
        let out: Vec<IndexedEvidence> = self
            .neighbor_hits
            .iter()
            .filter(|item| {
                item.evidence.revision_id == revision_id
                    && item.ordinal.is_some_and(|o| ordinals.contains(&o))
            })
            .cloned()
            .collect();
        Box::pin(async move { Ok(out) })
    }
}

#[derive(Debug)]
struct RecordingChatProvider {
    calls: Arc<AtomicUsize>,
    seen_user_prompts: Arc<Mutex<Vec<String>>>,
    reply: String,
}

impl RecordingChatProvider {
    fn new(reply: &str) -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            seen_user_prompts: Arc::new(Mutex::new(Vec::new())),
            reply: reply.to_owned(),
        }
    }
}

impl ChatProvider for RecordingChatProvider {
    fn model_id(&self) -> &str {
        "test-model"
    }

    fn context_limit_tokens(&self) -> usize {
        16_384
    }

    fn health(&self) -> EngineHealth {
        EngineHealth::Ready
    }

    fn stream_chat<'a>(
        &'a self,
        request: ChatCompletionRequest,
        _cancel: CancellationToken,
        tx: mpsc::Sender<ChatChunk>,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChatProviderError>> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(msg) = request.messages.get(1)
            && let Ok(mut guard) = self.seen_user_prompts.lock()
        {
            guard.push(msg.content.clone());
        }
        let reply = self.reply.clone();
        Box::pin(async move {
            let _ = tx.send(ChatChunk::TextDelta(reply)).await;
            let _ = tx
                .send(ChatChunk::Done {
                    finish_reason: Some("stop".to_owned()),
                })
                .await;
            Ok(())
        })
    }
}

fn make_indexed(
    owner_id: OwnerId,
    source_id: &str,
    ordinal: u32,
    score: f32,
    text: &str,
) -> IndexedEvidence {
    let chunk_id = format!("chk_{source_id}_{ordinal}");
    IndexedEvidence {
        ordinal: Some(ordinal),
        evidence: RetrievedEvidence {
            owner_id,
            source_id: source_id.to_owned(),
            revision_id: format!("rev_{source_id}_1"),
            revision: 1,
            chunk_id: chunk_id.clone(),
            qdrant_point_id: format!("pt_{chunk_id}"),
            profile_id: "embed-v1".to_owned(),
            score,
            label: format!("{source_id}.pdf"),
            content_text: text.to_owned(),
            locator_json: format!(r#"{{"page":{}}}"#, ordinal.saturating_add(1)),
            normalized_hash: format!("hash_{source_id}_{ordinal}"),
            token_count: 16,
            published: true,
        },
    }
}

fn sample_request(owner_id: OwnerId, source_ids: &[&str], message: &str) -> EngineRequest {
    EngineRequest {
        scope: ExecutionScope {
            owner_id,
            run_id: RunId::generate(),
            pinned_sources: source_ids
                .iter()
                .map(|id| SourceRevisionRef {
                    source_id: (*id).to_owned(),
                    revision: 1,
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
fn adaptive_query_classification_routes_strategies_without_false_positives() {
    assert_eq!(
        classify_query_strategy("Summarize this document", 1, true),
        RetrievalStrategy::BroadCoverage
    );
    assert_eq!(
        classify_query_strategy("What is this PDF about?", 1, true),
        RetrievalStrategy::BroadCoverage
    );
    assert_eq!(
        classify_query_strategy("List all requirements in this file", 1, true),
        RetrievalStrategy::BroadCoverage
    );
    assert_eq!(
        classify_query_strategy("Summarize the security requirements", 1, true),
        RetrievalStrategy::BroadCoverage
    );
    assert_eq!(
        classify_query_strategy("Summarize both documents", 2, true),
        RetrievalStrategy::BroadCoverage
    );
    assert_eq!(
        classify_query_strategy("Compare the refund rules vs doc B", 2, true),
        RetrievalStrategy::Comparison
    );
    assert_eq!(
        classify_query_strategy("What applies to each policy?", 2, true),
        RetrievalStrategy::Comparison
    );
    assert_eq!(
        classify_query_strategy("What does INV-2026-04 specify?", 1, true),
        RetrievalStrategy::ExactLexical
    );
    assert_eq!(
        classify_query_strategy("Quote \"express shipping orders\" verbatim", 1, true),
        RetrievalStrategy::ExactLexical
    );
    assert_eq!(
        classify_query_strategy("What is the penalty for $5,000 late payment?", 1, true),
        RetrievalStrategy::ExactLexical
    );
    // Words containing "id" (did, provide, guideline) must NOT trigger ExactLexical.
    assert_eq!(
        classify_query_strategy("Did you provide a guideline for returns?", 1, true),
        RetrievalStrategy::FocusedHybrid
    );
    assert_eq!(
        classify_query_strategy("How long do I have to return an unopened item?", 1, true),
        RetrievalStrategy::FocusedHybrid
    );
    assert_eq!(
        classify_query_strategy("Summarize this document", 1, false),
        RetrievalStrategy::FocusedHybrid
    );

    let cfg = RagConfig::default();
    let broad = plan_retrieval(
        "Give me an overview",
        &[SourceRevisionRef {
            source_id: "d1".to_owned(),
            revision: 1,
        }],
        &cfg,
    );
    assert_eq!(broad.strategy, RetrievalStrategy::BroadCoverage);
    assert_eq!(broad.target_passages, cfg.broad_max_passages);
    assert_eq!(broad.neighbor_window, 0);
    assert!(broad.coverage_slots > 0 && broad.coverage_slots < broad.target_passages);
}

#[test]
fn bm25_matches_exact_identifiers_quoted_phrases_small_corpora_and_ignores_unrelated() {
    let owner = OwnerId::generate();
    let corpus = vec![
        make_indexed(
            owner,
            "doc_a",
            0,
            0.0,
            "General policy applies to online orders and returns.",
        ),
        make_indexed(
            owner,
            "doc_a",
            1,
            0.0,
            "Invoice INV-2026-04 sets max_candidates to forty items with express return window.",
        ),
        // Duplicate chunk should not skew IDF or avgdl.
        make_indexed(
            owner,
            "doc_a",
            1,
            0.0,
            "Invoice INV-2026-04 sets max_candidates to forty items with express return window.",
        ),
    ];

    let exact_hits = bm25_search("INV-2026-04", &corpus, 5);
    assert_eq!(exact_hits.len(), 1);
    assert_eq!(exact_hits[0].ordinal, Some(1));
    assert!(exact_hits[0].evidence.score > 0.0);

    let snake_hits = bm25_search("max_candidates", &corpus, 5);
    assert_eq!(snake_hits.len(), 1);
    assert_eq!(snake_hits[0].ordinal, Some(1));

    let phrase_hits = bm25_search("\"express return window\"", &corpus, 5);
    assert_eq!(phrase_hits.len(), 1);
    assert_eq!(phrase_hits[0].ordinal, Some(1));

    // Tiny corpus where "policy" appears in 1 of 2, and "online" in a 1-chunk corpus still stays > 0.
    let single = vec![make_indexed(
        owner,
        "doc_a",
        0,
        0.0,
        "online orders allow returns",
    )];
    let common_hit = bm25_search("online", &single, 5);
    assert_eq!(common_hit.len(), 1);
    assert!(common_hit[0].evidence.score > 0.0);

    // Completely unrelated query MUST return empty so abstention stays intact.
    assert!(bm25_search("weather forecast Mars rover", &corpus, 5).is_empty());
    assert!(bm25_search("", &corpus, 5).is_empty());
    assert!(bm25_search("policy", &[], 5).is_empty());
    assert!(bm25_search("policy", &corpus, 0).is_empty());
    // Stopword-only query must not panic.
    let _ = bm25_search("the and of", &corpus, 5);
}

#[test]
fn reciprocal_rank_fusion_combines_ranks_only_and_deduplicates() {
    let owner = OwnerId::generate();
    let a = make_indexed(owner, "doc_a", 0, 0.99, "dense top");
    let b = make_indexed(owner, "doc_a", 1, 0.50, "shared winner");
    let c = make_indexed(owner, "doc_a", 2, 100.0, "huge raw bm25 score");

    let dense = vec![a.clone(), b.clone(), a]; // duplicate 'a' ignored
    let lexical = vec![b, c];
    let fused = reciprocal_rank_fusion(&[(1.0, dense), (1.0, lexical), (f32::NAN, vec![])], 60.0);

    assert_eq!(fused.len(), 3);
    // 'b' ranked #2 in dense AND #1 in lexical -> beats 'a' (only #1 dense) and 'c' (only #2 lexical).
    assert_eq!(fused[0].ordinal, Some(1));
    assert_eq!(fused[1].ordinal, Some(0));
    assert_eq!(fused[2].ordinal, Some(2));
}

#[test]
fn stratified_sampling_and_hybrid_combination_guarantee_start_middle_end_coverage() {
    let owner = OwnerId::generate();
    let long_doc: Vec<IndexedEvidence> = (0..40)
        .map(|i| make_indexed(owner, "doc_long", i, 0.0, &format!("section {i} text")))
        .collect();

    let sampled = stratified_sample_chunks(&long_doc, 5);
    let ords: Vec<u32> = sampled.iter().filter_map(|i| i.ordinal).collect();
    assert_eq!(ords, vec![0, 10, 20, 29, 39]);

    // Short doc (2 chunks) + long doc (40 chunks) -> small doc gets 100%, long doc spans 0..39.
    let mut mixed = vec![
        make_indexed(owner, "doc_small", 0, 0.0, "small start"),
        make_indexed(owner, "doc_small", 1, 0.0, "small end"),
    ];
    mixed.extend(long_doc.clone());
    let mixed_sampled = stratified_sample_chunks(&mixed, 10);
    let small_ords: Vec<u32> = mixed_sampled
        .iter()
        .filter(|i| i.evidence.source_id == "doc_small")
        .filter_map(|i| i.ordinal)
        .collect();
    let long_ords: Vec<u32> = mixed_sampled
        .iter()
        .filter(|i| i.evidence.source_id == "doc_long")
        .filter_map(|i| i.ordinal)
        .collect();
    assert_eq!(small_ords, vec![0, 1]);
    assert_eq!(long_ords.len(), 8);
    assert_eq!(long_ords.first().copied(), Some(0));
    assert_eq!(long_ords.last().copied(), Some(39));

    // select_coverage_and_hybrid keeps start/end from primary_stratified while adding topical hybrid hits.
    let primary_strat = stratified_sample_chunks(&long_doc, 4);
    let backfill_strat = stratified_sample_chunks(&long_doc, 6);
    let hybrid = vec![
        make_indexed(owner, "doc_long", 17, 0.99, "special topic clause"),
        make_indexed(owner, "doc_long", 0, 0.95, "duplicate start"),
    ];
    let combined = select_coverage_and_hybrid(primary_strat, backfill_strat, hybrid, 6);
    let combined_ords: BTreeSet<u32> = combined.iter().filter_map(|i| i.ordinal).collect();
    assert_eq!(combined.len(), 6);
    assert!(combined_ords.contains(&0));
    assert!(combined_ords.contains(&39));
    assert!(combined_ords.contains(&17));
}

#[test]
fn neighbor_helpers_handle_boundaries_and_assembly_preserves_seed_priority_and_auth() {
    let owner = OwnerId::generate();
    let other_owner = OwnerId::generate();
    let seeds = vec![
        make_indexed(owner, "doc_a", 0, 0.9, "first chunk"),
        make_indexed(owner, "doc_a", u32::MAX, 0.85, "max ordinal"),
        make_indexed(owner, "doc_a", 5, 0.8, "middle chunk"),
    ];

    let mut known: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    known
        .entry("rev_doc_a_1".to_owned())
        .or_default()
        .extend([0, 4, 5, u32::MAX]);

    let missing = compute_missing_neighbors(&seeds, &known, 1);
    assert_eq!(missing.get("rev_doc_a_1"), Some(&vec![1, 6, u32::MAX - 1]));
    assert!(compute_missing_neighbors(&seeds, &known, 0).is_empty());

    let corpus = vec![
        make_indexed(owner, "doc_a", 4, 0.0, "before middle"),
        make_indexed(owner, "doc_a", 5, 0.0, "middle chunk"),
        make_indexed(owner, "doc_a", 6, 0.0, "after middle"),
    ];
    let local = collect_local_neighbors(&seeds, &corpus, 1);
    let local_ords: Vec<u32> = local.iter().filter_map(|i| i.ordinal).collect();
    assert_eq!(local_ords, vec![4, 6]);

    // Assembly drops unauthorized neighbors, caps Tier 2 neighbors, keeps Tier 1 seeds, and orders by ordinal.
    let scope = RetrievalScope {
        owner_id: owner,
        pinned_sources: vec![SourceRevisionRef {
            source_id: "doc_a".to_owned(),
            revision: 1,
        }],
        profile_id: "embed-v1".to_owned(),
    };
    let primary = vec![
        make_indexed(owner, "doc_a", 5, 0.95, "primary middle"),
        make_indexed(owner, "doc_a", 12, 0.70, "secondary hit"),
    ];
    let mut bad_neighbor = make_indexed(other_owner, "doc_a", 4, 0.0, "cross owner leak");
    bad_neighbor.evidence.owner_id = other_owner;
    let neighbors = vec![
        bad_neighbor,
        make_indexed(owner, "doc_a", 4, 0.0, "valid before"),
        make_indexed(owner, "doc_a", 6, 0.0, "valid after"),
    ];
    let ctx = assemble_grounded_context_indexed(
        &scope,
        primary,
        neighbors,
        &RagConfig::default(),
        AssemblyOptions {
            target_passages: 4,
            max_neighbor_seeds: 1,
            preserve_primary_order: false,
            order_by_ordinal: true,
        },
        "Question?",
    );
    let GroundedContext::Ready {
        sources,
        dropped_unauthorized,
        ..
    } = ctx
    else {
        panic!("expected Ready context");
    };
    assert_eq!(dropped_unauthorized, 1);
    let chunks: Vec<&str> = sources.iter().map(|s| s.chunk_id.as_str()).collect();
    // Ordered by ordinal ascending: 4, 5, 6, 12.
    assert_eq!(
        chunks,
        vec!["chk_doc_a_4", "chk_doc_a_5", "chk_doc_a_6", "chk_doc_a_12"]
    );
    assert_eq!(sources[0].source_ref, "S1");
    assert_eq!(sources[3].source_ref, "S4");
}

#[tokio::test]
async fn rag_engine_broad_summary_covers_start_middle_end_and_warns_when_partial() {
    let owner = OwnerId::generate();
    let corpus: Vec<IndexedEvidence> = (0..30)
        .map(|i| {
            make_indexed(
                owner,
                "manual",
                i,
                0.0,
                &format!("Chapter {i}: detailed content about topic {i}."),
            )
        })
        .collect();
    let retriever = Arc::new(ConfigurableRetriever {
        // Dense only returns early chunks (typical clustering failure mode!).
        dense_hits: vec![
            make_indexed(owner, "manual", 0, 0.9, "Chapter 0: intro."),
            make_indexed(owner, "manual", 1, 0.88, "Chapter 1: overview."),
        ],
        coverage_hits: corpus,
        ..ConfigurableRetriever::default()
    });
    let chat = Arc::new(RecordingChatProvider::new(
        "Summary across chapters [S1] and [S2].",
    ));
    let cfg = RagConfig {
        broad_max_passages: 10,
        ..RagConfig::default()
    };
    let engine = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        retriever,
        Arc::clone(&chat) as Arc<dyn ChatProvider>,
        cfg,
    );

    let events = engine
        .execute(
            sample_request(owner, &["manual"], "Summarize this document"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();

    let pages: Vec<u32> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EngineEventPayload::Citation { page: Some(p), .. } => Some(*p),
            _ => None,
        })
        .collect();
    assert_eq!(pages.len(), 10);
    // Ordered ascending and covers both page 1 and final page 30!
    assert_eq!(pages.first().copied(), Some(1));
    assert_eq!(pages.last().copied(), Some(30));
    assert!(pages.windows(2).all(|w| w[0] <= w[1]));
    assert!(events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::Warning { code, message } if code == "COVERAGE_PARTIAL" && message.contains("10 of 30")
    )));

    // Short 5-chunk doc -> 100% covered with NO COVERAGE_PARTIAL warning.
    let small_corpus: Vec<IndexedEvidence> = (0..5)
        .map(|i| make_indexed(owner, "brief", i, 0.0, &format!("Section {i} body.")))
        .collect();
    let engine_small = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(ConfigurableRetriever {
            coverage_hits: small_corpus,
            ..ConfigurableRetriever::default()
        }),
        Arc::new(RecordingChatProvider::new("Covered all sections [S1].")),
        RagConfig::default(),
    );
    let small_events = engine_small
        .execute(
            sample_request(owner, &["brief"], "Summarize this document"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    assert!(!small_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::Warning { code, .. } if code == "COVERAGE_PARTIAL"
    )));
}

#[tokio::test]
async fn rag_engine_hybrid_rescues_exact_id_expands_missing_neighbors_and_balances_sources() {
    let owner = OwnerId::generate();

    // 1. Exact identifier missed by dense vector search is rescued by BM25 + RRF.
    let retriever_lex = Arc::new(ConfigurableRetriever {
        dense_hits: vec![make_indexed(
            owner,
            "policy",
            0,
            0.91,
            "General policy overview for customers.",
        )],
        coverage_hits: vec![
            make_indexed(
                owner,
                "policy",
                0,
                0.0,
                "General policy overview for customers.",
            ),
            make_indexed(
                owner,
                "policy",
                9,
                0.0,
                "Exception code ERR-9042 authorizes full refund within 14 days.",
            ),
        ],
        ..ConfigurableRetriever::default()
    });
    let chat_lex = Arc::new(RecordingChatProvider::new("ERR-9042 allows refunds [S2]."));
    let engine_lex = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.2, 0.3, 0.4],
        }),
        retriever_lex,
        Arc::clone(&chat_lex) as Arc<dyn ChatProvider>,
        RagConfig::default(),
    );
    let _ = engine_lex
        .execute(
            sample_request(owner, &["policy"], "What does ERR-9042 allow?"),
            CancellationToken::new(),
        )
        .await;
    let prompt = chat_lex
        .seen_user_prompts
        .lock()
        .ok()
        .and_then(|v| v.first().cloned())
        .unwrap_or_default();
    assert!(prompt.contains("ERR-9042"));

    // 2. Missing neighbors (not in corpus_chunks) are fetched via retrieve_neighbors and ordered properly.
    let retriever_nbr = Arc::new(ConfigurableRetriever {
        dense_hits: vec![make_indexed(
            owner,
            "spec",
            5,
            0.92,
            "Core rule middle sentence.",
        )],
        coverage_hits: Vec::new(),
        neighbor_hits: vec![
            make_indexed(owner, "spec", 4, 0.0, "Rule opening condition."),
            make_indexed(owner, "spec", 6, 0.0, "Rule closing exception."),
        ],
        ..ConfigurableRetriever::default()
    });
    let neighbor_log = Arc::clone(&retriever_nbr.recorded_neighbor_calls);
    let engine_nbr = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.2, 0.3, 0.4],
        }),
        retriever_nbr,
        Arc::new(RecordingChatProvider::new("Rule applies [S1][S2][S3].")),
        RagConfig::default(),
    );
    let nbr_events = engine_nbr
        .execute(
            sample_request(owner, &["spec"], "What is the core rule?"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    let nbr_calls = neighbor_log
        .lock()
        .ok()
        .map(|g| g.clone())
        .unwrap_or_default();
    assert_eq!(nbr_calls, vec![("rev_spec_1".to_owned(), vec![4, 6])]);
    let pages: Vec<u32> = nbr_events
        .iter()
        .filter_map(|e| match &e.payload {
            EngineEventPayload::Citation { page: Some(p), .. } => Some(*p),
            _ => None,
        })
        .collect();
    assert_eq!(pages, vec![6, 5, 7]); // Seed ordinal 5 is S1 (page 6); neighbors 4 & 6 follow as S2/S3 (pages 5, 7)

    // 3. Multi-source comparison runs per-source dense queries so both docs are fetched.
    let retriever_cmp = Arc::new(ConfigurableRetriever {
        dense_hits: vec![
            make_indexed(owner, "doc_big", 0, 0.99, "Big doc rule A."),
            make_indexed(owner, "doc_small", 0, 0.75, "Small doc rule B."),
        ],
        ..ConfigurableRetriever::default()
    });
    let dense_log = Arc::clone(&retriever_cmp.recorded_dense_scopes);
    let engine_cmp = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.2, 0.3, 0.4],
        }),
        retriever_cmp,
        Arc::new(RecordingChatProvider::new("Compare [S1] and [S2].")),
        RagConfig::default(),
    );
    let cmp_events = engine_cmp
        .execute(
            sample_request(owner, &["doc_big", "doc_small"], "Compare both documents"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    let logged_scopes = dense_log.lock().ok().map(|g| g.clone()).unwrap_or_default();
    assert_eq!(logged_scopes.len(), 2);
    assert_eq!(logged_scopes[0].0, vec!["doc_big".to_owned()]);
    assert_eq!(logged_scopes[1].0, vec!["doc_small".to_owned()]);
    let cited_docs: BTreeSet<String> = cmp_events
        .iter()
        .filter_map(|e| match &e.payload {
            EngineEventPayload::Citation { source_id, .. } => Some(source_id.clone()),
            _ => None,
        })
        .collect();
    assert!(cited_docs.contains("doc_big"));
    assert!(cited_docs.contains("doc_small"));
}

#[tokio::test]
async fn rag_engine_degrades_gracefully_fails_closed_on_policy_and_abstains_with_zero_evidence() {
    let owner = OwnerId::generate();

    // 1. Unavailable coverage degrades to dense-only with HYBRID_DEGRADED warning.
    let chat_deg = Arc::new(RecordingChatProvider::new("Dense answer [S1]."));
    let engine_deg = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(ConfigurableRetriever {
            dense_hits: vec![make_indexed(owner, "doc", 0, 0.9, "Valid dense hit.")],
            coverage_error: Some(RetrievalError::Unavailable {
                reason: "scroll timeout".to_owned(),
            }),
            ..ConfigurableRetriever::default()
        }),
        Arc::clone(&chat_deg) as Arc<dyn ChatProvider>,
        RagConfig::default(),
    );
    let deg_events = engine_deg
        .execute(
            sample_request(owner, &["doc"], "What does the policy say?"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    assert!(deg_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::Warning { code, .. } if code == "HYBRID_DEGRADED"
    )));
    assert_eq!(chat_deg.calls.load(Ordering::SeqCst), 1);

    // 2. UnauthorizedOrMissing during coverage MUST fail closed (0 chat calls).
    let chat_denied = Arc::new(RecordingChatProvider::new("must not run"));
    let engine_denied = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(ConfigurableRetriever {
            dense_hits: vec![make_indexed(owner, "doc", 0, 0.9, "Valid dense hit.")],
            coverage_error: Some(RetrievalError::UnauthorizedOrMissing),
            ..ConfigurableRetriever::default()
        }),
        Arc::clone(&chat_denied) as Arc<dyn ChatProvider>,
        RagConfig::default(),
    );
    let denied_res = engine_denied
        .execute(
            sample_request(owner, &["doc"], "What does the policy say?"),
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(
        denied_res,
        Err(zeo_engine::EngineError::PolicyDenied)
    ));
    assert_eq!(chat_denied.calls.load(Ordering::SeqCst), 0);

    // 3. min_relevance_score applies strictly to dense hits before RRF:
    //    unrelated query with low dense scores + zero BM25 hits abstains cleanly.
    let chat_abs = Arc::new(RecordingChatProvider::new("must not run"));
    let engine_abs = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(ConfigurableRetriever {
            dense_hits: vec![make_indexed(
                owner,
                "doc",
                0,
                0.25,
                "Unrelated policy text.",
            )],
            coverage_hits: vec![make_indexed(owner, "doc", 0, 0.0, "Unrelated policy text.")],
            ..ConfigurableRetriever::default()
        }),
        Arc::clone(&chat_abs) as Arc<dyn ChatProvider>,
        RagConfig {
            min_relevance_score: Some(0.8),
            ..RagConfig::default()
        },
    );
    let abs_events = engine_abs
        .execute(
            sample_request(owner, &["doc"], "Weather on Mars?"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    assert_eq!(chat_abs.calls.load(Ordering::SeqCst), 0);
    assert!(abs_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::TextDelta { text } if text == NO_EVIDENCE_ABSTENTION_TEXT
    )));
    assert!(abs_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::RunCompleted {
            outcome: OutcomeKind::Abstention,
            ..
        }
    )));
}

#[tokio::test]
async fn regression_fixes_cover_prefix_budget_rrf_neighbors_stopwords_and_waterfill() {
    use zeo_engine::retrieval::{order_neighbors_by_seed_priority, tokenize_lexical};

    let owner = OwnerId::generate();

    // 1. Stopword-only queries return empty from tokenize_lexical and bm25_search (cannot bypass abstention).
    let corpus = vec![make_indexed(
        owner,
        "doc",
        0,
        0.0,
        "This policy applies to online orders and returns.",
    )];
    assert!(tokenize_lexical("What is this?").is_empty());
    assert!(bm25_search("What is this?", &corpus, 5).is_empty());

    // 2. Quoted phrases match across newlines/extra whitespace; thousands commas & contractions tokenize cleanly.
    let mut dup_chunk = make_indexed(
        owner,
        "doc",
        2,
        0.0,
        "Company's invoice lists penalty of $5,000 for express\n  return window violations.",
    );
    dup_chunk.evidence.normalized_hash = "hash_doc_0".to_owned();
    let bm25_corp = vec![
        make_indexed(
            owner,
            "doc",
            0,
            0.0,
            "Company's invoice lists penalty of $5,000 for express\n  return window violations.",
        ),
        make_indexed(owner, "doc", 1, 0.0, "Page 5 mentions 000 unrelated codes."),
        dup_chunk,
    ];
    let phrase_hits = bm25_search("\"express return window\"", &bm25_corp, 5);
    assert_eq!(phrase_hits.len(), 1);
    assert_eq!(phrase_hits[0].ordinal, Some(0));
    let money_hits = bm25_search("$5,000", &bm25_corp, 5);
    assert_eq!(money_hits.len(), 1);
    assert_eq!(money_hits[0].ordinal, Some(0));
    assert_eq!(tokenize_lexical("Company's don't"), vec!["company", "don"]);

    // 3. Tightened adaptive classification avoids false positives on plain 2-digit numbers, "and/or", and bare "code".
    assert_eq!(
        classify_query_strategy("What happens after 30 days?", 1, true),
        RetrievalStrategy::FocusedHybrid
    );
    assert_eq!(
        classify_query_strategy("What is the refund and/or exchange rule?", 1, true),
        RetrievalStrategy::FocusedHybrid
    );
    assert_eq!(
        classify_query_strategy("What is the dress code?", 1, true),
        RetrievalStrategy::FocusedHybrid
    );
    assert_eq!(
        classify_query_strategy("List all pages of the report", 1, true),
        RetrievalStrategy::BroadCoverage
    );

    // 4. BroadCoverage retains START and END under tight token budget pressure.
    let long_doc: Vec<IndexedEvidence> = (0..20)
        .map(|i| {
            let mut item = make_indexed(owner, "manual", i, 0.0, &"x".repeat(600));
            item.evidence.token_count = 200;
            item
        })
        .collect();
    let primary_strat = stratified_sample_chunks(&long_doc, 10);
    let backfill_strat = stratified_sample_chunks(&long_doc, 14);
    let combined = select_coverage_and_hybrid(primary_strat, backfill_strat, Vec::new(), 14);
    let scope_manual = RetrievalScope {
        owner_id: owner,
        pinned_sources: vec![SourceRevisionRef {
            source_id: "manual".to_owned(),
            revision: 1,
        }],
        profile_id: "embed-v1".to_owned(),
    };
    let budget_cfg = RagConfig {
        evidence_token_budget: 1_200, // fits ~5 passages out of 14
        ..RagConfig::default()
    };
    let ctx = assemble_grounded_context_indexed(
        &scope_manual,
        combined,
        Vec::new(),
        &budget_cfg,
        AssemblyOptions {
            target_passages: 14,
            max_neighbor_seeds: 0,
            preserve_primary_order: true,
            order_by_ordinal: true,
        },
        "Summarize this document",
    );
    let GroundedContext::Ready {
        sources,
        truncated_for_budget,
        ..
    } = ctx
    else {
        panic!("expected Ready context");
    };
    assert!(truncated_for_budget);
    assert!(sources.len() < 14);
    assert_eq!(sources.first().and_then(|s| s.page), Some(1));
    assert_eq!(sources.last().and_then(|s| s.page), Some(20));

    // 5. Neighbor ordering keeps top seed's immediate neighbors ahead of lower-ranked seed's smaller ordinals.
    let seeds = vec![
        make_indexed(owner, "doc", 50, 0.99, "top seed"),
        make_indexed(owner, "doc", 2, 0.70, "lower seed"),
    ];
    let local_nbrs = vec![
        make_indexed(owner, "doc", 1, 0.0, "lower before"),
        make_indexed(owner, "doc", 3, 0.0, "lower after"),
        make_indexed(owner, "doc", 49, 0.0, "top before"),
        make_indexed(owner, "doc", 51, 0.0, "top after"),
    ];
    let ordered = order_neighbors_by_seed_priority(&seeds, &local_nbrs, &[], &BTreeSet::new(), 1);
    let ords: Vec<u32> = ordered.iter().filter_map(|i| i.ordinal).collect();
    assert_eq!(ords, vec![49, 51, 1, 3]);

    // 6. Multi-source comparison merges per-source dense hits by cosine score (no alphabetical noise promotion).
    let chat_cmp = Arc::new(RecordingChatProvider::new("Best match is [S1] vs [S2]."));
    let engine_cmp = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(ConfigurableRetriever {
            dense_hits: vec![
                make_indexed(owner, "doc_a", 0, 0.30, "low relevance noise"),
                make_indexed(owner, "doc_z", 0, 0.95, "exact authoritative clause"),
            ],
            ..ConfigurableRetriever::default()
        }),
        Arc::clone(&chat_cmp) as Arc<dyn ChatProvider>,
        RagConfig {
            hybrid_enabled: false,
            ..RagConfig::default()
        },
    );
    let cmp_events = engine_cmp
        .execute(
            sample_request(owner, &["doc_a", "doc_z"], "Compare doc A and doc Z"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    let cited_order: Vec<(String, String)> = cmp_events
        .iter()
        .filter_map(|e| match &e.payload {
            EngineEventPayload::Citation {
                source_ref,
                source_id,
                ..
            } => Some((source_ref.clone(), source_id.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        cited_order.first(),
        Some(&("S1".to_owned(), "doc_z".to_owned()))
    );
    assert_eq!(
        cited_order.get(1),
        Some(&("S2".to_owned(), "doc_a".to_owned()))
    );

    // 7. BroadCoverage emits COVERAGE_PARTIAL alongside HYBRID_DEGRADED on coverage outage.
    let engine_broad_deg = RagEngine::new(
        Arc::new(StubEmbedder {
            profile: "embed-v1".to_owned(),
            dims: 3,
            vector: vec![0.1, 0.2, 0.3],
        }),
        Arc::new(ConfigurableRetriever {
            dense_hits: vec![make_indexed(owner, "manual", 0, 0.9, "Intro chunk.")],
            coverage_error: Some(RetrievalError::Unavailable {
                reason: "scroll down".to_owned(),
            }),
            ..ConfigurableRetriever::default()
        }),
        Arc::new(RecordingChatProvider::new("Partial summary [S1].")),
        RagConfig::default(),
    );
    let deg_events = engine_broad_deg
        .execute(
            sample_request(owner, &["manual"], "Summarize this document"),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_default();
    assert!(deg_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::Warning { code, .. } if code == "HYBRID_DEGRADED"
    )));
    assert!(deg_events.iter().any(|e| matches!(
        &e.payload,
        EngineEventPayload::Warning { code, .. } if code == "COVERAGE_PARTIAL"
    )));
}
