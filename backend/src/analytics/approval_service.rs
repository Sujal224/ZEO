//! Explicit cached-formula consent service (`POST /api/v1/analytics/approvals`).
//!
//! Binds owner consent strictly to `(owner_id, revision_id, plan_approval_hash)`.
//! Blocked formula columns (cycles, hidden dependencies, external references,
//! forbidden functions, absent caches) can NEVER be approved.

use serde::{Deserialize, Serialize};
use zeo_engine::analytics::compiler::{compile_plan, plan_approval_hash};
use zeo_engine::analytics::{AnalyticsError, AnalyticsLimits, AnalyticsPlan, DatasetSheetSchema};
use zeo_security::{OwnerId, RequestId};

use crate::error::AppError;
use crate::repositories::{RepoError, auth_repo, documents_repo};
use crate::state::AppState;

/// Request body accepted by `POST /api/v1/analytics/approvals`.
#[derive(Debug, Deserialize)]
pub struct FormulaApprovalRequest {
    pub plan: AnalyticsPlan,
    pub confirm_cached_formulas: bool,
}

/// Response body returned by `POST /api/v1/analytics/approvals`.
#[derive(Debug, Serialize)]
pub struct FormulaApprovalResponse {
    pub approval_id: String,
    pub revision_id: String,
    pub plan_hash: String,
    pub approved_columns: Vec<String>,
}

/// Validate that `plan` references only eligible (never blocked) cached formulas
/// on an authorized active dataset revision and persist the approval bound to
/// `(owner_id, revision_id, plan_approval_hash)`.
pub(crate) async fn approve_cached_formula_plan(
    state: &AppState,
    owner: OwnerId,
    request_id: RequestId,
    req: FormulaApprovalRequest,
) -> Result<FormulaApprovalResponse, AppError> {
    if !req.confirm_cached_formulas {
        return Err(AppError::InvalidRequest { request_id });
    }
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let snapshot = documents_repo::get_authorized_dataset_snapshot(
        db.pool(),
        owner,
        &req.plan.dataset_id,
        &req.plan.sheet_id,
        req.plan.revision,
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

    // Compile with `allow_cached_formulas = true`: guarantees NO blocked formulas exist
    // (cycles, hidden deps, external refs, forbidden fns, missing caches ALWAYS fail here).
    let mut check_plan = req.plan.clone();
    check_plan.allow_cached_formulas = true;
    let limits = AnalyticsLimits::default();
    let compiled = compile_plan(&check_plan, &schema, &limits).map_err(|err| match err {
        AnalyticsError::InvalidPlan { .. }
        | AnalyticsError::UnsupportedFormula { .. }
        | AnalyticsError::AmbiguousSchema { .. }
        | AnalyticsError::LimitExceeded { .. } => AppError::InvalidRequest {
            request_id: request_id.clone(),
        },
        other => AppError::Internal {
            request_id: request_id.clone(),
            reason: other.to_string(),
        },
    })?;

    if !compiled.requires_cache_consent {
        return Err(AppError::InvalidRequest { request_id });
    }

    let approval_hash = plan_approval_hash(&req.plan);
    let approval_id = documents_repo::record_formula_approval(
        db.pool(),
        owner,
        &snapshot.document_id,
        &snapshot.revision_id,
        &approval_hash,
        &compiled.consent_columns,
    )
    .await
    .map_err(|err| AppError::Internal {
        request_id: request_id.clone(),
        reason: err.to_string(),
    })?;

    let _ = auth_repo::write_audit_event(
        db.pool(),
        Some(owner),
        Some(request_id.as_str()),
        "analytics.formula_approved",
        Some("revision"),
        Some(&snapshot.revision_id),
        "approved",
        &serde_json::json!({
            "plan_hash": approval_hash,
            "columns": compiled.consent_columns,
        })
        .to_string(),
    )
    .await;

    Ok(FormulaApprovalResponse {
        approval_id,
        revision_id: snapshot.revision_id,
        plan_hash: approval_hash,
        approved_columns: compiled.consent_columns,
    })
}
