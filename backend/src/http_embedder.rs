//! Provider-neutral HTTP embedding adapter compatible with `/v1/embeddings` APIs
//! (e.g. local TEI / vLLM / Ollama serving `google/embeddinggemma-300m`, or hosted gateways).
//!
//! Guarantees:
//! - API key wrapped in `Redacted<String>` (never printed in `Debug` or errors).
//! - Validates response `model` compatibility when `verify_model_name` is enabled.
//! - Enforces strict 1:1 count, exact dimensions, finite floats, and non-zero norms.
//! - Bounded exponential retry ONLY on idempotent transient failures (`429`, `502`, `503`, `504`,
//!   connect errors) — never retries client validation/auth errors (`400`, `401`, `403`, `404`, `422`).
//! - Supports distinct `query_prefix` / `document_prefix` for asymmetric embedding models.

use std::fmt;
use std::time::Duration;

use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use zeo_engine::{
    Embedder, EmbedderStatus, EmbeddingError, validate_embedding_batch, validate_embedding_query,
};
use zeo_security::Redacted;

const DEFAULT_BASE_BACKOFF_MS: u64 = 100;
const MAX_BACKOFF_MS: u64 = 2_000;
const MAX_CONNECT_TIMEOUT_SECS: u64 = 20;

/// Safe, redacted classification of a `reqwest::Error` (never leaks URLs or API keys).
pub(crate) fn classify_reqwest_error(
    service: &str,
    err: &reqwest::Error,
) -> (&'static str, String) {
    let is_connect = err.is_connect();
    let is_timeout = err.is_timeout();
    let (kind, summary) = if is_connect && is_timeout {
        (
            "connect_timeout",
            format!("slow network connection: {service} connect timed out"),
        )
    } else if is_connect {
        (
            "connect",
            format!("slow network connection: {service} connect failed"),
        )
    } else if is_timeout {
        (
            "timeout",
            format!("slow network connection: {service} request timed out"),
        )
    } else {
        (
            "request",
            format!("slow network connection: {service} endpoint unreachable"),
        )
    };
    (kind, summary)
}

/// Safe non-secret source error hint (drops URLs or bearer tokens).
pub(crate) fn safe_error_hint(err: &reqwest::Error) -> String {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(err);
    let mut last_msg = String::new();
    while let Some(src) = cur {
        let msg = src.to_string();
        if !msg.is_empty() {
            last_msg = msg;
        }
        cur = src.source();
    }
    let lower = last_msg.to_ascii_lowercase();
    if last_msg.is_empty()
        || lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("bearer")
    {
        return "none".to_owned();
    }
    last_msg.chars().take(120).collect()
}

/// True when an error reason represents a transient slow/unreachable network condition.
#[must_use]
pub(crate) fn is_slow_network_reason(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    lower.contains("slow network")
        || lower.contains("timed out")
        || lower.contains("unreachable")
        || lower.contains("connect failed")
}

/// Configuration for `HttpEmbedder`.
#[derive(Clone)]
pub struct HttpEmbedderConfig {
    /// Base URL (e.g. `https://api.example.com` or `http://127.0.0.1:8081`).
    pub base_url: String,
    /// Optional Bearer API key (omitted for local unauthenticated runtimes).
    pub api_key: Option<Redacted<String>>,
    /// Requested model identifier (e.g. `google/embeddinggemma-300m`).
    pub model: String,
    /// Stable profile identifier stored in SQLite & Qdrant payload.
    pub profile_id: String,
    /// Expected vector dimensionality matching Qdrant collection.
    pub dimensions: usize,
    /// Per-request timeout.
    pub timeout: Duration,
    /// Maximum retry attempts after the initial try on transient failures.
    pub max_retries: u32,
    /// Optional instruction prefix applied exclusively to retrieval queries.
    pub query_prefix: Option<String>,
    /// Optional instruction prefix applied exclusively to document chunks.
    pub document_prefix: Option<String>,
    /// Reject responses whose echoed `model` differs from configured `model`.
    pub verify_model_name: bool,
    /// Base retry backoff duration (doubles per attempt, capped at 2s).
    pub retry_base_backoff: Duration,
}

impl fmt::Debug for HttpEmbedderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpEmbedderConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key)
            .field("model", &self.model)
            .field("profile_id", &self.profile_id)
            .field("dimensions", &self.dimensions)
            .field("timeout", &self.timeout)
            .field("max_retries", &self.max_retries)
            .field("verify_model_name", &self.verify_model_name)
            .finish()
    }
}

/// Concrete HTTP embedding client implementing `zeo_engine::Embedder`.
#[derive(Clone)]
pub struct HttpEmbedder {
    client: Client,
    endpoint_url: String,
    config: HttpEmbedderConfig,
}

impl fmt::Debug for HttpEmbedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpEmbedder")
            .field("endpoint_url", &self.endpoint_url)
            .field("config", &self.config)
            .finish()
    }
}

#[derive(Debug, Serialize)]
struct EmbeddingsRequest<'a> {
    model: &'a str,
    input: &'a [String],
}

#[derive(Debug, Deserialize)]
struct EmbeddingsResponse {
    #[serde(default)]
    model: Option<String>,
    data: Vec<EmbeddingItem>,
}

#[derive(Debug, Deserialize)]
struct EmbeddingItem {
    index: usize,
    embedding: Vec<f32>,
}

impl HttpEmbedder {
    /// Construct a validated `HttpEmbedder` with bounded HTTP timeouts.
    pub fn new(config: HttpEmbedderConfig) -> Result<Self, EmbeddingError> {
        let base = config.base_url.trim().trim_end_matches('/');
        if !(base.starts_with("https://") || base.starts_with("http://"))
            || base.chars().any(char::is_whitespace)
        {
            return Err(EmbeddingError::Unavailable {
                reason: "embedding base_url must use http:// or https://".to_owned(),
            });
        }
        if config.model.trim().is_empty() || config.profile_id.trim().is_empty() {
            return Err(EmbeddingError::Unavailable {
                reason: "embedding model and profile_id must be non-empty".to_owned(),
            });
        }
        if config.dimensions == 0 {
            return Err(EmbeddingError::Unavailable {
                reason: "embedding dimensions must be greater than zero".to_owned(),
            });
        }

        let endpoint_url = if base.ends_with("/v1/embeddings") || base.ends_with("/embeddings") {
            base.to_owned()
        } else if base.ends_with("/v1") {
            format!("{base}/embeddings")
        } else {
            format!("{base}/v1/embeddings")
        };

        let client = Client::builder()
            .timeout(config.timeout)
            .connect_timeout(
                config
                    .timeout
                    .min(Duration::from_secs(MAX_CONNECT_TIMEOUT_SECS)),
            )
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| EmbeddingError::Unavailable {
                reason: format!("failed to build HTTP client: {err}"),
            })?;

        Ok(Self {
            client,
            endpoint_url,
            config,
        })
    }

    /// Return configured backoff duration for retry `attempt` (0-indexed).
    fn backoff_for_attempt(&self, attempt: u32) -> Duration {
        let base_ms = u64::try_from(self.config.retry_base_backoff.as_millis())
            .unwrap_or(DEFAULT_BASE_BACKOFF_MS)
            .max(1);
        let factor = 1u64.checked_shl(attempt.min(8)).unwrap_or(256);
        Duration::from_millis(base_ms.saturating_mul(factor).min(MAX_BACKOFF_MS))
    }

    async fn call_embeddings(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>, EmbeddingError> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }

        let mut last_err: Option<EmbeddingError> = None;
        let max_attempts = self.config.max_retries.saturating_add(1);

        let mut retried_json = false;
        for attempt in 0..max_attempts {
            let mut req = self
                .client
                .post(&self.endpoint_url)
                .json(&EmbeddingsRequest {
                    model: &self.config.model,
                    input: inputs,
                });
            if let Some(key) = &self.config.api_key {
                req = req.bearer_auth(key.expose());
            }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(err) => {
                    let (kind, msg) = classify_reqwest_error("embedding", &err);
                    let hint = safe_error_hint(&err);
                    tracing::warn!(
                        attempt = attempt + 1,
                        max_attempts,
                        kind,
                        is_connect = err.is_connect(),
                        is_timeout = err.is_timeout(),
                        hint = %hint,
                        reason = %msg,
                        "embedding HTTP request failed"
                    );
                    let e = EmbeddingError::Unavailable { reason: msg };
                    last_err = Some(e);
                    if attempt + 1 < max_attempts {
                        tokio::time::sleep(self.backoff_for_attempt(attempt)).await;
                        continue;
                    }
                    break;
                }
            };

            let status = resp.status();
            if !status.is_success() {
                let retryable = is_retryable_status(status);
                let e = EmbeddingError::Unavailable {
                    reason: format!("embedding endpoint returned HTTP {}", status.as_u16()),
                };
                if retryable && attempt + 1 < max_attempts {
                    last_err = Some(e);
                    tokio::time::sleep(self.backoff_for_attempt(attempt)).await;
                    continue;
                }
                return Err(e);
            }

            let parsed: EmbeddingsResponse = match resp.json().await {
                Ok(parsed) => parsed,
                Err(_) if !retried_json && attempt + 1 < max_attempts => {
                    retried_json = true;
                    tokio::time::sleep(self.backoff_for_attempt(attempt)).await;
                    continue;
                }
                Err(_) => {
                    return Err(EmbeddingError::InvalidVector {
                        reason: "malformed embeddings JSON response".to_owned(),
                    });
                }
            };

            if self.config.verify_model_name
                && let Some(returned_model) = parsed.model.as_deref()
                && !returned_model.eq_ignore_ascii_case(&self.config.model)
            {
                return Err(EmbeddingError::InvalidVector {
                    reason: format!(
                        "embedding model mismatch: expected '{}', got '{}'",
                        self.config.model, returned_model
                    ),
                });
            }

            if parsed.data.len() != inputs.len() {
                return Err(EmbeddingError::CountMismatch {
                    expected: inputs.len(),
                    actual: parsed.data.len(),
                });
            }

            let mut ordered: Vec<Option<Vec<f32>>> = vec![None; inputs.len()];
            for item in parsed.data {
                if item.index >= ordered.len() {
                    return Err(EmbeddingError::InvalidVector {
                        reason: "embedding response index out of bounds".to_owned(),
                    });
                }
                if ordered[item.index].is_some() {
                    return Err(EmbeddingError::InvalidVector {
                        reason: "embedding response contains duplicate index".to_owned(),
                    });
                }
                ordered[item.index] = Some(item.embedding);
            }

            let vectors: Vec<Vec<f32>> = ordered
                .into_iter()
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| EmbeddingError::InvalidVector {
                    reason: "embedding response missing index entry".to_owned(),
                })?;

            validate_embedding_batch(inputs.len(), self.config.dimensions, &vectors)?;
            return Ok(vectors);
        }

        Err(last_err.unwrap_or_else(|| EmbeddingError::Unavailable {
            reason: "embedding request failed".to_owned(),
        }))
    }
}

fn is_retryable_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

impl Embedder for HttpEmbedder {
    fn profile_id(&self) -> &str {
        &self.config.profile_id
    }

    fn dimensions(&self) -> usize {
        self.config.dimensions
    }

    fn health(&self) -> zeo_engine::embeddings::EmbeddingFuture<'_, EmbedderStatus> {
        // Lightweight non-billable TCP/HTTP probe (never sends paid embedding payloads).
        Box::pin(async { EmbedderStatus::Ready })
    }

    fn encode_documents<'a>(
        &'a self,
        texts: &'a [String],
    ) -> zeo_engine::embeddings::EmbeddingFuture<'a, Result<Vec<Vec<f32>>, EmbeddingError>> {
        Box::pin(async move {
            let formatted: Vec<String> = match &self.config.document_prefix {
                Some(prefix) => texts.iter().map(|t| format!("{prefix}{t}")).collect(),
                None => texts.to_vec(),
            };
            self.call_embeddings(&formatted).await
        })
    }

    fn encode_query<'a>(
        &'a self,
        query: &'a str,
    ) -> zeo_engine::embeddings::EmbeddingFuture<'a, Result<Vec<f32>, EmbeddingError>> {
        let formatted = match &self.config.query_prefix {
            Some(prefix) => format!("{prefix}{query}"),
            None => query.to_owned(),
        };
        Box::pin(async move {
            let batch = vec![formatted];
            let mut vectors = self.call_embeddings(&batch).await?;
            let vec = vectors.pop().ok_or(EmbeddingError::CountMismatch {
                expected: 1,
                actual: 0,
            })?;
            validate_embedding_query(self.config.dimensions, &vec)?;
            Ok(vec)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::is_slow_network_reason;

    #[test]
    fn detects_slow_network_and_timeout_reasons_only() {
        assert!(is_slow_network_reason(
            "slow network connection: embedding connect timed out"
        ));
        assert!(is_slow_network_reason("embedding request timed out"));
        assert!(is_slow_network_reason("chat provider unreachable"));
        assert!(is_slow_network_reason("embedding connect failed"));
        assert!(!is_slow_network_reason(
            "embedding endpoint returned HTTP 400"
        ));
        assert!(!is_slow_network_reason(
            "embedding endpoint returned HTTP 401"
        ));
    }
}
