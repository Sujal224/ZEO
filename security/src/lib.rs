//! Shared security policies and primitives for ZEO.
//!
//! This crate is intentionally independent of HTTP frameworks, databases,
//! and AI providers so that `backend` and `engine` share identical invariants.

pub mod headers;
pub mod identity;
pub mod policy;
pub mod secret;

pub use identity::{IdValidationError, OwnerId, Principal, RequestId};
pub use policy::{ToolPermission, ToolPolicy};
pub use secret::Redacted;
