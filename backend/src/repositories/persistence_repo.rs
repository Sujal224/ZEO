//! Owner-scoped persistence for validated analytics plans, reproducibility provenance,
//! and workbook relationship records (`ExcelIntelligence.md` Phase 4.5.7).
//!
//! Security invariants:
//! - Every follow-up plan reference is reauthorized against the authenticated `owner_id`,
//!   active document visibility (`visibility = 'active'`), and active ready revision
//!   (`documents.active_revision = revisions.revision_number AND import_state = 'ready'`).
//! - Deleted documents hide dependent plans, provenance, and results (`NotFound`).
//! - Reindexed documents reject follow-ups pinned to prior revisions (`StaleRevision`).

use serde::Serialize;
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use uuid::Uuid;
use zeo_security::OwnerId;

use crate::clock::utc_now_iso8601;
use crate::repositories::RepoError;

/// Parameters for persisting one validated analytics plan.
#[derive(Debug, Clone)]
pub struct NewAnalyticsPlan<'a> {
    pub owner_id: OwnerId,
    pub conversation_id: Option<&'a str>,
    pub run_id: Option<&'a str>,
    pub document_id: &'a str,
    pub revision_id: &'a str,
    pub dataset_id: &'a str,
    pub sheet_id: &'a str,
    pub revision_number: u32,
    pub plan_hash: &'a str,
    pub compiler_version: &'a str,
    pub plan_json: &'a str,
    pub assumptions_json: &'a str,
    pub warnings_json: &'a str,
    pub formula_status: &'a str,
}

/// Authorized persisted analytics plan returned for follow-up refinement.
#[derive(Debug, Clone)]
pub struct StoredAnalyticsPlan {
    pub id: String,
    pub document_id: String,
    pub revision_id: String,
    pub dataset_id: String,
    pub sheet_id: String,
    pub revision_number: u32,
    pub plan_hash: String,
    pub compiler_version: String,
    pub plan_json: String,
    pub assumptions_json: String,
    pub warnings_json: String,
    pub formula_status: String,
    pub created_at: String,
}

/// Parameters for persisting reproducibility provenance linked 1:1 to a `results` row.
#[derive(Debug, Clone)]
pub struct NewResultProvenance<'a> {
    pub result_id: &'a str,
    pub owner_id: OwnerId,
    pub run_id: &'a str,
    pub document_id: &'a str,
    pub revision_id: &'a str,
    pub plan_id: Option<&'a str>,
    pub sheet_id: &'a str,
    pub sheet_range: Option<&'a str>,
    pub plan_hash: &'a str,
    pub compiler_version: &'a str,
    pub formula_status: &'a str,
    pub rows_matched: u64,
    pub excluded_subtotals: u64,
    pub missing_values_excluded: u64,
    pub warnings_json: &'a str,
    pub provenance_json: &'a str,
}

/// Reproducibility provenance summary surfaced on `GET /api/v1/runs/{id}/results/{result}`.
#[derive(Debug, Clone, Serialize)]
pub struct ResultProvenanceView {
    pub document_id: String,
    pub revision_id: String,
    pub plan_id: Option<String>,
    pub sheet_id: String,
    pub sheet_range: Option<String>,
    pub plan_hash: String,
    pub compiler_version: String,
    pub formula_status: String,
    pub rows_matched: i64,
    pub excluded_subtotals: i64,
    pub missing_values_excluded: i64,
    pub warnings: Vec<String>,
    pub details: Value,
    pub created_at: String,
}

/// Persist a validated analytics plan and return its opaque `plan_*` identifier.
pub async fn save_analytics_plan(
    pool: &SqlitePool,
    params: NewAnalyticsPlan<'_>,
) -> Result<String, RepoError> {
    let id = format!("plan_{}", Uuid::new_v4().simple());
    let now = utc_now_iso8601();

    sqlx::query(
        "INSERT INTO analytics_plans
         (id, owner_id, conversation_id, run_id, document_id, revision_id, dataset_id,
          sheet_id, revision_number, plan_hash, compiler_version, plan_json,
          assumptions_json, warnings_json, formula_status, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(params.owner_id.to_string())
    .bind(params.conversation_id)
    .bind(params.run_id)
    .bind(params.document_id)
    .bind(params.revision_id)
    .bind(params.dataset_id)
    .bind(params.sheet_id)
    .bind(i64::from(params.revision_number))
    .bind(params.plan_hash)
    .bind(params.compiler_version)
    .bind(params.plan_json)
    .bind(params.assumptions_json)
    .bind(params.warnings_json)
    .bind(params.formula_status)
    .bind(&now)
    .execute(pool)
    .await?;

    Ok(id)
}

/// Fetch and reauthorize a prior persisted plan for follow-up execution.
///
/// - Missing or cross-owner plan, or tombstoned document → `RepoError::NotFound`.
/// - Plan pinned to an inactive/superseded revision or non-ready revision → `RepoError::StaleRevision`.
pub async fn get_authorized_analytics_plan(
    pool: &SqlitePool,
    owner_id: OwnerId,
    plan_id: &str,
) -> Result<StoredAnalyticsPlan, RepoError> {
    let row = sqlx::query(
        "SELECT p.id, p.document_id, p.revision_id, p.dataset_id, p.sheet_id,
                p.revision_number, p.plan_hash, p.compiler_version, p.plan_json,
                p.assumptions_json, p.warnings_json, p.formula_status, p.created_at,
                d.visibility, d.active_revision, r.import_state
         FROM analytics_plans p
         INNER JOIN documents d ON d.id = p.document_id AND d.owner_id = p.owner_id
         INNER JOIN revisions r ON r.id = p.revision_id AND r.owner_id = p.owner_id
         WHERE p.id = ? AND p.owner_id = ?
         LIMIT 1",
    )
    .bind(plan_id)
    .bind(owner_id.to_string())
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Err(RepoError::NotFound);
    };

    let visibility: String = row.try_get("visibility")?;
    if visibility != "active" {
        return Err(RepoError::NotFound);
    }

    let plan_rev: i64 = row.try_get("revision_number")?;
    let active_rev: Option<i64> = row.try_get("active_revision")?;
    let import_state: String = row.try_get("import_state")?;

    if active_rev != Some(plan_rev) || import_state != "ready" {
        return Err(RepoError::StaleRevision);
    }

    let revision_number = u32::try_from(plan_rev)
        .map_err(|_| RepoError::InvalidInput("revision_number out of range"))?;

    Ok(StoredAnalyticsPlan {
        id: row.try_get("id")?,
        document_id: row.try_get("document_id")?,
        revision_id: row.try_get("revision_id")?,
        dataset_id: row.try_get("dataset_id")?,
        sheet_id: row.try_get("sheet_id")?,
        revision_number,
        plan_hash: row.try_get("plan_hash")?,
        compiler_version: row.try_get("compiler_version")?,
        plan_json: row.try_get("plan_json")?,
        assumptions_json: row.try_get("assumptions_json")?,
        warnings_json: row.try_get("warnings_json")?,
        formula_status: row.try_get("formula_status")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Persist full reproducibility provenance linked to a completed `results` row.
pub async fn save_result_provenance(
    pool: &SqlitePool,
    params: NewResultProvenance<'_>,
) -> Result<(), RepoError> {
    let now = utc_now_iso8601();

    sqlx::query(
        "INSERT INTO analytics_result_provenance
         (result_id, owner_id, run_id, document_id, revision_id, plan_id,
          sheet_id, sheet_range, plan_hash, compiler_version, formula_status,
          rows_matched, excluded_subtotals, missing_values_excluded,
          warnings_json, provenance_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(result_id) DO NOTHING",
    )
    .bind(params.result_id)
    .bind(params.owner_id.to_string())
    .bind(params.run_id)
    .bind(params.document_id)
    .bind(params.revision_id)
    .bind(params.plan_id)
    .bind(params.sheet_id)
    .bind(params.sheet_range)
    .bind(params.plan_hash)
    .bind(params.compiler_version)
    .bind(params.formula_status)
    .bind(i64::try_from(params.rows_matched).unwrap_or(0))
    .bind(i64::try_from(params.excluded_subtotals).unwrap_or(0))
    .bind(i64::try_from(params.missing_values_excluded).unwrap_or(0))
    .bind(params.warnings_json)
    .bind(params.provenance_json)
    .bind(&now)
    .execute(pool)
    .await?;

    Ok(())
}

/// Fetch reproducibility provenance for a result if the owning document is still active.
pub async fn get_result_provenance(
    pool: &SqlitePool,
    owner_id: OwnerId,
    result_id: &str,
) -> Result<Option<ResultProvenanceView>, RepoError> {
    let row = sqlx::query(
        "SELECT p.document_id, p.revision_id, p.plan_id, p.sheet_id, p.sheet_range,
                p.plan_hash, p.compiler_version, p.formula_status,
                p.rows_matched, p.excluded_subtotals, p.missing_values_excluded,
                p.warnings_json, p.provenance_json, p.created_at
         FROM analytics_result_provenance p
         INNER JOIN documents d ON d.id = p.document_id AND d.owner_id = p.owner_id
         WHERE p.result_id = ? AND p.owner_id = ? AND d.visibility = 'active'
         LIMIT 1",
    )
    .bind(result_id)
    .bind(owner_id.to_string())
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let warnings_str: String = row.try_get("warnings_json")?;
    let prov_str: String = row.try_get("provenance_json")?;

    Ok(Some(ResultProvenanceView {
        document_id: row.try_get("document_id")?,
        revision_id: row.try_get("revision_id")?,
        plan_id: row.try_get("plan_id")?,
        sheet_id: row.try_get("sheet_id")?,
        sheet_range: row.try_get("sheet_range")?,
        plan_hash: row.try_get("plan_hash")?,
        compiler_version: row.try_get("compiler_version")?,
        formula_status: row.try_get("formula_status")?,
        rows_matched: row.try_get("rows_matched")?,
        excluded_subtotals: row.try_get("excluded_subtotals")?,
        missing_values_excluded: row.try_get("missing_values_excluded")?,
        warnings: serde_json::from_str(&warnings_str).unwrap_or_default(),
        details: serde_json::from_str(&prov_str).unwrap_or(Value::Null),
        created_at: row.try_get("created_at")?,
    }))
}
