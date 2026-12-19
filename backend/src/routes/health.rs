//! Infrastructure liveness (`/health`) and honest readiness (`/ready`) endpoints.
//!
//! These routes live outside `/api/v1` per `Agent.md` Section 6.

use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use http::StatusCode;
use serde::Serialize;
use zeo_engine::EngineHealth;

use crate::knowledge::KnowledgeStatus;
use crate::state::{AppState, DatabaseStatus};

/// Response returned by `GET /health`.
#[derive(Debug, Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub service: &'static str,
    pub version: &'static str,
}

/// Readiness status of an individual backend component.
#[derive(Debug, Serialize)]
pub struct ComponentStatus {
    pub status: &'static str,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Map of subsystem checks returned by `GET /ready`.
#[derive(Debug, Serialize)]
pub struct ReadinessComponents {
    pub config: ComponentStatus,
    pub database: ComponentStatus,
    pub knowledge: ComponentStatus,
    pub engine: ComponentStatus,
}

/// Response returned by `GET /ready`.
#[derive(Debug, Serialize)]
pub struct ReadinessResponse {
    pub status: &'static str,
    pub service: &'static str,
    pub version: &'static str,
    pub components: ReadinessComponents,
}

/// Process liveness probe: confirms the HTTP runtime is alive and serving.
pub async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: state.service_name,
        version: state.version,
    })
}

/// Readiness probe: reports real subsystem status without fabricating readiness.
///
/// Returns `200 OK` only when every required subsystem is ready; otherwise `503`.
pub async fn ready(State(state): State<AppState>) -> Response {
    let config_ok = true;
    let config_component = ComponentStatus {
        status: "ready",
        required: true,
        detail: None,
    };

    let db_status = state.database_status().await;
    let (db_ok, database_component) = match &db_status {
        DatabaseStatus::Ready => (
            true,
            ComponentStatus {
                status: "ready",
                required: state.config.readiness_require_database,
                detail: None,
            },
        ),
        DatabaseStatus::NotConfigured => (
            false,
            ComponentStatus {
                status: "not_configured",
                required: state.config.readiness_require_database,
                detail: Some("DATABASE_URL is not configured".to_owned()),
            },
        ),
        DatabaseStatus::Unavailable { reason } => (
            false,
            ComponentStatus {
                status: "unavailable",
                required: state.config.readiness_require_database,
                detail: Some(reason.clone()),
            },
        ),
    };

    let knowledge_status = state.knowledge_status().await;
    let (knowledge_ok, knowledge_component) = match &knowledge_status {
        KnowledgeStatus::Ready => (
            true,
            ComponentStatus {
                status: "ready",
                required: state.config.readiness_require_qdrant,
                detail: None,
            },
        ),
        KnowledgeStatus::NotConfigured => (
            false,
            ComponentStatus {
                status: "not_configured",
                required: state.config.readiness_require_qdrant,
                detail: Some("QDRANT_URL is not configured".to_owned()),
            },
        ),
        KnowledgeStatus::Unavailable { reason } => (
            false,
            ComponentStatus {
                status: "unavailable",
                required: state.config.readiness_require_qdrant,
                detail: Some(reason.clone()),
            },
        ),
    };

    let (engine_ok, engine_component) = match state.engine.health() {
        EngineHealth::Ready => (
            true,
            ComponentStatus {
                status: "ready",
                required: state.config.readiness_require_engine,
                detail: None,
            },
        ),
        EngineHealth::Unavailable { reason } => (
            false,
            ComponentStatus {
                status: "unavailable",
                required: state.config.readiness_require_engine,
                detail: Some(reason),
            },
        ),
    };

    let overall_ready = config_ok
        && (!state.config.readiness_require_database || db_ok)
        && (!state.config.readiness_require_qdrant || knowledge_ok)
        && (!state.config.readiness_require_engine || engine_ok);

    let status_code = if overall_ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };

    let body = ReadinessResponse {
        status: if overall_ready { "ready" } else { "not_ready" },
        service: state.service_name,
        version: state.version,
        components: ReadinessComponents {
            config: config_component,
            database: database_component,
            knowledge: knowledge_component,
            engine: engine_component,
        },
    };

    (status_code, Json(body)).into_response()
}
