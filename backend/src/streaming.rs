//! Bounded Server-Sent Events (SSE) framing, active-run cancellation registry,
//! and atomic terminal commit guarantees (`Agent.md` Section 6).
//!
//! Frame format matches `frontend/src/lib/sse.ts`:
//! ```text
//! id: 1
//! event: run.started
//! data: {"v":1,"type":"run.started","run_id":"...","model":"primary","mode":"documents"}
//!
//! ```

use std::collections::HashMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::response::Response;
use futures_core::Stream;
use http::StatusCode;
use http::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderName, HeaderValue};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeo_engine::types::EVENT_SCHEMA_VERSION;
use zeo_engine::{EngineEventPayload, EngineMode, RunId};
use zeo_security::OwnerId;

const X_ACCEL_BUFFERING: HeaderName = HeaderName::from_static("x-accel-buffering");
/// Bounded channel capacity for outbound SSE frames (prevents unbounded buffering).
pub const SSE_CHANNEL_CAPACITY: usize = 32;
/// Maximum simultaneous active chat/SSE runs allowed per owner.
pub const MAX_ACTIVE_RUNS_PER_OWNER: usize = 2;
/// Maximum simultaneous active chat/SSE runs allowed globally on a single host.
pub const MAX_ACTIVE_RUNS_GLOBAL: usize = 4;

type ActiveRunEntry = (Option<OwnerId>, CancellationToken);

/// Thread-safe registry tracking cancellation tokens for in-flight runs.
#[derive(Debug, Clone, Default)]
pub struct ActiveRuns {
    inner: Arc<Mutex<HashMap<String, ActiveRunEntry>>>,
}

impl ActiveRuns {
    /// Register an active run and return its cancellation token.
    #[must_use]
    pub fn register(&self, run_id: &str, parent_shutdown: &CancellationToken) -> CancellationToken {
        let token = parent_shutdown.child_token();
        if let Ok(mut guard) = self.inner.lock() {
            guard.insert(run_id.to_owned(), (None, token.clone()));
        }
        token
    }

    /// Register an active run bound to `owner_id` so logout/revocation cancels it immediately.
    #[must_use]
    pub fn register_owned(
        &self,
        run_id: &str,
        owner_id: OwnerId,
        parent_shutdown: &CancellationToken,
    ) -> CancellationToken {
        let token = parent_shutdown.child_token();
        if let Ok(mut guard) = self.inner.lock() {
            guard.insert(run_id.to_owned(), (Some(owner_id), token.clone()));
        }
        token
    }

    /// Register an active run only when both per-owner and global concurrency caps allow it.
    /// Returns `None` when capacity is exhausted (caller should emit `429 RATE_LIMITED`).
    #[must_use]
    pub fn try_register_owned(
        &self,
        run_id: &str,
        owner_id: OwnerId,
        parent_shutdown: &CancellationToken,
        max_per_owner: usize,
        max_global: usize,
    ) -> Option<CancellationToken> {
        let Ok(mut guard) = self.inner.lock() else {
            return None;
        };
        if guard.len() >= max_global {
            return None;
        }
        let owner_count = guard
            .values()
            .filter(|(run_owner, _)| *run_owner == Some(owner_id))
            .count();
        if owner_count >= max_per_owner {
            return None;
        }
        let token = parent_shutdown.child_token();
        guard.insert(run_id.to_owned(), (Some(owner_id), token.clone()));
        Some(token)
    }

    /// Return the current number of active runs for `owner_id`.
    #[must_use]
    pub fn active_count_for_owner(&self, owner_id: OwnerId) -> usize {
        self.inner.lock().map_or(0, |guard| {
            guard
                .values()
                .filter(|(run_owner, _)| *run_owner == Some(owner_id))
                .count()
        })
    }

    /// Return the total number of active runs across all owners.
    #[must_use]
    pub fn active_count_total(&self) -> usize {
        self.inner.lock().map_or(0, |guard| guard.len())
    }

    /// Cancel every in-flight run belonging to `owner_id` (returns number cancelled).
    #[must_use]
    pub fn cancel_owner(&self, owner_id: OwnerId) -> usize {
        let mut count = 0;
        if let Ok(guard) = self.inner.lock() {
            for (run_owner, token) in guard.values() {
                if *run_owner == Some(owner_id) {
                    token.cancel();
                    count += 1;
                }
            }
        }
        count
    }

    /// Trigger cancellation for an in-flight run (returns `true` if one was active).
    #[must_use]
    pub fn cancel(&self, run_id: &str) -> bool {
        if let Ok(guard) = self.inner.lock()
            && let Some((_, token)) = guard.get(run_id)
        {
            token.cancel();
            return true;
        }
        false
    }

    /// Remove a finished or dropped run from the registry.
    pub fn remove(&self, run_id: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.remove(run_id);
        }
    }
}

/// Format one SSE event frame with monotonic `id`, `event`, and JSON `data`.
#[must_use]
pub fn format_sse_event(seq: u64, event_name: &str, data: &Value) -> Bytes {
    let json_text = data.to_string();
    Bytes::from(format!(
        "id: {seq}\nevent: {event_name}\ndata: {json_text}\n\n"
    ))
}

/// Format an SSE comment heartbeat (`: keep-alive\n\n`).
#[must_use]
pub fn format_sse_heartbeat() -> Bytes {
    Bytes::from_static(b": keep-alive\n\n")
}

/// Extract the wire `event:` name and JSON body (including `v`, `type`, `run_id`)
/// from an `EngineEventPayload`.
#[must_use]
pub fn encode_engine_event(run_id: &RunId, payload: &EngineEventPayload) -> (&'static str, Value) {
    let event_name = match payload {
        EngineEventPayload::RunStarted { .. } => "run.started",
        EngineEventPayload::Stage { .. } => "stage",
        EngineEventPayload::Citation { .. } => "citation",
        EngineEventPayload::TextDelta { .. } => "text.delta",
        EngineEventPayload::Warning { .. } => "warning",
        EngineEventPayload::Metrics { .. } => "metrics",
        EngineEventPayload::RunCompleted { .. } => "run.completed",
        EngineEventPayload::RunFailed { .. } => "run.failed",
        EngineEventPayload::RunCancelled { .. } => "run.cancelled",
    };

    let mut obj = serde_json::to_value(payload).unwrap_or_else(|_| json!({ "type": event_name }));
    if let Some(map) = obj.as_object_mut() {
        map.insert("v".to_owned(), json!(EVENT_SCHEMA_VERSION));
        map.insert("run_id".to_owned(), json!(run_id.to_string()));
    }
    (event_name, obj)
}

/// Build the JSON payload for `run.started`.
#[must_use]
pub fn run_started_payload(run_id: &str, model: &str, mode: EngineMode) -> Value {
    json!({
        "v": EVENT_SCHEMA_VERSION,
        "type": "run.started",
        "run_id": run_id,
        "model": model,
        "mode": mode,
    })
}

/// Build the JSON payload for `stage`.
#[must_use]
pub fn stage_payload(run_id: &str, name: &str) -> Value {
    json!({
        "v": EVENT_SCHEMA_VERSION,
        "type": "stage",
        "run_id": run_id,
        "name": name,
    })
}

/// Build the JSON payload for `run.failed`.
#[must_use]
pub fn run_failed_payload(run_id: &str, code: &str, retryable: bool) -> Value {
    json!({
        "v": EVENT_SCHEMA_VERSION,
        "type": "run.failed",
        "run_id": run_id,
        "code": code,
        "retryable": retryable,
    })
}

/// Build the JSON payload for `run.cancelled`.
#[must_use]
pub fn run_cancelled_payload(run_id: &str, reason: &str) -> Value {
    json!({
        "v": EVENT_SCHEMA_VERSION,
        "type": "run.cancelled",
        "run_id": run_id,
        "reason": reason,
    })
}

/// Build the JSON payload for `run.completed`.
#[must_use]
pub fn run_completed_payload(
    run_id: &str,
    outcome: &str,
    message_id: &str,
    source_refs: &[String],
) -> Value {
    json!({
        "v": EVENT_SCHEMA_VERSION,
        "type": "run.completed",
        "run_id": run_id,
        "outcome": outcome,
        "message_id": message_id,
        "source_refs": source_refs,
    })
}

/// Stream wrapper that signals client disconnect by cancelling the run's token on drop.
struct ReceiverCancelStream {
    rx: mpsc::Receiver<Bytes>,
    cancel_on_drop: CancellationToken,
    run_id: String,
    active_runs: ActiveRuns,
}

impl Stream for ReceiverCancelStream {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx).map(|opt| opt.map(Ok))
    }
}

impl Drop for ReceiverCancelStream {
    fn drop(&mut self) {
        self.cancel_on_drop.cancel();
        self.active_runs.remove(&self.run_id);
    }
}

/// Wrap a bounded SSE receiver in an HTTP `200 text/event-stream` response with
/// buffering disabled and `Cache-Control: no-store`.
#[must_use]
pub fn sse_response(
    rx: mpsc::Receiver<Bytes>,
    cancel_on_drop: CancellationToken,
    run_id: String,
    active_runs: ActiveRuns,
) -> Response {
    let stream = ReceiverCancelStream {
        rx,
        cancel_on_drop,
        run_id,
        active_runs,
    };
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(X_ACCEL_BUFFERING, HeaderValue::from_static("no"));
    response
}
