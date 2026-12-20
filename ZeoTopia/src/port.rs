//! Object-safe execution port between the Rust backend and the future ZEO intelligence engine.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::EngineError;
use crate::types::{EngineRequest, EngineStreamEvent};

/// Boxed `Send` future alias keeping `EnginePort` object-safe without extra proc-macro deps.
pub type EngineFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Honest health status reported by an `EnginePort` implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineHealth {
    /// Engine is initialized and able to accept execution requests.
    Ready,
    /// Engine is not configured or cannot accept execution requests.
    Unavailable { reason: String },
}

/// Typed boundary separating backend application infrastructure from intelligence execution.
pub trait EnginePort: Send + Sync + fmt::Debug {
    /// Report current engine readiness without initiating billable work.
    fn health(&self) -> EngineHealth;

    /// Execute one authorized run, respecting cancellation and returning either
    /// collected domain events or a typed error.
    fn execute<'a>(
        &'a self,
        request: EngineRequest,
        cancel: CancellationToken,
    ) -> EngineFuture<'a, Result<Vec<EngineStreamEvent>, EngineError>>;

    /// Execute one authorized run streaming events incrementally over a bounded channel.
    ///
    /// Slow consumers apply real backpressure via `tx.send().await`. Dropping the receiver
    /// stops execution cleanly. Implementations that do not override this fall back to `execute`.
    fn execute_stream<'a>(
        &'a self,
        request: EngineRequest,
        cancel: CancellationToken,
        tx: mpsc::Sender<EngineStreamEvent>,
    ) -> EngineFuture<'a, Result<(), EngineError>> {
        Box::pin(async move {
            let events = self.execute(request, cancel).await?;
            for event in events {
                if tx.send(event).await.is_err() {
                    return Err(EngineError::Cancelled);
                }
            }
            Ok(())
        })
    }
}

/// Default Phase 03.1 implementation returned until the real ZEO intelligence engine is wired.
///
/// Always reports unavailable and never fabricates successful execution.
#[derive(Debug, Clone)]
pub struct UnavailableEngine {
    reason: String,
}

impl UnavailableEngine {
    /// Construct an unavailable engine handle with a safe, non-sensitive explanation.
    #[must_use]
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl Default for UnavailableEngine {
    fn default() -> Self {
        Self::new("intelligence engine is not integrated in Phase 03.1")
    }
}

impl EnginePort for UnavailableEngine {
    fn health(&self) -> EngineHealth {
        EngineHealth::Unavailable {
            reason: self.reason.clone(),
        }
    }

    fn execute<'a>(
        &'a self,
        _request: EngineRequest,
        _cancel: CancellationToken,
    ) -> EngineFuture<'a, Result<Vec<EngineStreamEvent>, EngineError>> {
        let reason = self.reason.clone();
        Box::pin(async move { Err(EngineError::Unavailable { reason }) })
    }
}
