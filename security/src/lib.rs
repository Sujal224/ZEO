//! Shared security policies, cryptography, session/CSRF/origin verification,
//! opaque storage guards, and identity primitives for ZEO.
//!
//! Architectural boundary:
//! - Intentionally free of HTTP frameworks (`axum`), databases (`sqlx`/`rusqlite`),
//!   async runtimes (`tokio`), and AI provider SDKs so `zeo-engine` (`ZeoTopia`) and
//!   `zeo-backend` share one auditable security foundation.

pub mod crypto;
pub mod headers;
pub mod identity;
pub mod origin;
pub mod policy;
pub mod secret;
pub mod session;
pub mod storage;

pub use crypto::{
    CryptoError, constant_time_eq, constant_time_eq_bytes, generate_opaque_token,
    hmac_sha256_base64url, hmac_sha256_bytes, hmac_sha256_hex, sha256_hex,
};
pub use identity::{IdValidationError, OwnerId, Principal, RequestId};
pub use origin::{is_origin_allowed, verify_request_origin};
pub use policy::{ModelDataClass, ToolPermission, ToolPolicy, is_permitted_for_model_egress};
pub use secret::Redacted;
pub use session::{
    CSRF_DERIVATION_CONTEXT, EDGE_TIMESTAMP_MAX_SKEW_SECS, EdgeAssertionError, SESSION_COOKIE_NAME,
    build_clear_session_cookie, build_session_cookie, derive_csrf_token,
    parse_session_cookie_value, sign_edge_assertion_v2, verify_csrf_token_hash,
    verify_edge_assertion_payload_v2,
};
pub use storage::{InvalidStorageKey, generate_opaque_storage_key, validate_opaque_storage_key};
