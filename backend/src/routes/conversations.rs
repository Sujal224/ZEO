//! Owner-scoped conversation CRUD and paged message history routes.

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, StatusCode, Uri};
use serde::{Deserialize, Serialize};
use zeo_security::RequestId;

use crate::auth::{authenticate_session, verify_csrf_and_origin};
use crate::error::AppError;
use crate::repositories::conversations_repo::{self, ConversationDetail, ConversationSummary};
use crate::repositories::{RepoError, auth_repo, decode_offset_cursor, normalize_limit};
use crate::routes::query_params;
use crate::state::AppState;

/// Optional body accepted by `POST /api/v1/conversations`.
#[derive(Debug, Default, Deserialize)]
pub struct CreateConversationRequest {
    pub title: Option<String>,
}

/// Paginated response returned by `GET /api/v1/conversations`.
#[derive(Debug, Serialize)]
pub struct ConversationsListResponse {
    pub items: Vec<ConversationSummary>,
    pub next_cursor: Option<String>,
}

/// `POST /api/v1/conversations` — creates a new owner-scoped conversation (`201 Created`).
pub async fn create_conversation(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    payload: Option<Json<CreateConversationRequest>>,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let title = payload.as_ref().and_then(|p| p.title.as_deref());
    if title.is_some_and(|t| t.len() > 200) {
        return Err(AppError::InvalidRequest { request_id });
    }

    let created = conversations_repo::create_conversation(db.pool(), session.owner_id, title)
        .await
        .map_err(|err| map_repo_error(err, &request_id))?;

    let _ = auth_repo::write_audit_event(
        db.pool(),
        Some(session.owner_id),
        Some(request_id.as_str()),
        "conversation.create",
        Some("conversation"),
        Some(&created.id),
        "success",
        "{}",
    )
    .await;

    Ok((StatusCode::CREATED, Json(created)).into_response())
}

/// `GET /api/v1/conversations` — lists owner-scoped conversations with cursor pagination.
pub async fn list_conversations(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<ConversationsListResponse>, AppError> {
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
        conversations_repo::list_conversations(db.pool(), session.owner_id, limit, cursor)
            .await
            .map_err(|err| map_repo_error(err, &request_id))?;

    Ok(Json(ConversationsListResponse { items, next_cursor }))
}

/// `GET /api/v1/conversations/{id}` — returns paged messages for one owner-scoped conversation.
pub async fn get_conversation(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(conversation_id): Path<String>,
    uri: Uri,
) -> Result<Json<ConversationDetail>, AppError> {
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

    let detail = conversations_repo::get_conversation_with_messages(
        db.pool(),
        session.owner_id,
        &conversation_id,
        limit,
        cursor,
    )
    .await
    .map_err(|err| map_repo_error(err, &request_id))?;

    Ok(Json(detail))
}

/// `DELETE /api/v1/conversations/{id}` — deletes an owner-scoped conversation and its history.
pub async fn delete_conversation(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Path(conversation_id): Path<String>,
) -> Result<StatusCode, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    conversations_repo::delete_conversation(db.pool(), session.owner_id, &conversation_id)
        .await
        .map_err(|err| map_repo_error(err, &request_id))?;

    let _ = auth_repo::write_audit_event(
        db.pool(),
        Some(session.owner_id),
        Some(request_id.as_str()),
        "conversation.delete",
        Some("conversation"),
        Some(&conversation_id),
        "success",
        "{}",
    )
    .await;

    Ok(StatusCode::NO_CONTENT)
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
