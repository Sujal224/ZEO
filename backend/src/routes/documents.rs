//! Owner-scoped document listing, status, schema preview, and tombstone deletion routes.

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, StatusCode, Uri};
use serde::Serialize;
use zeo_security::RequestId;

use crate::auth::{authenticate_session, verify_csrf_and_origin};
use crate::error::AppError;
use crate::repositories::documents_repo::{
    self, DatasetSchemaView, DocumentStatusView, DocumentSummary,
};
use crate::repositories::{RepoError, auth_repo, decode_offset_cursor, normalize_limit};
use crate::routes::query_params;
use crate::state::AppState;

/// Paginated response returned by `GET /api/v1/documents`.
#[derive(Debug, Serialize)]
pub struct DocumentsListResponse {
    pub items: Vec<DocumentSummary>,
    pub next_cursor: Option<String>,
}

/// Response returned by `GET /api/v1/documents/{id}/schema`.
#[derive(Debug, Serialize)]
pub struct DocumentSchemaResponse {
    pub document_id: String,
    pub sheets: Vec<DatasetSchemaView>,
}

/// Response returned by `DELETE /api/v1/documents/{id}`.
#[derive(Debug, Serialize)]
pub struct DeleteDocumentResponse {
    pub document_id: String,
    pub status: &'static str,
    pub cancelled_runs: usize,
    pub qdrant_cleanup_status: &'static str,
}

/// `GET /api/v1/documents` — cursor-paginated list of active owner-scoped documents.
pub async fn list_documents(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<DocumentsListResponse>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let params = query_params(&uri);
    let cursor = decode_offset_cursor(params.get("cursor").map(String::as_str)).map_err(|_| {
        AppError::InvalidRequest {
            request_id: request_id.clone(),
        }
    })?;
    let raw_limit = match params.get("limit") {
        Some(raw) => Some(raw.parse::<u32>().map_err(|_| AppError::InvalidRequest {
            request_id: request_id.clone(),
        })?),
        None => None,
    };
    let limit = normalize_limit(raw_limit);
    let state_filter = params.get("state").map(String::as_str);

    let (items, next_cursor) =
        documents_repo::list_documents(db.pool(), session.owner_id, state_filter, limit, cursor)
            .await
            .map_err(|err| map_repo_error(err, &request_id))?;

    Ok(Json(DocumentsListResponse { items, next_cursor }))
}

/// `GET /api/v1/documents/{id}/status` — detailed import stage and Qdrant vector counts.
pub async fn get_document_status(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(document_id): Path<String>,
) -> Result<Json<DocumentStatusView>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let status = documents_repo::get_document_status(db.pool(), session.owner_id, &document_id)
        .await
        .map_err(|err| map_repo_error(err, &request_id))?;
    Ok(Json(status))
}

/// `GET /api/v1/documents/{id}/schema` — dataset sheet schemas for the active revision.
pub async fn get_document_schema(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(document_id): Path<String>,
) -> Result<Json<DocumentSchemaResponse>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let sheets = documents_repo::get_dataset_schemas(db.pool(), session.owner_id, &document_id)
        .await
        .map_err(|err| map_repo_error(err, &request_id))?;

    Ok(Json(DocumentSchemaResponse {
        document_id,
        sheets,
    }))
}

/// `POST /api/v1/documents` — honest stub until ingestion workers & blob storage land (Phase 03.4).
pub async fn upload_document_unavailable(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    Err(AppError::DependencyUnavailable { request_id })
}

/// `POST /api/v1/documents/{id}/reindex` — honest stub until ingestion workers land (Phase 03.4).
pub async fn reindex_document_unavailable(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(_document_id): Path<String>,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    Err(AppError::DependencyUnavailable { request_id })
}

/// `DELETE /api/v1/documents/{id}` — commits tombstone, cancels dependent active runs,
/// hides dependent messages, and attempts owner-scoped Qdrant cleanup.
pub async fn delete_document(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(document_id): Path<String>,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;

    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let affected_runs =
        documents_repo::tombstone_document(db.pool(), session.owner_id, &document_id)
            .await
            .map_err(|err| map_repo_error(err, &request_id))?;

    for run_id in &affected_runs {
        let _ = state.active_runs.cancel(run_id);
    }

    let qdrant_cleanup_status = match state
        .knowledge
        .delete_document(session.owner_id, &document_id)
        .await
    {
        Ok(()) => "purged",
        Err(err) => {
            tracing::warn!(
                request_id = %request_id,
                document_id = %document_id,
                error = %err,
                "deferred Qdrant cleanup after document tombstone"
            );
            "pending_cleanup"
        }
    };

    let _ = auth_repo::write_audit_event(
        db.pool(),
        Some(session.owner_id),
        Some(request_id.as_str()),
        "document.delete",
        Some("document"),
        Some(&document_id),
        "tombstoned",
        &serde_json::json!({
            "cancelled_runs": affected_runs.len(),
            "qdrant_cleanup_status": qdrant_cleanup_status
        })
        .to_string(),
    )
    .await;

    Ok((
        StatusCode::ACCEPTED,
        Json(DeleteDocumentResponse {
            document_id,
            status: "tombstoned",
            cancelled_runs: affected_runs.len(),
            qdrant_cleanup_status,
        }),
    )
        .into_response())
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
        RepoError::InvalidInput(_) => AppError::InvalidRequest {
            request_id: request_id.clone(),
        },
        RepoError::Database(e) => AppError::Internal {
            request_id: request_id.clone(),
            reason: e.to_string(),
        },
    }
}
