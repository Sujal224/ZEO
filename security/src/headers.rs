//! Standard HTTP security header names and values shared across edge/API layers.

/// Header carrying a bounded, server-sanitized correlation ID.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// Header required on state-changing requests (Agent.md Section 6 & 13).
pub const CSRF_TOKEN_HEADER: &str = "x-csrf-token";

/// Header enforcing per-action deduplication on mutating requests.
pub const IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";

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
