//! Authenticated identity and opaque correlation identifiers.
//!
//! Identifiers use 128-bit random UUIDv4 values by default and reject
//! path-like or control characters when parsed from untrusted headers.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Maximum length accepted for an inbound `x-request-id` correlation value.
pub const MAX_REQUEST_ID_LEN: usize = 64;

/// Validation error raised when constructing an identifier from untrusted input.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IdValidationError {
    #[error("identifier must not be empty")]
    Empty,
    #[error("identifier exceeds maximum length of {max} bytes")]
    TooLong { max: usize },
    #[error("identifier contains disallowed character")]
    InvalidCharacters,
    #[error("owner identifier must be a valid UUID")]
    InvalidUuid,
}

/// Opaque 128-bit owner identifier derived exclusively from verified auth state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OwnerId(Uuid);

impl OwnerId {
    /// Generate a fresh random owner identifier.
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::new_v4())
    }

    /// Construct from an existing UUID.
    #[must_use]
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Parse a UUID-formatted owner identifier.
    pub fn parse(raw: &str) -> Result<Self, IdValidationError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(IdValidationError::Empty);
        }
        Uuid::parse_str(trimmed)
            .map(Self)
            .map_err(|_| IdValidationError::InvalidUuid)
    }

    /// Access the underlying UUID.
    #[must_use]
    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl fmt::Display for OwnerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Verified caller identity passed from authentication middleware into domain code.
///
/// Must never be constructed from model output or unverified client headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    owner_id: OwnerId,
    subject: String,
}

impl Principal {
    /// Construct a verified principal from an owner ID and external IdP subject.
    pub fn new(owner_id: OwnerId, subject: impl Into<String>) -> Result<Self, IdValidationError> {
        let subject = subject.into();
        if subject.trim().is_empty() {
            return Err(IdValidationError::Empty);
        }
        Ok(Self { owner_id, subject })
    }

    /// Return the owner identifier authorized for this principal.
    #[must_use]
    pub const fn owner_id(&self) -> OwnerId {
        self.owner_id
    }

    /// Return the external identity provider subject identifier.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }
}

/// Bounded, log-safe request correlation identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(String);

impl RequestId {
    /// Generate a fresh UUIDv4 request identifier.
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    /// Validate an untrusted inbound `x-request-id` value.
    ///
    /// Allows only ASCII alphanumeric characters, `-`, and `_`, up to 64 bytes,
    /// preventing log injection and unbounded header reflection.
    pub fn parse(raw: &str) -> Result<Self, IdValidationError> {
        if raw.is_empty() {
            return Err(IdValidationError::Empty);
        }
        if raw.len() > MAX_REQUEST_ID_LEN {
            return Err(IdValidationError::TooLong {
                max: MAX_REQUEST_ID_LEN,
            });
        }
        if !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(IdValidationError::InvalidCharacters);
        }
        Ok(Self(raw.to_owned()))
    }

    /// Return the string slice for headers and structured logs.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
