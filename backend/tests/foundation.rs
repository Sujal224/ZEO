use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::routing::post;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeo_backend::knowledge::KnowledgeFuture;
use zeo_backend::{
    AppConfig, AppEnv, AppState, DatabaseStatus, KnowledgeChunk, KnowledgeError, KnowledgeHit,
    KnowledgeSearchScope, KnowledgeStatus, KnowledgeStore, build_router, shutdown,
};
use zeo_engine::{
    EngineError, EngineHealth, EnginePort, EngineRequest, EngineStreamEvent, UnavailableEngine,
    port::EngineFuture,
};
use zeo_security::OwnerId;

#[derive(Debug)]
struct TestReadyKnowledge;

impl KnowledgeStore for TestReadyKnowledge {
    fn health(&self) -> KnowledgeFuture<'_, KnowledgeStatus> {
        Box::pin(async { KnowledgeStatus::Ready })
    }

    fn ensure_collection(&self) -> KnowledgeFuture<'_, Result<(), KnowledgeError>> {
        Box::pin(async { Ok(()) })
    }

    fn upsert_chunks<'a>(
        &'a self,
        _chunks: Vec<KnowledgeChunk>,
    ) -> KnowledgeFuture<'a, Result<usize, KnowledgeError>> {
        Box::pin(async { Ok(0) })
    }

    fn search<'a>(
        &'a self,
        _scope: &'a KnowledgeSearchScope,
        _query_vector: Vec<f32>,
        _limit: u32,
    ) -> KnowledgeFuture<'a, Result<Vec<KnowledgeHit>, KnowledgeError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn delete_document<'a>(
        &'a self,
        _owner_id: OwnerId,
        _document_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        Box::pin(async { Ok(()) })
    }

    fn delete_revision<'a>(
        &'a self,
        _owner_id: OwnerId,
        _revision_id: &'a str,
    ) -> KnowledgeFuture<'a, Result<(), KnowledgeError>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Debug)]
struct TestReadyEngine;

impl EnginePort for TestReadyEngine {
    fn health(&self) -> EngineHealth {
        EngineHealth::Ready
    }

    fn execute<'a>(
        &'a self,
        _request: EngineRequest,
        _cancel: CancellationToken,
    ) -> EngineFuture<'a, Result<Vec<EngineStreamEvent>, EngineError>> {
        Box::pin(async {
            Err(EngineError::Unavailable {
                reason: "test-only".to_owned(),
            })
        })
    }
}

fn config_from_pairs(pairs: &[(&str, &str)]) -> Result<AppConfig, zeo_backend::ConfigError> {
    let mut map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    map.entry("ZEO_ALLOWED_OWNER_SUBJECT".to_owned())
        .or_insert_with(|| "test|owner".to_owned());
    AppConfig::from_lookup(|key| map.get(key).cloned())
}

fn default_test_config() -> Result<AppConfig, zeo_backend::ConfigError> {
    config_from_pairs(&[
        ("ZEO_ENV", "test"),
        ("ZEO_BIND_HOST", "127.0.0.1"),
        ("ZEO_BIND_PORT", "8080"),
        ("ZEO_REQUEST_BODY_LIMIT_BYTES", "1024"),
    ])
}

async fn read_json(resp: axum::response::Response) -> Result<Value, Box<dyn std::error::Error>> {
    let bytes = resp.into_body().collect().await?.to_bytes();
    let value = serde_json::from_slice(&bytes)?;
    Ok(value)
}

#[test]
fn config_redacts_database_url_and_validates_production_origin()
-> Result<(), Box<dyn std::error::Error>> {
    let cfg = config_from_pairs(&[
        ("ZEO_ENV", "production"),
        ("PUBLIC_ORIGIN", "https://zeo.example.com"),
        ("DATABASE_URL", "sqlite:///secret/path/zeo.db"),
    ])?;
    assert_eq!(cfg.env, AppEnv::Production);
    let debug = format!("{cfg:?}");
    assert!(!debug.contains("/secret/path/zeo.db"));
    assert!(debug.contains("[REDACTED]"));

    assert!(config_from_pairs(&[("ZEO_ENV", "production")]).is_err());
    assert!(
        config_from_pairs(&[
            ("ZEO_ENV", "production"),
            ("PUBLIC_ORIGIN", "http://insecure.example.com"),
        ])
        .is_err()
    );
    assert!(config_from_pairs(&[("ZEO_BIND_PORT", "0")]).is_err());
    assert!(config_from_pairs(&[("ZEO_REQUEST_TIMEOUT_SECS", "0")]).is_err());
    assert!(config_from_pairs(&[("ZEO_REQUEST_BODY_LIMIT_BYTES", "128")]).is_err());
    Ok(())
}

#[tokio::test]
async fn health_returns_ok_with_security_headers_and_sanitizes_request_id()
-> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(default_test_config()?);
    let state = AppState::new(
        config,
        Arc::new(UnavailableEngine::default()),
        DatabaseStatus::NotConfigured,
        CancellationToken::new(),
    );
    let app = build_router(state);

    let req = Request::builder()
        .uri("/health")
        .header("x-request-id", "bad header with spaces")
        .body(Body::empty())?;

    let resp = app.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        resp.headers()
            .get("x-frame-options")
            .and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    assert_eq!(
        resp.headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let echoed_id = resp
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(!echoed_id.is_empty());
    assert_ne!(echoed_id, "bad header with spaces");

    let json = read_json(resp).await?;
    assert_eq!(json["status"], "ok");
    assert_eq!(json["service"], "zeo-backend");
    Ok(())
}

#[tokio::test]
async fn ready_reports_503_when_dependencies_unconfigured_and_200_when_ready()
-> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(default_test_config()?);

    // Honest default: unconfigured DB + unavailable engine -> 503
    let app_unready = build_router(AppState::new(
        Arc::clone(&config),
        Arc::new(UnavailableEngine::default()),
        DatabaseStatus::NotConfigured,
        CancellationToken::new(),
    ));
    let resp = app_unready
        .oneshot(Request::builder().uri("/ready").body(Body::empty())?)
        .await?;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let json = read_json(resp).await?;
    assert_eq!(json["status"], "not_ready");
    assert_eq!(json["components"]["database"]["status"], "not_configured");
    assert_eq!(json["components"]["knowledge"]["status"], "not_configured");
    assert_eq!(json["components"]["engine"]["status"], "unavailable");

    // Ready test double + ready DB + ready knowledge store -> 200
    let app_ready = build_router(
        AppState::new(
            config,
            Arc::new(TestReadyEngine),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_knowledge(Arc::new(TestReadyKnowledge)),
    );
    let resp = app_ready
        .oneshot(Request::builder().uri("/ready").body(Body::empty())?)
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let json = read_json(resp).await?;
    assert_eq!(json["status"], "ready");
    assert_eq!(json["components"]["knowledge"]["status"], "ready");
    Ok(())
}

#[tokio::test]
async fn unknown_routes_emit_structured_not_found_envelope()
-> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(default_test_config()?);
    let app = build_router(AppState::new(
        config,
        Arc::new(UnavailableEngine::default()),
        DatabaseStatus::NotConfigured,
        CancellationToken::new(),
    ));

    let req = Request::builder()
        .uri("/api/v1/does-not-exist")
        .header("x-request-id", "req_test-01")
        .body(Body::empty())?;

    let resp = app.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let json = read_json(resp).await?;
    assert_eq!(json["error"]["code"], "NOT_FOUND");
    assert_eq!(json["error"]["retryable"], false);
    assert_eq!(json["error"]["request_id"], "req_test-01");
    Ok(())
}

#[tokio::test]
async fn oversized_body_returns_structured_413_envelope() -> Result<(), Box<dyn std::error::Error>>
{
    let config = default_test_config()?; // 1024-byte limit
    let app = zeo_backend::app::apply_middleware(
        Router::new().route("/echo", post(|_body: axum::body::Bytes| async { "ok" })),
        &config,
    );

    let oversized = vec![b'a'; 2048];
    let req = Request::builder()
        .method("POST")
        .uri("/echo")
        .header("x-request-id", "req_big_01")
        .body(Body::from(oversized))?;

    let resp = app.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let json = read_json(resp).await?;
    assert_eq!(json["error"]["code"], "PAYLOAD_TOO_LARGE");
    assert_eq!(json["error"]["retryable"], false);
    assert_eq!(json["error"]["request_id"], "req_big_01");
    Ok(())
}

#[tokio::test]
async fn slow_route_returns_structured_504_timeout_envelope()
-> Result<(), Box<dyn std::error::Error>> {
    let config = config_from_pairs(&[("ZEO_ENV", "test"), ("ZEO_REQUEST_TIMEOUT_SECS", "1")])?;
    let app = zeo_backend::app::apply_middleware(
        Router::new().route(
            "/slow",
            axum::routing::get(|| async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                "late"
            }),
        ),
        &config,
    );

    let req = Request::builder()
        .uri("/slow")
        .header("x-request-id", "req_slow_01")
        .body(Body::empty())?;

    let resp = app.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
    let json = read_json(resp).await?;
    assert_eq!(json["error"]["code"], "DEADLINE_EXCEEDED");
    assert_eq!(json["error"]["retryable"], true);
    assert_eq!(json["error"]["request_id"], "req_slow_01");
    Ok(())
}

#[tokio::test]
async fn server_shuts_down_gracefully_on_cancellation_token()
-> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(default_test_config()?);
    let token = CancellationToken::new();
    let state = AppState::new(
        config,
        Arc::new(UnavailableEngine::default()),
        DatabaseStatus::NotConfigured,
        token.clone(),
    );
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;

    let server_token = token.clone();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown::shutdown_signal(server_token))
            .await
    });

    tokio::time::sleep(Duration::from_millis(25)).await;
    token.cancel();

    let result = tokio::time::timeout(Duration::from_secs(3), handle).await??;
    assert!(result.is_ok());
    Ok(())
}
