//! Provider-neutral model slot discovery endpoint (`GET /api/v1/models`).

use axum::Json;
use axum::extract::{Extension, State};
use http::HeaderMap;
use serde::Serialize;
use zeo_engine::EngineHealth;
use zeo_security::RequestId;

use crate::auth::authenticate_session;
use crate::error::AppError;
use crate::state::AppState;

/// One provider-neutral model alias entry (never exposes provider keys or URLs).
#[derive(Debug, Serialize)]
pub struct ModelSlotView {
    pub alias: &'static str,
    pub label: &'static str,
    pub status: &'static str,
    pub capabilities: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Response returned by `GET /api/v1/models`.
#[derive(Debug, Serialize)]
pub struct ModelsResponse {
    pub models: Vec<ModelSlotView>,
}

/// `GET /api/v1/models` — reports available model aliases and honest engine health.
pub async fn list_models(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
) -> Result<Json<ModelsResponse>, AppError> {
    let _session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;

    let (status, detail) = match state.engine.health() {
        EngineHealth::Ready => ("ready", None),
        EngineHealth::Unavailable { reason } => ("unavailable", Some(reason)),
    };

    let models = vec![
        ModelSlotView {
            alias: "auto",
            label: "Auto",
            status,
            capabilities: vec!["text", "citations"],
            detail: detail.clone(),
        },
        ModelSlotView {
            alias: "primary",
            label: "Primary",
            status,
            capabilities: vec!["text", "citations", "streaming"],
            detail: detail.clone(),
        },
        ModelSlotView {
            alias: "alternate",
            label: "Alternate",
            status,
            capabilities: vec!["text", "citations", "streaming"],
            detail,
        },
    ];

    Ok(Json(ModelsResponse { models }))
}
