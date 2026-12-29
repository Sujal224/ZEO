//! AstraCyber Phase 03 — HTTP security headers, cache control, body limit,
//! and redacted error-envelope regression checks.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use http::header::{CACHE_CONTROL, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS};
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeo_backend::{AppConfig, AppState, DatabaseStatus, build_router};
use zeo_engine::UnavailableEngine;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn test_app() -> TestResult<axum::Router> {
    let map: HashMap<String, String> = [
        ("ZEO_ENV", "test"),
        ("ZEO_ALLOWED_OWNER_SUBJECT", "test|owner"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let cfg = Arc::new(AppConfig::from_lookup(|k| map.get(k).cloned())?);
    Ok(build_router(AppState::new(
        cfg,
        Arc::new(UnavailableEngine::default()),
        DatabaseStatus::NotConfigured,
        CancellationToken::new(),
    )))
}

#[tokio::test]
async fn phase_03_responses_include_security_headers_and_no_store() -> TestResult {
    let app = test_app()?;

    for uri in ["/health", "/api/v1/does-not-exist"] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty())?)
            .await?;

        assert_eq!(
            resp.headers()
                .get(X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            resp.headers()
                .get(X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        assert!(resp.headers().get(REFERRER_POLICY).is_some());
        assert_eq!(
            resp.headers()
                .get(CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert!(resp.headers().get("permissions-policy").is_some());
    }

    Ok(())
}

#[tokio::test]
async fn phase_03_oversized_json_body_is_rejected_without_leaking_internals() -> TestResult {
    let app = test_app()?;
    let oversized = vec![b'a'; 1_048_576 + 1024];

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/conversations")
                .header("content-type", "application/json")
                .body(Body::from(oversized))?,
        )
        .await?;

    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body = resp.into_body().collect().await?.to_bytes();
    let json: Value = serde_json::from_slice(&body)?;
    assert_eq!(json["error"]["code"], "PAYLOAD_TOO_LARGE");
    assert!(json["error"]["request_id"].is_string());

    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains("sql"));
    assert!(!text.contains("stack"));

    Ok(())
}
