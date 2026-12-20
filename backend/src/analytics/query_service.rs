//! Application-level analytics execution coordinating repository authorization,
//! snapshot loading, compilation, and read-only execution.

use std::collections::BTreeMap;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zeo_engine::analytics::compiler::{
    compile_plan, compile_workbook_plan, plan_approval_hash, workbook_plan_approval_hash,
};
use zeo_engine::analytics::executor::{
    execute_compiled_query_with_cancel, execute_workbook_query_with_cancel,
};
use zeo_engine::analytics::workbook::{profile_join_pair, suggest_workbook_relationships};
use zeo_engine::analytics::{
    AnalyticsError, AnalyticsLimits, AnalyticsPlan, AnalyticsResult, CrossSheetOperation,
    DatasetSheetSchema, JoinKeyProfile, WorkbookAnalysisPlan, WorkbookAnalysisResult,
};
use zeo_security::{OwnerId, RequestId};

use crate::blob_store::BlobStoreError;
use crate::error::AppError;
use crate::repositories::documents_repo::DocumentSchemaBundle;
use crate::repositories::{RepoError, documents_repo};
use crate::state::AppState;

/// Compile and execute a typed analytics plan strictly read-only against an
/// owner-authorized immutable dataset snapshot.
pub(crate) async fn execute_plan(
    state: &AppState,
    owner: OwnerId,
    request_id: RequestId,
    plan: AnalyticsPlan,
    cancel: CancellationToken,
) -> Result<AnalyticsResult, AppError> {
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let snapshot = documents_repo::get_authorized_dataset_snapshot(
        db.pool(),
        owner,
        &plan.dataset_id,
        &plan.sheet_id,
        plan.revision,
    )
    .await
    .map_err(|err| match err {
        RepoError::NotFound => AppError::NotFound {
            request_id: request_id.clone(),
        },
        other => AppError::Internal {
            request_id: request_id.clone(),
            reason: other.to_string(),
        },
    })?;

    let schema: DatasetSheetSchema =
        serde_json::from_str(&snapshot.schema_json).map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;
    let warnings: Vec<String> = serde_json::from_str(&snapshot.warnings_json).unwrap_or_default();

    let limits = AnalyticsLimits::default();
    let compiled = compile_plan(&plan, &schema, &limits).map_err(|err| match err {
        AnalyticsError::InvalidPlan { .. }
        | AnalyticsError::UnsupportedFormula { .. }
        | AnalyticsError::AmbiguousSchema { .. } => AppError::InvalidRequest {
            request_id: request_id.clone(),
        },
        AnalyticsError::DeadlineExceeded => AppError::DeadlineExceeded {
            request_id: request_id.clone(),
        },
        other => AppError::Internal {
            request_id: request_id.clone(),
            reason: other.to_string(),
        },
    })?;

    // Enforce explicit revision+plan approval whenever unsupported cached formulas are used.
    if compiled.requires_cache_consent {
        let approval_hash = plan_approval_hash(&plan);
        let approved = documents_repo::has_formula_approval(
            db.pool(),
            owner,
            &snapshot.revision_id,
            &approval_hash,
        )
        .await
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;
        if !approved {
            return Err(AppError::InvalidRequest { request_id });
        }
    }

    let snapshot_bytes = state
        .blobs
        .get_bytes(
            &snapshot.snapshot_key,
            Some(&snapshot.snapshot_hash),
            limits.max_snapshot_bytes,
        )
        .await
        .map_err(|err| match err {
            BlobStoreError::NotFound => AppError::NotFound {
                request_id: request_id.clone(),
            },
            BlobStoreError::Unavailable { .. } => AppError::DependencyUnavailable {
                request_id: request_id.clone(),
            },
            _ => AppError::Internal {
                request_id: request_id.clone(),
                reason: err.to_string(),
            },
        })?;

    execute_compiled_query_with_cancel(&snapshot_bytes, &plan, &compiled, warnings, &limits, cancel)
        .await
        .map_err(|err| match err {
            AnalyticsError::DeadlineExceeded => AppError::DeadlineExceeded {
                request_id: request_id.clone(),
            },
            other => AppError::Internal {
                request_id: request_id.clone(),
                reason: other.to_string(),
            },
        })
}

/// Profile join keys, compile, and execute a cross-sheet `WorkbookAnalysisPlan` strictly
/// read-only against an owner-authorized sealed `workbook-sqlite-v1` snapshot.
pub(crate) async fn execute_workbook_plan(
    state: &AppState,
    owner: OwnerId,
    request_id: RequestId,
    plan: WorkbookAnalysisPlan,
    cancel: CancellationToken,
) -> Result<WorkbookAnalysisResult, AppError> {
    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    if let CrossSheetOperation::Join(join_spec) = &plan.operation
        && !join_spec.confirmed
    {
        return Err(AppError::InvalidRequest { request_id });
    }

    let snapshot = documents_repo::get_authorized_workbook_snapshot(
        db.pool(),
        owner,
        &plan.workbook_id,
        plan.revision,
    )
    .await
    .map_err(|err| match err {
        RepoError::NotFound => AppError::NotFound {
            request_id: request_id.clone(),
        },
        RepoError::SourceNotReady => AppError::SourceNotReady {
            request_id: request_id.clone(),
        },
        other => AppError::Internal {
            request_id: request_id.clone(),
            reason: other.to_string(),
        },
    })?;

    let schemas: Vec<DatasetSheetSchema> = snapshot
        .sheet_schemas_json
        .iter()
        .map(|raw| serde_json::from_str(raw))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;

    let limits = AnalyticsLimits::default();
    let snapshot_bytes = state
        .blobs
        .get_bytes(
            &snapshot.snapshot_key,
            Some(&snapshot.snapshot_hash),
            limits.max_snapshot_bytes,
        )
        .await
        .map_err(|err| match err {
            BlobStoreError::NotFound => AppError::NotFound {
                request_id: request_id.clone(),
            },
            BlobStoreError::Unavailable { .. } => AppError::DependencyUnavailable {
                request_id: request_id.clone(),
            },
            _ => AppError::Internal {
                request_id: request_id.clone(),
                reason: err.to_string(),
            },
        })?;

    let join_profiles = match &plan.operation {
        CrossSheetOperation::Join(join_spec) => {
            profile_join_clauses(&snapshot_bytes, &schemas, join_spec, &limits, &cancel)
                .await
                .map_err(|err| map_analytics_error(err, &request_id))?
        }
        _ => Vec::new(),
    };

    let compiled = compile_workbook_plan(&plan, &schemas, &join_profiles, &limits)
        .map_err(|err| map_analytics_error(err, &request_id))?;

    if plan.allow_cached_formulas {
        let needs_consent = schemas.iter().any(|s| {
            s.columns.iter().any(|c| {
                matches!(
                    c.formula_status,
                    zeo_engine::analytics::FormulaColumnStatus::RequiresCacheConsent
                ) || (c.has_formulas
                    && matches!(
                        c.formula_status,
                        zeo_engine::analytics::FormulaColumnStatus::None
                    ))
            })
        });
        if needs_consent {
            let approval_hash = workbook_plan_approval_hash(&plan);
            let approved = documents_repo::has_formula_approval(
                db.pool(),
                owner,
                &snapshot.revision_id,
                &approval_hash,
            )
            .await
            .map_err(|err| AppError::Internal {
                request_id: request_id.clone(),
                reason: err.to_string(),
            })?;
            if !approved {
                return Err(AppError::InvalidRequest { request_id });
            }
        }
    }

    execute_workbook_query_with_cancel(&snapshot_bytes, &plan, &compiled, &limits, cancel)
        .await
        .map_err(|err| map_analytics_error(err, &request_id))
}

/// Suggest candidate cross-sheet relationships for a multi-sheet sealed workbook revision.
///
/// Fails softly on discovery errors so `GET /api/v1/documents/{id}/schema` still returns
/// sheet metadata alongside an honest warning.
pub(crate) async fn discover_workbook_relationships(
    state: &AppState,
    owner: OwnerId,
    bundle: &DocumentSchemaBundle,
) -> (Vec<Value>, Vec<String>) {
    let mut warnings = bundle.warnings.clone();
    let Some(wb) = bundle.workbook.as_ref() else {
        return (Vec::new(), warnings);
    };
    let Some(wb_id) = wb.workbook_id.as_deref() else {
        return (Vec::new(), warnings);
    };
    if wb.snapshot_format != "workbook-sqlite-v1" || bundle.sheets.len() < 2 {
        return (Vec::new(), warnings);
    }
    let Some(db) = state.db.as_ref() else {
        return (Vec::new(), warnings);
    };
    let Ok(revision) = u32::try_from(wb.revision_number) else {
        return (Vec::new(), warnings);
    };

    let snapshot =
        match documents_repo::get_authorized_workbook_snapshot(db.pool(), owner, wb_id, revision)
            .await
        {
            Ok(snap) => snap,
            Err(_) => {
                warnings.push("RELATIONSHIP_DISCOVERY_UNAVAILABLE".to_owned());
                return (Vec::new(), warnings);
            }
        };

    let schemas: Vec<DatasetSheetSchema> = match snapshot
        .sheet_schemas_json
        .iter()
        .map(|raw| serde_json::from_str(raw))
        .collect()
    {
        Ok(list) => list,
        Err(_) => {
            warnings.push("RELATIONSHIP_DISCOVERY_UNAVAILABLE".to_owned());
            return (Vec::new(), warnings);
        }
    };

    let limits = AnalyticsLimits::default();
    let bytes = match state
        .blobs
        .get_bytes(
            &snapshot.snapshot_key,
            Some(&snapshot.snapshot_hash),
            limits.max_snapshot_bytes,
        )
        .await
    {
        Ok(b) => b,
        Err(_) => {
            warnings.push("RELATIONSHIP_DISCOVERY_UNAVAILABLE".to_owned());
            return (Vec::new(), warnings);
        }
    };

    match suggest_workbook_relationships(&bytes, &schemas, &limits).await {
        Ok(rels) => {
            let encoded = rels
                .into_iter()
                .filter_map(|r| serde_json::to_value(r).ok())
                .collect();
            (encoded, warnings)
        }
        Err(_) => {
            warnings.push("RELATIONSHIP_DISCOVERY_UNAVAILABLE".to_owned());
            (Vec::new(), warnings)
        }
    }
}

async fn profile_join_clauses(
    snapshot_bytes: &[u8],
    schemas: &[DatasetSheetSchema],
    join_spec: &zeo_engine::analytics::JoinSpec,
    limits: &AnalyticsLimits,
    cancel: &CancellationToken,
) -> Result<Vec<JoinKeyProfile>, AnalyticsError> {
    let sheet_map: BTreeMap<&str, &DatasetSheetSchema> =
        schemas.iter().map(|s| (s.sheet_id.as_str(), s)).collect();
    let mut profiles = Vec::with_capacity(join_spec.joins.len());

    for clause in &join_spec.joins {
        let Some(first_pair) = clause.on.first() else {
            return Err(AnalyticsError::InvalidPlan {
                reason: "join clause must specify at least one key pair".to_owned(),
            });
        };
        let left_sheet_id = first_pair.left_sheet_id.as_str();
        if clause.on.iter().any(|p| p.left_sheet_id != left_sheet_id) {
            return Err(AnalyticsError::InvalidPlan {
                reason: "composite join key pairs in one clause must share the same left_sheet_id"
                    .to_owned(),
            });
        }
        let Some(left) = sheet_map.get(left_sheet_id).copied() else {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("unknown left sheet '{left_sheet_id}'"),
            });
        };
        let Some(right) = sheet_map.get(clause.right_sheet_id.as_str()).copied() else {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("unknown right sheet '{}'", clause.right_sheet_id),
            });
        };
        let left_keys: Vec<String> = clause.on.iter().map(|p| p.left_column.clone()).collect();
        let right_keys: Vec<String> = clause.on.iter().map(|p| p.right_column.clone()).collect();
        let profile = profile_join_pair(
            snapshot_bytes,
            left,
            &left_keys,
            right,
            &right_keys,
            limits,
            cancel.clone(),
        )
        .await?;
        profiles.push(profile);
    }

    Ok(profiles)
}

fn map_analytics_error(err: AnalyticsError, request_id: &RequestId) -> AppError {
    match err {
        AnalyticsError::InvalidPlan { reason }
        | AnalyticsError::UnsupportedFormula { reason }
        | AnalyticsError::AmbiguousSchema { reason } => {
            tracing::warn!(request_id = %request_id, reason = %reason, "analytics plan rejected");
            AppError::InvalidRequest {
                request_id: request_id.clone(),
            }
        }
        AnalyticsError::DeadlineExceeded => AppError::DeadlineExceeded {
            request_id: request_id.clone(),
        },
        AnalyticsError::Cancelled => AppError::InvalidRequest {
            request_id: request_id.clone(),
        },
        other => AppError::Internal {
            request_id: request_id.clone(),
            reason: other.to_string(),
        },
    }
}
