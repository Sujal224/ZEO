//! ZEO backend application infrastructure.
//!
//! Pure intelligence, parsing, chunking, embeddings contracts, AST SQL validation,
//! safe SQL compilation, and isolated snapshot analytics live in `zeo-engine`.
//! This crate owns HTTP transport, auth/CSRF, SQLite operational repositories,
//! private `BlobStore`, Qdrant client, durable job workers, SSE framing, and lifecycle.

pub mod analytics;
pub mod app;
pub mod auth;
pub mod blob_store;
pub mod clock;
pub mod config;
pub mod db;
pub mod error;
pub mod http_chat;
pub mod http_embedder;
pub mod http_schema_planner;
pub mod ingestion_worker;
pub mod knowledge;
pub mod rag_adapter;
pub mod repositories;
pub mod routes;
pub mod shutdown;
pub mod state;
pub mod streaming;
pub mod telemetry;

// Clean re-exports from `zeo-engine` so backend callers & tests stay concise.
pub use zeo_engine::{embeddings, ingestion};

pub use analytics::MODEL_PLAN_TIMEOUT;
pub use app::build_router;
pub use auth::{
    AuthSession, CSRF_HEADER_NAME, EDGE_SIGNATURE_HEADER, IDEMPOTENCY_KEY_HEADER, IssuedSession,
    SESSION_COOKIE_NAME, issue_session,
};
pub use blob_store::{
    BlobStatus, BlobStore, BlobStoreError, LocalBlobStore, StoredBlob, UnconfiguredBlobStore,
    generate_blob_key, validate_blob_key,
};
pub use config::{AppConfig, AppEnv, ConfigError, LogFormat};
pub use db::{Database, DatabaseError};
pub use error::{AppError, ErrorBody, ErrorCode, ErrorEnvelope};
pub use http_chat::{HttpChatConfig, HttpChatProvider};
pub use http_embedder::{HttpEmbedder, HttpEmbedderConfig};
pub use http_schema_planner::{HttpSchemaPlanner, HttpSchemaPlannerConfig};
pub use knowledge::{
    KnowledgeChunk, KnowledgeError, KnowledgeHit, KnowledgeSearchScope, KnowledgeStatus,
    KnowledgeStore, QdrantKnowledgeStore, UnconfiguredKnowledgeStore,
};
pub use rag_adapter::KnowledgeStoreRetriever;
pub use state::{AppState, DatabaseStatus};
pub use streaming::ActiveRuns;
pub use zeo_engine::{
    Embedder, EmbedderStatus, EmbeddingError, ExtractedSegment, ExtractionResult, IngestionError,
    IngestionKind, IngestionLimits, UnconfiguredEmbedder, validate_embedding_batch,
};
