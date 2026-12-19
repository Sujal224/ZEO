//! Graceful shutdown signal handling across platforms.

use tokio_util::sync::CancellationToken;

/// Wait until either `token` is cancelled or an OS termination signal arrives.
pub async fn shutdown_signal(token: CancellationToken) {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %err, "failed to install Ctrl+C handler");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to install SIGTERM handler");
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = token.cancelled() => {
            tracing::info!("shutdown requested via cancellation token");
        }
        () = ctrl_c => {
            tracing::info!("shutdown signal received (Ctrl+C)");
            token.cancel();
        }
        () = terminate => {
            tracing::info!("shutdown signal received (SIGTERM)");
            token.cancel();
        }
    }
}
