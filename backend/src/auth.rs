//! HTTP/SQLx authentication adapter delegating all cryptographic, cookie, CSRF,
//! origin, edge-assertion, and idempotency invariants to `zeo-security` (`Agent.md` §6 & §13).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use http::HeaderMap;
use http::header::{COOKIE, ORIGIN};
pub use zeo_security::crypto::{constant_time_eq, sha256_hex};
pub use zeo_security::headers::{
    CSRF_HEADER_NAME, EDGE_SIGNATURE_HEADER, IDEMPOTENCY_KEY_HEADER, validate_idempotency_key,
};
pub use zeo_security::origin::verify_request_origin;
pub use zeo_security::session::{
    DEFAULT_SESSION_IDLE_TIMEOUT_SECS, EdgeAssertionError, SESSION_COOKIE_NAME,
    build_clear_session_cookie, build_session_cookie, parse_session_cookie_value,
    verify_csrf_token_hash, verify_edge_assertion_payload_v2,
};
use zeo_security::{OwnerId, Principal, RequestId};

use crate::clock::{current_unix_secs, utc_now_iso8601, utc_offset_iso8601};
use crate::config::{AppConfig, AppEnv};
use crate::db::Database;
use crate::error::AppError;
use crate::repositories::auth_repo;

/// Verified caller session resolved from cookie + SQLite.
#[derive(Debug, Clone)]
pub struct AuthSession {
    pub session_id: String,
    pub owner_id: OwnerId,
    pub principal: Principal,
    pub display_name: String,
    pub csrf_token: String,
    csrf_token_hash: String,
}

/// Newly issued session tokens (raw values returned once at creation).
#[derive(Debug, Clone)]
pub struct IssuedSession {
    pub session_id: String,
    pub owner_id: OwnerId,
    pub raw_session_token: String,
    pub csrf_token: String,
    pub expires_at: String,
}

/// Generate 256 bits of CSPRNG entropy encoded as unpadded `base64url` via `zeo-security`.
pub fn generate_opaque_token() -> Result<String, &'static str> {
    zeo_security::crypto::generate_opaque_token().map_err(|_| "OS CSPRNG unavailable")
}

/// Derive a deterministic, tab-safe CSRF token from the raw `HttpOnly` session cookie via `zeo-security`.
pub fn derive_csrf_token(raw_session_token: &str) -> Result<String, &'static str> {
    zeo_security::session::derive_csrf_token(raw_session_token).map_err(|_| "invalid hmac key")
}

/// Issue and persist a fresh server-side session for `owner_id`.
pub async fn issue_session(
    db: &Database,
    owner_id: OwnerId,
    ttl_secs: u64,
) -> Result<IssuedSession, Box<dyn std::error::Error + Send + Sync>> {
    let raw_session_token = generate_opaque_token()?;
    let csrf_token = derive_csrf_token(&raw_session_token)?;
    let token_hash = sha256_hex(raw_session_token.as_bytes());
    let csrf_token_hash = sha256_hex(csrf_token.as_bytes());
    let ttl_i64 = i64::try_from(ttl_secs).unwrap_or(86_400);
    let expires_at = utc_offset_iso8601(ttl_i64);

    let session_id = auth_repo::create_session(
        db.pool(),
        owner_id,
        &token_hash,
        &csrf_token_hash,
        &expires_at,
    )
    .await?;

    Ok(IssuedSession {
        session_id,
        owner_id,
        raw_session_token,
        csrf_token,
        expires_at,
    })
}

/// Extract the `zeo_session` token value from HTTP `Cookie` headers.
#[must_use]
pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    for header_value in headers.get_all(COOKIE) {
        let Ok(raw) = header_value.to_str() else {
            continue;
        };
        if let Some(token) = parse_session_cookie_value(raw) {
            return Some(token);
        }
    }
    None
}

/// Bounded in-memory sliding-window limiter for sign-in establishment requests.
#[derive(Debug, Clone)]
pub struct LoginRateLimiter {
    max_attempts: usize,
    window_secs: u64,
    buckets: Arc<Mutex<HashMap<String, VecDeque<u64>>>>,
}

impl Default for LoginRateLimiter {
    fn default() -> Self {
        Self::new(5, 60)
    }
}

impl LoginRateLimiter {
    #[must_use]
    pub fn new(max_attempts: usize, window_secs: u64) -> Self {
        Self {
            max_attempts,
            window_secs,
            buckets: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Return `true` if the request is allowed, `false` if rate limit is exceeded.
    #[must_use]
    pub fn check(&self, key: &str, now_unix: u64) -> bool {
        let cutoff = now_unix.saturating_sub(self.window_secs);
        let Ok(mut map) = self.buckets.lock() else {
            return true;
        };
        if map.len() > 256 {
            map.retain(|_, q| q.back().is_some_and(|&ts| ts > cutoff));
        }
        let queue = map.entry(key.to_owned()).or_default();
        while queue.front().is_some_and(|&ts| ts <= cutoff) {
            queue.pop_front();
        }
        if queue.len() >= self.max_attempts {
            return false;
        }
        queue.push_back(now_unix);
        true
    }
}

/// Authenticate the incoming request cookie against active SQLite sessions,
/// enforcing the default 30-minute idle timeout.
pub async fn authenticate_session(
    db: Option<&Database>,
    headers: &HeaderMap,
    request_id: &RequestId,
) -> Result<AuthSession, AppError> {
    authenticate_session_with_idle(db, headers, DEFAULT_SESSION_IDLE_TIMEOUT_SECS, request_id).await
}

/// Authenticate the incoming request cookie against active SQLite sessions
/// with an explicit server-enforced idle timeout in seconds.
pub async fn authenticate_session_with_idle(
    db: Option<&Database>,
    headers: &HeaderMap,
    idle_timeout_secs: u64,
    request_id: &RequestId,
) -> Result<AuthSession, AppError> {
    let Some(db) = db else {
        return Err(AppError::DependencyUnavailable {
            request_id: request_id.clone(),
        });
    };

    let Some(raw_token) = extract_session_cookie(headers) else {
        return Err(AppError::AuthRequired {
            request_id: request_id.clone(),
        });
    };

    let token_hash = sha256_hex(raw_token.as_bytes());
    let now = utc_now_iso8601();
    let idle_i64 = i64::try_from(idle_timeout_secs).unwrap_or(1_800);
    let idle_cutoff = utc_offset_iso8601(-idle_i64);

    let record =
        auth_repo::find_active_session_by_token_hash(db.pool(), &token_hash, &now, &idle_cutoff)
            .await
            .map_err(|err| AppError::Internal {
                request_id: request_id.clone(),
                reason: err.to_string(),
            })?;

    let Some(record) = record else {
        return Err(AppError::AuthRequired {
            request_id: request_id.clone(),
        });
    };

    let principal = Principal::new(record.owner_id, record.external_subject).map_err(|err| {
        AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        }
    })?;

    let csrf_token = derive_csrf_token(&raw_token).map_err(|err| AppError::Internal {
        request_id: request_id.clone(),
        reason: err.to_owned(),
    })?;

    let _ = auth_repo::touch_session(db.pool(), &record.session_id, record.owner_id).await;

    Ok(AuthSession {
        session_id: record.session_id,
        owner_id: record.owner_id,
        principal,
        display_name: record.display_name,
        csrf_token,
        csrf_token_hash: record.csrf_token_hash,
    })
}

/// Enforce `Origin` (same-origin) and constant-time `X-CSRF-Token` validation via `zeo-security`.
pub fn verify_csrf_and_origin(
    config: &AppConfig,
    session: &AuthSession,
    headers: &HeaderMap,
    request_id: &RequestId,
) -> Result<(), AppError> {
    let origin = headers.get(ORIGIN).and_then(|v| v.to_str().ok());
    if !verify_request_origin(
        origin,
        config.public_origin.as_deref(),
        config.env == AppEnv::Production,
    ) {
        return Err(AppError::CsrfFailed {
            request_id: request_id.clone(),
        });
    }

    let Some(provided) = headers.get(CSRF_HEADER_NAME).and_then(|v| v.to_str().ok()) else {
        return Err(AppError::CsrfFailed {
            request_id: request_id.clone(),
        });
    };

    if !verify_csrf_token_hash(provided, &session.csrf_token_hash) {
        return Err(AppError::CsrfFailed {
            request_id: request_id.clone(),
        });
    }

    Ok(())
}

/// Verify a versioned v2 HMAC-SHA256 signed edge assertion from the reverse proxy / auth bridge.
/// Requires a non-empty one-use `assertion_id` and fails closed if `ZEO_ALLOWED_OWNER_SUBJECT`
/// is missing (outside validated loopback `ZEO_DEV_INSECURE=1` dev mode).
#[allow(clippy::too_many_arguments)]
pub fn verify_edge_assertion(
    config: &AppConfig,
    headers: &HeaderMap,
    subject: &str,
    display_name: &str,
    timestamp_unix: u64,
    assertion_id: &str,
    request_id: &RequestId,
) -> Result<(), AppError> {
    let Some(secret) = &config.edge_assertion_secret else {
        return Err(AppError::DependencyUnavailable {
            request_id: request_id.clone(),
        });
    };

    let allowed_subject = match config
        .allowed_owner_subject
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(allowlisted) => allowlisted,
        None if config.dev_insecure_loopback_active() => subject,
        None => {
            return Err(AppError::AuthRequired {
                request_id: request_id.clone(),
            });
        }
    };

    let signature_hex = headers
        .get(EDGE_SIGNATURE_HEADER)
        .and_then(|v| v.to_str().ok());

    verify_edge_assertion_payload_v2(
        secret.expose_str(),
        allowed_subject,
        signature_hex,
        subject,
        display_name,
        timestamp_unix,
        assertion_id,
        current_unix_secs(),
    )
    .map_err(|err| match err {
        EdgeAssertionError::InvalidSecretKey => AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        },
        EdgeAssertionError::TimestampSkewExceeded
        | EdgeAssertionError::SubjectNotAllowlisted
        | EdgeAssertionError::InvalidAssertionId
        | EdgeAssertionError::InvalidSignature => AppError::AuthRequired {
            request_id: request_id.clone(),
        },
    })
}

/// Extract and validate an inbound `Idempotency-Key` header via `zeo-security`.
pub fn extract_idempotency_key(
    headers: &HeaderMap,
    request_id: &RequestId,
) -> Result<String, AppError> {
    let Some(raw) = headers
        .get(IDEMPOTENCY_KEY_HEADER)
        .and_then(|v| v.to_str().ok())
    else {
        return Err(AppError::InvalidRequest {
            request_id: request_id.clone(),
        });
    };

    validate_idempotency_key(raw).map_err(|_| AppError::InvalidRequest {
        request_id: request_id.clone(),
    })
}
