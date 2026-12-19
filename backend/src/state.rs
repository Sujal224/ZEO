//! Shared immutable application state injected into Axum handlers.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use zeo_engine::EnginePort;

use crate::config::AppConfig;
use crate::db::Database;
use crate::knowledge::{KnowledgeStatus, KnowledgeStore, UnconfiguredKnowledgeStore};
use crate::streaming::ActiveRuns;

/// Database readiness status reported by `GET /ready`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseStatus {
    /// Database pool is not yet initialized.
    NotConfigured,
    /// Database connectivity and `foreign_keys` pragma verified.
    Ready,
    /// Database connectivity or integrity probe failed.
    Unavailable { reason: String },
}

/// Shared runtime dependencies passed to every route handler.
#[derive(Debug, Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub engine: Arc<dyn EnginePort>,
    pub knowledge: Arc<dyn KnowledgeStore>,
    pub db: Option<Database>,
    pub database: DatabaseStatus,
    pub active_runs: ActiveRuns,
    pub shutdown: CancellationToken,
    pub service_name: &'static str,
    pub version: &'static str,
}

impl AppState {
    /// Construct application state with an explicit static `DatabaseStatus`
    /// (useful before connecting or in unit tests without a real SQLite pool).
    /// Defaults `knowledge` to `UnconfiguredKnowledgeStore`.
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
            knowledge: Arc::new(UnconfiguredKnowledgeStore),
            db: None,
            database,
            active_runs: ActiveRuns::default(),
            shutdown,
            service_name: env!("CARGO_PKG_NAME"),
            version: env!("CARGO_PKG_VERSION"),
        }
    }

    /// Attach a primary Qdrant (or test stub) `KnowledgeStore`.
    #[must_use]
    pub fn with_knowledge(mut self, knowledge: Arc<dyn KnowledgeStore>) -> Self {
        self.knowledge = knowledge;
        self
    }

    /// Attach a live SQLite `Database` pool so `GET /ready` executes live probes.
    #[must_use]
    pub fn with_database(mut self, db: Database) -> Self {
        self.db = Some(db);
        self.database = DatabaseStatus::Ready;
        self
    }

    /// Evaluate live database readiness when a pool is attached, else return the fallback status.
    pub async fn database_status(&self) -> DatabaseStatus {
        match &self.db {
            Some(db) => db.check_health().await,
            None => self.database.clone(),
        }
    }

    /// Evaluate live Qdrant knowledge layer readiness.
    pub async fn knowledge_status(&self) -> KnowledgeStatus {
        self.knowledge.health().await
    }
}
