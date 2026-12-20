//! Same-origin and development loopback-twin policy enforcement.
//!
//! Security invariants:
//! - In production (`is_production = true`), the `Origin` header is mandatory on state-changing
//!   requests and must match `expected_public_origin` exactly in constant time.
//! - Outside production, if `expected_public_origin` is an HTTP loopback origin
//!   (`http://127.0.0.1:<port>` or `http://localhost:<port>`), its loopback twin on the
//!   exact same scheme and port is also allowed so local browsers work seamlessly without
//!   weakening cross-port or cross-host CSRF protection.

use crate::crypto::constant_time_eq;

/// Check whether `origin` matches `expected`, optionally permitting matching HTTP loopback twins.
#[must_use]
pub fn is_origin_allowed(origin: &str, expected: &str, allow_loopback_twin: bool) -> bool {
    let origin = origin.trim();
    let expected = expected.trim();
    if origin.is_empty() || expected.is_empty() {
        return false;
    }
    if constant_time_eq(origin, expected) {
        return true;
    }
    if !allow_loopback_twin {
        return false;
    }
    if let (Some(port_a), Some(port_b)) = (loopback_http_port(origin), loopback_http_port(expected))
    {
        return port_a == port_b;
    }
    false
}

/// Validate an optional request `Origin` header against the configured public origin and environment.
#[must_use]
pub fn verify_request_origin(
    origin_header: Option<&str>,
    expected_public_origin: Option<&str>,
    is_production: bool,
) -> bool {
    match origin_header {
        Some(origin) => expected_public_origin
            .is_some_and(|expected| is_origin_allowed(origin, expected, !is_production)),
        None => !is_production,
    }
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
