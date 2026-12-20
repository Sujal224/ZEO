//! Provider- and transport-agnostic domain contracts aligned with `frontend/src/lib/schemas.ts`.

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeo_security::{OwnerId, ToolPolicy};

/// Current schema version for engine/stream events (Agent.md Section 6).
pub const EVENT_SCHEMA_VERSION: u8 = 1;

/// Opaque run identifier (128-bit UUIDv4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(Uuid);

impl RunId {
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::new_v4())
    }

    #[must_use]
    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Allowed execution modes matching `frontend/src/lib/schemas.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineMode {
    Auto,
    Chat,
    Documents,
    Analytics,
    Mixed,
    Image,
}

/// Provider-neutral model slot aliases matching `frontend/src/lib/schemas.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelAlias {
    Auto,
    Primary,
    Alternate,
}

/// Allowed requested outputs matching `frontend/src/lib/schemas.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputKind {
    Text,
    Citations,
    Table,
    Chart,
    Image,
}

/// Terminal outcome categories matching `Agent.md` Section 5 & 6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    Answer,
    Clarification,
    Abstention,
    Partial,
}

/// Pinned immutable document/dataset revision authorized for one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRevisionRef {
    pub source_id: String,
    pub revision: u32,
}

/// Authorized execution context constructed by the backend before calling the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionScope {
    pub owner_id: OwnerId,
    pub run_id: RunId,
    pub pinned_sources: Vec<SourceRevisionRef>,
    pub tool_policy: ToolPolicy,
}

/// Bounded per-run execution limits (defaults align with `Agent.md` Section 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionBudget {
    pub max_tool_invocations: u32,
    pub max_chat_calls: u32,
    pub deadline: Duration,
}

impl Default for ExecutionBudget {
    fn default() -> Self {
        Self {
            max_tool_invocations: 4,
            max_chat_calls: 2,
            deadline: Duration::from_secs(60),
        }
    }
}

/// Provider-neutral request passed across `EnginePort`.
#[derive(Debug, Clone)]
pub struct EngineRequest {
    pub scope: ExecutionScope,
    pub mode: EngineMode,
    pub model: ModelAlias,
    pub allow_fallback: bool,
    pub outputs: Vec<OutputKind>,
    pub message: String,
    pub budget: ExecutionBudget,
}

/// Versioned, sequenced event emitted by the engine independently of HTTP SSE framing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineStreamEvent {
    pub seq: u64,
    pub v: u8,
    pub run_id: RunId,
    #[serde(flatten)]
    pub payload: EngineEventPayload,
}

/// Discriminated union matching `frontend/src/lib/schemas.ts` event `type` tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum EngineEventPayload {
    #[serde(rename = "run.started")]
    RunStarted { model: String, mode: EngineMode },
    #[serde(rename = "stage")]
    Stage { name: String },
    #[serde(rename = "citation")]
    Citation {
        #[serde(rename = "ref")]
        source_ref: String,
        source_id: String,
        revision: u32,
        #[serde(skip)]
        chunk_id: String,
        #[serde(skip)]
        qdrant_point_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        page: Option<u32>,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        locator: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        excerpt: Option<String>,
    },
    #[serde(rename = "text.delta")]
    TextDelta { text: String },
    #[serde(rename = "warning")]
    Warning { code: String, message: String },
    #[serde(rename = "metrics")]
    Metrics {
        retrieval_ms: Option<u64>,
        ttft_ms: Option<u64>,
        output_tokens: Option<u64>,
    },
    #[serde(rename = "run.completed")]
    RunCompleted {
        outcome: OutcomeKind,
        message_id: String,
        source_refs: Vec<String>,
    },
    #[serde(rename = "run.failed")]
    RunFailed { code: String, retryable: bool },
    #[serde(rename = "run.cancelled")]
    RunCancelled { reason: String },
}
