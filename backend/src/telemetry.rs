//! Structured redacted tracing initialization.

use thiserror::Error;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::config::{AppConfig, LogFormat};

/// Tracing initialization error.
#[derive(Debug, Error)]
pub enum TelemetryError {
    #[error("invalid log filter expression: {0}")]
    InvalidFilter(#[from] tracing_subscriber::filter::ParseError),

    #[error("global tracing subscriber was already initialized")]
    AlreadyInitialized,
}

/// Initialize global tracing subscriber honoring `RUST_LOG` or `config.log_level`.
pub fn init_tracing(config: &AppConfig) -> Result<(), TelemetryError> {
    let filter =
        EnvFilter::try_from_default_env().or_else(|_| EnvFilter::try_new(&config.log_level))?;

    let result = match config.log_format {
        LogFormat::Json => tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .json()
                    .with_current_span(true)
                    .with_span_list(false)
                    .with_target(true),
            )
            .try_init(),
        LogFormat::Pretty => tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer().compact().with_target(true))
            .try_init(),
    };

    result.map_err(|_| TelemetryError::AlreadyInitialized)
}
