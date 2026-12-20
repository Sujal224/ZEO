//! Typed safe SQL analytics execution route (`POST /api/v1/analytics/query`).

use axum::Json;
use axum::extract::{Extension, State};
use http::HeaderMap;
use zeo_engine::analytics::{AnalyticsPlan, AnalyticsResult};
use zeo_security::RequestId;

use crate::analytics::execute_plan;
use crate::auth::{authenticate_session, verify_csrf_and_origin};
use crate::error::AppError;
use crate::state::AppState;

/// `POST /api/v1/analytics/query` — validates and executes a typed analytics plan
/// strictly read-only against an owner-authorized immutable dataset snapshot.
pub async fn run_analytics_query(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Json(plan): Json<AnalyticsPlan>,
) -> Result<Json<AnalyticsResult>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;

    execute_plan(
        &state,
        session.owner_id,
        request_id,
        plan,
        tokio_util::sync::CancellationToken::new(),
    )
    .await
    .map(Json)
}
