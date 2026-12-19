//! Canonical OpenAPI 3.1 contract endpoint (`GET /api/v1/openapi.yaml`).

use axum::response::{IntoResponse, Response};
use http::header::CONTENT_TYPE;
use http::{HeaderValue, StatusCode};

/// Canonical OpenAPI 3.1.0 specification embedded from `contracts/openapi.yaml`.
pub const OPENAPI_YAML: &str = include_str!("../../../contracts/openapi.yaml");

/// `GET /api/v1/openapi.yaml` — returns the maintained OpenAPI 3.1 contract.
pub async fn get_openapi_yaml() -> Response {
    let mut response = (StatusCode::OK, OPENAPI_YAML).into_response();
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/yaml; charset=utf-8"),
    );
    response
}
