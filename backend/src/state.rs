//! Shared immutable application state injected into Axum handlers.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use zeo_engine::EnginePort;

use crate::config::AppConfig;

/// Honest database readiness state before SQLx is introduced in Phase 03.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseStatus {
    /// Database pool is not yet initialized in this milestone.
    NotConfigured,
    /// Database connection and migrations verified.
    Ready,
    /// Database connectivity failed.
    Unavailable { reason: String },
}

/// Shared runtime dependencies passed to every route handler.
#[derive(Debug, Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub engine: Arc<dyn EnginePort>,
    pub database: DatabaseStatus,
    pub shutdown: CancellationToken,
    pub service_name: &'static str,
    pub version: &'static str,
}

impl AppState {
    /// Construct Phase 03.1 application state.
    #[must_use]
    pub fn new(
        config: Arc<AppConfig>,
        engine: Arc<dyn EnginePort>,
        database: DatabaseStatus,
        shutdown: CancellationToken,
    ) -> Self {
        Self {
            config,
            engine,
            database,
            shutdown,
            service_name: env!("CARGO_PKG_NAME"),
            version: env!("CARGO_PKG_VERSION"),
        }
    }
}
