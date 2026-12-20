//! Pure cryptographic and constant-time primitives shared across `zeo-engine` and `zeo-backend`.
//!
//! Security invariants:
//! - Secret comparisons execute in constant time via `subtle::ConstantTimeEq`.
//! - Opaque bearer/session tokens draw 256 bits of OS CSPRNG entropy (`getrandom`).
//! - Zero HTTP, database, or async runtime coupling.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;

type HmacSha256 = Hmac<Sha256>;

/// Number of CSPRNG bytes generated for opaque bearer/session tokens (256 bits).
pub const OPAQUE_TOKEN_BYTES: usize = 32;

/// Typed cryptographic primitive error (never echoes key material).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CryptoError {
    #[error("operating system CSPRNG is unavailable")]
    CsprngUnavailable,

    #[error("invalid HMAC key length")]
    InvalidHmacKey,
}

/// Compute lowercase hexadecimal SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Constant-time equality check over raw byte slices.
#[must_use]
pub fn constant_time_eq_bytes(left: &[u8], right: &[u8]) -> bool {
    left.ct_eq(right).into()
}

/// Constant-time equality check over UTF-8 token, digest, or signature strings.
#[must_use]
pub fn constant_time_eq(left: &str, right: &str) -> bool {
    constant_time_eq_bytes(left.as_bytes(), right.as_bytes())
}

/// Compute a 32-byte HMAC-SHA256 authentication tag over `message` keyed by `key`.
pub fn hmac_sha256_bytes(key: &[u8], message: &[u8]) -> Result<[u8; 32], CryptoError> {
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| CryptoError::InvalidHmacKey)?;
    mac.update(message);
    let tag = mac.finalize().into_bytes();
    let mut out = [0_u8; 32];
    out.copy_from_slice(&tag);
    Ok(out)
}

/// Compute lowercase hexadecimal HMAC-SHA256 authentication tag over `message`.
pub fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> Result<String, CryptoError> {
    hmac_sha256_bytes(key, message).map(hex::encode)
}

/// Compute unpadded `base64url` HMAC-SHA256 authentication tag over `message`.
pub fn hmac_sha256_base64url(key: &[u8], message: &[u8]) -> Result<String, CryptoError> {
    hmac_sha256_bytes(key, message).map(|tag| URL_SAFE_NO_PAD.encode(tag))
}

/// Generate 256 bits of OS CSPRNG entropy encoded as unpadded `base64url`.
pub fn generate_opaque_token() -> Result<String, CryptoError> {
    let mut bytes = [0_u8; OPAQUE_TOKEN_BYTES];
    getrandom::getrandom(&mut bytes).map_err(|_| CryptoError::CsprngUnavailable)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
