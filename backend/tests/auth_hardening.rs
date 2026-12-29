//! AstraCyber Phase 01 — Identity, replay protection, idle/absolute expiry,
//! logout-all revocation, and login rate-limiting regression suite.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use http::header::{COOKIE, ORIGIN, SET_COOKIE};
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeo_backend::auth::{CSRF_HEADER_NAME, EDGE_SIGNATURE_HEADER, LoginRateLimiter};
use zeo_backend::clock::{current_unix_secs, utc_offset_iso8601};
use zeo_backend::repositories::auth_repo;
use zeo_backend::{AppConfig, AppState, Database, DatabaseStatus, build_router, issue_session};
use zeo_engine::UnavailableEngine;
use zeo_security::session::sign_edge_assertion_v2;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct TempDbDir {
    path: PathBuf,
}

impl TempDbDir {
    fn new(prefix: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("{prefix}-{}", zeo_security::OwnerId::generate()));
        let _ = std::fs::create_dir_all(&path);
        Self { path }
    }

    fn sqlite_url(&self) -> String {
        format!(
            "sqlite://{}",
            self.path
                .join("zeo.db")
                .to_string_lossy()
                .replace('\\', "/")
        )
    }
}

impl Drop for TempDbDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn config_with(pairs: &[(&str, &str)]) -> Result<AppConfig, zeo_backend::ConfigError> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    AppConfig::from_lookup(|k| map.get(k).cloned())
}

async fn read_json(resp: axum::response::Response) -> TestResult<Value> {
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(serde_json::from_slice(&bytes)?)
}

fn cookie_pair_from_set_cookie(resp: &axum::response::Response) -> TestResult<String> {
    let raw = resp
        .headers()
        .get(SET_COOKIE)
        .ok_or("missing Set-Cookie header")?
        .to_str()?;
    Ok(raw
        .split(';')
        .next()
        .ok_or("empty Set-Cookie")?
        .trim()
        .to_owned())
}

#[tokio::test]
async fn phase_01_replayed_assertion_id_and_wrong_subject_are_rejected() -> TestResult {
    let tmp = TempDbDir::new("zeo-p01-replay");
    let db = Database::connect(&tmp.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let secret = "phase-01-edge-secret-for-tests-only-32b";
    let cfg = Arc::new(config_with(&[
        ("ZEO_ENV", "test"),
        ("PUBLIC_ORIGIN", "https://zeo.local"),
        ("ZEO_EDGE_ASSERTION_SECRET", secret),
        ("ZEO_ALLOWED_OWNER_SUBJECT", "firebase|owner-allowed"),
    ])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db),
    );

    let now = current_unix_secs();
    let assertion_id = "asrt-once-only-001";
    let sig = sign_edge_assertion_v2(secret, "firebase|owner-allowed", "Owner", now, assertion_id)?;
    let body = json!({
        "subject": "firebase|owner-allowed",
        "display_name": "Owner",
        "timestamp": now,
        "assertion_id": assertion_id,
    });

    // First use succeeds (201).
    let first = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .header(EDGE_SIGNATURE_HEADER, &sig)
                .body(Body::from(serde_json::to_vec(&body)?))?,
        )
        .await?;
    assert_eq!(first.status(), StatusCode::CREATED);

    // Exact replay with same assertion_id fails (401).
    let replay = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .header(EDGE_SIGNATURE_HEADER, &sig)
                .body(Body::from(serde_json::to_vec(&body)?))?,
        )
        .await?;
    assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);

    // Wrong subject / wrong issuer prefix fails (401).
    let bad_sig = sign_edge_assertion_v2(
        secret,
        "google|attacker",
        "Attacker",
        now,
        "asrt-attacker-001",
    )?;
    let bad_body = json!({
        "subject": "google|attacker",
        "display_name": "Attacker",
        "timestamp": now,
        "assertion_id": "asrt-attacker-001",
    });
    let wrong_subj = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .header(EDGE_SIGNATURE_HEADER, &bad_sig)
                .body(Body::from(serde_json::to_vec(&bad_body)?))?,
        )
        .await?;
    assert_eq!(wrong_subj.status(), StatusCode::UNAUTHORIZED);

    Ok(())
}

#[tokio::test]
async fn phase_01_idle_and_absolute_expiry_revoke_sessions() -> TestResult {
    let tmp = TempDbDir::new("zeo-p01-expiry");
    let db = Database::connect(&tmp.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let owner = auth_repo::upsert_owner(db.pool(), "firebase|owner-1", "Owner").await?;
    let idle_sess = issue_session(&db, owner, 43_200)
        .await
        .map_err(|e| e.to_string())?;
    let abs_sess = issue_session(&db, owner, 43_200)
        .await
        .map_err(|e| e.to_string())?;

    // Backdate last_seen_at to 31 minutes ago -> rejected by 30m idle timeout.
    let stale_idle = utc_offset_iso8601(-1_860);
    sqlx::query("UPDATE sessions SET last_seen_at = ? WHERE id = ?")
        .bind(&stale_idle)
        .bind(&idle_sess.session_id)
        .execute(db.pool())
        .await?;

    // Backdate expires_at to 1 minute ago -> rejected by 12h absolute cap.
    let expired_abs = utc_offset_iso8601(-60);
    sqlx::query("UPDATE sessions SET expires_at = ? WHERE id = ?")
        .bind(&expired_abs)
        .bind(&abs_sess.session_id)
        .execute(db.pool())
        .await?;

    let cfg = Arc::new(config_with(&[
        ("ZEO_ENV", "test"),
        ("ZEO_ALLOWED_OWNER_SUBJECT", "firebase|owner-1"),
    ])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db),
    );

    let idle_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/session")
                .header(
                    COOKIE,
                    format!("zeo_session={}", idle_sess.raw_session_token),
                )
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(idle_resp.status(), StatusCode::UNAUTHORIZED);

    let abs_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/session")
                .header(
                    COOKIE,
                    format!("zeo_session={}", abs_sess.raw_session_token),
                )
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(abs_resp.status(), StatusCode::UNAUTHORIZED);

    Ok(())
}

#[tokio::test]
async fn phase_01_logout_all_revokes_every_device_session() -> TestResult {
    let tmp = TempDbDir::new("zeo-p01-logout-all");
    let db = Database::connect(&tmp.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let secret = "phase-01-edge-secret-logout-all-32";
    let cfg = Arc::new(config_with(&[
        ("ZEO_ENV", "test"),
        ("PUBLIC_ORIGIN", "https://zeo.local"),
        ("ZEO_EDGE_ASSERTION_SECRET", secret),
        ("ZEO_ALLOWED_OWNER_SUBJECT", "firebase|owner-1"),
    ])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db),
    );

    let now = current_unix_secs();
    let mut sessions = Vec::new();
    for id in ["dev-1", "dev-2"] {
        let sig = sign_edge_assertion_v2(secret, "firebase|owner-1", "Owner", now, id)?;
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/session/establish")
                    .header("content-type", "application/json")
                    .header(EDGE_SIGNATURE_HEADER, &sig)
                    .body(Body::from(serde_json::to_vec(&json!({
                        "subject": "firebase|owner-1",
                        "display_name": "Owner",
                        "timestamp": now,
                        "assertion_id": id,
                    }))?))?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let cookie = cookie_pair_from_set_cookie(&resp)?;
        let csrf = read_json(resp).await?["csrf_token"]
            .as_str()
            .ok_or("missing csrf_token")?
            .to_owned();
        sessions.push((cookie, csrf));
    }

    // Trigger logout-all using device 1.
    let logout_all = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/logout-all")
                .header(ORIGIN, "https://zeo.local")
                .header(COOKIE, &sessions[0].0)
                .header(CSRF_HEADER_NAME, &sessions[0].1)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(logout_all.status(), StatusCode::NO_CONTENT);

    // BOTH device 1 and device 2 cookies are now revoked (401).
    for (cookie, _) in &sessions {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/session")
                    .header(COOKIE, cookie)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    Ok(())
}

#[test]
fn phase_01_login_rate_limiter_blocks_burst_and_resets_after_window() {
    let limiter = LoginRateLimiter::new(3, 60);
    assert!(limiter.check("203.0.113.10", 1_000));
    assert!(limiter.check("203.0.113.10", 1_010));
    assert!(limiter.check("203.0.113.10", 1_020));
    assert!(!limiter.check("203.0.113.10", 1_030));
    // Separate client unaffected.
    assert!(limiter.check("203.0.113.11", 1_030));
    // After 60s window passes, allowed again.
    assert!(limiter.check("203.0.113.10", 1_061));
}

#[test]
fn pr_01_startup_requires_owner_allowlist_and_limits_dev_insecure_to_loopback() {
    // Missing or blank ZEO_ALLOWED_OWNER_SUBJECT must fail closed.
    assert!(config_with(&[("ZEO_ENV", "test")]).is_err());
    assert!(config_with(&[("ZEO_ENV", "test"), ("ZEO_ALLOWED_OWNER_SUBJECT", "   ")]).is_err());
    assert!(
        config_with(&[
            ("ZEO_ENV", "production"),
            ("PUBLIC_ORIGIN", "https://zeo.example"),
        ])
        .is_err()
    );

    // ZEO_DEV_INSECURE=1 works ONLY on loopback bind + loopback/absent PUBLIC_ORIGIN outside prod.
    for (bind, origin) in [
        ("127.0.0.1", "http://127.0.0.1:3000"),
        ("127.0.0.1", "http://localhost:3000"),
        ("::1", "http://[::1]:3000"),
    ] {
        let cfg = config_with(&[
            ("ZEO_ENV", "development"),
            ("ZEO_BIND_HOST", bind),
            ("PUBLIC_ORIGIN", origin),
            ("ZEO_DEV_INSECURE", "1"),
        ]);
        assert!(
            cfg.is_ok(),
            "expected loopback dev config ({bind}, {origin}) to succeed"
        );
    }

    // Rejected on non-loopback bind host, spoofed/non-loopback PUBLIC_ORIGIN, or production.
    for bad in [
        &[
            ("ZEO_ENV", "development"),
            ("ZEO_BIND_HOST", "0.0.0.0"),
            ("ZEO_DEV_INSECURE", "1"),
        ][..],
        &[
            ("ZEO_ENV", "development"),
            ("ZEO_BIND_HOST", "127.0.0.1"),
            ("PUBLIC_ORIGIN", "http://localhost.evil.com:3000"),
            ("ZEO_DEV_INSECURE", "1"),
        ][..],
        &[
            ("ZEO_ENV", "development"),
            ("ZEO_BIND_HOST", "127.0.0.1"),
            ("PUBLIC_ORIGIN", "http://127.0.0.1@evil.com:3000"),
            ("ZEO_DEV_INSECURE", "1"),
        ][..],
        &[
            ("ZEO_ENV", "development"),
            ("ZEO_BIND_HOST", "127.0.0.1"),
            ("PUBLIC_ORIGIN", "https://zeo.example"),
            ("ZEO_DEV_INSECURE", "1"),
        ][..],
        &[
            ("ZEO_ENV", "production"),
            ("ZEO_BIND_HOST", "127.0.0.1"),
            ("PUBLIC_ORIGIN", "https://localhost:3000"),
            ("ZEO_DEV_INSECURE", "1"),
        ][..],
    ] {
        assert!(
            config_with(bad).is_err(),
            "expected config to fail: {bad:?}"
        );
    }
}

#[tokio::test]
async fn pr_01_assertion_without_assertion_id_is_rejected() -> TestResult {
    let tmp = TempDbDir::new("zeo-p01-no-v1");
    let db = Database::connect(&tmp.sqlite_url(), 2, 5_000).await?;
    db.migrate().await?;

    let secret = "phase-01-edge-secret-no-v1-fallback";
    let cfg = Arc::new(config_with(&[
        ("ZEO_ENV", "test"),
        ("PUBLIC_ORIGIN", "https://zeo.local"),
        ("ZEO_EDGE_ASSERTION_SECRET", secret),
        ("ZEO_ALLOWED_OWNER_SUBJECT", "firebase|owner-allowed"),
    ])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db),
    );

    let now = current_unix_secs();
    // Missing assertion_id field entirely -> 401
    let missing_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .header(EDGE_SIGNATURE_HEADER, "deadbeef")
                .body(Body::from(serde_json::to_vec(&json!({
                    "subject": "firebase|owner-allowed",
                    "display_name": "Owner",
                    "timestamp": now,
                }))?))?,
        )
        .await?;
    assert_eq!(missing_resp.status(), StatusCode::UNAUTHORIZED);

    // Blank assertion_id -> 401 even with valid v2 signature computed over ""
    let blank_sig = sign_edge_assertion_v2(secret, "firebase|owner-allowed", "Owner", now, "")?;
    let blank_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session/establish")
                .header("content-type", "application/json")
                .header(EDGE_SIGNATURE_HEADER, &blank_sig)
                .body(Body::from(serde_json::to_vec(&json!({
                    "subject": "firebase|owner-allowed",
                    "display_name": "Owner",
                    "timestamp": now,
                    "assertion_id": "   ",
                }))?))?,
        )
        .await?;
    assert_eq!(blank_resp.status(), StatusCode::UNAUTHORIZED);

    Ok(())
}
