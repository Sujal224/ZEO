//! Standard HTTP security header names, defensive response header values, and
//! untrusted header-value validators shared across edge and API layers.

use crate::identity::IdValidationError;

/// Header carrying a bounded, server-sanitized correlation ID.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// Header required on state-changing requests (`Agent.md` §6 & §13).
pub const CSRF_TOKEN_HEADER: &str = "x-csrf-token";

/// Backwards-compatible alias for `CSRF_TOKEN_HEADER`.
pub const CSRF_HEADER_NAME: &str = CSRF_TOKEN_HEADER;

/// Header enforcing per-action deduplication on mutating requests.
pub const IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";

/// Header carrying the reverse-proxy edge assertion HMAC-SHA256 hex signature.
pub const EDGE_SIGNATURE_HEADER: &str = "x-zeo-edge-signature";

/// Minimum length accepted for an `Idempotency-Key` header value.
pub const MIN_IDEMPOTENCY_KEY_LEN: usize = 8;

/// Maximum length accepted for an `Idempotency-Key` header value.
pub const MAX_IDEMPOTENCY_KEY_LEN: usize = 128;

/// Prevent MIME sniffing on API and asset responses.
pub const X_CONTENT_TYPE_OPTIONS_VALUE: &str = "nosniff";

/// Prevent clickjacking / framing of API responses.
pub const X_FRAME_OPTIONS_VALUE: &str = "DENY";

/// Suppress referrer leakage from authenticated endpoints.
pub const REFERRER_POLICY_VALUE: &str = "no-referrer";

/// Prevent caching of private responses, errors, and streams.
pub const CACHE_CONTROL_NO_STORE_VALUE: &str = "no-store";

/// Disable unnecessary browser capabilities on backend responses.
pub const PERMISSIONS_POLICY_VALUE: &str = "camera=(), microphone=(), geolocation=()";

/// Validate an untrusted `Idempotency-Key` header value (`8..=128` ASCII `[A-Za-z0-9._:-]`).
pub fn validate_idempotency_key(raw: &str) -> Result<String, IdValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IdValidationError::Empty);
    }
    if trimmed.len() < MIN_IDEMPOTENCY_KEY_LEN || trimmed.len() > MAX_IDEMPOTENCY_KEY_LEN {
        return Err(IdValidationError::TooLong {
            max: MAX_IDEMPOTENCY_KEY_LEN,
        });
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b':')
    {
        return Err(IdValidationError::InvalidCharacters);
    }
    Ok(trimmed.to_owned())
}
