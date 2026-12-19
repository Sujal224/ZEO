//! Binary entrypoint for the ZEO backend HTTP server.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use zeo_backend::{
    AppConfig, AppState, BlobStore, Database, DatabaseStatus, KnowledgeStore, LocalBlobStore,
    QdrantKnowledgeStore, UnconfiguredBlobStore, UnconfiguredKnowledgeStore, build_router,
    shutdown, telemetry,
};
use zeo_engine::UnavailableEngine;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(AppConfig::from_env()?);
    telemetry::init_tracing(&config)?;

    let shutdown_token = CancellationToken::new();
    let engine = Arc::new(UnavailableEngine::default());

    let knowledge: Arc<dyn KnowledgeStore> = if let Some(qdrant_url) = &config.qdrant_url {
        let store = QdrantKnowledgeStore::new(
            qdrant_url.clone(),
            config.qdrant_collection.clone(),
            config.qdrant_vector_size,
            config.qdrant_timeout(),
            config.qdrant_api_key.clone(),
        )?;
        tracing::info!(
            collection = %store.collection(),
            vector_size = config.qdrant_vector_size,
            "Qdrant primary knowledge store configured"
        );
        Arc::new(store)
    } else {
        tracing::warn!("QDRANT_URL is unset; /ready will report knowledge not_configured");
        Arc::new(UnconfiguredKnowledgeStore)
    };

    let blobs: Arc<dyn BlobStore> = if let Some(blob_dir) = &config.blob_dir {
        let store = LocalBlobStore::open(blob_dir.expose())?;
        tracing::info!("private local blob store initialized");
        Arc::new(store)
    } else {
        tracing::warn!("ZEO_BLOB_DIR is unset; document upload endpoints will return 503");
        Arc::new(UnconfiguredBlobStore)
    };

    let (state, active_db) = if let Some(db_url) = &config.database_url {
        let db = Database::connect(
            db_url.expose(),
            config.database_max_connections,
            config.database_busy_timeout_ms,
        )
        .await?;
        db.migrate().await?;
        tracing::info!("SQLite database connected and migrations applied");

        let state = AppState::new(
            Arc::clone(&config),
            engine,
            DatabaseStatus::Ready,
            shutdown_token.clone(),
        )
        .with_database(db.clone())
        .with_knowledge(knowledge)
        .with_blob_store(blobs);
        (state, Some(db))
    } else {
        tracing::warn!("DATABASE_URL is unset; /ready will report database not_configured");
        let state = AppState::new(
            Arc::clone(&config),
            engine,
            DatabaseStatus::NotConfigured,
            shutdown_token.clone(),
        )
        .with_knowledge(knowledge)
        .with_blob_store(blobs);
        (state, None)
    };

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

    if let Some(db) = active_db {
        db.close().await;
        tracing::info!("SQLite pool closed cleanly");
    }

    tracing::info!("zeo-backend stopped cleanly");
    Ok(())
}
