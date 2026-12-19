//! Owner-scoped aggregate operational metrics (`GET /api/v1/metrics`).
//!
//! Exposes aggregate counts and token totals only — never document text or prompts.

use axum::Json;
use axum::extract::{Extension, State};
use http::HeaderMap;
use zeo_security::RequestId;

use crate::auth::authenticate_session;
use crate::error::AppError;
use crate::repositories::runs_repo::{self, OwnerMetricsView};
use crate::state::AppState;

/// `GET /api/v1/metrics` — owner-scoped aggregate operational stats.
pub async fn get_metrics(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
) -> Result<Json<OwnerMetricsView>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let metrics = runs_repo::get_owner_metrics(db.pool(), session.owner_id)
        .await
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;
    Ok(Json(metrics))
}
