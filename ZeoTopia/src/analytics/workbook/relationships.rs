//! Local key-overlap profiling and safe relationship suggestion over sealed workbook snapshots.
//!
//! All profiling queries run strictly through `execute_validated_sql` (AST validation,
//! native SQLite authorizer, read-only connection, and timeout bounds). No raw cell
//! values leave the engine; only aggregate counts and cardinality metadata are returned.

use tokio_util::sync::CancellationToken;

use crate::analytics::executor::execute_validated_sql;
use crate::analytics::sql_validator::{AuthorizedSchema, SqlValidationLimits};
use crate::analytics::{
    AnalyticsError, AnalyticsLimits, ColumnType, DatasetColumnSchema, DatasetSheetSchema,
    JoinKeyProfile, RelationshipCardinality, SheetRelationship,
};

const MAX_RELATIONSHIPS: usize = 24;
const MAX_CANDIDATE_KEYS_PER_SHEET: usize = 8;

/// Suggest safe candidate single-column relationships across visible sheets in one workbook.
pub async fn suggest_workbook_relationships(
    snapshot_bytes: &[u8],
    schemas: &[DatasetSheetSchema],
    limits: &AnalyticsLimits,
) -> Result<Vec<SheetRelationship>, AnalyticsError> {
    if schemas.len() < 2 {
        return Ok(Vec::new());
    }

    let mut suggestions = Vec::new();

    for i in 0..schemas.len() {
        let left = &schemas[i];
        if left.row_count == 0 {
            continue;
        }
        let left_candidates = candidate_key_columns(left);
        for right in schemas.iter().skip(i + 1) {
            if right.row_count == 0 {
                continue;
            }
            let right_candidates = candidate_key_columns(right);
            for lcol in &left_candidates {
                for rcol in &right_candidates {
                    if !columns_can_join(left, lcol, right, rcol) {
                        continue;
                    }
                    let profile = profile_join_pair(
                        snapshot_bytes,
                        left,
                        std::slice::from_ref(&lcol.id),
                        right,
                        std::slice::from_ref(&rcol.id),
                        limits,
                        CancellationToken::new(),
                    )
                    .await?;

                    if profile.matched_distinct_keys == 0 {
                        continue;
                    }

                    let confidence = compute_confidence(left, lcol, right, rcol, &profile);
                    let id = format!(
                        "rel_{}_{}_{}_{}",
                        left.sheet_id, lcol.id, right.sheet_id, rcol.id
                    );
                    suggestions.push(SheetRelationship {
                        id,
                        left_sheet_id: left.sheet_id.clone(),
                        right_sheet_id: right.sheet_id.clone(),
                        left_sheet_name: left.sheet_name.clone(),
                        right_sheet_name: right.sheet_name.clone(),
                        left_keys: vec![lcol.id.clone()],
                        right_keys: vec![rcol.id.clone()],
                        left_key_names: vec![lcol.original_name.clone()],
                        right_key_names: vec![rcol.original_name.clone()],
                        cardinality: profile.cardinality,
                        confidence,
                        left_total_rows: profile.left_total_rows,
                        right_total_rows: profile.right_total_rows,
                        left_null_keys: profile.left_null_keys,
                        right_null_keys: profile.right_null_keys,
                        left_distinct_keys: profile.left_distinct_keys,
                        right_distinct_keys: profile.right_distinct_keys,
                        left_duplicate_keys: profile.left_duplicate_keys,
                        right_duplicate_keys: profile.right_duplicate_keys,
                        matched_distinct_keys: profile.matched_distinct_keys,
                        unmatched_left_rows: profile.unmatched_left_rows,
                        unmatched_right_rows: profile.unmatched_right_rows,
                        duplication_risk: profile.duplication_risk,
                        requires_confirmation: true,
                        warnings: profile.warnings,
                    });

                    if suggestions.len() >= MAX_RELATIONSHIPS {
                        suggestions.sort_by(|a, b| {
                            b.confidence
                                .total_cmp(&a.confidence)
                                .then_with(|| a.id.cmp(&b.id))
                        });
                        return Ok(suggestions);
                    }
                }
            }
        }
    }

    suggestions.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(suggestions)
}

/// Profile exact uniqueness, null counts, cardinality, overlap, and unmatched row counts
/// for one single-column or composite-key join directly against the sealed read-only snapshot.
pub async fn profile_join_pair(
    snapshot_bytes: &[u8],
    left: &DatasetSheetSchema,
    left_keys: &[String],
    right: &DatasetSheetSchema,
    right_keys: &[String],
    limits: &AnalyticsLimits,
    cancel: CancellationToken,
) -> Result<JoinKeyProfile, AnalyticsError> {
    if left_keys.is_empty() || left_keys.len() != right_keys.len() || left_keys.len() > 4 {
        return Err(AnalyticsError::InvalidPlan {
            reason: "join key list must contain 1 to 4 matching column pairs".to_owned(),
        });
    }
    validate_safe_sheet_id(&left.sheet_id)?;
    validate_safe_sheet_id(&right.sheet_id)?;
    for key in left_keys {
        validate_safe_col_id(key)?;
        if !left.columns.iter().any(|c| c.id == *key) {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("unknown left join key '{key}'"),
            });
        }
    }
    for key in right_keys {
        validate_safe_col_id(key)?;
        if !right.columns.iter().any(|c| c.id == *key) {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("unknown right join key '{key}'"),
            });
        }
    }

    let left_authz = AuthorizedSchema::empty().with_table(
        &left.sheet_id,
        left_keys
            .iter()
            .map(String::as_str)
            .chain(std::iter::once("_row_num")),
    );
    let right_authz = AuthorizedSchema::empty().with_table(
        &right.sheet_id,
        right_keys
            .iter()
            .map(String::as_str)
            .chain(std::iter::once("_row_num")),
    );
    let pair_authz = AuthorizedSchema::empty()
        .with_table(
            &left.sheet_id,
            left_keys
                .iter()
                .map(String::as_str)
                .chain(std::iter::once("_row_num")),
        )
        .with_table(
            &right.sheet_id,
            right_keys
                .iter()
                .map(String::as_str)
                .chain(std::iter::once("_row_num")),
        );

    let (left_total, left_nulls, left_distinct) = query_side_stats(
        snapshot_bytes,
        &left.sheet_id,
        left_keys,
        &left_authz,
        limits,
        cancel.clone(),
    )
    .await?;
    let (right_total, right_nulls, right_distinct) = query_side_stats(
        snapshot_bytes,
        &right.sheet_id,
        right_keys,
        &right_authz,
        limits,
        cancel.clone(),
    )
    .await?;

    let left_non_null = left_total.saturating_sub(left_nulls);
    let right_non_null = right_total.saturating_sub(right_nulls);
    let left_dups = left_non_null.saturating_sub(left_distinct);
    let right_dups = right_non_null.saturating_sub(right_distinct);

    let on_clause = left_keys
        .iter()
        .zip(right_keys.iter())
        .map(|(lk, rk)| format!("l.{lk} = r.{rk}"))
        .collect::<Vec<_>>()
        .join(" AND ");
    let lk_list = left_keys
        .iter()
        .map(|k| format!("l.{k}"))
        .collect::<Vec<_>>()
        .join(", ");
    let rk_list = right_keys
        .iter()
        .map(|k| format!("r.{k}"))
        .collect::<Vec<_>>()
        .join(", ");
    let lk_not_null = left_keys
        .iter()
        .map(|k| format!("l.{k} IS NOT NULL"))
        .collect::<Vec<_>>()
        .join(" AND ");
    let rk_not_null = right_keys
        .iter()
        .map(|k| format!("r.{k} IS NOT NULL"))
        .collect::<Vec<_>>()
        .join(" AND ");

    let sql_limits = SqlValidationLimits::default();
    let matched_sql = format!(
        "SELECT COUNT(*) AS cnt FROM (SELECT DISTINCT {lk_list} FROM {} AS l INNER JOIN {} AS r ON {on_clause} WHERE {lk_not_null} AND {rk_not_null}) AS m",
        left.sheet_id, right.sheet_id
    );
    let matched_distinct_keys = query_single_u64(
        snapshot_bytes,
        &matched_sql,
        &pair_authz,
        limits,
        &sql_limits,
        cancel.clone(),
    )
    .await?;

    let unmatched_left_sql = format!(
        "SELECT COUNT(*) AS cnt FROM {} AS l LEFT OUTER JOIN (SELECT DISTINCT {rk_list} FROM {} AS r WHERE {rk_not_null}) AS rk ON {} WHERE rk.{} IS NULL",
        left.sheet_id,
        right.sheet_id,
        left_keys
            .iter()
            .zip(right_keys.iter())
            .map(|(lk, rk)| format!("l.{lk} = rk.{rk}"))
            .collect::<Vec<_>>()
            .join(" AND "),
        right_keys[0],
    );
    let unmatched_left_rows = query_single_u64(
        snapshot_bytes,
        &unmatched_left_sql,
        &pair_authz,
        limits,
        &sql_limits,
        cancel.clone(),
    )
    .await?;

    let unmatched_right_sql = format!(
        "SELECT COUNT(*) AS cnt FROM {} AS r LEFT OUTER JOIN (SELECT DISTINCT {lk_list} FROM {} AS l WHERE {lk_not_null}) AS lk ON {} WHERE lk.{} IS NULL",
        right.sheet_id,
        left.sheet_id,
        left_keys
            .iter()
            .zip(right_keys.iter())
            .map(|(lk, rk)| format!("r.{rk} = lk.{lk}"))
            .collect::<Vec<_>>()
            .join(" AND "),
        left_keys[0],
    );
    let unmatched_right_rows = query_single_u64(
        snapshot_bytes,
        &unmatched_right_sql,
        &pair_authz,
        limits,
        &sql_limits,
        cancel,
    )
    .await?;

    let cardinality = match (left_dups == 0, right_dups == 0) {
        (true, true) => RelationshipCardinality::OneToOne,
        (true, false) => RelationshipCardinality::OneToMany,
        (false, true) => RelationshipCardinality::ManyToOne,
        (false, false) => RelationshipCardinality::ManyToMany,
    };

    let duplication_risk = matches!(
        cardinality,
        RelationshipCardinality::OneToMany | RelationshipCardinality::ManyToMany
    );

    let mut warnings = Vec::new();
    if cardinality == RelationshipCardinality::ManyToMany {
        warnings.push("MANY_TO_MANY_BLOCKED".to_owned());
    } else if cardinality == RelationshipCardinality::OneToMany {
        warnings.push("DUPLICATE_KEY_RISK".to_owned());
    }
    if left_nulls > 0 || right_nulls > 0 {
        warnings.push("NULL_KEYS_PRESENT".to_owned());
    }
    if unmatched_left_rows > 0 || unmatched_right_rows > 0 {
        warnings.push("UNMATCHED_ROWS_PRESENT".to_owned());
    }

    Ok(JoinKeyProfile {
        left_sheet_id: left.sheet_id.clone(),
        right_sheet_id: right.sheet_id.clone(),
        left_keys: left_keys.to_vec(),
        right_keys: right_keys.to_vec(),
        cardinality,
        left_total_rows: left_total,
        right_total_rows: right_total,
        left_null_keys: left_nulls,
        right_null_keys: right_nulls,
        left_distinct_keys: left_distinct,
        right_distinct_keys: right_distinct,
        left_duplicate_keys: left_dups,
        right_duplicate_keys: right_dups,
        matched_distinct_keys,
        unmatched_left_rows,
        unmatched_right_rows,
        duplication_risk,
        warnings,
    })
}

async fn query_side_stats(
    snapshot_bytes: &[u8],
    sheet_id: &str,
    keys: &[String],
    authz: &AuthorizedSchema,
    limits: &AnalyticsLimits,
    cancel: CancellationToken,
) -> Result<(u64, u64, u64), AnalyticsError> {
    let sql_limits = SqlValidationLimits::default();
    let total_sql = format!("SELECT COUNT(*) AS cnt FROM {sheet_id}");
    let total = query_single_u64(
        snapshot_bytes,
        &total_sql,
        authz,
        limits,
        &sql_limits,
        cancel.clone(),
    )
    .await?;

    let any_null = keys
        .iter()
        .map(|k| format!("{k} IS NULL"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let null_sql = format!("SELECT COUNT(*) AS cnt FROM {sheet_id} WHERE {any_null}");
    let nulls = query_single_u64(
        snapshot_bytes,
        &null_sql,
        authz,
        limits,
        &sql_limits,
        cancel.clone(),
    )
    .await?;

    let all_not_null = keys
        .iter()
        .map(|k| format!("{k} IS NOT NULL"))
        .collect::<Vec<_>>()
        .join(" AND ");
    let key_cols = keys.join(", ");
    let distinct_sql = format!(
        "SELECT COUNT(*) AS cnt FROM (SELECT DISTINCT {key_cols} FROM {sheet_id} WHERE {all_not_null}) AS d"
    );
    let distinct = query_single_u64(
        snapshot_bytes,
        &distinct_sql,
        authz,
        limits,
        &sql_limits,
        cancel,
    )
    .await?;

    Ok((total, nulls, distinct))
}

async fn query_single_u64(
    snapshot_bytes: &[u8],
    sql: &str,
    authz: &AuthorizedSchema,
    limits: &AnalyticsLimits,
    sql_limits: &SqlValidationLimits,
    cancel: CancellationToken,
) -> Result<u64, AnalyticsError> {
    let raw = execute_validated_sql(
        snapshot_bytes,
        sql,
        &[],
        authz,
        1,
        limits,
        sql_limits,
        cancel,
    )
    .await?;
    let val = raw
        .rows
        .first()
        .and_then(|r| r.first())
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    Ok(u64::try_from(val.max(0)).unwrap_or(0))
}

fn candidate_key_columns(sheet: &DatasetSheetSchema) -> Vec<&DatasetColumnSchema> {
    let mut cols: Vec<&DatasetColumnSchema> = sheet
        .columns
        .iter()
        .filter(|c| !matches!(c.col_type, ColumnType::Decimal | ColumnType::Boolean))
        .filter(|c| {
            // Avoid matching money/metric columns purely because both sheets have "Amount" / "RevenuePaise".
            c.col_type != ColumnType::IntegerMinorUnits && !is_obvious_metric_name(&c.original_name)
        })
        .collect();
    cols.truncate(MAX_CANDIDATE_KEYS_PER_SHEET);
    cols
}

fn columns_can_join(
    left_sheet: &DatasetSheetSchema,
    lcol: &DatasetColumnSchema,
    right_sheet: &DatasetSheetSchema,
    rcol: &DatasetColumnSchema,
) -> bool {
    if lcol.col_type != rcol.col_type {
        return false;
    }
    let ln = normalize_name(&lcol.original_name);
    let rn = normalize_name(&rcol.original_name);
    if ln.is_empty() || rn.is_empty() {
        return false;
    }
    if ln == rn {
        return true;
    }
    // Support canonical `id` <-> `<sheet>_id` / `<singular>_id` key conventions.
    let left_raw = normalize_name(&left_sheet.sheet_name);
    let right_raw = normalize_name(&right_sheet.sheet_name);
    let left_sheet_norm = singularize(&left_raw);
    let right_sheet_norm = singularize(&right_raw);
    (ln == "id" && rn == format!("{left_sheet_norm}id"))
        || (rn == "id" && ln == format!("{right_sheet_norm}id"))
}

fn compute_confidence(
    left_sheet: &DatasetSheetSchema,
    lcol: &DatasetColumnSchema,
    right_sheet: &DatasetSheetSchema,
    rcol: &DatasetColumnSchema,
    profile: &JoinKeyProfile,
) -> f64 {
    let ln = normalize_name(&lcol.original_name);
    let rn = normalize_name(&rcol.original_name);
    let name_score = if ln == rn {
        0.4
    } else if (!left_sheet.sheet_name.is_empty() || !right_sheet.sheet_name.is_empty())
        && (ln == "id" || rn == "id")
    {
        0.35
    } else {
        0.2
    };
    let min_distinct = profile.left_distinct_keys.min(profile.right_distinct_keys);
    let overlap_ratio = if min_distinct == 0 {
        0.0
    } else {
        (profile.matched_distinct_keys as f64) / (min_distinct as f64)
    };
    let card_score = match profile.cardinality {
        RelationshipCardinality::OneToOne => 0.25,
        RelationshipCardinality::ManyToOne | RelationshipCardinality::OneToMany => 0.18,
        RelationshipCardinality::ManyToMany => 0.05,
    };
    (name_score + (overlap_ratio * 0.35) + card_score).clamp(0.0, 1.0)
}

fn is_obvious_metric_name(name: &str) -> bool {
    let n = normalize_name(name);
    [
        "revenue", "sales", "amount", "cost", "expense", "expenses", "profit", "margin", "budget",
        "actual", "target", "price", "total", "qty", "quantity", "balance", "cash",
    ]
    .iter()
    .any(|tok| n == *tok || n.ends_with(tok))
}

fn normalize_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn singularize(norm: &str) -> &str {
    norm.strip_suffix('s')
        .filter(|s| s.len() >= 2)
        .unwrap_or(norm)
}

fn validate_safe_sheet_id(raw: &str) -> Result<(), AnalyticsError> {
    if raw
        .strip_prefix('s')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    {
        Ok(())
    } else {
        Err(AnalyticsError::InvalidPlan {
            reason: "invalid sheet_id for relationship profiling".to_owned(),
        })
    }
}

fn validate_safe_col_id(raw: &str) -> Result<(), AnalyticsError> {
    if raw
        .strip_prefix('c')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    {
        Ok(())
    } else {
        Err(AnalyticsError::InvalidPlan {
            reason: "invalid column_id for relationship profiling".to_owned(),
        })
    }
}
