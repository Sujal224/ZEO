//! Typed boundary for the future ZEO intelligence engine.
//!
//! No RAG, embeddings, reranking, model inference, analytical execution,
//! HTTP transport types, SQL rows, or provider-specific JSON belong in this crate.

pub mod error;
pub mod port;
pub mod types;

pub use error::EngineError;
pub use port::{EngineHealth, EnginePort, UnavailableEngine};
pub use types::{
    EngineEventPayload, EngineMode, EngineRequest, EngineStreamEvent, ExecutionBudget,
    ExecutionScope, ModelAlias, OutcomeKind, OutputKind, RunId, SourceRevisionRef,
};
