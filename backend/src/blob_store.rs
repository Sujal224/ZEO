//! Private blob storage interface (`Agent.md` §7 & §13).
//!
//! Security invariants:
//! - Callers and SQLite store only opaque `blob_key` IDs — never filesystem paths.
//! - `LocalBlobStore` validates key syntax strictly (no `/`, `\`, `..`, or NUL),
//!   canonicalizes the root directory, writes atomically via temp file + rename,
//!   and enforces bounded file sizes.
//! - `UnconfiguredBlobStore` returns honest `NotConfigured` / `Unavailable`.

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use thiserror::Error;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::auth::sha256_hex;

/// Boxed `Send` future alias keeping `BlobStore` object-safe.
pub type BlobFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Honest readiness status for private blob storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobStatus {
    NotConfigured,
    Ready,
    Unavailable { reason: String },
}

/// Typed failures emitted by private blob storage.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BlobStoreError {
    #[error("private blob storage is unavailable: {reason}")]
    Unavailable { reason: String },

    #[error("invalid opaque blob key")]
    InvalidKey,

    #[error("blob not found")]
    NotFound,

    #[error("blob exceeds size limit of {max_bytes} bytes")]
    TooLarge { max_bytes: u64 },

    #[error("blob integrity digest mismatch")]
    IntegrityMismatch,

    #[error("blob storage I/O error")]
    Io,
}

/// Result metadata returned after persisting an immutable blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBlob {
    pub blob_key: String,
    pub size_bytes: u64,
    pub sha256_hex: String,
}

/// Generate a fresh opaque blob key (no extension, no path separators).
#[must_use]
pub fn generate_blob_key(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

/// Validate that an opaque blob key cannot escape the private storage root.
pub fn validate_blob_key(key: &str) -> Result<(), BlobStoreError> {
    if key.len() < 8 || key.len() > 128 {
        return Err(BlobStoreError::InvalidKey);
    }
    if !key
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(BlobStoreError::InvalidKey);
    }
    Ok(())
}

/// Object-safe private blob storage contract.
pub trait BlobStore: Send + Sync + fmt::Debug {
    /// Report current readiness without leaking host filesystem paths.
    fn health(&self) -> BlobFuture<'_, BlobStatus>;

    /// Persist immutable bytes under `blob_key`, enforcing `max_bytes`.
    fn put_bytes<'a>(
        &'a self,
        blob_key: &'a str,
        bytes: &'a [u8],
        max_bytes: u64,
    ) -> BlobFuture<'a, Result<StoredBlob, BlobStoreError>>;

    /// Load bytes for `blob_key`, optionally verifying expected SHA-256 hex digest.
    fn get_bytes<'a>(
        &'a self,
        blob_key: &'a str,
        expected_sha256: Option<&'a str>,
        max_bytes: u64,
    ) -> BlobFuture<'a, Result<Vec<u8>, BlobStoreError>>;

    /// Delete `blob_key` idempotently.
    fn delete<'a>(&'a self, blob_key: &'a str) -> BlobFuture<'a, Result<(), BlobStoreError>>;
}

/// Honest fallback when `ZEO_BLOB_DIR` is not configured.
#[derive(Debug, Clone, Default)]
pub struct UnconfiguredBlobStore;

impl BlobStore for UnconfiguredBlobStore {
    fn health(&self) -> BlobFuture<'_, BlobStatus> {
        Box::pin(async { BlobStatus::NotConfigured })
    }

    fn put_bytes<'a>(
        &'a self,
        _blob_key: &'a str,
        _bytes: &'a [u8],
        _max_bytes: u64,
    ) -> BlobFuture<'a, Result<StoredBlob, BlobStoreError>> {
        Box::pin(async {
            Err(BlobStoreError::Unavailable {
                reason: "ZEO_BLOB_DIR is not configured".to_owned(),
            })
        })
    }

    fn get_bytes<'a>(
        &'a self,
        _blob_key: &'a str,
        _expected_sha256: Option<&'a str>,
        _max_bytes: u64,
    ) -> BlobFuture<'a, Result<Vec<u8>, BlobStoreError>> {
        Box::pin(async {
            Err(BlobStoreError::Unavailable {
                reason: "ZEO_BLOB_DIR is not configured".to_owned(),
            })
        })
    }

    fn delete<'a>(&'a self, _blob_key: &'a str) -> BlobFuture<'a, Result<(), BlobStoreError>> {
        Box::pin(async {
            Err(BlobStoreError::Unavailable {
                reason: "ZEO_BLOB_DIR is not configured".to_owned(),
            })
        })
    }
}

/// Private local-filesystem blob store rooted in an isolated directory.
#[derive(Clone)]
pub struct LocalBlobStore {
    root: PathBuf,
}

impl fmt::Debug for LocalBlobStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalBlobStore")
            .field("configured", &true)
            .finish()
    }
}

impl LocalBlobStore {
    /// Ensure `root_dir` exists and canonicalize it so containment checks are exact.
    pub fn open(root_dir: impl AsRef<Path>) -> Result<Self, BlobStoreError> {
        let dir = root_dir.as_ref();
        std::fs::create_dir_all(dir).map_err(|_| BlobStoreError::Unavailable {
            reason: "failed to initialize private blob directory".to_owned(),
        })?;
        let canonical = std::fs::canonicalize(dir).map_err(|_| BlobStoreError::Unavailable {
            reason: "failed to canonicalize private blob directory".to_owned(),
        })?;
        Ok(Self { root: canonical })
    }

    fn resolve_path(&self, blob_key: &str) -> Result<PathBuf, BlobStoreError> {
        validate_blob_key(blob_key)?;
        // Bucket by first 2 chars to keep directories shallow on large datasets.
        let shard = &blob_key[..2];
        let path = self.root.join(shard).join(blob_key);
        if !path.starts_with(&self.root) {
            return Err(BlobStoreError::InvalidKey);
        }
        Ok(path)
    }
}

impl BlobStore for LocalBlobStore {
    fn health(&self) -> BlobFuture<'_, BlobStatus> {
        let root = self.root.clone();
        Box::pin(async move {
            match fs::metadata(&root).await {
                Ok(meta) if meta.is_dir() => BlobStatus::Ready,
                _ => BlobStatus::Unavailable {
                    reason: "private blob directory is missing".to_owned(),
                },
            }
        })
    }

    fn put_bytes<'a>(
        &'a self,
        blob_key: &'a str,
        bytes: &'a [u8],
        max_bytes: u64,
    ) -> BlobFuture<'a, Result<StoredBlob, BlobStoreError>> {
        let root = self.root.clone();
        Box::pin(async move {
            let size_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
            if size_bytes > max_bytes {
                return Err(BlobStoreError::TooLarge { max_bytes });
            }
            let target = self.resolve_path(blob_key)?;
            let Some(parent) = target.parent() else {
                return Err(BlobStoreError::InvalidKey);
            };
            fs::create_dir_all(parent)
                .await
                .map_err(|_| BlobStoreError::Io)?;

            let tmp_path = root.join(format!("tmp_{}", Uuid::new_v4().simple()));
            let mut file = fs::File::create(&tmp_path)
                .await
                .map_err(|_| BlobStoreError::Io)?;
            if file.write_all(bytes).await.is_err() || file.sync_all().await.is_err() {
                let _ = fs::remove_file(&tmp_path).await;
                return Err(BlobStoreError::Io);
            }
            drop(file);

            if fs::rename(&tmp_path, &target).await.is_err() {
                let _ = fs::remove_file(&tmp_path).await;
                return Err(BlobStoreError::Io);
            }

            let digest = sha256_hex(bytes);
            Ok(StoredBlob {
                blob_key: blob_key.to_owned(),
                size_bytes,
                sha256_hex: digest,
            })
        })
    }

    fn get_bytes<'a>(
        &'a self,
        blob_key: &'a str,
        expected_sha256: Option<&'a str>,
        max_bytes: u64,
    ) -> BlobFuture<'a, Result<Vec<u8>, BlobStoreError>> {
        Box::pin(async move {
            let path = self.resolve_path(blob_key)?;
            let meta = fs::metadata(&path).await.map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    BlobStoreError::NotFound
                } else {
                    BlobStoreError::Io
                }
            })?;
            if meta.len() > max_bytes {
                return Err(BlobStoreError::TooLarge { max_bytes });
            }
            let bytes = fs::read(&path).await.map_err(|_| BlobStoreError::Io)?;
            if let Some(expected) = expected_sha256 {
                let actual = sha256_hex(&bytes);
                if !crate::auth::constant_time_eq(&actual, expected) {
                    return Err(BlobStoreError::IntegrityMismatch);
                }
            }
            Ok(bytes)
        })
    }

    fn delete<'a>(&'a self, blob_key: &'a str) -> BlobFuture<'a, Result<(), BlobStoreError>> {
        Box::pin(async move {
            let path = self.resolve_path(blob_key)?;
            match fs::remove_file(&path).await {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err(BlobStoreError::Io),
            }
        })
    }
}
