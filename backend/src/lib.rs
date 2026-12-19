//! ZEO backend application infrastructure (Phase 03.1 + 03.2 + 03.2b + 03.3).
//!
//! Responsibilities through Phase 03.3:
//! - Validated configuration loading
//! - Structured redacted error handling (`Agent.md` Section 6)
//! - Structured tracing & sanitized request ID propagation
//! - Baseline HTTP security headers, body limits, and request timeouts
//! - Qdrant primary knowledge & retrieval store (REST/HTTP adapter)
//! - Lightweight SQLite WAL operational database, foreign-key enforcement, and migrations
//! - Owner-scoped SQLite repositories (auth, documents, conversations, runs, metrics, audit)
//! - Server-side session cookies, deterministic HMAC CSRF derivation, and Origin checks
//! - Versioned `/api/v1` routes + embedded OpenAPI 3.1 contract (`contracts/openapi.yaml`)
//! - Bounded SSE streaming with monotonic sequence IDs, heartbeats, cancellation & atomic commit
//! - Process liveness (`/health`) and live readiness (`/ready`) probes
//! - Graceful shutdown coordination via `CancellationToken`

pub mod app;
pub mod auth;
pub mod blob_store;
pub mod clock;
pub mod config;
pub mod db;
pub mod embeddings;
pub mod error;
pub mod ingestion;
pub mod knowledge;
pub mod repositories;
pub mod routes;
pub mod shutdown;
pub mod state;
pub mod streaming;
pub mod telemetry;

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
pub use embeddings::{
    Embedder, EmbedderStatus, EmbeddingError, UnconfiguredEmbedder, validate_embedding_batch,
};
pub use error::{AppError, ErrorBody, ErrorCode, ErrorEnvelope};
pub use ingestion::{
    ExtractedSegment, ExtractionResult, IngestionError, IngestionKind, IngestionLimits,
};
pub use knowledge::{
    KnowledgeChunk, KnowledgeError, KnowledgeHit, KnowledgeSearchScope, KnowledgeStatus,
    KnowledgeStore, QdrantKnowledgeStore, UnconfiguredKnowledgeStore,
};
pub use state::{AppState, DatabaseStatus};
pub use streaming::ActiveRuns;
