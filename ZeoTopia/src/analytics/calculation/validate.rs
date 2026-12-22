//! Strict calculation graph v1 validator, type/unit checker, formula gate, and cost model.
//!
//! Guarantees invalid graphs, unconfirmed joins, blocked formulas, cycles, excess depth,
//! or oversized intermediate estimates are rejected BEFORE any SQLite scan starts.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;

use crate::analytics::calculation::dates::parse_iso_date_days;
use crate::analytics::calculation::types::{
    AggOp, BinaryOp, BoundParameter, CompareOp, ComputedFieldDef, DataShape, Expr, FieldKind,
    FieldType, GRAPH_VERSION, GraphNode, GraphNodeOp, GraphScope, NodeSchema, ParamValue,
    Predicate, ProposalV1, SemanticPolicy, ValidatedGraph,
};
use crate::analytics::calculation::values::{ExactDecimal, PrecisionStatus};
use crate::analytics::error::AnalyticsError;
use crate::analytics::formula::FormulaColumnStatus;
use crate::analytics::limits::GraphLimits;
use crate::analytics::types::{ColumnType, DatasetColumnSchema, DatasetSheetSchema};
use crate::util::sha256_hex;

/// Validate an untrusted [`ProposalV1`] against a trusted [`GraphScope`], bound parameters,
/// semantic policy, and [`GraphLimits`]. Returns a sealed [`ValidatedGraph`] on success.
pub fn validate_graph(
    proposal: ProposalV1,
    scope: GraphScope,
    parameters: Vec<BoundParameter>,
    semantic_policy: SemanticPolicy,
    limits: GraphLimits,
) -> Result<ValidatedGraph, AnalyticsError> {
    if proposal.version != GRAPH_VERSION {
        return Err(AnalyticsError::InvalidPlan {
            reason: format!("unsupported calculation graph version {}", proposal.version),
        });
    }
    if proposal.nodes.is_empty() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "calculation graph contains no nodes".to_owned(),
        });
    }
    if proposal.nodes.len() > limits.max_nodes {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "calculation graph exceeds max_nodes ({} > {})",
                proposal.nodes.len(),
                limits.max_nodes
            ),
        });
    }
    if parameters.len() > limits.max_parameters {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "calculation graph exceeds max_parameters ({} > {})",
                parameters.len(),
                limits.max_parameters
            ),
        });
    }
    if proposal.outputs.len() > limits.max_outputs {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "calculation graph exceeds max_outputs ({} > {})",
                proposal.outputs.len(),
                limits.max_outputs
            ),
        });
    }

    // Index sheets and validate bound parameters.
    let sheet_map: BTreeMap<&str, &DatasetSheetSchema> = scope
        .sheets
        .iter()
        .map(|s| (s.sheet_id.as_str(), s))
        .collect();

    let mut param_map: BTreeMap<String, BoundParameter> = BTreeMap::new();
    for p in parameters {
        validate_short_id(&p.id, "parameter id")?;
        if param_map.contains_key(&p.id) {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("duplicate parameter id '{}'", p.id),
            });
        }
        validate_param_value(&p)?;
        param_map.insert(p.id.clone(), p);
    }

    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let mut node_depth: BTreeMap<String, usize> = BTreeMap::new();
    let mut node_schemas: BTreeMap<String, NodeSchema> = BTreeMap::new();
    let mut topo_order: Vec<String> = Vec::with_capacity(proposal.nodes.len());
    let mut total_edges: usize = 0;
    let mut total_expr_nodes: usize = 0;
    let mut estimated_row_visits: usize = 0;

    for node in &proposal.nodes {
        validate_short_id(&node.id, "node id")?;
        if !seen_ids.insert(node.id.clone()) {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("duplicate node id '{}'", node.id),
            });
        }

        // Strict DAG check: every input must refer to an already-validated prior node.
        // This simultaneously rejects unknown refs, self-references, forward edges, and cycles.
        let mut max_input_depth = 0usize;
        for inp in &node.inputs {
            if inp == &node.id {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("self-reference detected on node '{}'", node.id),
                });
            }
            let Some(&d) = node_depth.get(inp) else {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "node '{}' references unknown or non-prior input '{inp}'",
                        node.id
                    ),
                });
            };
            max_input_depth = max_input_depth.max(d);
            total_edges =
                total_edges
                    .checked_add(1)
                    .ok_or_else(|| AnalyticsError::LimitExceeded {
                        reason: "edge count overflow".to_owned(),
                    })?;
            if total_edges > limits.max_edges {
                return Err(AnalyticsError::LimitExceeded {
                    reason: format!(
                        "calculation graph exceeds max_edges ({total_edges} > {})",
                        limits.max_edges
                    ),
                });
            }
        }

        let depth = if node.inputs.is_empty() {
            1
        } else {
            max_input_depth.saturating_add(1)
        };
        if depth > limits.max_depth {
            return Err(AnalyticsError::LimitExceeded {
                reason: format!(
                    "calculation graph exceeds max_depth ({depth} > {})",
                    limits.max_depth
                ),
            });
        }

        let schema = validate_node(
            node,
            &sheet_map,
            &scope,
            &param_map,
            &node_schemas,
            semantic_policy,
            &limits,
            &mut total_expr_nodes,
        )?;

        estimated_row_visits = estimated_row_visits
            .checked_add(schema.estimated_rows)
            .ok_or_else(|| AnalyticsError::LimitExceeded {
                reason: "estimated row visits overflow".to_owned(),
            })?;
        if estimated_row_visits > limits.max_total_row_visits {
            return Err(AnalyticsError::LimitExceeded {
                reason: format!(
                    "estimated row visits ({estimated_row_visits}) exceed max_total_row_visits ({})",
                    limits.max_total_row_visits
                ),
            });
        }

        node_depth.insert(node.id.clone(), depth);
        node_schemas.insert(node.id.clone(), schema);
        topo_order.push(node.id.clone());
    }

    // Validate output references.
    for out in &proposal.outputs {
        validate_short_id(&out.request_id, "output request_id")?;
        let Some(ns) = node_schemas.get(&out.node_id) else {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!(
                    "output '{}' references unknown node '{}'",
                    out.request_id, out.node_id
                ),
            });
        };
        if let Some(fid) = &out.field_id
            && !ns.fields.contains_key(fid)
        {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!(
                    "output '{}' references unknown field '{fid}' on node '{}'",
                    out.request_id, out.node_id
                ),
            });
        }
    }

    // Canonical hash excludes approval flags so consent stays decoupled from graph identity.
    let canonical = json!({
        "version": proposal.version,
        "dataset_id": scope.dataset_id,
        "revision": scope.revision,
        "snapshot_digest": scope.snapshot_digest,
        "proposal": proposal,
        "parameters": param_map,
        "semantic_policy": semantic_policy,
    });
    let canonical_bytes =
        serde_json::to_vec(&canonical).map_err(|_| AnalyticsError::InvalidPlan {
            reason: "failed to serialize canonical calculation graph".to_owned(),
        })?;
    let graph_hash = sha256_hex(&canonical_bytes);

    Ok(ValidatedGraph {
        proposal,
        scope,
        parameters: param_map,
        semantic_policy,
        limits,
        topo_order,
        node_schemas,
        estimated_row_visits,
        graph_hash,
    })
}

#[allow(clippy::too_many_arguments)]
fn validate_node(
    node: &GraphNode,
    sheet_map: &BTreeMap<&str, &DatasetSheetSchema>,
    scope: &GraphScope,
    params: &BTreeMap<String, BoundParameter>,
    prior: &BTreeMap<String, NodeSchema>,
    policy: SemanticPolicy,
    limits: &GraphLimits,
    total_expr_nodes: &mut usize,
) -> Result<NodeSchema, AnalyticsError> {
    match &node.op {
        GraphNodeOp::Source { sheet_id, columns } => {
            if !node.inputs.is_empty() {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("Source node '{}' must have no inputs", node.id),
                });
            }
            let Some(sheet) = sheet_map.get(sheet_id.as_str()) else {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "Source node '{}' references unauthorized sheet '{sheet_id}'",
                        node.id
                    ),
                });
            };
            if columns.is_empty() {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("Source node '{}' must select at least one column", node.id),
                });
            }
            let mut source_columns = BTreeMap::new();
            let mut fields = BTreeMap::new();
            let mut seen_cols = BTreeSet::new();
            for col_id in columns {
                if !seen_cols.insert(col_id.as_str()) {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: format!("duplicate column '{col_id}' in Source node '{}'", node.id),
                    });
                }
                let Some(col) = sheet.columns.iter().find(|c| c.id == *col_id) else {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: format!(
                            "Source node '{}' references unknown column '{sheet_id}.{col_id}'",
                            node.id
                        ),
                    });
                };
                enforce_formula_policy(sheet_id, col, scope)?;
                let ft = field_type_from_column(col);
                source_columns.insert((sheet_id.clone(), col_id.clone()), ft.clone());
                fields.insert(format!("{sheet_id}.{col_id}"), ft);
            }
            let estimated_rows = usize::try_from(sheet.row_count).unwrap_or(usize::MAX);
            Ok(NodeSchema {
                shape: DataShape::Rows,
                fields,
                source_columns,
                estimated_rows,
            })
        }
        GraphNodeOp::Filter { predicate } => {
            let inp = expect_single_input(node, prior)?;
            validate_predicate(
                predicate,
                inp,
                params,
                policy,
                limits,
                prior,
                &node.id,
                0,
                total_expr_nodes,
            )?;
            Ok(inp.clone())
        }
        GraphNodeOp::Join {
            join_type: _,
            relationship_id,
            missing_lookup: _,
        } => {
            if node.inputs.len() != 2 {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("Join node '{}' requires exactly 2 inputs", node.id),
                });
            }
            let Some(binding) = scope.confirmed_joins.get(relationship_id) else {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "Join node '{}' references unconfirmed or unknown relationship '{relationship_id}'",
                        node.id
                    ),
                });
            };
            if binding.left_keys.is_empty()
                || binding.left_keys.len() != binding.right_keys.len()
                || binding.left_keys.len() > 4
            {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("invalid join key count for relationship '{relationship_id}'"),
                });
            }
            let left = prior
                .get(&node.inputs[0])
                .ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: "missing left join input schema".to_owned(),
                })?;
            let right = prior
                .get(&node.inputs[1])
                .ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: "missing right join input schema".to_owned(),
                })?;
            if !matches!(left.shape, DataShape::Rows) || !matches!(right.shape, DataShape::Rows) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("Join node '{}' requires row-level inputs", node.id),
                });
            }
            // Verify every join key column is present and authorized in its respective input.
            for lk in &binding.left_keys {
                if !left
                    .source_columns
                    .contains_key(&(binding.left_sheet_id.clone(), lk.clone()))
                {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: format!(
                            "Join node '{}' left input missing key '{}.{}'",
                            node.id, binding.left_sheet_id, lk
                        ),
                    });
                }
            }
            for rk in &binding.right_keys {
                if !right
                    .source_columns
                    .contains_key(&(binding.right_sheet_id.clone(), rk.clone()))
                {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: format!(
                            "Join node '{}' right input missing key '{}.{}'",
                            node.id, binding.right_sheet_id, rk
                        ),
                    });
                }
            }
            // Bound worst-case joined rows (many-to-one enrichment produces at most left rows).
            let estimated_rows = left.estimated_rows;
            if estimated_rows > limits.max_joined_rows_per_stage {
                return Err(AnalyticsError::LimitExceeded {
                    reason: format!(
                        "Join node '{}' estimated rows ({estimated_rows}) exceed max_joined_rows_per_stage ({})",
                        node.id, limits.max_joined_rows_per_stage
                    ),
                });
            }
            let mut source_columns = left.source_columns.clone();
            let mut fields = left.fields.clone();
            for (k, v) in &right.source_columns {
                source_columns.insert(k.clone(), v.clone());
            }
            for (k, v) in &right.fields {
                if fields.contains_key(k) {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: format!(
                            "Join node '{}' field collision on '{k}' between left and right inputs",
                            node.id
                        ),
                    });
                }
                fields.insert(k.clone(), v.clone());
            }
            Ok(NodeSchema {
                shape: DataShape::Rows,
                fields,
                source_columns,
                estimated_rows,
            })
        }
        GraphNodeOp::Map { fields } => {
            let inp = expect_single_input(node, prior)?;
            if !matches!(inp.shape, DataShape::Rows) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("Map node '{}' requires row-level input", node.id),
                });
            }
            let mut out = inp.clone();
            validate_computed_fields(
                fields,
                &mut out,
                params,
                policy,
                limits,
                prior,
                &node.id,
                total_expr_nodes,
            )?;
            Ok(out)
        }
        GraphNodeOp::Group { keys, measures } => {
            let inp = expect_single_input(node, prior)?;
            if !matches!(inp.shape, DataShape::Rows) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("Group node '{}' requires row-level input", node.id),
                });
            }
            if keys.len() > limits.max_dimensions {
                return Err(AnalyticsError::LimitExceeded {
                    reason: format!(
                        "Group node '{}' exceeds max_dimensions ({} > {})",
                        node.id,
                        keys.len(),
                        limits.max_dimensions
                    ),
                });
            }
            if measures.is_empty() || measures.len() > limits.max_measures {
                return Err(AnalyticsError::LimitExceeded {
                    reason: format!(
                        "Group node '{}' measure count ({}) must be within 1..={}",
                        node.id,
                        measures.len(),
                        limits.max_measures
                    ),
                });
            }
            let mut out_fields = BTreeMap::new();
            let mut seen_keys = BTreeSet::new();
            for key in keys {
                if !seen_keys.insert(key.as_str()) {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: format!("duplicate group key '{key}' on node '{}'", node.id),
                    });
                }
                let Some(ft) = resolve_field_or_col(key, inp) else {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: format!("Group node '{}' references unknown key '{key}'", node.id),
                    });
                };
                out_fields.insert(key.clone(), ft);
            }
            for m in measures {
                validate_short_id(&m.field_id, "measure field_id")?;
                if out_fields.contains_key(&m.field_id) {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: format!(
                            "duplicate output field '{}' on Group node '{}'",
                            m.field_id, node.id
                        ),
                    });
                }
                if let Some(f) = &m.filter {
                    validate_predicate(
                        f,
                        inp,
                        params,
                        policy,
                        limits,
                        prior,
                        &node.id,
                        0,
                        total_expr_nodes,
                    )?;
                }
                let m_type = match m.op {
                    AggOp::CountRows => FieldType {
                        kind: FieldKind::Int,
                        unit: None,
                        scale: Some(0),
                        nullable: false,
                        precision: PrecisionStatus::Exact,
                    },
                    AggOp::Count | AggOp::CountDistinct => {
                        let Some(expr) = &m.expr else {
                            return Err(AnalyticsError::InvalidPlan {
                                reason: format!("measure '{}' requires an expression", m.field_id),
                            });
                        };
                        let _ = validate_expr(
                            expr,
                            inp,
                            params,
                            policy,
                            limits,
                            prior,
                            &node.id,
                            0,
                            total_expr_nodes,
                        )?;
                        FieldType {
                            kind: FieldKind::Int,
                            unit: None,
                            scale: Some(0),
                            nullable: false,
                            precision: PrecisionStatus::Exact,
                        }
                    }
                    AggOp::Sum | AggOp::Avg | AggOp::Min | AggOp::Max => {
                        let Some(expr) = &m.expr else {
                            return Err(AnalyticsError::InvalidPlan {
                                reason: format!("measure '{}' requires an expression", m.field_id),
                            });
                        };
                        let et = validate_expr(
                            expr,
                            inp,
                            params,
                            policy,
                            limits,
                            prior,
                            &node.id,
                            0,
                            total_expr_nodes,
                        )?;
                        if matches!(m.op, AggOp::Sum | AggOp::Avg)
                            && !matches!(
                                et.kind,
                                FieldKind::Int | FieldKind::Decimal | FieldKind::Ratio
                            )
                        {
                            return Err(AnalyticsError::InvalidPlan {
                                reason: format!(
                                    "measure '{}' requires numeric input for {:?}",
                                    m.field_id, m.op
                                ),
                            });
                        }
                        FieldType {
                            kind: if m.op == AggOp::Avg {
                                FieldKind::Ratio
                            } else {
                                et.kind
                            },
                            unit: et.unit,
                            scale: if m.op == AggOp::Avg { None } else { et.scale },
                            nullable: true,
                            precision: et.precision,
                        }
                    }
                };
                out_fields.insert(m.field_id.clone(), m_type);
            }
            let estimated_rows = inp.estimated_rows.min(limits.max_groups);
            Ok(NodeSchema {
                shape: DataShape::Groups { keys: keys.clone() },
                fields: out_fields,
                source_columns: BTreeMap::new(),
                estimated_rows,
            })
        }
        GraphNodeOp::Derive { fields } => {
            let inp = expect_single_input(node, prior)?;
            let mut out = inp.clone();
            validate_computed_fields(
                fields,
                &mut out,
                params,
                policy,
                limits,
                prior,
                &node.id,
                total_expr_nodes,
            )?;
            Ok(out)
        }
        GraphNodeOp::Share {
            field_id,
            out_field_id,
            partition_keys,
        } => {
            let inp = expect_single_input(node, prior)?;
            validate_short_id(out_field_id, "share out_field_id")?;
            let Some(ft) = inp.fields.get(field_id) else {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "Share node '{}' references unknown field '{field_id}'",
                        node.id
                    ),
                });
            };
            if !is_numeric(ft.kind) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "Share node '{}' requires numeric field '{field_id}'",
                        node.id
                    ),
                });
            }
            for pk in partition_keys {
                if !inp.fields.contains_key(pk) {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: format!(
                            "Share node '{}' references unknown partition key '{pk}'",
                            node.id
                        ),
                    });
                }
            }
            let mut out = inp.clone();
            out.fields.insert(
                out_field_id.clone(),
                FieldType {
                    kind: FieldKind::Ratio,
                    unit: Some("share".to_owned()),
                    scale: None,
                    nullable: true,
                    precision: ft.precision,
                },
            );
            Ok(out)
        }
        GraphNodeOp::Rank {
            by_field_id,
            direction: _,
            mode: _,
            out_field_id,
        } => {
            let inp = expect_single_input(node, prior)?;
            validate_short_id(out_field_id, "rank out_field_id")?;
            if !inp.fields.contains_key(by_field_id) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "Rank node '{}' references unknown field '{by_field_id}'",
                        node.id
                    ),
                });
            }
            let mut out = inp.clone();
            out.fields.insert(
                out_field_id.clone(),
                FieldType {
                    kind: FieldKind::Int,
                    unit: None,
                    scale: Some(0),
                    nullable: true,
                    precision: PrecisionStatus::Exact,
                },
            );
            Ok(out)
        }
        GraphNodeOp::TopN {
            by_field_id,
            direction: _,
            limit,
        } => {
            let inp = expect_single_input(node, prior)?;
            if *limit == 0 || *limit > limits.max_visible_rows {
                return Err(AnalyticsError::LimitExceeded {
                    reason: format!(
                        "TopN node '{}' limit ({limit}) must be within 1..={}",
                        node.id, limits.max_visible_rows
                    ),
                });
            }
            if !inp.fields.contains_key(by_field_id) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "TopN node '{}' references unknown field '{by_field_id}'",
                        node.id
                    ),
                });
            }
            let mut out = inp.clone();
            out.estimated_rows = out.estimated_rows.min(*limit);
            Ok(out)
        }
        GraphNodeOp::ArgMax {
            by_field_id,
            key_fields,
        }
        | GraphNodeOp::ArgMin {
            by_field_id,
            key_fields,
        } => {
            let inp = expect_single_input(node, prior)?;
            if !inp.fields.contains_key(by_field_id) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "ArgMax/ArgMin node '{}' references unknown field '{by_field_id}'",
                        node.id
                    ),
                });
            }
            if key_fields.is_empty() {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "ArgMax/ArgMin node '{}' requires at least one key field",
                        node.id
                    ),
                });
            }
            for kf in key_fields {
                if !inp.fields.contains_key(kf) {
                    return Err(AnalyticsError::InvalidPlan {
                        reason: format!(
                            "ArgMax/ArgMin node '{}' references unknown key '{kf}'",
                            node.id
                        ),
                    });
                }
            }
            let mut out = inp.clone();
            out.shape = DataShape::Selected {
                keys: key_fields.clone(),
            };
            Ok(out)
        }
        GraphNodeOp::Compare {
            compare_op: _,
            out_field_id,
        } => {
            if node.inputs.len() != 2 {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("Compare node '{}' requires exactly 2 inputs", node.id),
                });
            }
            validate_short_id(out_field_id, "compare out_field_id")?;
            let left = prior
                .get(&node.inputs[0])
                .ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: "missing left compare input".to_owned(),
                })?;
            let right = prior
                .get(&node.inputs[1])
                .ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: "missing right compare input".to_owned(),
                })?;
            if !matches!(left.shape, DataShape::Selected { .. })
                || !matches!(right.shape, DataShape::Selected { .. })
            {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("Compare node '{}' requires two Selected inputs", node.id),
                });
            }
            let mut fields = BTreeMap::new();
            fields.insert(
                out_field_id.clone(),
                FieldType {
                    kind: FieldKind::Bool,
                    unit: None,
                    scale: None,
                    nullable: false,
                    precision: PrecisionStatus::Exact,
                },
            );
            for (k, kind) in [
                ("left_keys", FieldKind::Text),
                ("right_keys", FieldKind::Text),
                ("overlap_count", FieldKind::Int),
                ("tie_detected", FieldKind::Bool),
            ] {
                fields.insert(
                    k.to_owned(),
                    FieldType {
                        kind,
                        unit: None,
                        scale: None,
                        nullable: false,
                        precision: PrecisionStatus::Exact,
                    },
                );
            }
            Ok(NodeSchema {
                shape: DataShape::Truth,
                fields,
                source_columns: BTreeMap::new(),
                estimated_rows: 1,
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_computed_fields(
    defs: &[ComputedFieldDef],
    schema: &mut NodeSchema,
    params: &BTreeMap<String, BoundParameter>,
    policy: SemanticPolicy,
    limits: &GraphLimits,
    prior: &BTreeMap<String, NodeSchema>,
    current_node_id: &str,
    total_expr_nodes: &mut usize,
) -> Result<(), AnalyticsError> {
    if defs.is_empty() {
        return Err(AnalyticsError::InvalidPlan {
            reason: "computed field list cannot be empty".to_owned(),
        });
    }
    for def in defs {
        validate_short_id(&def.field_id, "field_id")?;
        if schema.fields.contains_key(&def.field_id) {
            return Err(AnalyticsError::InvalidPlan {
                reason: format!("duplicate field_id '{}'", def.field_id),
            });
        }
        let ft = validate_expr(
            &def.expr,
            schema,
            params,
            policy,
            limits,
            prior,
            current_node_id,
            0,
            total_expr_nodes,
        )?;
        schema.fields.insert(def.field_id.clone(), ft);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_expr(
    expr: &Expr,
    input: &NodeSchema,
    params: &BTreeMap<String, BoundParameter>,
    policy: SemanticPolicy,
    limits: &GraphLimits,
    prior: &BTreeMap<String, NodeSchema>,
    current_node_id: &str,
    depth: usize,
    total_nodes: &mut usize,
) -> Result<FieldType, AnalyticsError> {
    if depth > limits.max_expr_depth {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "expression exceeds max_expr_depth ({})",
                limits.max_expr_depth
            ),
        });
    }
    *total_nodes = total_nodes.saturating_add(1);
    if *total_nodes > limits.max_expr_nodes {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!("graph exceeds max_expr_nodes ({})", limits.max_expr_nodes),
        });
    }

    match expr {
        Expr::Column {
            sheet_id,
            column_id,
        } => input
            .source_columns
            .get(&(sheet_id.clone(), column_id.clone()))
            .cloned()
            .ok_or_else(|| AnalyticsError::InvalidPlan {
                reason: format!(
                    "expression references unavailable column '{sheet_id}.{column_id}'"
                ),
            }),
        Expr::Field { field_ref } => {
            if field_ref.node_id != current_node_id && !prior.contains_key(&field_ref.node_id) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "expression references unknown or non-prior node '{}'",
                        field_ref.node_id
                    ),
                });
            }
            input
                .fields
                .get(&field_ref.field_id)
                .cloned()
                .ok_or_else(|| AnalyticsError::InvalidPlan {
                    reason: format!(
                        "expression references unknown field '{}.{}'",
                        field_ref.node_id, field_ref.field_id
                    ),
                })
        }
        Expr::Param { id } => {
            let Some(p) = params.get(id) else {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("expression references unknown parameter '{id}'"),
                });
            };
            Ok(field_type_from_param(&p.value))
        }
        Expr::Binary { op, left, right } => {
            let lt = validate_expr(
                left,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            let rt = validate_expr(
                right,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            if !is_numeric(lt.kind) || !is_numeric(rt.kind) {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("arithmetic operator {op:?} requires numeric operands"),
                });
            }
            if policy.currency_strict
                && matches!(op, BinaryOp::Add | BinaryOp::Sub)
                && let (Some(lu), Some(ru)) = (&lt.unit, &rt.unit)
                && lu != ru
            {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!("incompatible units for {op:?}: '{lu}' vs '{ru}'"),
                });
            }
            let precision = combine_precision(lt.precision, rt.precision);
            let (kind, unit) = match op {
                BinaryOp::Add | BinaryOp::Sub => (
                    if lt.kind == FieldKind::Ratio || rt.kind == FieldKind::Ratio {
                        FieldKind::Ratio
                    } else if lt.kind == FieldKind::Decimal || rt.kind == FieldKind::Decimal {
                        FieldKind::Decimal
                    } else {
                        FieldKind::Int
                    },
                    lt.unit.or(rt.unit),
                ),
                BinaryOp::Mul => {
                    // Preserve unit only when one operand is dimensionless (e.g. units × INR = INR).
                    let out_unit = match (lt.unit, rt.unit) {
                        (Some(u), None) | (None, Some(u)) => Some(u),
                        (Some(_), Some(_)) | (None, None) => None,
                    };
                    (
                        if lt.kind == FieldKind::Ratio || rt.kind == FieldKind::Ratio {
                            FieldKind::Ratio
                        } else if lt.kind == FieldKind::Decimal || rt.kind == FieldKind::Decimal {
                            FieldKind::Decimal
                        } else {
                            FieldKind::Int
                        },
                        out_unit,
                    )
                }
                BinaryOp::Div => (FieldKind::Ratio, None),
            };
            Ok(FieldType {
                kind,
                unit,
                scale: None,
                nullable: lt.nullable || rt.nullable || *op == BinaryOp::Div,
                precision,
            })
        }
        Expr::If {
            condition,
            then_expr,
            else_expr,
        } => {
            validate_predicate(
                condition,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            let tt = validate_expr(
                then_expr,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            let et = validate_expr(
                else_expr,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            Ok(FieldType {
                kind: if tt.kind == et.kind {
                    tt.kind
                } else if is_numeric(tt.kind) && is_numeric(et.kind) {
                    FieldKind::Ratio
                } else {
                    FieldKind::Unknown
                },
                unit: if tt.unit == et.unit { tt.unit } else { None },
                scale: None,
                nullable: tt.nullable || et.nullable,
                precision: combine_precision(tt.precision, et.precision),
            })
        }
        Expr::Coalesce { primary, fallback } => {
            let pt = validate_expr(
                primary,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            let ft = validate_expr(
                fallback,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            Ok(FieldType {
                kind: if pt.kind == ft.kind {
                    pt.kind
                } else if is_numeric(pt.kind) && is_numeric(ft.kind) {
                    FieldKind::Ratio
                } else {
                    FieldKind::Unknown
                },
                unit: pt.unit.or(ft.unit),
                scale: None,
                nullable: ft.nullable,
                precision: combine_precision(pt.precision, ft.precision),
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_predicate(
    pred: &Predicate,
    input: &NodeSchema,
    params: &BTreeMap<String, BoundParameter>,
    policy: SemanticPolicy,
    limits: &GraphLimits,
    prior: &BTreeMap<String, NodeSchema>,
    current_node_id: &str,
    depth: usize,
    total_nodes: &mut usize,
) -> Result<(), AnalyticsError> {
    if depth > limits.max_expr_depth {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!(
                "predicate exceeds max_expr_depth ({})",
                limits.max_expr_depth
            ),
        });
    }
    *total_nodes = total_nodes.saturating_add(1);
    if *total_nodes > limits.max_expr_nodes {
        return Err(AnalyticsError::LimitExceeded {
            reason: format!("graph exceeds max_expr_nodes ({})", limits.max_expr_nodes),
        });
    }
    match pred {
        Predicate::Compare { op, left, right } => {
            let lt = validate_expr(
                left,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            let rt = validate_expr(
                right,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            if matches!(
                op,
                CompareOp::Lt | CompareOp::Le | CompareOp::Gt | CompareOp::Ge
            ) && lt.kind != rt.kind
                && !(is_numeric(lt.kind) && is_numeric(rt.kind))
            {
                return Err(AnalyticsError::InvalidPlan {
                    reason: format!(
                        "ordering comparison incompatible between {:?} and {:?}",
                        lt.kind, rt.kind
                    ),
                });
            }
            Ok(())
        }
        Predicate::IsNull { expr } | Predicate::IsNotNull { expr } => {
            let _ = validate_expr(
                expr,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            Ok(())
        }
        Predicate::In { expr, param_id } => {
            let _ = validate_expr(
                expr,
                input,
                params,
                policy,
                limits,
                prior,
                current_node_id,
                depth + 1,
                total_nodes,
            )?;
            match params.get(param_id).map(|p| &p.value) {
                Some(ParamValue::StringList(_)) => Ok(()),
                Some(_) => Err(AnalyticsError::InvalidPlan {
                    reason: format!("IN parameter '{param_id}' must be a string_list"),
                }),
                None => Err(AnalyticsError::InvalidPlan {
                    reason: format!("IN references unknown parameter '{param_id}'"),
                }),
            }
        }
        Predicate::And { items } | Predicate::Or { items } => {
            if items.is_empty() {
                return Err(AnalyticsError::InvalidPlan {
                    reason: "boolean predicate list cannot be empty".to_owned(),
                });
            }
            for item in items {
                validate_predicate(
                    item,
                    input,
                    params,
                    policy,
                    limits,
                    prior,
                    current_node_id,
                    depth + 1,
                    total_nodes,
                )?;
            }
            Ok(())
        }
        Predicate::Not { item } => validate_predicate(
            item,
            input,
            params,
            policy,
            limits,
            prior,
            current_node_id,
            depth + 1,
            total_nodes,
        ),
    }
}

fn expect_single_input<'a>(
    node: &GraphNode,
    prior: &'a BTreeMap<String, NodeSchema>,
) -> Result<&'a NodeSchema, AnalyticsError> {
    if node.inputs.len() != 1 {
        return Err(AnalyticsError::InvalidPlan {
            reason: format!("node '{}' requires exactly 1 input", node.id),
        });
    }
    prior
        .get(&node.inputs[0])
        .ok_or_else(|| AnalyticsError::InvalidPlan {
            reason: format!("node '{}' missing prior input schema", node.id),
        })
}

fn enforce_formula_policy(
    sheet_id: &str,
    col: &DatasetColumnSchema,
    scope: &GraphScope,
) -> Result<(), AnalyticsError> {
    match col.formula_status {
        FormulaColumnStatus::Blocked => Err(AnalyticsError::UnsupportedFormula {
            reason: format!(
                "column '{sheet_id}.{}' is blocked by formula safety policy",
                col.id
            ),
        }),
        FormulaColumnStatus::RequiresCacheConsent => {
            if scope
                .formula_approved_cols
                .contains(&(sheet_id.to_owned(), col.id.clone()))
            {
                Ok(())
            } else {
                Err(AnalyticsError::UnsupportedFormula {
                    reason: format!(
                        "column '{sheet_id}.{}' requires explicit approval for cached formula values",
                        col.id
                    ),
                })
            }
        }
        FormulaColumnStatus::None | FormulaColumnStatus::Verified => Ok(()),
    }
}

fn field_type_from_column(col: &DatasetColumnSchema) -> FieldType {
    let kind = match col.col_type {
        ColumnType::Integer | ColumnType::IntegerMinorUnits => FieldKind::Int,
        ColumnType::Decimal => FieldKind::Decimal,
        ColumnType::Boolean => FieldKind::Bool,
        ColumnType::Date => FieldKind::Date,
        ColumnType::String => FieldKind::Text,
    };
    FieldType {
        kind,
        unit: col.currency.clone().or_else(|| col.unit.clone()),
        scale: col.exact_scale,
        nullable: col.nullable,
        precision: col.precision,
    }
}

fn field_type_from_param(value: &ParamValue) -> FieldType {
    let kind = match value {
        ParamValue::String(_) | ParamValue::StringList(_) => FieldKind::Text,
        ParamValue::Int(_) => FieldKind::Int,
        ParamValue::Decimal(_) => FieldKind::Decimal,
        ParamValue::Date(_) => FieldKind::Date,
        ParamValue::Bool(_) => FieldKind::Bool,
    };
    FieldType {
        kind,
        unit: None,
        scale: None,
        nullable: false,
        precision: PrecisionStatus::Exact,
    }
}

fn validate_param_value(param: &BoundParameter) -> Result<(), AnalyticsError> {
    match &param.value {
        ParamValue::Decimal(s) => {
            ExactDecimal::parse(s).map_err(|_| AnalyticsError::InvalidPlan {
                reason: format!("invalid decimal parameter '{}'", param.id),
            })?;
            Ok(())
        }
        ParamValue::Date(s) => {
            parse_iso_date_days(s).ok_or_else(|| AnalyticsError::InvalidPlan {
                reason: format!("invalid ISO date parameter '{}'", param.id),
            })?;
            Ok(())
        }
        _ => Ok(()),
    }
}

fn resolve_field_or_col(key: &str, schema: &NodeSchema) -> Option<FieldType> {
    if let Some(ft) = schema.fields.get(key) {
        return Some(ft.clone());
    }
    if let Some((sid, cid)) = key.split_once('.') {
        return schema
            .source_columns
            .get(&(sid.to_owned(), cid.to_owned()))
            .cloned();
    }
    None
}

fn validate_short_id(id: &str, label: &str) -> Result<(), AnalyticsError> {
    let bytes = id.as_bytes();
    let ok = !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0].is_ascii_alphabetic()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_');
    if ok {
        Ok(())
    } else {
        Err(AnalyticsError::InvalidPlan {
            reason: format!("invalid {label} '{id}': must be 1-32 ASCII identifier chars"),
        })
    }
}

const fn is_numeric(kind: FieldKind) -> bool {
    matches!(kind, FieldKind::Int | FieldKind::Decimal | FieldKind::Ratio)
}

const fn combine_precision(a: PrecisionStatus, b: PrecisionStatus) -> PrecisionStatus {
    match (a, b) {
        (PrecisionStatus::LegacyFloat, _) | (_, PrecisionStatus::LegacyFloat) => {
            PrecisionStatus::LegacyFloat
        }
        (PrecisionStatus::Approximate, _) | (_, PrecisionStatus::Approximate) => {
            PrecisionStatus::Approximate
        }
        (PrecisionStatus::Exact, PrecisionStatus::Exact) => PrecisionStatus::Exact,
    }
}
