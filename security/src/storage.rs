//! Opaque private-storage key generation and path-traversal prevention (`Agent.md` §7 & §13).
//!
//! Security invariants:
//! - Callers, models, and database rows handle only opaque storage keys — never filesystem paths.
//! - Keys must be 8..=128 bytes of `[a-z0-9_-]`, blocking `/`, `\`, `..`, NUL, drive letters,
//!   file extensions, and whitespace before any filesystem API is touched.

use thiserror::Error;
use uuid::Uuid;

/// Minimum length accepted for an opaque storage key.
pub const MIN_STORAGE_KEY_LEN: usize = 8;

/// Maximum length accepted for an opaque storage key.
pub const MAX_STORAGE_KEY_LEN: usize = 128;

/// Validation error when an opaque storage key violates strict character or length bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid opaque storage key")]
pub struct InvalidStorageKey;

/// Generate a fresh opaque storage key (`{sanitized_prefix}_{uuid_v4_simple}`) containing
/// zero path separators or file extensions.
#[must_use]
pub fn generate_opaque_storage_key(prefix: &str) -> String {
    let clean_prefix: String = prefix
        .bytes()
        .filter(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
        .take(32)
        .map(char::from)
        .collect();
    let effective = if clean_prefix.is_empty() {
        "blob"
    } else {
        clean_prefix.as_str()
    };
    format!("{effective}_{}", Uuid::new_v4().simple())
}

/// Validate that an opaque storage key cannot traverse paths or escape a private root directory.
pub fn validate_opaque_storage_key(key: &str) -> Result<(), InvalidStorageKey> {
    if key.len() < MIN_STORAGE_KEY_LEN || key.len() > MAX_STORAGE_KEY_LEN {
        return Err(InvalidStorageKey);
    }
    if !key
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(InvalidStorageKey);
    }
    Ok(())
}
