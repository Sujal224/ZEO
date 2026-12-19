//! ZEO intelligence engine core and typed execution boundary.
//!
//! Responsibilities:
//! - Provider-neutral execution boundary (`EnginePort`, `EngineRequest`, `EngineStreamEvent`)
//! - Provider-neutral embedding contract and batch validation (`embeddings`)
//! - Bounded document extraction and deterministic chunking (`ingestion`)
//! - CSV/XLSX snapshot import, allowlist AST SQL validator, safe SQL compiler,
//!   and sandboxed read-only SQLite snapshot executor (`analytics`)
//!
//! Architectural rule: no Axum, HTTP transport, Qdrant client, provider secrets,
//! or operational `sqlx` repositories belong in this crate.

pub mod analytics;
pub mod embeddings;
pub mod error;
pub mod ingestion;
pub mod port;
pub mod types;
pub mod util;

pub use embeddings::{
    Embedder, EmbedderStatus, EmbeddingError, UnconfiguredEmbedder, validate_embedding_batch,
};
pub use error::EngineError;
pub use ingestion::{
    ExtractedSegment, ExtractionResult, IngestionError, IngestionKind, IngestionLimits,
};
pub use port::{EngineHealth, EnginePort, UnavailableEngine};
pub use types::{
    EngineEventPayload, EngineMode, EngineRequest, EngineStreamEvent, ExecutionBudget,
    ExecutionScope, ModelAlias, OutcomeKind, OutputKind, RunId, SourceRevisionRef,
};
