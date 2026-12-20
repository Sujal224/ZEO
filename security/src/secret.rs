//! Redaction wrapper preventing accidental secret leakage in logs, traces, and errors.

use std::fmt;

/// Holds a sensitive value whose `Debug` and `Display` implementations always emit `[REDACTED]`.
#[derive(Clone, PartialEq, Eq)]
pub struct Redacted<T>(T);

impl<T> Redacted<T> {
    /// Wrap a sensitive value so formatting always emits `[REDACTED]`.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// Explicitly borrow the inner value at the narrow point of authorized use.
    #[must_use]
    pub const fn expose(&self) -> &T {
        &self.0
    }
}

impl Redacted<String> {
    /// Borrow the inner secret as a `&str` at the narrow point of authorized use.
    #[must_use]
    pub fn expose_str(&self) -> &str {
        self.0.as_str()
    }
}

impl<T> fmt::Debug for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl<T> fmt::Display for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}
