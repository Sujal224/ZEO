//! ZEO backend application infrastructure (Phase 03.1 + Phase 03.2 + Phase 03.2b).
//!
//! Responsibilities through Phase 03.2b:
//! - Validated configuration loading
//! - Structured redacted error handling
//! - Structured tracing & sanitized request ID propagation
//! - Baseline HTTP security headers, body limits, and request timeouts
//! - Qdrant primary knowledge & retrieval store (REST/HTTP adapter)
//! - Lightweight SQLite WAL operational database, foreign-key enforcement, and migrations
//! - Process liveness (`/health`) and live readiness (`/ready`) probes
//! - Graceful shutdown coordination via `CancellationToken`

pub mod app;
pub mod config;
pub mod db;
pub mod error;
pub mod knowledge;
pub mod routes;
pub mod shutdown;
pub mod state;
pub mod telemetry;

pub use app::build_router;
pub use config::{AppConfig, AppEnv, ConfigError, LogFormat};
pub use db::{Database, DatabaseError};
pub use error::{AppError, ErrorBody, ErrorCode, ErrorEnvelope};
pub use knowledge::{
    KnowledgeChunk, KnowledgeError, KnowledgeHit, KnowledgeSearchScope, KnowledgeStatus,
    KnowledgeStore, QdrantKnowledgeStore, UnconfiguredKnowledgeStore,
};
pub use state::{AppState, DatabaseStatus};
