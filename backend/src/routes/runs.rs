//! Run status, cancellation, source citation, result, and asset authorization routes.

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::response::{IntoResponse, Response};
use http::header::{CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use http::{HeaderMap, HeaderValue, StatusCode};
use serde::Serialize;
use zeo_security::RequestId;

use crate::auth::{authenticate_session, verify_csrf_and_origin};
use crate::blob_store::BlobStoreError;
use crate::error::AppError;
use crate::repositories::runs_repo::{self, RunResultView, RunSourceView, RunView};
use crate::repositories::{RepoError, auth_repo};
use crate::state::AppState;

/// Response returned by `POST /api/v1/runs/{id}/cancel`.
#[derive(Debug, Serialize)]
pub struct CancelRunResponse {
    pub run_id: String,
    pub state: String,
}

/// `GET /api/v1/runs/{id}` — owner-scoped run state, committed answer, usage, and source refs.
pub async fn get_run(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(run_id): Path<String>,
) -> Result<Json<RunView>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let run = runs_repo::get_run(db.pool(), session.owner_id, &run_id)
        .await
        .map_err(|err| map_repo_error(err, &request_id))?;
    Ok(Json(run))
}

/// `POST /api/v1/runs/{id}/cancel` — returns `202` if stopping an active run, or `200` if already terminal.
pub async fn cancel_run(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(run_id): Path<String>,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;

    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let (newly_cancelled, final_state) =
        runs_repo::cancel_run(db.pool(), session.owner_id, &run_id)
            .await
            .map_err(|err| map_repo_error(err, &request_id))?;

    if newly_cancelled {
        let _ = state.active_runs.cancel(&run_id);
        let _ = auth_repo::write_audit_event(
            db.pool(),
            Some(session.owner_id),
            Some(request_id.as_str()),
            "run.cancel",
            Some("run"),
            Some(&run_id),
            "cancelled",
            "{}",
        )
        .await;
    }

    let status = if newly_cancelled {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(CancelRunResponse {
            run_id,
            state: final_state,
        }),
    )
        .into_response())
}

/// `GET /api/v1/runs/{id}/sources/{ref}` — run-scoped citation record or unavailable marker.
pub async fn get_run_source(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path((run_id, source_ref)): Path<(String, String)>,
) -> Result<Json<RunSourceView>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let source = runs_repo::get_run_source(db.pool(), session.owner_id, &run_id, &source_ref)
        .await
        .map_err(|err| map_repo_error(err, &request_id))?;
    Ok(Json(source))
}

/// `GET /api/v1/runs/{id}/results/{result}` — owner-scoped stored result metadata.
pub async fn get_run_result(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path((run_id, result_id)): Path<(String, String)>,
) -> Result<Json<RunResultView>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let result = runs_repo::get_run_result(db.pool(), session.owner_id, &run_id, &result_id)
        .await
        .map_err(|err| map_repo_error(err, &request_id))?;
    Ok(Json(result))
}

/// `GET /api/v1/assets/{id}` — authorizes ownership first (`404` across owners),
/// then reads safe image bytes from private `BlobStore`.
pub async fn get_asset(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(asset_id): Path<String>,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let asset = runs_repo::get_asset(db.pool(), session.owner_id, &asset_id)
        .await
        .map_err(|err| map_repo_error(err, &request_id))?;

    let safe_mime = match asset.asset_mime.as_str() {
        "image/png" => "image/png",
        "image/jpeg" => "image/jpeg",
        "image/webp" => "image/webp",
        _ => {
            return Err(AppError::UnsupportedFormat { request_id });
        }
    };

    let bytes = state
        .blobs
        .get_bytes(
            &asset.blob_key,
            Some(&asset.content_hash),
            state.config.max_upload_bytes,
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

    let mut response = (StatusCode::OK, bytes).into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(safe_mime));
    response
        .headers_mut()
        .insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(response)
}

fn map_repo_error(err: RepoError, request_id: &RequestId) -> AppError {
    match err {
        RepoError::NotFound => AppError::NotFound {
            request_id: request_id.clone(),
        },
        RepoError::SourceNotReady => AppError::SourceNotReady {
            request_id: request_id.clone(),
        },
        RepoError::KeyConflict => AppError::KeyConflict {
            request_id: request_id.clone(),
        },
        RepoError::StaleRevision => AppError::StaleRevision {
            request_id: request_id.clone(),
        },
        RepoError::InvalidInput(_) => AppError::InvalidRequest {
            request_id: request_id.clone(),
        },
        RepoError::Database(e) => AppError::Internal {
            request_id: request_id.clone(),
            reason: e.to_string(),
        },
    }
}
