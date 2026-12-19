//! Typed safe SQL analytics execution route (`POST /api/v1/analytics/query`).

use axum::Json;
use axum::extract::{Extension, State};
use http::HeaderMap;
use sqlx::Row;
use zeo_security::RequestId;

use crate::auth::{authenticate_session, verify_csrf_and_origin};
use crate::blob_store::BlobStoreError;
use crate::error::AppError;
use crate::state::AppState;
use zeo_engine::analytics::compiler::compile_plan;
use zeo_engine::analytics::executor::execute_compiled_query;
use zeo_engine::analytics::{
    AnalyticsError, AnalyticsLimits, AnalyticsPlan, AnalyticsResult, DatasetSheetSchema,
};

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

    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    // Authorize dataset strictly by owner_id + active document + exact revision.
    let row = sqlx::query(
        "SELECT ds.schema_json, ds.snapshot_key, ds.snapshot_hash, ds.warnings_json
         FROM datasets ds
         INNER JOIN revisions r ON r.id = ds.revision_id AND r.owner_id = ds.owner_id
         INNER JOIN documents d ON d.id = r.document_id AND d.owner_id = r.owner_id
         WHERE ds.id = ?
           AND ds.owner_id = ?
           AND ds.sheet_id = ?
           AND r.revision_number = ?
           AND r.import_state = 'ready'
           AND d.visibility = 'active'
         LIMIT 1",
    )
    .bind(&plan.dataset_id)
    .bind(session.owner_id.to_string())
    .bind(&plan.sheet_id)
    .bind(i64::from(plan.revision))
    .fetch_optional(db.pool())
    .await
    .map_err(|err| AppError::Internal {
        request_id: request_id.clone(),
        reason: err.to_string(),
    })?;

    let Some(row) = row else {
        return Err(AppError::NotFound { request_id });
    };

    let schema_json: String = row
        .try_get("schema_json")
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;
    let snapshot_key: String = row
        .try_get("snapshot_key")
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;
    let snapshot_hash: String = row
        .try_get("snapshot_hash")
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;
    let warnings_json: String = row
        .try_get("warnings_json")
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;

    let schema: DatasetSheetSchema =
        serde_json::from_str(&schema_json).map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;
    let warnings: Vec<String> = serde_json::from_str(&warnings_json).unwrap_or_default();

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
            &snapshot_key,
            Some(&snapshot_hash),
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

    let result = execute_compiled_query(&snapshot_bytes, &plan, &compiled, warnings, &limits)
        .await
        .map_err(|err| match err {
            AnalyticsError::DeadlineExceeded => AppError::DeadlineExceeded {
                request_id: request_id.clone(),
            },
            other => AppError::Internal {
                request_id: request_id.clone(),
                reason: other.to_string(),
            },
        })?;

    Ok(Json(result))
}
