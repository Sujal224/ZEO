//! Provider-neutral model slot discovery endpoint (`GET /api/v1/models`).
//!
//! Reports ONLY genuinely configured model slots — never fabricates unconfigured
//! providers and never exposes API keys or upstream URLs.

use axum::Json;
use axum::extract::{Extension, State};
use http::HeaderMap;
use serde::Serialize;
use zeo_engine::EngineHealth;
use zeo_security::RequestId;

use crate::auth::authenticate_session;
use crate::error::AppError;
use crate::state::AppState;

/// One real configured model slot (never exposes provider keys or URLs).
#[derive(Debug, Serialize)]
pub struct ModelSlotView {
    pub alias: &'static str,
    pub label: String,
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

/// `GET /api/v1/models` — reports only configured model slots and honest readiness.
pub async fn list_models(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
) -> Result<Json<ModelsResponse>, AppError> {
    let _session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;

    let is_ready = matches!(state.engine.health(), EngineHealth::Ready);
    let configured_model = state.config.chat_model.as_deref();

    let models = match (is_ready, configured_model) {
        (true, Some(raw_model)) => {
            let display = friendly_model_label(raw_model);
            vec![
                ModelSlotView {
                    alias: "auto",
                    label: "Auto".to_owned(),
                    status: "ready",
                    capabilities: vec!["text", "citations", "streaming"],
                    detail: Some(format!("Routes to {display}")),
                },
                ModelSlotView {
                    alias: "primary",
                    label: display,
                    status: "ready",
                    capabilities: vec!["text", "citations", "streaming"],
                    detail: Some(raw_model.to_owned()),
                },
            ]
        }
        _ => vec![ModelSlotView {
            alias: "primary",
            label: configured_model
                .map(friendly_model_label)
                .unwrap_or_else(|| "No model configured".to_owned()),
            status: "unavailable",
            capabilities: Vec::new(),
            detail: Some("Model is currently unavailable.".to_owned()),
        }],
    };

    Ok(Json(ModelsResponse { models }))
}

/// Convert a raw model slug (e.g. `deepseek/deepseek-v4.1-flash-1214`) into a clean display label
/// (`DeepSeek V4.1 Flash`) without exposing provider endpoints or credentials.
fn friendly_model_label(raw: &str) -> String {
    let after_vendor = raw.rsplit('/').next().unwrap_or(raw).trim();
    let tokens: Vec<String> = after_vendor
        .split('-')
        .filter(|part| {
            // Drop trailing 4-digit snapshot suffixes like `1214` or `0324`.
            !(part.len() == 4 && part.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "deepseek" => "DeepSeek".to_owned(),
            "glm" => "GLM".to_owned(),
            "gpt" => "GPT".to_owned(),
            "oss" => "OSS".to_owned(),
            other => {
                let mut chars = other.chars();
                match chars.next() {
                    Some(first) if first.is_ascii_alphabetic() => {
                        format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                    }
                    _ => other.to_owned(),
                }
            }
        })
        .collect();

    if tokens.is_empty() {
        raw.to_owned()
    } else {
        tokens.join(" ")
    }
}
