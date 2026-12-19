//! Session inspection, edge-verified establishment, and CSRF-protected logout routes.

use axum::Json;
use axum::extract::{Extension, State};
use axum::response::{IntoResponse, Response};
use http::header::SET_COOKIE;
use http::{HeaderMap, HeaderValue, StatusCode};
use serde::{Deserialize, Serialize};
use zeo_engine::EngineHealth;
use zeo_security::RequestId;

use crate::auth::{
    authenticate_session, build_clear_session_cookie, build_session_cookie, issue_session,
    verify_csrf_and_origin, verify_edge_assertion,
};
use crate::blob_store::BlobStatus;
use crate::error::AppError;
use crate::knowledge::KnowledgeStatus;
use crate::repositories::auth_repo;
use crate::state::AppState;

/// Enabled capability flags surfaced honestly to the authenticated frontend.
#[derive(Debug, Serialize)]
pub struct SessionFeatures {
    pub knowledge_qdrant: bool,
    pub engine_ready: bool,
    pub document_upload: bool,
    pub analytics_execution: bool,
    pub image_generation: bool,
}

/// Response returned by `GET /api/v1/session`.
#[derive(Debug, Serialize)]
pub struct SessionResponse {
    pub owner_id: String,
    pub display_name: String,
    pub csrf_token: String,
    pub features: SessionFeatures,
}

/// Input payload sent by the OIDC-terminating reverse proxy to `POST /api/v1/session/establish`.
#[derive(Debug, Deserialize)]
pub struct EstablishSessionRequest {
    pub subject: String,
    pub display_name: String,
    pub timestamp: u64,
}

/// Response returned by `POST /api/v1/session/establish`.
#[derive(Debug, Serialize)]
pub struct EstablishSessionResponse {
    pub owner_id: String,
    pub display_name: String,
    pub csrf_token: String,
    pub expires_at: String,
}

/// `GET /api/v1/session` — returns authenticated owner identity, stable CSRF token, and honest feature flags.
pub async fn get_session(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
) -> Result<Json<SessionResponse>, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    let knowledge_ready = matches!(state.knowledge_status().await, KnowledgeStatus::Ready);
    let blobs_ready = matches!(state.blob_status().await, BlobStatus::Ready);
    let engine_ready = matches!(state.engine.health(), EngineHealth::Ready);

    Ok(Json(SessionResponse {
        owner_id: session.owner_id.to_string(),
        display_name: session.display_name,
        csrf_token: session.csrf_token,
        features: SessionFeatures {
            knowledge_qdrant: knowledge_ready,
            engine_ready,
            document_upload: blobs_ready && state.db.is_some(),
            analytics_execution: blobs_ready && state.db.is_some(),
            image_generation: false,
        },
    }))
}

/// `POST /api/v1/session/establish` — creates a server-side session from an HMAC-verified edge assertion.
///
/// Disabled (`503 DEPENDENCY_UNAVAILABLE`) unless `ZEO_EDGE_ASSERTION_SECRET` is configured.
pub async fn establish_session(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Json(payload): Json<EstablishSessionRequest>,
) -> Result<Response, AppError> {
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    if payload.subject.trim().is_empty()
        || payload.display_name.trim().is_empty()
        || payload.subject.len() > 256
        || payload.display_name.len() > 128
    {
        return Err(AppError::InvalidRequest { request_id });
    }

    verify_edge_assertion(
        &state.config,
        &headers,
        &payload.subject,
        &payload.display_name,
        payload.timestamp,
        &request_id,
    )?;

    let owner_id = auth_repo::upsert_owner(db.pool(), &payload.subject, &payload.display_name)
        .await
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;

    let issued = issue_session(db, owner_id, state.config.session_ttl_secs)
        .await
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;

    let _ = auth_repo::write_audit_event(
        db.pool(),
        Some(owner_id),
        Some(request_id.as_str()),
        "session.establish",
        Some("session"),
        Some(&issued.session_id),
        "success",
        "{}",
    )
    .await;

    let cookie = build_session_cookie(
        &issued.raw_session_token,
        state.config.session_ttl_secs,
        state.config.session_cookie_secure,
    );
    let mut response = (
        StatusCode::CREATED,
        Json(EstablishSessionResponse {
            owner_id: owner_id.to_string(),
            display_name: payload.display_name.trim().to_owned(),
            csrf_token: issued.csrf_token,
            expires_at: issued.expires_at,
        }),
    )
        .into_response();

    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(SET_COOKIE, value);
    }

    Ok(response)
}

/// `POST /api/v1/session/logout` — revokes the active session in SQLite and clears the session cookie.
pub async fn logout(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;

    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    auth_repo::revoke_session(db.pool(), &session.session_id, session.owner_id)
        .await
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;

    let _ = auth_repo::write_audit_event(
        db.pool(),
        Some(session.owner_id),
        Some(request_id.as_str()),
        "session.logout",
        Some("session"),
        Some(&session.session_id),
        "success",
        "{}",
    )
    .await;

    let mut response = StatusCode::NO_CONTENT.into_response();
    let clear = build_clear_session_cookie(state.config.session_cookie_secure);
    if let Ok(value) = HeaderValue::from_str(&clear) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
    Ok(response)
}
