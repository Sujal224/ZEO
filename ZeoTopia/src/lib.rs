//! ZEO intelligence engine core and typed execution boundary.
//!
//! Responsibilities:
//! - Provider-neutral execution boundary (`EnginePort`, `EngineRequest`, `EngineStreamEvent`)
//! - Provider-neutral embedding contract and batch validation (`embeddings`)
//! - Pure RAG retrieval port, authorization defense-in-depth, and prompt assembly (`rag`)
//! - Streaming citation marker validation and grounding classification (`citation`)
//! - Provider-neutral streaming chat port and `RagEngine` orchestrator (`chat`)
//! - Bounded document extraction and deterministic chunking (`ingestion`)
//! - CSV/XLSX snapshot import, allowlist AST SQL validator, safe SQL compiler,
//!   and sandboxed read-only SQLite snapshot executor (`analytics`)
//!
//! Architectural rule: no Axum, HTTP transport, Qdrant client, provider secrets,
//! or operational `sqlx` repositories belong in this crate.

pub mod analytics;
pub mod chat;
pub mod citation;
pub mod embeddings;
pub mod error;
pub mod ingestion;
pub mod port;
pub mod rag;
pub mod retrieval;
pub mod types;
pub mod util;

pub use chat::{
    ChatChunk, ChatCompletionRequest, ChatMessage, ChatProvider, ChatProviderError, ChatRole,
    RagEngine,
};
pub use citation::{
    CitationError, CitationFinish, CitationStreamValidator, GroundingReport, GroundingStatus,
    assess_grounding, looks_like_abstention,
};
pub use embeddings::{
    Embedder, EmbedderStatus, EmbeddingError, UnconfiguredEmbedder, validate_embedding_batch,
    validate_embedding_query,
};
pub use error::EngineError;
pub use ingestion::{
    ExtractedSegment, ExtractionResult, IngestionError, IngestionKind, IngestionLimits,
};
pub use port::{EngineHealth, EnginePort, UnavailableEngine};
pub use rag::{
    AssemblyOptions, CoverageBatch, EvidenceRetriever, GROUNDED_SYSTEM_PROMPT, GroundedContext,
    IndexedEvidence, NO_EVIDENCE_ABSTENTION_TEXT, RagConfig, RetrievalError, RetrievalScope,
    RetrievedEvidence, SelectedSource, assemble_grounded_context,
    assemble_grounded_context_indexed, build_grounded_messages, estimate_tokens,
    is_authorized_evidence,
};
pub use retrieval::{
    RetrievalPlan, RetrievalStrategy, bm25_search, classify_query_strategy,
    collect_local_neighbors, compute_missing_neighbors, order_neighbors_by_seed_priority,
    plan_retrieval, reciprocal_rank_fusion, select_coverage_and_hybrid, stratified_sample_chunks,
    tokenize_lexical,
};
pub use types::{
    EngineEventPayload, EngineMode, EngineRequest, EngineStreamEvent, ExecutionBudget,
    ExecutionScope, ModelAlias, OutcomeKind, OutputKind, RunId, SourceRevisionRef,
};
