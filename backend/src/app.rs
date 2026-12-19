//! Axum router assembly, security headers, correlation IDs, limits, and redacted tracing.

use axum::Router;
use axum::extract::{Extension, Request};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{delete, get, post};
use http::StatusCode;
use http::header::{
    CACHE_CONTROL, HeaderName, HeaderValue, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS,
    X_FRAME_OPTIONS,
};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;
use zeo_security::RequestId;
use zeo_security::headers::{
    CACHE_CONTROL_NO_STORE_VALUE, PERMISSIONS_POLICY_VALUE, REFERRER_POLICY_VALUE,
    REQUEST_ID_HEADER, X_CONTENT_TYPE_OPTIONS_VALUE, X_FRAME_OPTIONS_VALUE,
};

use crate::error::{AppError, ErrorCode, json_error_response};
use crate::routes::{
    chat, conversations, documents, health, metrics, models, openapi, runs, session,
};
use crate::state::AppState;

/// Header name for `Permissions-Policy`.
const PERMISSIONS_POLICY_HEADER: HeaderName = HeaderName::from_static("permissions-policy");

/// Build the configured Axum application router.
///
/// Separated from `main.rs` so integration tests exercise the exact production middleware stack.
pub fn build_router(state: AppState) -> Router {
    let config = state.config.clone();

    let api_v1 = Router::new()
        .route("/openapi.yaml", get(openapi::get_openapi_yaml))
        .route("/session", get(session::get_session))
        .route("/session/establish", post(session::establish_session))
        .route("/session/logout", post(session::logout))
        .route("/models", get(models::list_models))
        .route(
            "/documents",
            get(documents::list_documents).post(documents::upload_document_unavailable),
        )
        .route("/documents/{id}", delete(documents::delete_document))
        .route(
            "/documents/{id}/status",
            get(documents::get_document_status),
        )
        .route(
            "/documents/{id}/schema",
            get(documents::get_document_schema),
        )
        .route(
            "/documents/{id}/reindex",
            post(documents::reindex_document_unavailable),
        )
        .route(
            "/conversations",
            post(conversations::create_conversation).get(conversations::list_conversations),
        )
        .route(
            "/conversations/{id}",
            get(conversations::get_conversation).delete(conversations::delete_conversation),
        )
        .route("/chat", post(chat::post_chat))
        .route("/runs/{id}", get(runs::get_run))
        .route("/runs/{id}/cancel", post(runs::cancel_run))
        .route("/runs/{id}/sources/{ref}", get(runs::get_run_source))
        .route("/runs/{id}/results/{result}", get(runs::get_run_result))
        .route("/assets/{id}", get(runs::get_asset))
        .route("/metrics", get(metrics::get_metrics))
        .fallback(not_found_handler);

    let router = Router::new()
        .route("/health", get(health::health))
        .route("/ready", get(health::ready))
        .nest("/api/v1", api_v1)
        .fallback(not_found_handler)
        .with_state(state);

    apply_middleware(router, &config)
}

/// Apply the standard ZEO HTTP middleware stack (security headers, correlation IDs,
/// redacted tracing, request timeout, and body-size enforcement).
pub fn apply_middleware(router: Router, config: &crate::config::AppConfig) -> Router {
    let request_timeout = config.request_timeout();
    let body_limit = config.request_body_limit_bytes;

    let trace_layer = TraceLayer::new_for_http()
        .make_span_with(|req: &Request| {
            let request_id = req
                .extensions()
                .get::<RequestId>()
                .map_or("unknown", RequestId::as_str);
            // Log matched path template only — never raw query strings, headers, or bodies.
            let route = req
                .extensions()
                .get::<axum::extract::MatchedPath>()
                .map_or("<unmatched>", axum::extract::MatchedPath::as_str);
            tracing::info_span!(
                "http_request",
                method = %req.method(),
                route = route,
                request_id = request_id
            )
        })
        .on_response(DefaultOnResponse::new().level(Level::INFO));

    router
        .layer(RequestBodyLimitLayer::new(body_limit))
        .layer(middleware::from_fn(normalize_middleware_errors))
        .layer(middleware::from_fn_with_state(
            request_timeout,
            timeout_middleware,
        ))
        .layer(trace_layer)
        .layer(middleware::from_fn(request_id_middleware))
        .layer(SetResponseHeaderLayer::overriding(
            X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static(X_CONTENT_TYPE_OPTIONS_VALUE),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            X_FRAME_OPTIONS,
            HeaderValue::from_static(X_FRAME_OPTIONS_VALUE),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            REFERRER_POLICY,
            HeaderValue::from_static(REFERRER_POLICY_VALUE),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            CACHE_CONTROL,
            HeaderValue::from_static(CACHE_CONTROL_NO_STORE_VALUE),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            PERMISSIONS_POLICY_HEADER,
            HeaderValue::from_static(PERMISSIONS_POLICY_VALUE),
        ))
}

async fn not_found_handler(Extension(request_id): Extension<RequestId>) -> AppError {
    AppError::NotFound { request_id }
}

/// Validates an inbound `x-request-id` header or generates a fresh UUIDv4 correlation ID.
async fn request_id_middleware(mut req: Request, next: Next) -> Response {
    let request_id = req
        .headers()
        .get(REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| RequestId::parse(raw).ok())
        .unwrap_or_else(RequestId::generate);

    req.extensions_mut().insert(request_id.clone());

    let mut response = next.run(req).await;
    if let Ok(value) = HeaderValue::from_str(request_id.as_str()) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    response
}

/// Enforces the configured per-request deadline and returns a structured `504` envelope.
///
/// Streaming chat (`POST /api/v1/chat`) enforces its own run deadline inside the SSE task
/// so responses are not truncated by the short control-plane HTTP timeout.
async fn timeout_middleware(
    axum::extract::State(timeout): axum::extract::State<std::time::Duration>,
    req: Request,
    next: Next,
) -> Response {
    if req.uri().path() == "/api/v1/chat" {
        return next.run(req).await;
    }

    let request_id = req
        .extensions()
        .get::<RequestId>()
        .cloned()
        .unwrap_or_else(RequestId::generate);

    match tokio::time::timeout(timeout, next.run(req)).await {
        Ok(response) => response,
        Err(_) => {
            tracing::warn!(request_id = %request_id, timeout_secs = timeout.as_secs(), "request timed out");
            json_error_response(
                StatusCode::GATEWAY_TIMEOUT,
                ErrorCode::DeadlineExceeded,
                true,
                &request_id,
            )
        }
    }
}

/// Converts bare non-JSON errors emitted by body-limit middleware into the canonical JSON envelope.
async fn normalize_middleware_errors(req: Request, next: Next) -> Response {
    let request_id = req
        .extensions()
        .get::<RequestId>()
        .cloned()
        .unwrap_or_else(RequestId::generate);

    let response = next.run(req).await;
    let is_json = response
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("application/json"));

    if !is_json && response.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return json_error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::PayloadTooLarge,
            false,
            &request_id,
        );
    }

    response
}
