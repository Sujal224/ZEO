//! Binary entrypoint for the ZEO backend HTTP server.

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use zeo_backend::{
    AppConfig, AppState, BlobStore, Database, DatabaseStatus, HttpChatConfig, HttpChatProvider,
    HttpEmbedder, HttpEmbedderConfig, HttpSchemaPlanner, HttpSchemaPlannerConfig, KnowledgeStore,
    KnowledgeStoreRetriever, LocalBlobStore, MODEL_PLAN_TIMEOUT, QdrantKnowledgeStore,
    UnconfiguredBlobStore, UnconfiguredKnowledgeStore, build_router, ingestion_worker, shutdown,
    telemetry,
};
use zeo_engine::analytics::planner::{SchemaOnlyPlannerPort, UnconfiguredSchemaPlanner};
use zeo_engine::{
    Embedder, EnginePort, IngestionLimits, RagConfig, RagEngine, UnavailableEngine,
    UnconfiguredEmbedder,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(AppConfig::from_env()?);
    telemetry::init_tracing(&config)?;

    let shutdown_token = CancellationToken::new();

    let embedder: Arc<dyn Embedder> =
        if let (Some(base_url), Some(model)) = (&config.embed_base_url, &config.embed_model) {
            let profile_id = config
                .embed_profile_id
                .clone()
                .unwrap_or_else(|| format!("{model}-{}d", config.qdrant_vector_size));
            let adapter = HttpEmbedder::new(HttpEmbedderConfig {
                base_url: base_url.clone(),
                api_key: config.embed_api_key.clone(),
                model: model.clone(),
                profile_id,
                dimensions: config.qdrant_vector_size,
                timeout: config.embed_timeout(),
                max_retries: config.embed_max_retries,
                query_prefix: config.embed_query_prefix.clone(),
                document_prefix: config.embed_document_prefix.clone(),
                verify_model_name: true,
                retry_base_backoff: Duration::from_millis(100),
            })?;
            tracing::info!(
                profile_id = %adapter.profile_id(),
                dimensions = adapter.dimensions(),
                "HTTP embedding adapter configured"
            );
            Arc::new(adapter)
        } else {
            tracing::warn!("EMBED_BASE_URL/EMBED_MODEL unset; embedder stays unconfigured");
            Arc::new(UnconfiguredEmbedder::default())
        };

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

    let (state, active_db, worker_handle) = if let Some(db_url) = &config.database_url {
        let db = Database::connect(
            db_url.expose(),
            config.database_max_connections,
            config.database_busy_timeout_ms,
        )
        .await?;
        db.migrate().await?;
        tracing::info!("SQLite database connected and migrations applied");

        if config.qdrant_url.is_some() {
            if let Err(err) = knowledge.ensure_collection().await {
                tracing::warn!(error = %err, "Qdrant ensure_collection failed at startup (will retry on ingest)");
            } else {
                tracing::info!("Qdrant collection and payload indexes verified");
            }
        }

        let engine: Arc<dyn EnginePort> =
            if let (Some(base_url), Some(model)) = (&config.chat_base_url, &config.chat_model) {
                let chat = Arc::new(HttpChatProvider::new(HttpChatConfig {
                    base_url: base_url.clone(),
                    api_key: config.chat_api_key.clone(),
                    model: model.clone(),
                    context_limit_tokens: config.chat_context_limit_tokens,
                    timeout: config.chat_timeout(),
                    max_pre_output_retries: config.chat_max_retries,
                    retry_base_backoff: Duration::from_millis(150),
                })?);
                let retriever = Arc::new(KnowledgeStoreRetriever::new(
                    db.clone(),
                    Arc::clone(&knowledge),
                ));
                let rag_cfg = RagConfig {
                    max_candidates: config.rag_max_candidates,
                    max_passages: config.rag_max_passages,
                    broad_max_passages: config.rag_broad_max_passages,
                    evidence_token_budget: config.rag_evidence_token_budget,
                    output_reserve_tokens: config.chat_max_output_tokens,
                    context_limit_tokens: config.chat_context_limit_tokens,
                    neighbor_window: config.rag_neighbor_window,
                    max_neighbor_seeds: config.rag_max_neighbor_seeds,
                    hybrid_enabled: config.rag_hybrid_enabled,
                    max_lexical_scan_chunks: config.rag_max_lexical_scan_chunks,
                    adaptive_enabled: config.rag_adaptive_enabled,
                    ..RagConfig::default()
                };
                tracing::info!(model = %model, "RagEngine wired to live HTTP chat adapter");
                Arc::new(RagEngine::new(
                    Arc::clone(&embedder),
                    retriever,
                    chat,
                    rag_cfg,
                ))
            } else {
                tracing::warn!("CHAT_BASE_URL/CHAT_MODEL unset; engine stays unavailable");
                Arc::new(UnavailableEngine::default())
            };

        let worker_limits = IngestionLimits {
            max_file_bytes: config.max_upload_bytes,
            max_concurrent_jobs: config.worker_max_concurrency,
            ..IngestionLimits::default()
        };
        let worker_handle = tokio::spawn(ingestion_worker::run_worker_loop(
            db.clone(),
            Arc::clone(&blobs),
            Arc::clone(&knowledge),
            Arc::clone(&embedder),
            worker_limits,
            Duration::from_millis(config.worker_poll_ms),
            shutdown_token.child_token(),
        ));
        tracing::info!(
            max_concurrency = config.worker_max_concurrency,
            "background ingestion worker started"
        );

        let schema_planner: Arc<dyn SchemaOnlyPlannerPort> = if let (Some(base_url), Some(model)) =
            (&config.chat_base_url, &config.chat_model)
        {
            let planner = HttpSchemaPlanner::new(HttpSchemaPlannerConfig {
                base_url: base_url.clone(),
                api_key: config.chat_api_key.clone(),
                model: model.clone(),
                timeout: config.chat_timeout().min(MODEL_PLAN_TIMEOUT),
            })?;
            tracing::info!(model = %model, "HTTP schema-only analytics planner configured");
            Arc::new(planner)
        } else {
            tracing::warn!(
                "CHAT_BASE_URL/CHAT_MODEL unset; schema-only analytics planner stays unconfigured"
            );
            Arc::new(UnconfiguredSchemaPlanner)
        };

        let state = AppState::new(
            Arc::clone(&config),
            engine,
            DatabaseStatus::Ready,
            shutdown_token.clone(),
        )
        .with_database(db.clone())
        .with_knowledge(knowledge)
        .with_embedder(embedder)
        .with_schema_planner(schema_planner)
        .with_blob_store(blobs);
        (state, Some(db), Some(worker_handle))
    } else {
        tracing::warn!("DATABASE_URL is unset; /ready will report database not_configured");
        let engine: Arc<dyn EnginePort> = Arc::new(UnavailableEngine::default());
        let state = AppState::new(
            Arc::clone(&config),
            engine,
            DatabaseStatus::NotConfigured,
            shutdown_token.clone(),
        )
        .with_knowledge(knowledge)
        .with_embedder(embedder)
        .with_blob_store(blobs);
        (state, None, None)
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

    if let Some(handle) = worker_handle {
        let _ = handle.await;
    }

    if let Some(db) = active_db {
        db.close().await;
        tracing::info!("SQLite pool closed cleanly");
    }

    tracing::info!("zeo-backend stopped cleanly");
    Ok(())
}
