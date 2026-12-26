//! SQLite database pool, WAL/FK pragmas, embedded migrations, and live health probe.
//!
//! SQL rows stay strictly inside `zeo-backend` and must never leak into `zeo-engine`.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use thiserror::Error;

use crate::state::DatabaseStatus;

const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors emitted while opening, migrating, or closing the SQLite database.
#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error("invalid SQLite connection configuration: {0}")]
    InvalidUrl(#[source] sqlx::Error),

    #[error("failed to connect to SQLite database: {0}")]
    Connect(#[source] sqlx::Error),

    #[error("failed to apply SQLite migrations: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),

    #[error("SQLite integrity check failed: {reason}")]
    IntegrityCheckFailed { reason: String },
}

/// Bounded SQLite WAL connection pool with foreign keys enabled on every connection.
#[derive(Clone)]
pub struct Database {
    pool: SqlitePool,
}

impl fmt::Debug for Database {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Database")
            .field("is_closed", &self.pool.is_closed())
            .field("size", &self.pool.size())
            .finish()
    }
}

impl Database {
    /// Open a bounded SQLite pool with WAL mode, `foreign_keys = ON`, `synchronous = NORMAL`,
    /// and a bounded busy timeout applied to every connection.
    pub async fn connect(
        database_url: &str,
        max_connections: u32,
        busy_timeout_ms: u64,
    ) -> Result<Self, DatabaseError> {
        let options = SqliteConnectOptions::from_str(database_url)
            .map_err(DatabaseError::InvalidUrl)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_millis(busy_timeout_ms));

        let pool = SqlitePoolOptions::new()
            .max_connections(max_connections)
            .min_connections(1)
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .connect_with(options)
            .await
            .map_err(DatabaseError::Connect)?;

        Ok(Self { pool })
    }

    /// Run embedded versioned SQL migrations cleanly (idempotent once applied).
    pub async fn migrate(&self) -> Result<(), DatabaseError> {
        sqlx::migrate!("./migrations").run(&self.pool).await?;
        Ok(())
    }

    /// Borrow the underlying SQLite pool for backend repository operations.
    #[must_use]
    pub const fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Perform a live readiness probe verifying connectivity and active foreign-key enforcement.
    pub async fn check_health(&self) -> DatabaseStatus {
        if self.pool.is_closed() {
            return DatabaseStatus::Unavailable {
                reason: "database pool is closed".to_owned(),
            };
        }

        let probe = sqlx::query_scalar::<_, i64>("PRAGMA foreign_keys")
            .fetch_one(&self.pool)
            .await;

        match probe {
            Ok(1) => DatabaseStatus::Ready,
            Ok(_) => DatabaseStatus::Unavailable {
                reason: "SQLite foreign_keys pragma is disabled".to_owned(),
            },
            Err(err) => {
                tracing::error!(error = %err, "SQLite readiness probe failed");
                DatabaseStatus::Unavailable {
                    reason: "database probe query failed".to_owned(),
                }
            }
        }
    }

    /// Verify database consistency with `PRAGMA integrity_check` and `PRAGMA foreign_key_check`.
    /// Intended for offline backup verification and restored databases before accepting traffic.
    pub async fn verify_integrity(&self) -> Result<(), DatabaseError> {
        let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(&self.pool)
            .await
            .map_err(|_| DatabaseError::IntegrityCheckFailed {
                reason: "integrity_check query failed".to_owned(),
            })?;
        if integrity != "ok" {
            return Err(DatabaseError::IntegrityCheckFailed {
                reason: format!("integrity_check returned '{integrity}'"),
            });
        }

        let fk_violations = sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(&self.pool)
            .await
            .map_err(|_| DatabaseError::IntegrityCheckFailed {
                reason: "foreign_key_check query failed".to_owned(),
            })?;
        if !fk_violations.is_empty() {
            return Err(DatabaseError::IntegrityCheckFailed {
                reason: format!(
                    "foreign_key_check reported {} violation(s)",
                    fk_violations.len()
                ),
            });
        }

        Ok(())
    }

    /// Close the connection pool cleanly during graceful shutdown.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}
