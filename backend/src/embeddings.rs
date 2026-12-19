//! Provider-neutral embedding service port (`Agent.md` §4 & §8).
//!
//! Validates every returned batch strictly (1:1 count, exact dimension,
//! finite floats, non-zero norm). Never fabricates vectors when unconfigured.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use thiserror::Error;

/// Boxed `Send` future alias keeping `Embedder` object-safe.
pub type EmbeddingFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Honest readiness status for the embedding adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbedderStatus {
    NotConfigured,
    Ready,
    Unavailable { reason: String },
}

/// Typed failures emitted by an `Embedder`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EmbeddingError {
    #[error("embedding service is unavailable: {reason}")]
    Unavailable { reason: String },

    #[error("embedding count mismatch: expected {expected}, got {actual}")]
    CountMismatch { expected: usize, actual: usize },

    #[error("embedding dimension mismatch: expected {expected}, got {actual}")]
    DimensionMismatch { expected: usize, actual: usize },

    #[error("invalid embedding vector: {reason}")]
    InvalidVector { reason: String },
}

/// Object-safe embedding contract independent of any specific model provider.
pub trait Embedder: Send + Sync + fmt::Debug {
    /// Stable profile identifier stored on `revisions.embedding_profile` and Qdrant payload.
    fn profile_id(&self) -> &str;

    /// Expected vector dimensionality matching Qdrant collection configuration.
    fn dimensions(&self) -> usize;

    /// Report current readiness without initiating billable calls.
    fn health(&self) -> EmbeddingFuture<'_, EmbedderStatus>;

    /// Encode ordered document passages into validated finite non-zero vectors.
    fn encode_documents<'a>(
        &'a self,
        texts: &'a [String],
    ) -> EmbeddingFuture<'a, Result<Vec<Vec<f32>>, EmbeddingError>>;
}

/// Validate an embedding batch against `Agent.md` §8 invariants.
pub fn validate_embedding_batch(
    expected_count: usize,
    expected_dims: usize,
    vectors: &[Vec<f32>],
) -> Result<(), EmbeddingError> {
    if vectors.len() != expected_count {
        return Err(EmbeddingError::CountMismatch {
            expected: expected_count,
            actual: vectors.len(),
        });
    }
    for vec in vectors {
        if vec.len() != expected_dims {
            return Err(EmbeddingError::DimensionMismatch {
                expected: expected_dims,
                actual: vec.len(),
            });
        }
        let mut norm_sq = 0.0_f64;
        for &v in vec {
            if !v.is_finite() {
                return Err(EmbeddingError::InvalidVector {
                    reason: "vector contains NaN or infinity".to_owned(),
                });
            }
            norm_sq += f64::from(v) * f64::from(v);
        }
        if norm_sq == 0.0 {
            return Err(EmbeddingError::InvalidVector {
                reason: "vector must not be zero-norm".to_owned(),
            });
        }
    }
    Ok(())
}

/// Honest fallback used until an external/local embedding runtime is configured.
#[derive(Debug, Clone)]
pub struct UnconfiguredEmbedder {
    profile_id: String,
    dimensions: usize,
}

impl UnconfiguredEmbedder {
    #[must_use]
    pub fn new(profile_id: impl Into<String>, dimensions: usize) -> Self {
        Self {
            profile_id: profile_id.into(),
            dimensions,
        }
    }
}

impl Default for UnconfiguredEmbedder {
    fn default() -> Self {
        Self::new("unconfigured-v1", 768)
    }
}

impl Embedder for UnconfiguredEmbedder {
    fn profile_id(&self) -> &str {
        &self.profile_id
    }

    fn dimensions(&self) -> usize {
        self.dimensions
    }

    fn health(&self) -> EmbeddingFuture<'_, EmbedderStatus> {
        Box::pin(async { EmbedderStatus::NotConfigured })
    }

    fn encode_documents<'a>(
        &'a self,
        _texts: &'a [String],
    ) -> EmbeddingFuture<'a, Result<Vec<Vec<f32>>, EmbeddingError>> {
        Box::pin(async {
            Err(EmbeddingError::Unavailable {
                reason: "embedding service is not configured".to_owned(),
            })
        })
    }
}
