//! Framework-agnostic session cookie parsing/formatting, deterministic tab-safe CSRF
//! derivation, and HMAC-signed edge assertion verification (`Agent.md` §6 & §13).
//!
//! Security invariants:
//! - Only SHA-256 hashes of session and CSRF tokens are persisted in storage.
//! - CSRF tokens derive deterministically via domain-separated HMAC-SHA256 from the raw
//!   `HttpOnly` session cookie so database dumps cannot reconstruct either token.
//! - Edge assertions enforce bounded timestamp skew, optional subject allowlists, and
//!   constant-time HMAC-SHA256 verification.

use thiserror::Error;

use crate::crypto::{
    CryptoError, constant_time_eq, hmac_sha256_base64url, hmac_sha256_hex, sha256_hex,
};

/// Cookie name carrying the opaque server-side session token.
pub const SESSION_COOKIE_NAME: &str = "zeo_session";

/// Maximum accepted length (in bytes) for an inbound `zeo_session` cookie value.
pub const MAX_SESSION_COOKIE_TOKEN_LEN: usize = 256;

/// Domain-separation context label for deterministic CSRF token derivation.
pub const CSRF_DERIVATION_CONTEXT: &[u8] = b"zeo-csrf-v1";

/// Maximum clock skew tolerated for reverse-proxy edge assertion timestamps (in seconds).
pub const EDGE_TIMESTAMP_MAX_SKEW_SECS: u64 = 60;

/// Default maximum absolute session lifetime (12 hours).
pub const DEFAULT_SESSION_ABSOLUTE_TTL_SECS: u64 = 43_200;

/// Default maximum idle time before a session is revoked server-side (30 minutes).
pub const DEFAULT_SESSION_IDLE_TIMEOUT_SECS: u64 = 1_800;

/// Maximum accepted length for a one-use edge assertion ID.
pub const MAX_ASSERTION_ID_LEN: usize = 128;

/// Verification failure raised when validating an inbound reverse-proxy edge assertion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum EdgeAssertionError {
    #[error("edge assertion timestamp exceeded allowed skew window")]
    TimestampSkewExceeded,

    #[error("edge assertion subject is not permitted")]
    SubjectNotAllowlisted,

    #[error("edge assertion signature is missing or invalid")]
    InvalidSignature,

    #[error("edge assertion ID is invalid")]
    InvalidAssertionId,

    #[error("invalid edge assertion HMAC key")]
    InvalidSecretKey,
}

/// Derive a deterministic, tab-safe CSRF token from the raw `HttpOnly` session cookie.
pub fn derive_csrf_token(raw_session_token: &str) -> Result<String, CryptoError> {
    hmac_sha256_base64url(raw_session_token.as_bytes(), CSRF_DERIVATION_CONTEXT)
}

/// Verify an inbound `X-CSRF-Token` value against the stored SHA-256 CSRF hash in constant time.
#[must_use]
pub fn verify_csrf_token_hash(provided_csrf: &str, expected_csrf_sha256_hex: &str) -> bool {
    let trimmed = provided_csrf.trim();
    if trimmed.is_empty() {
        return false;
    }
    let provided_hash = sha256_hex(trimmed.as_bytes());
    constant_time_eq(&provided_hash, expected_csrf_sha256_hex)
}

/// Format a `Set-Cookie` header value establishing `zeo_session` with strict attributes.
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

/// Format a `Set-Cookie` header value immediately expiring `zeo_session` on logout.
#[must_use]
pub fn build_clear_session_cookie(secure: bool) -> String {
    if secure {
        format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Secure; Max-Age=0")
    } else {
        format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
    }
}

/// Extract the bounded `zeo_session` token from a raw HTTP `Cookie` header string.
#[must_use]
pub fn parse_session_cookie_value(raw_cookie_header: &str) -> Option<String> {
    let prefix = format!("{SESSION_COOKIE_NAME}=");
    for pair in raw_cookie_header.split(';') {
        let trimmed = pair.trim();
        if let Some(value) = trimmed.strip_prefix(&prefix) {
            let token = value.trim();
            if !token.is_empty()
                && token.len() <= MAX_SESSION_COOKIE_TOKEN_LEN
                && !token.bytes().any(|b| b.is_ascii_control())
            {
                return Some(token.to_owned());
            }
        }
    }
    None
}

/// Compute the canonical HMAC-SHA256 hex signature over `subject:display_name:timestamp_unix`.
pub fn sign_edge_assertion(
    secret: &str,
    subject: &str,
    display_name: &str,
    timestamp_unix: u64,
) -> Result<String, CryptoError> {
    let canonical = format!(
        "{}:{}:{}",
        subject.trim(),
        display_name.trim(),
        timestamp_unix
    );
    hmac_sha256_hex(secret.as_bytes(), canonical.as_bytes())
}

/// Verify a reverse-proxy edge assertion against clock skew, optional subject allowlist,
/// and constant-time HMAC-SHA256 signature equality.
pub fn verify_edge_assertion_payload(
    secret: &str,
    allowed_subject: Option<&str>,
    signature_hex: Option<&str>,
    subject: &str,
    display_name: &str,
    timestamp_unix: u64,
    now_unix: u64,
) -> Result<(), EdgeAssertionError> {
    if now_unix.abs_diff(timestamp_unix) > EDGE_TIMESTAMP_MAX_SKEW_SECS {
        return Err(EdgeAssertionError::TimestampSkewExceeded);
    }

    if let Some(allowlisted) = allowed_subject
        && !constant_time_eq(subject.trim(), allowlisted.trim())
    {
        return Err(EdgeAssertionError::SubjectNotAllowlisted);
    }

    let Some(sig) = signature_hex.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(EdgeAssertionError::InvalidSignature);
    };

    let expected_hex = sign_edge_assertion(secret, subject, display_name, timestamp_unix)
        .map_err(|_| EdgeAssertionError::InvalidSecretKey)?;

    if !constant_time_eq(&expected_hex, &sig.to_ascii_lowercase()) {
        return Err(EdgeAssertionError::InvalidSignature);
    }

    Ok(())
}

/// Validate a bounded, printable one-use edge assertion ID.
#[must_use]
pub fn is_valid_assertion_id(assertion_id: &str) -> bool {
    let trimmed = assertion_id.trim();
    !trimmed.is_empty()
        && trimmed.len() <= MAX_ASSERTION_ID_LEN
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Compute the versioned v2 HMAC-SHA256 hex signature over
/// `v2:subject:display_name:timestamp_unix:assertion_id`.
pub fn sign_edge_assertion_v2(
    secret: &str,
    subject: &str,
    display_name: &str,
    timestamp_unix: u64,
    assertion_id: &str,
) -> Result<String, CryptoError> {
    let canonical = format!(
        "v2:{}:{}:{}:{}",
        subject.trim(),
        display_name.trim(),
        timestamp_unix,
        assertion_id.trim()
    );
    hmac_sha256_hex(secret.as_bytes(), canonical.as_bytes())
}

/// Verify a versioned v2 edge assertion with a one-use `assertion_id`, clock skew check,
/// optional subject allowlist, and constant-time HMAC-SHA256 verification.
#[allow(clippy::too_many_arguments)]
pub fn verify_edge_assertion_payload_v2(
    secret: &str,
    allowed_subject: Option<&str>,
    signature_hex: Option<&str>,
    subject: &str,
    display_name: &str,
    timestamp_unix: u64,
    assertion_id: &str,
    now_unix: u64,
) -> Result<(), EdgeAssertionError> {
    if !is_valid_assertion_id(assertion_id) {
        return Err(EdgeAssertionError::InvalidAssertionId);
    }

    if now_unix.abs_diff(timestamp_unix) > EDGE_TIMESTAMP_MAX_SKEW_SECS {
        return Err(EdgeAssertionError::TimestampSkewExceeded);
    }

    if let Some(allowlisted) = allowed_subject
        && !constant_time_eq(subject.trim(), allowlisted.trim())
    {
        return Err(EdgeAssertionError::SubjectNotAllowlisted);
    }

    let Some(sig) = signature_hex.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(EdgeAssertionError::InvalidSignature);
    };

    let expected_hex =
        sign_edge_assertion_v2(secret, subject, display_name, timestamp_unix, assertion_id)
            .map_err(|_| EdgeAssertionError::InvalidSecretKey)?;

    if !constant_time_eq(&expected_hex, &sig.to_ascii_lowercase()) {
        return Err(EdgeAssertionError::InvalidSignature);
    }

    Ok(())
}
