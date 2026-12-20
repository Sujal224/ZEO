//! Owner-scoped document listing, status, schema preview, and tombstone deletion routes.

use axum::Json;
use axum::extract::{Extension, Multipart, Path, State};
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, StatusCode, Uri};
use serde::{Deserialize, Serialize};
use zeo_security::RequestId;

use crate::auth::{
    authenticate_session, extract_idempotency_key, sha256_hex, verify_csrf_and_origin,
};
use crate::blob_store::{BlobStatus, BlobStoreError, generate_blob_key};
use crate::error::AppError;
use crate::repositories::documents_repo::{
    self, DatasetSchemaView, DocumentStatusView, DocumentSummary, WorkbookMetadataView,
};
use crate::repositories::jobs_repo::{
    self, DeadLetterJobView, EnqueueUploadOutcome, EnqueueUploadParams,
};
use crate::repositories::{RepoError, auth_repo, decode_offset_cursor, normalize_limit};
use crate::routes::query_params;
use crate::state::AppState;
use zeo_engine::ingestion::{IngestionError, IngestionKind};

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
    pub workbook: Option<WorkbookMetadataView>,
    pub sheets: Vec<DatasetSchemaView>,
    pub relationships: Vec<serde_json::Value>,
    pub warnings: Vec<String>,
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

    let bundle =
        documents_repo::get_document_schema_bundle(db.pool(), session.owner_id, &document_id)
            .await
            .map_err(|err| map_repo_error(err, &request_id))?;

    let (relationships, warnings) =
        crate::analytics::discover_workbook_relationships(&state, session.owner_id, &bundle).await;

    Ok(Json(DocumentSchemaResponse {
        document_id,
        workbook: bundle.workbook,
        sheets: bundle.sheets,
        relationships,
        warnings,
    }))
}

/// Response returned by `POST /api/v1/documents` (`202` queued or `200` duplicate/replay).
#[derive(Debug, Serialize)]
pub struct UploadDocumentResponse {
    pub document_id: String,
    pub revision_id: String,
    pub revision_number: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    pub stage: String,
    pub duplicate: bool,
}

/// Optional JSON body accepted by `POST /api/v1/documents/{id}/reindex`.
#[derive(Debug, Default, Deserialize)]
pub struct ReindexDocumentRequest {
    pub expected_active_revision: Option<i64>,
}

/// Response returned by `POST /api/v1/documents/{id}/reindex`.
#[derive(Debug, Serialize)]
pub struct ReindexDocumentResponse {
    pub document_id: String,
    pub revision_id: String,
    pub revision_number: i64,
    pub job_id: String,
    pub stage: &'static str,
}

/// `POST /api/v1/documents` — bounded multipart upload -> private blob -> atomic job enqueue.
pub async fn upload_document(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    let idempotency_key = extract_idempotency_key(&headers, &request_id)?;

    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };
    if !matches!(state.blob_status().await, BlobStatus::Ready) {
        return Err(AppError::DependencyUnavailable { request_id });
    }

    let max_bytes = state.config.max_upload_bytes;
    let mut filename: Option<String> = None;
    let mut file_bytes: Vec<u8> = Vec::new();

    while let Some(mut field) = multipart.next_field().await.map_err(|err| {
        if err.status() == StatusCode::PAYLOAD_TOO_LARGE
            || err
                .body_text()
                .to_ascii_lowercase()
                .contains("length limit")
        {
            AppError::FileTooLarge {
                request_id: request_id.clone(),
            }
        } else {
            AppError::InvalidRequest {
                request_id: request_id.clone(),
            }
        }
    })? {
        if field.name() != Some("file") {
            continue;
        }
        let raw_name = field.file_name().unwrap_or("upload").to_owned();
        let safe_name = sanitize_display_name(&raw_name);
        filename = Some(safe_name);

        let mut total: u64 = 0;
        while let Some(chunk) = field.chunk().await.map_err(|err| {
            if err.status() == StatusCode::PAYLOAD_TOO_LARGE
                || err
                    .body_text()
                    .to_ascii_lowercase()
                    .contains("length limit")
            {
                AppError::FileTooLarge {
                    request_id: request_id.clone(),
                }
            } else {
                AppError::InvalidRequest {
                    request_id: request_id.clone(),
                }
            }
        })? {
            total = total.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
            if total > max_bytes {
                return Err(AppError::FileTooLarge { request_id });
            }
            file_bytes.extend_from_slice(&chunk);
        }
        break;
    }

    let Some(display_name) = filename else {
        return Err(AppError::InvalidRequest { request_id });
    };
    if file_bytes.is_empty() {
        return Err(AppError::InvalidRequest { request_id });
    }

    let kind = IngestionKind::sniff(&display_name, &file_bytes).map_err(|err| match err {
        IngestionError::UnsupportedFormat => AppError::UnsupportedFormat {
            request_id: request_id.clone(),
        },
        _ => AppError::InvalidRequest {
            request_id: request_id.clone(),
        },
    })?;

    let content_hash = sha256_hex(&file_bytes);
    let parser_profile = kind.parser_profile();
    let request_digest = sha256_hex(
        serde_json::json!({
            "display_name": display_name,
            "kind": kind.as_str(),
            "content_hash": content_hash,
            "parser_profile": parser_profile,
        })
        .to_string()
        .as_bytes(),
    );

    let blob_key = generate_blob_key("doc");
    state
        .blobs
        .put_bytes(&blob_key, &file_bytes, max_bytes)
        .await
        .map_err(|err| match err {
            BlobStoreError::TooLarge { .. } => AppError::FileTooLarge {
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

    let enqueue = jobs_repo::enqueue_document_upload(
        db.pool(),
        EnqueueUploadParams {
            owner_id: session.owner_id,
            idempotency_key: &idempotency_key,
            request_digest: &request_digest,
            kind: kind.as_str(),
            display_name: &display_name,
            content_hash: &content_hash,
            parser_profile,
            blob_key: &blob_key,
        },
    )
    .await;

    let outcome = match enqueue {
        Ok(res) => res,
        Err(err) => {
            // Avoid orphaned blobs when DB enqueue rejects or conflicts.
            let _ = state.blobs.delete(&blob_key).await;
            return Err(map_repo_error(err, &request_id));
        }
    };

    match outcome {
        EnqueueUploadOutcome::Created {
            document_id,
            revision_id,
            revision_number,
            job_id,
        } => {
            let _ = auth_repo::write_audit_event(
                db.pool(),
                Some(session.owner_id),
                Some(request_id.as_str()),
                "document.upload",
                Some("document"),
                Some(&document_id),
                "queued",
                &serde_json::json!({ "kind": kind.as_str(), "revision": revision_number })
                    .to_string(),
            )
            .await;
            Ok((
                StatusCode::ACCEPTED,
                Json(UploadDocumentResponse {
                    document_id,
                    revision_id,
                    revision_number,
                    job_id: Some(job_id),
                    stage: "queued".to_owned(),
                    duplicate: false,
                }),
            )
                .into_response())
        }
        EnqueueUploadOutcome::IdempotentReplay {
            document_id,
            revision_id,
            revision_number,
            stage,
        } => {
            let _ = state.blobs.delete(&blob_key).await;
            Ok((
                StatusCode::OK,
                Json(UploadDocumentResponse {
                    document_id,
                    revision_id,
                    revision_number,
                    job_id: None,
                    stage,
                    duplicate: true,
                }),
            )
                .into_response())
        }
        EnqueueUploadOutcome::DuplicateActive {
            document_id,
            revision_id,
            revision_number,
        } => {
            let _ = state.blobs.delete(&blob_key).await;
            Ok((
                StatusCode::OK,
                Json(UploadDocumentResponse {
                    document_id,
                    revision_id,
                    revision_number,
                    job_id: None,
                    stage: "ready".to_owned(),
                    duplicate: true,
                }),
            )
                .into_response())
        }
    }
}

/// `POST /api/v1/documents/{id}/reindex` — stages a new revision and durable job atomically.
pub async fn reindex_document(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(document_id): Path<String>,
    payload: Option<Json<ReindexDocumentRequest>>,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    let idempotency_key = extract_idempotency_key(&headers, &request_id)?;

    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let expected_active = payload.as_ref().and_then(|p| p.expected_active_revision);
    let doc_status = documents_repo::get_document_status(db.pool(), session.owner_id, &document_id)
        .await
        .map_err(|err| map_repo_error(err, &request_id))?;
    let kind = IngestionKind::parse(&doc_status.kind).map_err(|_| AppError::UnsupportedFormat {
        request_id: request_id.clone(),
    })?;
    if kind.is_spreadsheet() && !matches!(state.blob_status().await, BlobStatus::Ready) {
        return Err(AppError::DependencyUnavailable { request_id });
    }
    let parser_profile = kind.parser_profile();
    let request_digest = sha256_hex(
        serde_json::json!({
            "document_id": document_id,
            "expected_active_revision": expected_active,
            "parser_profile": parser_profile,
        })
        .to_string()
        .as_bytes(),
    );

    let (revision_id, revision_number, job_id, replayed) = jobs_repo::enqueue_reindex(
        db.pool(),
        session.owner_id,
        &document_id,
        expected_active,
        parser_profile,
        &idempotency_key,
        &request_digest,
    )
    .await
    .map_err(|err| map_repo_error(err, &request_id))?;

    let status_code = if replayed {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((
        status_code,
        Json(ReindexDocumentResponse {
            document_id,
            revision_id,
            revision_number,
            job_id,
            stage: "queued",
        }),
    )
        .into_response())
}

/// Paginated dead-letter job list returned by `GET /api/v1/jobs/dead-letter`.
#[derive(Debug, Serialize)]
pub struct DeadLetterJobsResponse {
    pub items: Vec<DeadLetterJobView>,
    pub next_cursor: Option<String>,
}

/// Response returned by `POST /api/v1/jobs/{id}/retry`.
#[derive(Debug, Serialize)]
pub struct RetryJobResponse {
    pub job_id: String,
    pub stage: &'static str,
}

/// `GET /api/v1/jobs/dead-letter` — lists owner-scoped terminal `failed` jobs.
pub async fn list_dead_letter_jobs(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<DeadLetterJobsResponse>, AppError> {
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

    let (items, next_cursor) =
        jobs_repo::list_dead_letter_jobs(db.pool(), session.owner_id, limit, cursor)
            .await
            .map_err(|err| map_repo_error(err, &request_id))?;

    Ok(Json(DeadLetterJobsResponse { items, next_cursor }))
}

/// `POST /api/v1/jobs/{id}/retry` — requeues one owner-scoped dead-letter job (`202 Accepted`).
pub async fn retry_dead_letter_job(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;

    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    jobs_repo::replay_dead_letter_job(db.pool(), session.owner_id, &job_id)
        .await
        .map_err(|err| map_repo_error(err, &request_id))?;

    let _ = auth_repo::write_audit_event(
        db.pool(),
        Some(session.owner_id),
        Some(request_id.as_str()),
        "job.dead_letter_retry",
        Some("job"),
        Some(&job_id),
        "queued",
        "{}",
    )
    .await;

    Ok((
        StatusCode::ACCEPTED,
        Json(RetryJobResponse {
            job_id,
            stage: "queued",
        }),
    )
        .into_response())
}

fn sanitize_display_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("upload");
    let cleaned: String = base.chars().filter(|c| !c.is_control()).take(180).collect();
    if cleaned.trim().is_empty() {
        "upload".to_owned()
    } else {
        cleaned.trim().to_owned()
    }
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
