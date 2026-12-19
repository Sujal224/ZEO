//! Binary entrypoint for the ZEO backend HTTP server (Phase 03.1).

use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use zeo_backend::{AppConfig, AppState, DatabaseStatus, build_router, shutdown, telemetry};
use zeo_engine::UnavailableEngine;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(AppConfig::from_env()?);
    telemetry::init_tracing(&config)?;

    let shutdown_token = CancellationToken::new();
    let engine = Arc::new(UnavailableEngine::default());
    let state = AppState::new(
        Arc::clone(&config),
        engine,
        DatabaseStatus::NotConfigured,
        shutdown_token.clone(),
    );

    let router = build_router(state);
    let addr = config.socket_addr();
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;

    tracing::info!(
        service = env!("CARGO_PKG_NAME"),
        version = env!("CARGO_PKG_VERSION"),
        env = ?config.env,
        addr = %local_addr,
        "zeo-backend listening"
    );

    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown::shutdown_signal(shutdown_token))
        .await?;

    tracing::info!("zeo-backend stopped cleanly");
    Ok(())
}
