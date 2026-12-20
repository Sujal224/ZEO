//! Validated analytics planning service (`POST /api/v1/analytics/plan`).
//!
//! Resolves natural-language compound filters, relative periods, ranking, HAVING,
//! and follow-up refinements locally first. Only when local planning asks for
//! clarification and `use_model_fallback` is requested does it invoke at most one
//! bounded schema-only planner call (never rows, cell values, formulas, caches,
//! paths, secrets, or column notes). Never executes SQL.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use zeo_engine::analytics::compiler::compile_plan;
use zeo_engine::analytics::planner::{
    PlanningError, PlanningOutcome, PlanningSource, build_schema_only_request, parse_iso_date,
    plan_analytics_request, validate_proposed_plan,
};
use zeo_engine::analytics::{AnalyticsLimits, AnalyticsPlan, DatasetSheetSchema};
use zeo_security::{OwnerId, RequestId};

use crate::clock::utc_now_iso8601;
use crate::error::AppError;
use crate::repositories::{RepoError, documents_repo};
use crate::state::AppState;

const MODEL_PLAN_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_PLAN_MESSAGE_CHARS: usize = 2_000;

/// Request body accepted by `POST /api/v1/analytics/plan`.
#[derive(Debug, Deserialize)]
pub struct AnalyticsPlanRequest {
    pub dataset_id: String,
    pub revision: u32,
    pub sheet_id: String,
    pub message: String,
    #[serde(default)]
    pub reference_date: Option<String>,
    #[serde(default)]
    pub previous_plan: Option<AnalyticsPlan>,
    #[serde(default)]
    pub use_model_fallback: bool,
}

/// Validated plan preview response returned by `POST /api/v1/analytics/plan`.
#[derive(Debug, Serialize)]
pub struct AnalyticsPlanResponse {
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<PlanningSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<AnalyticsPlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_hash: Option<String>,
    pub assumptions: Vec<String>,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clarification: Option<String>,
}

/// Authorize a dataset revision, plan locally (or via bounded schema-only fallback),
/// validate and compile the resulting plan to prove safety and compute `plan_hash`.
pub(crate) async fn preview_plan(
    state: &AppState,
    owner: OwnerId,
    request_id: RequestId,
    req: AnalyticsPlanRequest,
) -> Result<AnalyticsPlanResponse, AppError> {
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let msg_len = req.message.trim().chars().count();
    if msg_len == 0 || msg_len > MAX_PLAN_MESSAGE_CHARS || req.revision == 0 {
        return Err(AppError::InvalidRequest { request_id });
    }

    let reference_date = match req.reference_date.as_deref() {
        Some(raw) => {
            if parse_iso_date(raw).is_none() {
                return Err(AppError::InvalidRequest { request_id });
            }
            raw.trim().to_owned()
        }
        None => {
            let now = utc_now_iso8601();
            now.get(..10).unwrap_or("2026-01-01").to_owned()
        }
    };

    let snapshot = documents_repo::get_authorized_dataset_snapshot(
        db.pool(),
        owner,
        &req.dataset_id,
        &req.sheet_id,
        req.revision,
    )
    .await
    .map_err(|err| match err {
        RepoError::NotFound => AppError::NotFound {
            request_id: request_id.clone(),
        },
        other => AppError::Internal {
            request_id: request_id.clone(),
            reason: other.to_string(),
        },
    })?;

    let schema: DatasetSheetSchema =
        serde_json::from_str(&snapshot.schema_json).map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;
    let warnings: Vec<String> = serde_json::from_str(&snapshot.warnings_json).unwrap_or_default();
    let limits = AnalyticsLimits::default();

    let local = plan_analytics_request(
        &req.message,
        &req.dataset_id,
        req.revision,
        &schema,
        Some(&reference_date),
        req.previous_plan.as_ref(),
        &limits,
    );

    let (plan, source, assumptions) = match local {
        PlanningOutcome::Planned {
            plan,
            source,
            assumptions,
        } => (*plan, source, assumptions),
        PlanningOutcome::NeedsClarification { message } => {
            if !req.use_model_fallback {
                return Ok(clarification_response(message, warnings));
            }
            // One bounded schema-only call (zero rows, cells, formulas, caches, paths, secrets, notes).
            let safe_req = build_schema_only_request(
                &req.message,
                Some(&reference_date),
                std::slice::from_ref(&schema),
                req.previous_plan.as_ref(),
            );
            let proposed = match tokio::time::timeout(
                MODEL_PLAN_TIMEOUT,
                state.schema_planner.propose_plan(safe_req),
            )
            .await
            {
                Ok(Ok(p)) => p,
                Ok(Err(PlanningError::Unavailable)) => {
                    return Ok(clarification_response(message, warnings));
                }
                Ok(Err(PlanningError::Timeout)) | Err(_) => {
                    return Err(AppError::DeadlineExceeded { request_id });
                }
                Ok(Err(PlanningError::InvalidOutput { .. })) => {
                    return Ok(clarification_response(
                        "The planning assistant returned an invalid plan. Please rephrase with explicit column names.".to_owned(),
                        warnings,
                    ));
                }
            };

            let validated = match validate_proposed_plan(
                &proposed,
                &req.dataset_id,
                req.revision,
                &schema,
                &limits,
            ) {
                Ok(p) => p,
                Err(_) => {
                    return Ok(clarification_response(
                        "The proposed plan failed safety validation. Please clarify your question using visible column names.".to_owned(),
                        warnings,
                    ));
                }
            };
            (
                validated,
                PlanningSource::ModelSchemaOnly,
                proposed.assumptions,
            )
        }
    };

    // Compile strictly to verify AST safety and compute deterministic `plan_hash` — zero SQL executed.
    let compiled = match compile_plan(&plan, &schema, &limits) {
        Ok(c) => c,
        Err(err) => {
            return Ok(clarification_response(
                format!("This plan needs clarification before running: {err}"),
                warnings,
            ));
        }
    };

    Ok(AnalyticsPlanResponse {
        status: "planned",
        source: Some(source),
        plan: Some(plan),
        plan_hash: Some(compiled.plan_hash),
        assumptions,
        warnings,
        clarification: None,
    })
}

fn clarification_response(message: String, warnings: Vec<String>) -> AnalyticsPlanResponse {
    AnalyticsPlanResponse {
        status: "clarification",
        source: None,
        plan: None,
        plan_hash: None,
        assumptions: Vec::new(),
        warnings,
        clarification: Some(message),
    }
}
