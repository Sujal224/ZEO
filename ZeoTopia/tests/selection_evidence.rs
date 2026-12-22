use std::collections::{BTreeMap, BTreeSet};

use tokio_util::sync::CancellationToken;
use zeo_engine::analytics::calculation::{
    AggOp, BinaryOp, BoundParameter, CompareOp, ComputedFieldDef, ConfirmedJoinBinding, Expr,
    FieldRef, GRAPH_VERSION, GraphJoinType, GraphNode, GraphNodeOp, GraphOutputSpec, GraphScope,
    MeasureDef, MissingLookupPolicy, ParamValue, Predicate, ProposalV1, RankMode, SemanticPolicy,
    SetCompareOp, SortDir, execute_graph, validate_graph,
};
use zeo_engine::analytics::importer::import_workbook_csv;
use zeo_engine::analytics::result::{build_graph_evidence, verify_all_bindings_resolve};
use zeo_engine::analytics::workbook::build_workbook_snapshot_sqlite;
use zeo_engine::analytics::{
    AnalyticsLimits, ExactRational, ExactValue, GraphLimits, UndefinedReason,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const CASE_A_ORDERS_CSV: &str = "\
order_id,sku,units,net_inr,status
A1,p1,3,300,Delivered
A2,p2,2,120,Delivered
A3,p3,2,200,Delivered
A4,p4,2,150,Delivered
A5,p4,1,999,Cancelled
";

const PRODUCTS_CSV: &str = "\
sku,category,unit_cost_inr
p1,Alpha,40
p2,Alpha,30
p3,Beta,20
p4,Gamma,50
";

async fn build_fixture(orders_csv: &str, products_csv: &str) -> TestResult<(Vec<u8>, GraphScope)> {
    let orders_wb = import_workbook_csv(orders_csv.as_bytes(), &AnalyticsLimits::default())?;
    let mut products_wb =
        import_workbook_csv(products_csv.as_bytes(), &AnalyticsLimits::default())?;
    let mut orders = orders_wb.sheets[0].clone();
    let mut products = products_wb.sheets.remove(0);
    orders.schema.sheet_id = "s1".to_owned();
    products.schema.sheet_id = "s2".to_owned();

    let sealed = build_workbook_snapshot_sqlite(&[orders.clone(), products.clone()]).await?;
    let mut confirmed_joins = BTreeMap::new();
    confirmed_joins.insert(
        "rel_sku".to_owned(),
        ConfirmedJoinBinding {
            left_sheet_id: "s1".to_owned(),
            right_sheet_id: "s2".to_owned(),
            left_keys: vec!["c2".to_owned()],
            right_keys: vec!["c1".to_owned()],
        },
    );
    let scope = GraphScope {
        dataset_id: "ds_phase4".to_owned(),
        revision: 1,
        snapshot_digest: sealed.sha256_hex,
        sheets: vec![orders.schema, products.schema],
        confirmed_joins,
        formula_approved_cols: BTreeSet::new(),
    };
    Ok((sealed.sqlite_bytes, scope))
}

fn case_a_full_proposal(rank_mode: RankMode, top_limit: usize) -> ProposalV1 {
    ProposalV1 {
        version: GRAPH_VERSION,
        nodes: vec![
            GraphNode {
                id: "src_orders".to_owned(),
                inputs: vec![],
                op: GraphNodeOp::Source {
                    sheet_id: "s1".to_owned(),
                    columns: vec![
                        "c1".to_owned(),
                        "c2".to_owned(),
                        "c3".to_owned(),
                        "c4".to_owned(),
                        "c5".to_owned(),
                    ],
                },
            },
            GraphNode {
                id: "src_products".to_owned(),
                inputs: vec![],
                op: GraphNodeOp::Source {
                    sheet_id: "s2".to_owned(),
                    columns: vec!["c1".to_owned(), "c2".to_owned(), "c3".to_owned()],
                },
            },
            GraphNode {
                id: "flt".to_owned(),
                inputs: vec!["src_orders".to_owned()],
                op: GraphNodeOp::Filter {
                    predicate: Predicate::Compare {
                        op: CompareOp::Eq,
                        left: Box::new(Expr::Column {
                            sheet_id: "s1".to_owned(),
                            column_id: "c5".to_owned(),
                        }),
                        right: Box::new(Expr::Param {
                            id: "p_status".to_owned(),
                        }),
                    },
                },
            },
            GraphNode {
                id: "jn".to_owned(),
                inputs: vec!["flt".to_owned(), "src_products".to_owned()],
                op: GraphNodeOp::Join {
                    join_type: GraphJoinType::Left,
                    relationship_id: "rel_sku".to_owned(),
                    missing_lookup: MissingLookupPolicy::RequireCompleteLookup,
                },
            },
            GraphNode {
                id: "mp".to_owned(),
                inputs: vec!["jn".to_owned()],
                op: GraphNodeOp::Map {
                    fields: vec![ComputedFieldDef {
                        field_id: "row_cost".to_owned(),
                        expr: Expr::Binary {
                            op: BinaryOp::Mul,
                            left: Box::new(Expr::Column {
                                sheet_id: "s1".to_owned(),
                                column_id: "c3".to_owned(),
                            }),
                            right: Box::new(Expr::Column {
                                sheet_id: "s2".to_owned(),
                                column_id: "c3".to_owned(),
                            }),
                        },
                    }],
                },
            },
            GraphNode {
                id: "grp".to_owned(),
                inputs: vec!["mp".to_owned()],
                op: GraphNodeOp::Group {
                    keys: vec!["s2.c2".to_owned()],
                    measures: vec![
                        MeasureDef {
                            field_id: "revenue".to_owned(),
                            op: AggOp::Sum,
                            expr: Some(Expr::Column {
                                sheet_id: "s1".to_owned(),
                                column_id: "c4".to_owned(),
                            }),
                            filter: None,
                        },
                        MeasureDef {
                            field_id: "cost".to_owned(),
                            op: AggOp::Sum,
                            expr: Some(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "mp".to_owned(),
                                    field_id: "row_cost".to_owned(),
                                },
                            }),
                            filter: None,
                        },
                    ],
                },
            },
            GraphNode {
                id: "drv_p".to_owned(),
                inputs: vec!["grp".to_owned()],
                op: GraphNodeOp::Derive {
                    fields: vec![ComputedFieldDef {
                        field_id: "profit".to_owned(),
                        expr: Expr::Binary {
                            op: BinaryOp::Sub,
                            left: Box::new(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "grp".to_owned(),
                                    field_id: "revenue".to_owned(),
                                },
                            }),
                            right: Box::new(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "grp".to_owned(),
                                    field_id: "cost".to_owned(),
                                },
                            }),
                        },
                    }],
                },
            },
            GraphNode {
                id: "drv_m".to_owned(),
                inputs: vec!["drv_p".to_owned()],
                op: GraphNodeOp::Derive {
                    fields: vec![ComputedFieldDef {
                        field_id: "margin".to_owned(),
                        expr: Expr::Binary {
                            op: BinaryOp::Div,
                            left: Box::new(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "drv_p".to_owned(),
                                    field_id: "profit".to_owned(),
                                },
                            }),
                            right: Box::new(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "grp".to_owned(),
                                    field_id: "revenue".to_owned(),
                                },
                            }),
                        },
                    }],
                },
            },
            GraphNode {
                id: "rk".to_owned(),
                inputs: vec!["drv_m".to_owned()],
                op: GraphNodeOp::Rank {
                    by_field_id: "profit".to_owned(),
                    direction: SortDir::Desc,
                    mode: rank_mode,
                    out_field_id: "profit_rank".to_owned(),
                },
            },
            GraphNode {
                id: "sh".to_owned(),
                inputs: vec!["rk".to_owned()],
                op: GraphNodeOp::Share {
                    field_id: "profit".to_owned(),
                    out_field_id: "profit_share".to_owned(),
                    partition_keys: vec![],
                },
            },
            GraphNode {
                id: "top".to_owned(),
                inputs: vec!["sh".to_owned()],
                op: GraphNodeOp::TopN {
                    by_field_id: "profit".to_owned(),
                    direction: SortDir::Desc,
                    limit: top_limit,
                },
            },
            GraphNode {
                id: "max_p".to_owned(),
                inputs: vec!["drv_m".to_owned()],
                op: GraphNodeOp::ArgMax {
                    by_field_id: "profit".to_owned(),
                    key_fields: vec!["s2.c2".to_owned()],
                },
            },
            GraphNode {
                id: "max_m".to_owned(),
                inputs: vec!["drv_m".to_owned()],
                op: GraphNodeOp::ArgMax {
                    by_field_id: "margin".to_owned(),
                    key_fields: vec!["s2.c2".to_owned()],
                },
            },
            GraphNode {
                id: "cmp".to_owned(),
                inputs: vec!["max_p".to_owned(), "max_m".to_owned()],
                op: GraphNodeOp::Compare {
                    compare_op: SetCompareOp::SetEqual,
                    out_field_id: "same_leader".to_owned(),
                },
            },
        ],
        outputs: vec![
            GraphOutputSpec {
                request_id: "out_table".to_owned(),
                node_id: "sh".to_owned(),
                field_id: None,
                view: "table".to_owned(),
            },
            GraphOutputSpec {
                request_id: "out_top".to_owned(),
                node_id: "top".to_owned(),
                field_id: None,
                view: "table".to_owned(),
            },
            GraphOutputSpec {
                request_id: "out_cmp".to_owned(),
                node_id: "cmp".to_owned(),
                field_id: Some("same_leader".to_owned()),
                view: "assertion".to_owned(),
            },
        ],
        omissions: vec![],
    }
}

fn delivered_param() -> Vec<BoundParameter> {
    vec![BoundParameter {
        id: "p_status".to_owned(),
        value: ParamValue::String("Delivered".to_owned()),
        source_span: Some((14, 23)),
    }]
}

#[tokio::test]
async fn phase_4_case_a_full_denominator_leaders_and_evidence_bindings() -> TestResult {
    let (bytes, scope) = build_fixture(CASE_A_ORDERS_CSV, PRODUCTS_CSV).await?;
    let graph = validate_graph(
        case_a_full_proposal(RankMode::Competition, 1),
        scope,
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    let exec = execute_graph(&bytes, &graph, CancellationToken::new()).await?;

    // Full share table sums exactly to 1/1.
    let share_tbl = exec.tables.get("sh").ok_or("missing sh")?;
    assert_eq!(share_tbl.rows.len(), 3);
    let mut sum_shares = ExactRational::ZERO;
    for r in &share_tbl.rows {
        let Some(ExactValue::Ratio(sr)) = r.fields.get("profit_share") else {
            return Err("expected rational share".into());
        };
        sum_shares = sum_shares.checked_add(*sr)?;
        match r.fields.get("s2.c2") {
            Some(ExactValue::Text(c)) if c == "Alpha" => {
                assert_eq!(r.fields.get("profit_rank"), Some(&ExactValue::Int(1)));
                assert_eq!(*sr, ExactRational::new(8, 15)?);
            }
            Some(ExactValue::Text(c)) if c == "Beta" => {
                assert_eq!(r.fields.get("profit_rank"), Some(&ExactValue::Int(2)));
                assert_eq!(*sr, ExactRational::new(16, 45)?);
            }
            Some(ExactValue::Text(c)) if c == "Gamma" => {
                assert_eq!(r.fields.get("profit_rank"), Some(&ExactValue::Int(3)));
                assert_eq!(*sr, ExactRational::new(1, 9)?);
            }
            other => return Err(format!("unexpected category {other:?}").into()),
        }
    }
    assert_eq!(sum_shares, ExactRational::ONE);

    // TopN(1) preserves full denominator 450 (Alpha share stays 8/15, NOT 1/1!).
    let top_tbl = exec.tables.get("top").ok_or("missing top")?;
    assert_eq!(top_tbl.rows.len(), 1);
    assert_eq!(
        top_tbl.rows[0].fields.get("profit_share"),
        Some(&ExactValue::Ratio(ExactRational::new(8, 15)?))
    );
    let meta = top_tbl.selection_meta.as_ref().ok_or("missing top meta")?;
    assert_eq!(
        (meta.total_rows, meta.displayed_rows, meta.cutoff_tied),
        (3, 1, false)
    );

    // Different leaders: Alpha (profit) != Beta (margin).
    let cmp_tbl = exec.tables.get("cmp").ok_or("missing cmp")?;
    let cmp_row = &cmp_tbl.rows[0];
    assert_eq!(
        cmp_row.fields.get("same_leader"),
        Some(&ExactValue::Bool(false))
    );
    assert_eq!(
        cmp_row.fields.get("left_keys"),
        Some(&ExactValue::Text("Alpha".to_owned()))
    );
    assert_eq!(
        cmp_row.fields.get("right_keys"),
        Some(&ExactValue::Text("Beta".to_owned()))
    );
    assert_eq!(
        cmp_row.fields.get("overlap_count"),
        Some(&ExactValue::Int(0))
    );
    assert_eq!(
        cmp_row.fields.get("tie_detected"),
        Some(&ExactValue::Bool(false))
    );

    // Every rendered output cell binds back to an exact value & source coordinates.
    let evidence = build_graph_evidence(&graph, &exec);
    assert!(verify_all_bindings_resolve(&evidence));
    assert_eq!(evidence.sections.len(), 3);
    assert!(!evidence.bindings.is_empty());
    Ok(())
}

#[tokio::test]
async fn phase_4_exact_ties_dense_rank_and_zero_denominator_share() -> TestResult {
    // Two categories tied at profit = 100 (Alpha and Beta), Gamma at profit = 50.
    let tied_orders = "\
order_id,sku,units,net_inr,status
T1,p1,1,140,Delivered
T2,p3,1,120,Delivered
T3,p4,1,100,Delivered
";
    let (bytes, scope) = build_fixture(tied_orders, PRODUCTS_CSV).await?;

    // Competition ranking: 1, 1, 3 + cutoff_tied on TopN(1).
    let comp_g = validate_graph(
        case_a_full_proposal(RankMode::Competition, 1),
        scope.clone(),
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    let comp_e = execute_graph(&bytes, &comp_g, CancellationToken::new()).await?;
    let comp_rk = comp_e.tables.get("rk").ok_or("missing rk")?;
    let mut ranks: Vec<(&str, i64)> = comp_rk
        .rows
        .iter()
        .filter_map(
            |r| match (r.fields.get("s2.c2"), r.fields.get("profit_rank")) {
                (Some(ExactValue::Text(c)), Some(ExactValue::Int(k))) => Some((c.as_str(), *k)),
                _ => None,
            },
        )
        .collect();
    ranks.sort_by_key(|v| v.0);
    assert_eq!(ranks, vec![("Alpha", 1), ("Beta", 1), ("Gamma", 3)]);

    let top_meta = comp_e
        .tables
        .get("top")
        .and_then(|t| t.selection_meta.as_ref())
        .ok_or("missing top meta")?;
    assert!(top_meta.cutoff_tied);
    assert!(top_meta.tie_detected);

    // ArgMax retains BOTH tied profit winners.
    let max_p = comp_e.tables.get("max_p").ok_or("missing max_p")?;
    assert_eq!(max_p.rows.len(), 2);

    // Dense ranking: 1, 1, 2.
    let dense_g = validate_graph(
        case_a_full_proposal(RankMode::Dense, 1),
        scope,
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    let dense_e = execute_graph(&bytes, &dense_g, CancellationToken::new()).await?;
    let dense_rk = dense_e.tables.get("rk").ok_or("missing rk")?;
    let mut d_ranks: Vec<(&str, i64)> = dense_rk
        .rows
        .iter()
        .filter_map(
            |r| match (r.fields.get("s2.c2"), r.fields.get("profit_rank")) {
                (Some(ExactValue::Text(c)), Some(ExactValue::Int(k))) => Some((c.as_str(), *k)),
                _ => None,
            },
        )
        .collect();
    d_ranks.sort_by_key(|v| v.0);
    assert_eq!(d_ranks, vec![("Alpha", 1), ("Beta", 1), ("Gamma", 2)]);

    // Zero total profit yields explicit Undefined(ZeroDenominator) in share + evidence.
    let zero_orders = "order_id,sku,units,net_inr,status\nZ1,p1,1,40,Delivered\n";
    let (z_bytes, z_scope) = build_fixture(zero_orders, PRODUCTS_CSV).await?;
    let z_g = validate_graph(
        case_a_full_proposal(RankMode::Competition, 1),
        z_scope,
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    let z_e = execute_graph(&z_bytes, &z_g, CancellationToken::new()).await?;
    let z_sh = z_e.tables.get("sh").ok_or("missing z sh")?;
    assert_eq!(
        z_sh.rows[0].fields.get("profit_share"),
        Some(&ExactValue::Undefined(UndefinedReason::ZeroDenominator))
    );
    let z_ev = build_graph_evidence(&z_g, &z_e);
    assert!(verify_all_bindings_resolve(&z_ev));
    assert!(z_ev.bindings.values().any(|c| {
        c.key.field_id == "profit_share"
            && c.display == "—"
            && c.undefined_reason == Some(UndefinedReason::ZeroDenominator)
    }));
    Ok(())
}

#[tokio::test]
async fn phase_4_unrounded_near_tie_does_not_falsely_tie() -> TestResult {
    // Alpha: profit 1, rev 3 -> margin 1/3 (33.3333...%)
    // Beta:  profit 3333, rev 10000 -> margin 3333/10000 (33.33%)
    // Both round to "33.33%", yet exact ArgMax MUST choose Alpha uniquely!
    let orders = "\
order_id,sku,units,net_inr,status
N1,p1,1,3,Delivered
N2,p3,1,10000,Delivered
";
    let products = "\
sku,category,unit_cost_inr
p1,Alpha,2
p3,Beta,6667
";
    let (bytes, scope) = build_fixture(orders, products).await?;
    let g = validate_graph(
        case_a_full_proposal(RankMode::Competition, 2),
        scope,
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    let e = execute_graph(&bytes, &g, CancellationToken::new()).await?;
    let max_m = e.tables.get("max_m").ok_or("missing max_m")?;
    assert_eq!(max_m.rows.len(), 1);
    assert_eq!(
        max_m.rows[0].fields.get("s2.c2"),
        Some(&ExactValue::Text("Alpha".to_owned()))
    );
    assert_eq!(
        max_m.rows[0].fields.get("margin"),
        Some(&ExactValue::Ratio(ExactRational::new(1, 3)?))
    );
    Ok(())
}

#[test]
fn phase_4_partitioned_share_isolates_invalid_partition() -> TestResult {
    use zeo_engine::analytics::calculation::select::execute_share;
    use zeo_engine::analytics::calculation::{DataShape, GraphRow, NodeTable};

    let make_row = |part: &str, val: ExactValue| GraphRow {
        fields: BTreeMap::from([
            ("part".to_owned(), ExactValue::Text(part.to_owned())),
            ("amt".to_owned(), val),
        ]),
        columns: BTreeMap::new(),
        coords: vec![],
    };

    let input = NodeTable {
        node_id: "src".to_owned(),
        shape: DataShape::Groups {
            keys: vec!["part".to_owned()],
        },
        field_order: vec!["part".to_owned(), "amt".to_owned()],
        rows: vec![
            make_row("A", ExactValue::Int(60)),
            make_row("A", ExactValue::Int(40)),
            make_row("B", ExactValue::Int(10)),
            make_row("B", ExactValue::Undefined(UndefinedReason::ZeroDenominator)),
        ],
        selection_meta: None,
    };

    let out = execute_share(
        "sh",
        &input,
        "amt",
        "share",
        &["part".to_owned()],
        &GraphLimits::default(),
        &CancellationToken::new(),
    )?;

    // Partition A remains exact despite invalid entry in partition B.
    assert_eq!(
        out.rows[0].fields.get("share"),
        Some(&ExactValue::Ratio(ExactRational::new(3, 5)?))
    );
    assert_eq!(
        out.rows[1].fields.get("share"),
        Some(&ExactValue::Ratio(ExactRational::new(2, 5)?))
    );
    // Partition B marks its numeric row Unavailable without leaking Rust Debug formatting.
    match out.rows[2].fields.get("share") {
        Some(ExactValue::Unavailable(msg)) => {
            assert!(!msg.contains("ExactRational"));
        }
        other => return Err(format!("expected Unavailable for partition B, got {other:?}").into()),
    }
    Ok(())
}
