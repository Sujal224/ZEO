//! ZEO backend application infrastructure (Phase 03.1 foundation).
//!
//! Responsibilities in this milestone:
//! - Validated configuration loading
//! - Structured redacted error handling
//! - Structured tracing & sanitized request ID propagation
//! - Baseline HTTP security headers, body limits, and request timeouts
//! - Process liveness (`/health`) and honest readiness (`/ready`) probes
//! - Graceful shutdown coordination via `CancellationToken`

pub mod app;
pub mod config;
pub mod error;
pub mod routes;
pub mod shutdown;
pub mod state;
pub mod telemetry;

pub use app::build_router;
pub use config::{AppConfig, AppEnv, ConfigError, LogFormat};
pub use error::{AppError, ErrorBody, ErrorCode, ErrorEnvelope};
pub use state::{AppState, DatabaseStatus};
