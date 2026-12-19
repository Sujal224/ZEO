//! Session cookie authentication, deterministic CSRF derivation, Origin checks,
//! and optional HMAC-signed edge assertion verification (`Agent.md` §6 & §13).
//!
//! Security invariants:
//! - Only SHA-256 hashes of session and CSRF tokens are stored in SQLite.
//! - CSRF token is derived via HMAC-SHA256 from the raw `HttpOnly` session cookie,
//!   so multiple browser tabs share a stable token without storing plaintext in SQLite.
//! - All secret comparisons use constant-time `subtle::ConstantTimeEq`.
//! - No client-supplied owner header is ever trusted.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use http::HeaderMap;
use http::header::{COOKIE, ORIGIN};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use zeo_security::{OwnerId, Principal, RequestId};

use crate::clock::{current_unix_secs, utc_now_iso8601, utc_offset_iso8601};
use crate::config::{AppConfig, AppEnv};
use crate::db::Database;
use crate::error::AppError;
use crate::repositories::auth_repo;

type HmacSha256 = Hmac<Sha256>;

/// Cookie carrying the opaque server-side session token.
pub const SESSION_COOKIE_NAME: &str = "zeo_session";
/// Request header carrying the per-session CSRF token on state-changing requests.
pub const CSRF_HEADER_NAME: &str = "x-csrf-token";
/// Request header carrying the idempotency key on retryable mutating endpoints.
pub const IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";
/// Request header carrying the edge assertion HMAC signature (hex SHA-256).
pub const EDGE_SIGNATURE_HEADER: &str = "x-zeo-edge-signature";
/// Maximum clock skew tolerated for edge assertion timestamps.
const EDGE_TIMESTAMP_MAX_SKEW_SECS: u64 = 60;
/// Domain separation label for CSRF token derivation.
const CSRF_DERIVATION_CONTEXT: &[u8] = b"zeo-csrf-v1";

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

/// Generate 256 bits of CSPRNG entropy encoded as unpadded base64url.
pub fn generate_opaque_token() -> Result<String, &'static str> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| "OS CSPRNG unavailable")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Compute lowercase hex SHA-256 digest (re-exported from `zeo_engine::util`).
pub use zeo_engine::util::sha256_hex;

/// Derive a stable, tab-safe CSRF token strictly from the raw `HttpOnly` session cookie.
///
/// Reading SQLite alone yields only `SHA-256(raw_session_token)` and `SHA-256(csrf_token)`,
/// so neither token can be reconstructed from a database snapshot.
pub fn derive_csrf_token(raw_session_token: &str) -> Result<String, &'static str> {
    let mut mac =
        HmacSha256::new_from_slice(raw_session_token.as_bytes()).map_err(|_| "invalid hmac key")?;
    mac.update(CSRF_DERIVATION_CONTEXT);
    let tag = mac.finalize().into_bytes();
    Ok(URL_SAFE_NO_PAD.encode(tag))
}

/// Constant-time comparison for UTF-8 token or hex signature strings.
#[must_use]
pub fn constant_time_eq(left: &str, right: &str) -> bool {
    left.as_bytes().ct_eq(right.as_bytes()).into()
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

/// Format a `Set-Cookie` header value establishing `zeo_session`.
#[must_use]
pub fn build_session_cookie(raw_token: &str, max_age_secs: u64, secure: bool) -> String {
    if secure {
        format!(
            "{SESSION_COOKIE_NAME}={raw_token}; Path=/; HttpOnly; SameSite=Lax; Secure; Max-Age={max_age_secs}"
        )
    } else {
        format!(
            "{SESSION_COOKIE_NAME}={raw_token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}"
        )
    }
}

/// Format a `Set-Cookie` header value clearing `zeo_session` on logout.
#[must_use]
pub fn build_clear_session_cookie(secure: bool) -> String {
    if secure {
        format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Secure; Max-Age=0")
    } else {
        format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
    }
}

/// Extract the `zeo_session` token value from HTTP `Cookie` headers.
#[must_use]
pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    for header_value in headers.get_all(COOKIE) {
        let Ok(raw) = header_value.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let trimmed = pair.trim();
            if let Some(value) = trimmed.strip_prefix(&format!("{SESSION_COOKIE_NAME}=")) {
                let token = value.trim();
                if !token.is_empty() && token.len() <= 256 {
                    return Some(token.to_owned());
                }
            }
        }
    }
    None
}

/// Authenticate the incoming request cookie against active SQLite sessions.
pub async fn authenticate_session(
    db: Option<&Database>,
    headers: &HeaderMap,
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

    let record = auth_repo::find_active_session_by_token_hash(db.pool(), &token_hash, &now)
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

/// Enforce `Origin` (same-origin) and constant-time `X-CSRF-Token` validation.
///
/// Outside production, if `PUBLIC_ORIGIN` is a loopback HTTP origin (`127.0.0.1:<port>`
/// or `localhost:<port>`), its matching loopback twin on the exact same scheme and port
/// is also permitted so local dev works seamlessly on either URL without weakening CSRF.
pub fn verify_csrf_and_origin(
    config: &AppConfig,
    session: &AuthSession,
    headers: &HeaderMap,
    request_id: &RequestId,
) -> Result<(), AppError> {
    match headers.get(ORIGIN).and_then(|v| v.to_str().ok()) {
        Some(origin) => {
            let allowed = config.public_origin.as_deref();
            if allowed.is_none_or(|expected| {
                !is_origin_allowed(origin.trim(), expected.trim(), config.env)
            }) {
                return Err(AppError::CsrfFailed {
                    request_id: request_id.clone(),
                });
            }
        }
        None => {
            if config.env == AppEnv::Production {
                return Err(AppError::CsrfFailed {
                    request_id: request_id.clone(),
                });
            }
        }
    }

    let Some(provided) = headers
        .get(CSRF_HEADER_NAME)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(AppError::CsrfFailed {
            request_id: request_id.clone(),
        });
    };

    let provided_hash = sha256_hex(provided.as_bytes());
    if !constant_time_eq(&provided_hash, &session.csrf_token_hash) {
        return Err(AppError::CsrfFailed {
            request_id: request_id.clone(),
        });
    }

    Ok(())
}

fn is_origin_allowed(origin: &str, expected: &str, env: AppEnv) -> bool {
    if constant_time_eq(origin, expected) {
        return true;
    }
    if env == AppEnv::Production {
        return false;
    }
    if let (Some(port_a), Some(port_b)) = (loopback_http_port(origin), loopback_http_port(expected))
    {
        return port_a == port_b;
    }
    false
}

fn loopback_http_port(origin: &str) -> Option<&str> {
    let rest = origin.strip_prefix("http://")?;
    let host_port = rest
        .strip_prefix("127.0.0.1")
        .or_else(|| rest.strip_prefix("localhost"))?;
    if host_port.is_empty() {
        return Some("80");
    }
    let port = host_port.strip_prefix(':')?;
    if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
        Some(port)
    } else {
        None
    }
}

/// Verify an HMAC-SHA256 signed edge assertion from the OIDC-terminating reverse proxy.
pub fn verify_edge_assertion(
    config: &AppConfig,
    headers: &HeaderMap,
    subject: &str,
    display_name: &str,
    timestamp_unix: u64,
    request_id: &RequestId,
) -> Result<(), AppError> {
    let Some(secret) = &config.edge_assertion_secret else {
        return Err(AppError::DependencyUnavailable {
            request_id: request_id.clone(),
        });
    };

    let now = current_unix_secs();
    if now.abs_diff(timestamp_unix) > EDGE_TIMESTAMP_MAX_SKEW_SECS {
        return Err(AppError::AuthRequired {
            request_id: request_id.clone(),
        });
    }

    if let Some(allowlisted) = &config.allowed_owner_subject
        && !constant_time_eq(subject.trim(), allowlisted.trim())
    {
        return Err(AppError::AuthRequired {
            request_id: request_id.clone(),
        });
    }

    let Some(signature_hex) = headers
        .get(EDGE_SIGNATURE_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(AppError::AuthRequired {
            request_id: request_id.clone(),
        });
    };

    let canonical = format!(
        "{}:{}:{}",
        subject.trim(),
        display_name.trim(),
        timestamp_unix
    );
    let mut mac =
        HmacSha256::new_from_slice(secret.expose().as_bytes()).map_err(|_| AppError::Internal {
            request_id: request_id.clone(),
            reason: "invalid edge assertion hmac key".to_owned(),
        })?;
    mac.update(canonical.as_bytes());
    let expected_hex = hex::encode(mac.finalize().into_bytes());

    if !constant_time_eq(&expected_hex, &signature_hex.to_ascii_lowercase()) {
        return Err(AppError::AuthRequired {
            request_id: request_id.clone(),
        });
    }

    Ok(())
}

/// Extract and validate an inbound `Idempotency-Key` header (8..=128 ASCII chars).
pub fn extract_idempotency_key(
    headers: &HeaderMap,
    request_id: &RequestId,
) -> Result<String, AppError> {
    let Some(raw) = headers
        .get(IDEMPOTENCY_KEY_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    else {
        return Err(AppError::InvalidRequest {
            request_id: request_id.clone(),
        });
    };

    if raw.len() < 8
        || raw.len() > 128
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b':')
    {
        return Err(AppError::InvalidRequest {
            request_id: request_id.clone(),
        });
    }

    Ok(raw.to_owned())
}

#[cfg(test)]
mod origin_tests {
    use super::*;

    #[test]
    fn dev_allows_matching_loopback_twin_and_blocks_other_origins_and_ports() {
        assert!(is_origin_allowed(
            "http://localhost:3000",
            "http://127.0.0.1:3000",
            AppEnv::Development
        ));
        assert!(is_origin_allowed(
            "http://127.0.0.1:3000",
            "http://localhost:3000",
            AppEnv::Development
        ));
        assert!(!is_origin_allowed(
            "http://localhost:3001",
            "http://127.0.0.1:3000",
            AppEnv::Development
        ));
        assert!(!is_origin_allowed(
            "https://evil.example",
            "http://127.0.0.1:3000",
            AppEnv::Development
        ));
        assert!(!is_origin_allowed(
            "http://localhost:3000",
            "http://127.0.0.1:3000",
            AppEnv::Production
        ));
        assert!(is_origin_allowed(
            "https://zeo.example",
            "https://zeo.example",
            AppEnv::Production
        ));
    }
}
