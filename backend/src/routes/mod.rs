pub mod analytics;
pub mod chat;
pub mod conversations;
pub mod documents;
pub mod health;
pub mod metrics;
pub mod models;
pub mod openapi;
pub mod runs;
pub mod session;

use std::collections::HashMap;

use http::Uri;

/// Parse simple query parameters from a request URI without enabling extra Axum features.
#[must_use]
pub fn query_params(uri: &Uri) -> HashMap<String, String> {
    uri.query()
        .map(|raw| {
            raw.split('&')
                .filter_map(|pair| pair.split_once('='))
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect()
        })
        .unwrap_or_default()
}
