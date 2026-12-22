//! Owner-authorized validation, execution, approval gating, replay, and follow-up
//! orchestration for calculation graph v1 (`Astra.md` Phase 7).
//!
//! All graph queries execute strictly through `zeo_engine::analytics::calculation`:
//! - Never trusts caller-supplied approval booleans or raw SQL.
//! - Pins owner, document, active revision, and SHA-256 snapshot digest.
//! - Binds cached-formula consent to `(owner_id, revision_id, graph_hash)`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use zeo_engine::analytics::calculation::{
    BoundParameter, ConfirmedJoinBinding, GraphNodeOp, GraphScope, ProposalV1, SemanticPolicy,
    execute_graph, validate_graph,
};
use zeo_engine::analytics::result::{
    GraphEvidenceResult, build_graph_evidence, verify_all_bindings_resolve,
};
use zeo_engine::analytics::{
    AnalyticsError, AnalyticsLimits, DatasetSheetSchema, FormulaColumnStatus, GraphLimits,
};
use zeo_security::{OwnerId, RequestId};

use crate::blob_store::BlobStoreError;
use crate::error::AppError;
use crate::repositories::{RepoError, documents_repo};
use crate::state::AppState;

/// Discriminated request payload for `calculation_graph_v1` via `/api/v1/analytics/query`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GraphExecutionRequest {
    pub kind: String,
    pub workbook_id: String,
    pub revision: u32,
    pub proposal: ProposalV1,
    #[serde(default)]
    pub parameters: Vec<BoundParameter>,
    #[serde(default)]
    pub confirmed_joins: BTreeMap<String, ConfirmedJoinBinding>,
    #[serde(default)]
    pub semantic_policy: SemanticPolicy,
}

/// Verified response envelope returned for every `calculation_graph_v1` execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphExecutionResponse {
    pub kind: String,
    pub evidence: GraphEvidenceResult,
    pub total_row_visits: usize,
}

/// Validate, authorize, check formula consent, execute read-only, and build verified
/// cell-level evidence for a `calculation_graph_v1` request.
pub(crate) async fn execute_calculation_graph(
    state: &AppState,
    owner: OwnerId,
    request_id: RequestId,
    req: GraphExecutionRequest,
    cancel: CancellationToken,
) -> Result<GraphExecutionResponse, AppError> {
    if req.kind != "calculation_graph_v1" {
        return Err(AppError::InvalidRequest { request_id });
    }
    if cancel.is_cancelled() {
        return Err(AppError::DeadlineExceeded { request_id });
    }

    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    // Enforce owner scope, active revision, and readiness BEFORE loading snapshot bytes.
    let snapshot = documents_repo::get_authorized_workbook_snapshot(
        db.pool(),
        owner,
        &req.workbook_id,
        req.revision,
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

    // Collect referenced consent-required columns and check DB approval bound to graph_hash.
    let consent_cols = collect_consent_columns(&req.proposal, &schemas);
    let mut scope = GraphScope {
        dataset_id: req.workbook_id.clone(),
        revision: req.revision,
        snapshot_digest: snapshot.snapshot_hash.clone(),
        sheets: schemas,
        confirmed_joins: req.confirmed_joins,
        formula_approved_cols: BTreeSet::new(),
    };

    // First validate with NO approval to obtain canonical graph_hash (hash excludes approvals).
    let limits = GraphLimits::default();
    let probe_scope = if consent_cols.is_empty() {
        scope.clone()
    } else {
        let mut s = scope.clone();
        s.formula_approved_cols = consent_cols.clone();
        s
    };
    let probe_graph = validate_graph(
        req.proposal.clone(),
        probe_scope,
        req.parameters.clone(),
        req.semantic_policy,
        limits.clone(),
    )
    .map_err(|err| map_graph_error(err, &request_id))?;

    if !consent_cols.is_empty() {
        let approved = documents_repo::has_formula_approval(
            db.pool(),
            owner,
            &snapshot.revision_id,
            probe_graph.graph_hash(),
        )
        .await
        .map_err(|err| AppError::Internal {
            request_id: request_id.clone(),
            reason: err.to_string(),
        })?;
        if !approved {
            return Err(AppError::InvalidRequest { request_id });
        }
        scope.formula_approved_cols = consent_cols;
    }

    // Seal final ValidatedGraph with verified authorization state.
    let validated = validate_graph(
        req.proposal,
        scope,
        req.parameters,
        req.semantic_policy,
        limits,
    )
    .map_err(|err| map_graph_error(err, &request_id))?;

    let blob_limit = AnalyticsLimits::default().max_snapshot_bytes;
    let snapshot_bytes = state
        .blobs
        .get_bytes(
            &snapshot.snapshot_key,
            Some(&snapshot.snapshot_hash),
            blob_limit,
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

    let exec = execute_graph(&snapshot_bytes, &validated, cancel)
        .await
        .map_err(|err| map_graph_error(err, &request_id))?;

    let evidence = build_graph_evidence(&validated, &exec);
    if !verify_all_bindings_resolve(&evidence) {
        return Err(AppError::Internal {
            request_id,
            reason: "graph evidence binding verification failed".to_owned(),
        });
    }

    Ok(GraphExecutionResponse {
        kind: "calculation_graph_v1".to_owned(),
        evidence,
        total_row_visits: exec.total_row_visits,
    })
}

/// Produce a follow-up request replacing only the named bound parameter (e.g. a discount rate)
/// while leaving all other proposal nodes, filters, and baseline parameters unchanged.
#[allow(dead_code)]
pub(crate) fn override_graph_parameter(
    base: &GraphExecutionRequest,
    param_id: &str,
    new_param: BoundParameter,
) -> GraphExecutionRequest {
    let mut next = base.clone();
    if let Some(slot) = next.parameters.iter_mut().find(|p| p.id == param_id) {
        *slot = new_param;
    } else {
        next.parameters.push(new_param);
    }
    next
}

fn collect_consent_columns(
    proposal: &ProposalV1,
    schemas: &[DatasetSheetSchema],
) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for node in &proposal.nodes {
        if let GraphNodeOp::Source { sheet_id, columns } = &node.op
            && let Some(sheet) = schemas.iter().find(|s| s.sheet_id == *sheet_id)
        {
            for col_id in columns {
                if let Some(col) = sheet.columns.iter().find(|c| c.id == *col_id)
                    && col.formula_status == FormulaColumnStatus::RequiresCacheConsent
                {
                    out.insert((sheet_id.clone(), col_id.clone()));
                }
            }
        }
    }
    out
}

fn map_graph_error(err: AnalyticsError, request_id: &RequestId) -> AppError {
    match err {
        AnalyticsError::InvalidPlan { .. }
        | AnalyticsError::UnsupportedFormula { .. }
        | AnalyticsError::AmbiguousSchema { .. }
        | AnalyticsError::LimitExceeded { .. }
        | AnalyticsError::SqlValidation(_) => AppError::InvalidRequest {
            request_id: request_id.clone(),
        },
        AnalyticsError::DeadlineExceeded | AnalyticsError::Cancelled => {
            AppError::DeadlineExceeded {
                request_id: request_id.clone(),
            }
        }
        other => AppError::Internal {
            request_id: request_id.clone(),
            reason: other.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeo_engine::analytics::calculation::{GRAPH_VERSION, GraphNode, ParamValue};
    use zeo_engine::analytics::{ColumnType, DatasetColumnSchema, PrecisionStatus};

    #[test]
    fn override_parameter_and_consent_column_collection() {
        let base = GraphExecutionRequest {
            kind: "calculation_graph_v1".to_owned(),
            workbook_id: "wb1".to_owned(),
            revision: 1,
            parameters: vec![
                BoundParameter {
                    id: "p_status".to_owned(),
                    value: ParamValue::String("Delivered".to_owned()),
                    source_span: None,
                },
                BoundParameter {
                    id: "p_disc".to_owned(),
                    value: ParamValue::Decimal("0.05".to_owned()),
                    source_span: None,
                },
            ],
            confirmed_joins: BTreeMap::new(),
            semantic_policy: SemanticPolicy::default(),
            proposal: ProposalV1 {
                version: GRAPH_VERSION,
                nodes: vec![GraphNode {
                    id: "src".to_owned(),
                    inputs: vec![],
                    op: GraphNodeOp::Source {
                        sheet_id: "s1".to_owned(),
                        columns: vec!["c1".to_owned(), "c2".to_owned()],
                    },
                }],
                outputs: vec![],
                omissions: vec![],
            },
        };

        let next = override_graph_parameter(
            &base,
            "p_disc",
            BoundParameter {
                id: "p_disc".to_owned(),
                value: ParamValue::Decimal("0.10".to_owned()),
                source_span: None,
            },
        );
        // Baseline remains immutable; only p_disc changes.
        assert_eq!(
            base.parameters[1].value,
            ParamValue::Decimal("0.05".to_owned())
        );
        assert_eq!(
            next.parameters[1].value,
            ParamValue::Decimal("0.10".to_owned())
        );
        assert_eq!(
            next.parameters[0].value,
            ParamValue::String("Delivered".to_owned())
        );

        let col = |id: &str, status: FormulaColumnStatus| DatasetColumnSchema {
            id: id.to_owned(),
            original_name: id.to_owned(),
            col_type: ColumnType::Decimal,
            unit: None,
            currency: None,
            minor_unit_digits: None,
            nullable: false,
            null_count: 0,
            has_formulas: status != FormulaColumnStatus::None,
            formula_status: status,
            precision: PrecisionStatus::Approximate,
            exact_scale: None,
            notes: None,
        };
        let schemas = vec![DatasetSheetSchema {
            sheet_id: "s1".to_owned(),
            sheet_name: "S".to_owned(),
            range: "A1:B2".to_owned(),
            row_count: 1,
            header_row: 1,
            date_system: "1900".to_owned(),
            has_formulas: true,
            formula_cell_count: 2,
            formula_discrepancy_count: 0,
            columns: vec![
                col("c1", FormulaColumnStatus::Verified),
                col("c2", FormulaColumnStatus::RequiresCacheConsent),
            ],
        }];
        let consent = collect_consent_columns(&base.proposal, &schemas);
        assert_eq!(
            consent,
            BTreeSet::from([("s1".to_owned(), "c2".to_owned())])
        );
    }
}
