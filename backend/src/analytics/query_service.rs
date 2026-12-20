//! Application-level analytics execution coordinating repository authorization,
//! snapshot loading, compilation, and read-only execution.

use tokio_util::sync::CancellationToken;
use zeo_engine::analytics::compiler::compile_plan;
use zeo_engine::analytics::executor::execute_compiled_query_with_cancel;
use zeo_engine::analytics::{
    AnalyticsError, AnalyticsLimits, AnalyticsPlan, AnalyticsResult, DatasetSheetSchema,
};
use zeo_security::{OwnerId, RequestId};

use crate::blob_store::BlobStoreError;
use crate::error::AppError;
use crate::repositories::{RepoError, documents_repo};
use crate::state::AppState;

/// Compile and execute a typed analytics plan strictly read-only against an
/// owner-authorized immutable dataset snapshot.
pub(crate) async fn execute_plan(
    state: &AppState,
    owner: OwnerId,
    request_id: RequestId,
    plan: AnalyticsPlan,
    cancel: CancellationToken,
) -> Result<AnalyticsResult, AppError> {
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let snapshot = documents_repo::get_authorized_dataset_snapshot(
        db.pool(),
        owner,
        &plan.dataset_id,
        &plan.sheet_id,
        plan.revision,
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
    let compiled = compile_plan(&plan, &schema, &limits).map_err(|err| match err {
        AnalyticsError::InvalidPlan { .. }
        | AnalyticsError::UnsupportedFormula { .. }
        | AnalyticsError::AmbiguousSchema { .. } => AppError::InvalidRequest {
            request_id: request_id.clone(),
        },
        AnalyticsError::DeadlineExceeded => AppError::DeadlineExceeded {
            request_id: request_id.clone(),
        },
        other => AppError::Internal {
            request_id: request_id.clone(),
            reason: other.to_string(),
        },
    })?;

    let snapshot_bytes = state
        .blobs
        .get_bytes(
            &snapshot.snapshot_key,
            Some(&snapshot.snapshot_hash),
            limits.max_snapshot_bytes,
        )
        .await
        .map_err(|err| match err {
            BlobStoreError::NotFound => AppError::NotFound {
                request_id: request_id.clone(),
            },
            BlobStoreError::Unavailable { .. } => AppError::DependencyUnavailable {
                request_id: request_id.clone(),
            },
            _ => AppError::Internal {
                request_id: request_id.clone(),
                reason: err.to_string(),
            },
        })?;

    execute_compiled_query_with_cancel(&snapshot_bytes, &plan, &compiled, warnings, &limits, cancel)
        .await
        .map_err(|err| match err {
            AnalyticsError::DeadlineExceeded => AppError::DeadlineExceeded {
                request_id: request_id.clone(),
            },
            other => AppError::Internal {
                request_id: request_id.clone(),
                reason: other.to_string(),
            },
        })
}
