//! Durable background ingestion worker driving `validating -> extracting -> indexing -> verifying -> ready`.
//!
//! Guarantees:
//! - CPU-heavy parsing executes on `tokio::task::spawn_blocking`.
//! - Embedding batches validate 1:1 count, dimensions, finite floats, and non-zero norms.
//! - Qdrant writes wait for acknowledgement (`?wait=true`) using deterministic point IDs.
//! - Revision publish runs atomically only if the worker holds the active lease and the
//!   document has not been tombstoned or superseded; otherwise Qdrant points are cleaned up.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use zeo_engine::analytics::AnalyticsLimits;
use zeo_engine::analytics::importer::{import_workbook_csv, import_workbook_xlsx};
use zeo_engine::analytics::workbook::{
    WORKBOOK_SCHEMA_VERSION, WORKBOOK_SNAPSHOT_FORMAT, build_workbook_schema,
    build_workbook_snapshot_sqlite,
};
use zeo_engine::embeddings::{Embedder, EmbeddingError, validate_embedding_batch};
use zeo_engine::ingestion::chunker::{chunk_segments, manifest_hash};
use zeo_engine::ingestion::parsers::parse_document;
use zeo_engine::ingestion::{IngestionKind, IngestionLimits};
use zeo_engine::util::sha256_hex;

use crate::blob_store::{BlobStore, BlobStoreError, generate_blob_key};
use crate::db::Database;
use crate::http_embedder::is_slow_network_reason;
use crate::knowledge::{KnowledgeChunk, KnowledgeStore};
use crate::repositories::documents_repo::{
    self, SaveDatasetSheetParams, SaveWorkbookRevisionParams,
};
use crate::repositories::jobs_repo::{self, PublishRevisionParams};
use uuid::Uuid;

/// Outcome of attempting to process one queued/reclaimed ingestion job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerStepResult {
    /// No due job existed in SQLite.
    Idle,
    /// Job completed and revision atomically published as `ready`.
    Published {
        job_id: String,
        revision_id: String,
        vector_count: usize,
    },
    /// Job failed or entered `needs_input` (with optional retry scheduled).
    Failed { job_id: String, error_code: String },
    /// Worker lost the lease or document was tombstoned before atomic publish.
    AbortedStaleLease { job_id: String },
}

/// Process at most one due ingestion job from SQLite.
pub async fn process_next_job(
    db: &Database,
    blobs: Arc<dyn BlobStore>,
    knowledge: Arc<dyn KnowledgeStore>,
    embedder: Arc<dyn Embedder>,
    limits: &IngestionLimits,
) -> Result<WorkerStepResult, sqlx::Error> {
    let Some(job) = jobs_repo::claim_next_due_job(db.pool(), limits.job_lease_secs)
        .await
        .map_err(repo_to_sqlx)?
    else {
        return Ok(WorkerStepResult::Idle);
    };
    execute_claimed_job(db, blobs, knowledge, embedder, limits, job).await
}

/// Execute an already-claimed ingestion job holding `job.lease_token`.
pub async fn execute_claimed_job(
    db: &Database,
    blobs: Arc<dyn BlobStore>,
    knowledge: Arc<dyn KnowledgeStore>,
    embedder: Arc<dyn Embedder>,
    limits: &IngestionLimits,
    job: jobs_repo::ClaimedJob,
) -> Result<WorkerStepResult, sqlx::Error> {
    // 1. VALIDATING: verify blob exists, size bound, and SHA-256 integrity.
    let _ = jobs_repo::update_revision_stage(
        db.pool(),
        &job.job_id,
        &job.lease_token,
        &job.revision_id,
        "validating",
        None,
        None,
    )
    .await;

    let kind = match IngestionKind::parse(&job.kind) {
        Ok(k) => k,
        Err(err) => {
            let code = err.error_code();
            let _ = jobs_repo::fail_or_retry_job(
                db.pool(),
                &job.job_id,
                &job.lease_token,
                &job.revision_id,
                job.attempts,
                job.max_attempts,
                code,
                false,
                err.revision_state(),
            )
            .await;
            return Ok(WorkerStepResult::Failed {
                job_id: job.job_id,
                error_code: code.to_owned(),
            });
        }
    };

    let bytes = match blobs
        .get_bytes(
            &job.blob_key,
            Some(&job.content_hash),
            limits.max_file_bytes,
        )
        .await
    {
        Ok(data) => data,
        Err(err) => {
            let (code, retryable) = match err {
                BlobStoreError::Unavailable { .. } => ("BLOB_STORE_UNAVAILABLE", true),
                BlobStoreError::TooLarge { .. } => ("FILE_TOO_LARGE", false),
                BlobStoreError::IntegrityMismatch => ("INTEGRITY_MISMATCH", false),
                BlobStoreError::NotFound => ("BLOB_NOT_FOUND", false),
                BlobStoreError::InvalidKey => ("INVALID_BLOB_KEY", false),
                BlobStoreError::Io => ("BLOB_IO_ERROR", true),
            };
            let _ = jobs_repo::fail_or_retry_job(
                db.pool(),
                &job.job_id,
                &job.lease_token,
                &job.revision_id,
                job.attempts,
                job.max_attempts,
                code,
                retryable,
                "failed",
            )
            .await;
            return Ok(WorkerStepResult::Failed {
                job_id: job.job_id,
                error_code: code.to_owned(),
            });
        }
    };

    // 2. EXTRACTING: spreadsheets import into sealed read-only SQLite snapshots (Agent.md §10).
    let _ = jobs_repo::update_revision_stage(
        db.pool(),
        &job.job_id,
        &job.lease_token,
        &job.revision_id,
        "extracting",
        None,
        None,
    )
    .await;

    if kind.is_spreadsheet() {
        return execute_spreadsheet_job(db, blobs, &job, kind, bytes).await;
    }

    // Text-bearing docs: run bounded parser on blocking pool (never block Tokio worker threads).
    let parse_limits = limits.clone();
    let parsed =
        tokio::task::spawn_blocking(move || parse_document(kind, &bytes, &parse_limits)).await;

    let extraction = match parsed {
        Ok(Ok(res)) => {
            if !res.warnings.is_empty() {
                tracing::warn!(
                    job_id = %job.job_id,
                    warning_count = res.warnings.len(),
                    warnings = ?res.warnings,
                    "document parser completed with warnings"
                );
            }
            res
        }
        Ok(Err(err)) => {
            let code = err.error_code();
            let _ = jobs_repo::fail_or_retry_job(
                db.pool(),
                &job.job_id,
                &job.lease_token,
                &job.revision_id,
                job.attempts,
                job.max_attempts,
                code,
                false,
                err.revision_state(),
            )
            .await;
            return Ok(WorkerStepResult::Failed {
                job_id: job.job_id,
                error_code: code.to_owned(),
            });
        }
        Err(_) => {
            let _ = jobs_repo::fail_or_retry_job(
                db.pool(),
                &job.job_id,
                &job.lease_token,
                &job.revision_id,
                job.attempts,
                job.max_attempts,
                "PARSER_PANIC",
                false,
                "failed",
            )
            .await;
            return Ok(WorkerStepResult::Failed {
                job_id: job.job_id,
                error_code: "PARSER_PANIC".to_owned(),
            });
        }
    };

    // 3. INDEXING: deterministic chunking -> bounded embedding batches -> Qdrant upsert.
    let _ = jobs_repo::update_revision_stage(
        db.pool(),
        &job.job_id,
        &job.lease_token,
        &job.revision_id,
        "indexing",
        Some(extraction.page_or_unit_count),
        None,
    )
    .await;

    let profile_id = embedder.profile_id().to_owned();
    let expected_dims = embedder.dimensions();
    let chunks = chunk_segments(
        job.owner_id,
        &job.revision_id,
        &profile_id,
        &extraction.segments,
        limits,
    );
    if chunks.is_empty() {
        let _ = jobs_repo::fail_or_retry_job(
            db.pool(),
            &job.job_id,
            &job.lease_token,
            &job.revision_id,
            job.attempts,
            job.max_attempts,
            "NO_CHUNKS_EXTRACTED",
            false,
            "failed",
        )
        .await;
        return Ok(WorkerStepResult::Failed {
            job_id: job.job_id,
            error_code: "NO_CHUNKS_EXTRACTED".to_owned(),
        });
    }

    if knowledge.ensure_collection().await.is_err() {
        let _ = jobs_repo::fail_or_retry_job(
            db.pool(),
            &job.job_id,
            &job.lease_token,
            &job.revision_id,
            job.attempts,
            job.max_attempts,
            "QDRANT_UNAVAILABLE",
            true,
            "failed",
        )
        .await;
        return Ok(WorkerStepResult::Failed {
            job_id: job.job_id,
            error_code: "QDRANT_UNAVAILABLE".to_owned(),
        });
    }

    let batch_size = limits.embed_batch_size.max(1);
    let mut total_upserted = 0usize;

    for slice in chunks.chunks(batch_size) {
        let still_owned = jobs_repo::renew_job_lease(
            db.pool(),
            &job.job_id,
            &job.lease_token,
            limits.job_lease_secs,
        )
        .await
        .unwrap_or(false);
        if !still_owned {
            return Ok(WorkerStepResult::AbortedStaleLease { job_id: job.job_id });
        }

        let texts: Vec<String> = slice.iter().map(|c| c.content_text.clone()).collect();
        let vectors = match embedder.encode_documents(&texts).await {
            Ok(vecs) => vecs,
            Err(err) => {
                let (code, retryable, reason) = match err {
                    EmbeddingError::Unavailable { reason } => {
                        if is_slow_network_reason(&reason) {
                            ("NETWORK_TIMEOUT", true, reason)
                        } else {
                            let non_retryable = reason.contains("HTTP 400")
                                || reason.contains("HTTP 401")
                                || reason.contains("HTTP 403")
                                || reason.contains("HTTP 404")
                                || reason.contains("HTTP 422");
                            ("EMBEDDER_UNAVAILABLE", !non_retryable, reason)
                        }
                    }
                    EmbeddingError::CountMismatch { expected, actual } => (
                        "EMBEDDING_COUNT_MISMATCH",
                        false,
                        format!("expected {expected}, got {actual}"),
                    ),
                    EmbeddingError::DimensionMismatch { expected, actual } => (
                        "EMBEDDING_DIM_MISMATCH",
                        false,
                        format!("expected {expected}, got {actual}"),
                    ),
                    EmbeddingError::InvalidVector { reason } => {
                        ("EMBEDDING_INVALID_VECTOR", false, reason)
                    }
                };
                tracing::warn!(
                    job_id = %job.job_id,
                    error_code = code,
                    retryable,
                    reason = %reason,
                    "embedding batch failed during document ingestion"
                );
                fail_indexing(db, knowledge.as_ref(), &job, code, retryable).await?;
                return Ok(WorkerStepResult::Failed {
                    job_id: job.job_id,
                    error_code: code.to_owned(),
                });
            }
        };

        if let Err(err) = validate_embedding_batch(slice.len(), expected_dims, &vectors) {
            let code = match err {
                EmbeddingError::CountMismatch { .. } => "EMBEDDING_COUNT_MISMATCH",
                EmbeddingError::DimensionMismatch { .. } => "EMBEDDING_DIM_MISMATCH",
                _ => "EMBEDDING_INVALID_VECTOR",
            };
            fail_indexing(db, knowledge.as_ref(), &job, code, false).await?;
            return Ok(WorkerStepResult::Failed {
                job_id: job.job_id,
                error_code: code.to_owned(),
            });
        }

        let payload_chunks: Vec<KnowledgeChunk> = slice
            .iter()
            .zip(vectors)
            .map(|(chunk, vector)| KnowledgeChunk {
                point_id: chunk.point_id,
                owner_id: job.owner_id,
                document_id: job.document_id.clone(),
                revision_id: job.revision_id.clone(),
                chunk_id: chunk.chunk_id.clone(),
                profile_id: profile_id.clone(),
                ordinal: chunk.ordinal,
                content_text: chunk.content_text.clone(),
                locator_json: chunk.locator_json.clone(),
                normalized_hash: chunk.normalized_hash.clone(),
                token_count: chunk.token_count,
                vector,
            })
            .collect();

        match knowledge.upsert_chunks(payload_chunks).await {
            Ok(n) => total_upserted = total_upserted.saturating_add(n),
            Err(_) => {
                fail_indexing(db, knowledge.as_ref(), &job, "QDRANT_UPSERT_FAILED", true).await?;
                return Ok(WorkerStepResult::Failed {
                    job_id: job.job_id,
                    error_code: "QDRANT_UPSERT_FAILED".to_owned(),
                });
            }
        }
    }

    // 4. VERIFYING: confirm exact chunk/vector count matches manifest before publishing.
    let _ = jobs_repo::update_revision_stage(
        db.pool(),
        &job.job_id,
        &job.lease_token,
        &job.revision_id,
        "verifying",
        Some(extraction.page_or_unit_count),
        None,
    )
    .await;

    if total_upserted != chunks.len() {
        fail_indexing(db, knowledge.as_ref(), &job, "VECTOR_COUNT_MISMATCH", true).await?;
        return Ok(WorkerStepResult::Failed {
            job_id: job.job_id,
            error_code: "VECTOR_COUNT_MISMATCH".to_owned(),
        });
    }

    let manifest = manifest_hash(&chunks);
    let qdrant_collection = knowledge.collection_name();

    // 5. ATOMIC PUBLISH: verify active lease + active doc + expected previous revision.
    let published = jobs_repo::publish_revision_atomic(
        db.pool(),
        PublishRevisionParams {
            job_id: &job.job_id,
            lease_token: &job.lease_token,
            owner_id: job.owner_id,
            document_id: &job.document_id,
            revision_id: &job.revision_id,
            revision_number: job.revision_number,
            expected_previous_revision: job.expected_previous_revision,
            embedding_profile: &profile_id,
            qdrant_collection,
            vector_count: i64::try_from(total_upserted).unwrap_or(0),
            page_or_row_count: extraction.page_or_unit_count,
            manifest_hash: &manifest,
        },
    )
    .await
    .map_err(repo_to_sqlx)?;

    if !published {
        // Document was tombstoned or lease reclaimed mid-flight: delete ONLY this staged
        // revision's Qdrant points so any healthy active revision remains untouched.
        let _ = knowledge
            .delete_revision(job.owner_id, &job.revision_id)
            .await;
        return Ok(WorkerStepResult::AbortedStaleLease { job_id: job.job_id });
    }

    Ok(WorkerStepResult::Published {
        job_id: job.job_id,
        revision_id: job.revision_id,
        vector_count: total_upserted,
    })
}

/// Bounded concurrent background worker loop driven by a `Semaphore` of size
/// `limits.max_concurrent_jobs.max(1)`. Acquires a permit BEFORE claiming a job
/// so unstarted jobs never sit leased in SQLite while waiting for capacity.
pub async fn run_worker_loop(
    db: Database,
    blobs: Arc<dyn BlobStore>,
    knowledge: Arc<dyn KnowledgeStore>,
    embedder: Arc<dyn Embedder>,
    limits: IngestionLimits,
    poll_interval: Duration,
    shutdown: CancellationToken,
) {
    let concurrency = limits.max_concurrent_jobs.max(1);
    let semaphore = Arc::new(Semaphore::new(concurrency));
    let mut active_tasks: JoinSet<()> = JoinSet::new();

    loop {
        while let Some(joined) = active_tasks.try_join_next() {
            let _ = joined;
        }

        let permit = tokio::select! {
            _ = shutdown.cancelled() => {
                tracing::info!("ingestion worker stopping; draining active jobs");
                break;
            }
            acquired = Arc::clone(&semaphore).acquire_owned() => match acquired {
                Ok(p) => p,
                Err(_) => break,
            },
        };

        let claimed = match jobs_repo::claim_next_due_job(db.pool(), limits.job_lease_secs).await {
            Ok(Some(job)) => job,
            Ok(None) => {
                drop(permit);
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(poll_interval) => continue,
                }
            }
            Err(err) => {
                drop(permit);
                tracing::error!(error = %err, "ingestion worker claim error");
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(poll_interval) => continue,
                }
            }
        };

        let task_db = db.clone();
        let task_blobs = Arc::clone(&blobs);
        let task_knowledge = Arc::clone(&knowledge);
        let task_embedder = Arc::clone(&embedder);
        let task_limits = limits.clone();

        active_tasks.spawn(async move {
            let _permit = permit;
            match execute_claimed_job(
                &task_db,
                task_blobs,
                task_knowledge,
                task_embedder,
                &task_limits,
                claimed,
            )
            .await
            {
                Ok(WorkerStepResult::Published {
                    job_id,
                    revision_id,
                    vector_count,
                }) => {
                    tracing::info!(job_id = %job_id, revision_id = %revision_id, vector_count, "document revision published");
                }
                Ok(WorkerStepResult::Failed { job_id, error_code }) => {
                    tracing::warn!(job_id = %job_id, error_code = %error_code, "ingestion job failed");
                }
                Ok(WorkerStepResult::AbortedStaleLease { job_id }) => {
                    tracing::warn!(job_id = %job_id, "ingestion job aborted due to stale lease or tombstone");
                }
                Ok(WorkerStepResult::Idle) => {}
                Err(err) => {
                    tracing::error!(error = %err, "ingestion job execution error");
                }
            }
        });
    }

    while active_tasks.join_next().await.is_some() {}
    tracing::info!("ingestion worker stopped cleanly");
}

fn repo_to_sqlx(err: crate::repositories::RepoError) -> sqlx::Error {
    match err {
        crate::repositories::RepoError::Database(e) => e,
        other => sqlx::Error::Protocol(other.to_string()),
    }
}

async fn execute_spreadsheet_job(
    db: &Database,
    blobs: Arc<dyn BlobStore>,
    job: &jobs_repo::ClaimedJob,
    kind: IngestionKind,
    bytes: Vec<u8>,
) -> Result<WorkerStepResult, sqlx::Error> {
    let analytics_limits = AnalyticsLimits::default();
    let parse_limits = analytics_limits.clone();

    let imported = tokio::task::spawn_blocking(move || match kind {
        IngestionKind::Csv => import_workbook_csv(&bytes, &parse_limits),
        IngestionKind::Xlsx => import_workbook_xlsx(&bytes, &parse_limits),
        _ => Err(
            zeo_engine::analytics::AnalyticsError::MalformedSpreadsheet {
                reason: "unexpected non-spreadsheet kind".to_owned(),
            },
        ),
    })
    .await;

    let workbook = match imported {
        Ok(Ok(wb)) => wb,
        Ok(Err(err)) => {
            let code = err.error_code();
            let _ = jobs_repo::fail_or_retry_job(
                db.pool(),
                &job.job_id,
                &job.lease_token,
                &job.revision_id,
                job.attempts,
                job.max_attempts,
                code,
                false,
                "failed",
            )
            .await;
            return Ok(WorkerStepResult::Failed {
                job_id: job.job_id.clone(),
                error_code: code.to_owned(),
            });
        }
        Err(_) => {
            let _ = jobs_repo::fail_or_retry_job(
                db.pool(),
                &job.job_id,
                &job.lease_token,
                &job.revision_id,
                job.attempts,
                job.max_attempts,
                "PARSER_PANIC",
                false,
                "failed",
            )
            .await;
            return Ok(WorkerStepResult::Failed {
                job_id: job.job_id.clone(),
                error_code: "PARSER_PANIC".to_owned(),
            });
        }
    };

    let total_rows_u64: u64 = workbook.sheets.iter().map(|s| s.schema.row_count).sum();
    let total_rows = i64::try_from(total_rows_u64).unwrap_or(0);

    let _ = jobs_repo::update_revision_stage(
        db.pool(),
        &job.job_id,
        &job.lease_token,
        &job.revision_id,
        "indexing",
        Some(total_rows),
        None,
    )
    .await;

    // Build ONE immutable sealed SQLite snapshot containing all visible sheets (`s1`, `s2`, ...)
    // and reopen read-only to verify tables, columns, and row counts before persistence.
    let sealed = match build_workbook_snapshot_sqlite(&workbook.sheets).await {
        Ok(snap) => snap,
        Err(_) => {
            let _ = jobs_repo::fail_or_retry_job(
                db.pool(),
                &job.job_id,
                &job.lease_token,
                &job.revision_id,
                job.attempts,
                job.max_attempts,
                "SNAPSHOT_BUILD_FAILED",
                false,
                "failed",
            )
            .await;
            return Ok(WorkerStepResult::Failed {
                job_id: job.job_id.clone(),
                error_code: "SNAPSHOT_BUILD_FAILED".to_owned(),
            });
        }
    };

    let snap_key = generate_blob_key("snap");
    if blobs
        .put_bytes(
            &snap_key,
            &sealed.sqlite_bytes,
            analytics_limits.max_snapshot_bytes,
        )
        .await
        .is_err()
    {
        let _ = jobs_repo::fail_or_retry_job(
            db.pool(),
            &job.job_id,
            &job.lease_token,
            &job.revision_id,
            job.attempts,
            job.max_attempts,
            "BLOB_IO_ERROR",
            true,
            "failed",
        )
        .await;
        return Ok(WorkerStepResult::Failed {
            job_id: job.job_id.clone(),
            error_code: "BLOB_IO_ERROR".to_owned(),
        });
    }

    let workbook_id = format!("wb_{}", Uuid::new_v4().simple());
    let wb_schema = build_workbook_schema(
        &workbook_id,
        &workbook.source_kind,
        &workbook.date_system,
        workbook.hidden_sheet_count,
        &workbook.warnings,
        &workbook.sheets,
    );
    let manifest_json = serde_json::to_string(&wb_schema).unwrap_or_else(|_| "{}".to_owned());
    let wb_warnings_json =
        serde_json::to_string(&workbook.warnings).unwrap_or_else(|_| "[]".to_owned());

    let mut owned_sheets = Vec::with_capacity(workbook.sheets.len());
    for (idx, sheet) in workbook.sheets.iter().enumerate() {
        let dataset_id = format!("ds_{}", Uuid::new_v4().simple());
        let schema_json = serde_json::to_string(&sheet.schema).unwrap_or_else(|_| "{}".to_owned());
        let warnings_json =
            serde_json::to_string(&sheet.warnings).unwrap_or_else(|_| "[]".to_owned());
        let row_count = i64::try_from(sheet.schema.row_count).unwrap_or(0);
        let sheet_index = i64::try_from(idx).unwrap_or(0);
        owned_sheets.push((
            dataset_id,
            sheet.schema.sheet_id.as_str(),
            sheet_index,
            sheet.schema.sheet_name.as_str(),
            schema_json,
            row_count,
            warnings_json,
        ));
    }
    let sheet_params: Vec<SaveDatasetSheetParams<'_>> = owned_sheets
        .iter()
        .map(
            |(
                dataset_id,
                sheet_id,
                sheet_index,
                sheet_name,
                schema_json,
                row_count,
                warnings_json,
            )| {
                SaveDatasetSheetParams {
                    dataset_id,
                    sheet_id,
                    sheet_index: *sheet_index,
                    sheet_name,
                    schema_json,
                    row_count: *row_count,
                    warnings_json,
                }
            },
        )
        .collect();

    if let Err(err) = documents_repo::save_workbook_revision_datasets(
        db.pool(),
        SaveWorkbookRevisionParams {
            workbook_id: &workbook_id,
            revision_id: &job.revision_id,
            owner_id: job.owner_id,
            schema_version: i64::from(WORKBOOK_SCHEMA_VERSION),
            snapshot_format: WORKBOOK_SNAPSHOT_FORMAT,
            snapshot_key: &snap_key,
            snapshot_hash: &sealed.sha256_hex,
            date_system: &workbook.date_system,
            hidden_sheet_count: i64::from(workbook.hidden_sheet_count),
            total_row_count: total_rows,
            has_formulas: wb_schema.has_formulas,
            warnings_json: &wb_warnings_json,
            manifest_json: &manifest_json,
            sheets: &sheet_params,
        },
    )
    .await
    {
        let _ = blobs.delete(&snap_key).await;
        return Err(repo_to_sqlx(err));
    }

    if !workbook.formula_records.is_empty()
        && let Err(err) = documents_repo::save_formula_cells(
            db.pool(),
            job.owner_id,
            &job.revision_id,
            &workbook.formula_records,
        )
        .await
    {
        let _ = blobs.delete(&snap_key).await;
        return Err(repo_to_sqlx(err));
    }

    let _ = jobs_repo::update_revision_stage(
        db.pool(),
        &job.job_id,
        &job.lease_token,
        &job.revision_id,
        "verifying",
        Some(total_rows),
        None,
    )
    .await;

    let manifest = sha256_hex(format!("{}\n{}", sealed.sha256_hex, manifest_json).as_bytes());
    let published = jobs_repo::publish_revision_atomic(
        db.pool(),
        PublishRevisionParams {
            job_id: &job.job_id,
            lease_token: &job.lease_token,
            owner_id: job.owner_id,
            document_id: &job.document_id,
            revision_id: &job.revision_id,
            revision_number: job.revision_number,
            expected_previous_revision: job.expected_previous_revision,
            embedding_profile: kind.parser_profile(),
            qdrant_collection: "sqlite_snapshot",
            vector_count: 0,
            page_or_row_count: total_rows,
            manifest_hash: &manifest,
        },
    )
    .await
    .map_err(repo_to_sqlx)?;

    if !published {
        let _ = blobs.delete(&snap_key).await;
        return Ok(WorkerStepResult::AbortedStaleLease {
            job_id: job.job_id.clone(),
        });
    }

    Ok(WorkerStepResult::Published {
        job_id: job.job_id.clone(),
        revision_id: job.revision_id.clone(),
        vector_count: 0,
    })
}
async fn fail_indexing(
    db: &Database,
    knowledge: &dyn KnowledgeStore,
    job: &jobs_repo::ClaimedJob,
    code: &str,
    retryable: bool,
) -> Result<(), sqlx::Error> {
    let applied = jobs_repo::fail_or_retry_job(
        db.pool(),
        &job.job_id,
        &job.lease_token,
        &job.revision_id,
        job.attempts,
        job.max_attempts,
        code,
        retryable,
        "failed",
    )
    .await
    .map_err(repo_to_sqlx)?;
    if applied
        && (!retryable || job.attempts >= job.max_attempts)
        && knowledge
            .delete_revision(job.owner_id, &job.revision_id)
            .await
            .is_err()
    {
        tracing::warn!(job_id=%job.job_id,"failed to clean up staged vectors");
    }
    Ok(())
}
