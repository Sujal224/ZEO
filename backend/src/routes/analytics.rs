//! Typed safe SQL analytics execution route (`POST /api/v1/analytics/query`).

use axum::Json;
use axum::extract::{Extension, State};
use http::HeaderMap;
use serde::Deserialize;
use serde_json::Value;
use zeo_engine::analytics::{AnalyticsPlan, WorkbookAnalysisPlan};
use zeo_security::RequestId;

use crate::analytics::{
    AnalyticsPlanRequest, AnalyticsPlanResponse, FinancialAnalysisRequest,
    FinancialAnalysisResponse, FormulaApprovalRequest, FormulaApprovalResponse,
    GraphExecutionRequest, approve_cached_formula_plan, execute_calculation_graph, execute_plan,
    execute_workbook_plan, preview_plan, run_financial_analysis,
};
use crate::auth::{authenticate_session, verify_csrf_and_origin};
use crate::error::AppError;
use crate::state::AppState;

/// Backwards-compatible request body supporting single-sheet `AnalyticsPlan`,
/// versioned cross-sheet `WorkbookAnalysisPlan`, and `calculation_graph_v1`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum AnalyticsQueryRequest {
    Graph(GraphExecutionRequest),
    Workbook(WorkbookAnalysisPlan),
    SingleSheet(AnalyticsPlan),
}

/// `POST /api/v1/analytics/query` — validates and executes a typed analytics plan
/// (single-sheet or cross-sheet workbook) strictly read-only against an owner-authorized
/// immutable snapshot.
pub async fn run_analytics_query(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Json(request): Json<AnalyticsQueryRequest>,
) -> Result<Json<Value>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    let cancel = tokio_util::sync::CancellationToken::new();

    let value = match request {
        AnalyticsQueryRequest::Graph(graph_req) => {
            let res = execute_calculation_graph(
                &state,
                session.owner_id,
                request_id.clone(),
                graph_req,
                cancel,
            )
            .await?;
            serde_json::to_value(res).map_err(|err| AppError::Internal {
                request_id,
                reason: err.to_string(),
            })?
        }
        AnalyticsQueryRequest::Workbook(plan) => {
            let res =
                execute_workbook_plan(&state, session.owner_id, request_id.clone(), plan, cancel)
                    .await?;
            serde_json::to_value(res).map_err(|err| AppError::Internal {
                request_id,
                reason: err.to_string(),
            })?
        }
        AnalyticsQueryRequest::SingleSheet(plan) => {
            let res =
                execute_plan(&state, session.owner_id, request_id.clone(), plan, cancel).await?;
            serde_json::to_value(res).map_err(|err| AppError::Internal {
                request_id,
                reason: err.to_string(),
            })?
        }
    };

    Ok(Json(value))
}

/// `POST /api/v1/analytics/plan` — resolves compound filters, relative periods, ranking,
/// follow-ups, and optional schema-only model planning without executing SQL or returning rows.
pub async fn plan_analytics_query(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Json(request): Json<AnalyticsPlanRequest>,
) -> Result<Json<AnalyticsPlanResponse>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    preview_plan(&state, session.owner_id, request_id, request)
        .await
        .map(Json)
}

/// `POST /api/v1/analytics/approvals` — records explicit owner consent bound to
/// `(revision_id, plan_hash)` for eligible unsupported cached formulas.
pub async fn approve_analytics_formulas(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Json(request): Json<FormulaApprovalRequest>,
) -> Result<Json<FormulaApprovalResponse>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    approve_cached_formula_plan(&state, session.owner_id, request_id, request)
        .await
        .map(Json)
}

/// `POST /api/v1/analytics/finance` — executes an independently verified financial
/// calculation (profitability, variance, growth, cash flow, ratios, investments, sensitivity)
/// over an owner-authorized immutable dataset snapshot.
pub async fn run_analytics_finance(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Json(request): Json<FinancialAnalysisRequest>,
) -> Result<Json<FinancialAnalysisResponse>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    let cancel = tokio_util::sync::CancellationToken::new();
    run_financial_analysis(&state, session.owner_id, request_id, request, cancel)
        .await
        .map(Json)
}
