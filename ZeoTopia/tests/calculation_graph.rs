use std::collections::{BTreeMap, BTreeSet};

use tokio_util::sync::CancellationToken;
use zeo_engine::analytics::calculation::{
    AggOp, BinaryOp, BoundParameter, CompareOp, ComputedFieldDef, ConfirmedJoinBinding, Expr,
    FieldRef, GRAPH_VERSION, GraphJoinType, GraphNode, GraphNodeOp, GraphOutputSpec, GraphScope,
    MeasureDef, MissingLookupPolicy, ParamValue, Predicate, ProposalV1, SemanticPolicy,
    execute_graph, validate_graph,
};
use zeo_engine::analytics::importer::import_workbook_csv;
use zeo_engine::analytics::workbook::build_workbook_snapshot_sqlite;
use zeo_engine::analytics::{
    AnalyticsError, AnalyticsLimits, ExactRational, ExactValue, FormulaColumnStatus, GraphLimits,
    NullReason, UndefinedReason,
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

async fn build_case_a_fixture(
    orders_csv: &str,
    products_csv: &str,
) -> TestResult<(Vec<u8>, GraphScope)> {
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
        dataset_id: "ds_case_a".to_owned(),
        revision: 1,
        snapshot_digest: sealed.sha256_hex,
        sheets: vec![orders.schema, products.schema],
        confirmed_joins,
        formula_approved_cols: BTreeSet::new(),
    };
    Ok((sealed.sqlite_bytes, scope))
}

fn case_a_proposal() -> ProposalV1 {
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
                id: "flt_delivered".to_owned(),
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
                id: "join_prod".to_owned(),
                inputs: vec!["flt_delivered".to_owned(), "src_products".to_owned()],
                op: GraphNodeOp::Join {
                    join_type: GraphJoinType::Left,
                    relationship_id: "rel_sku".to_owned(),
                    missing_lookup: MissingLookupPolicy::RequireCompleteLookup,
                },
            },
            GraphNode {
                id: "map_cost".to_owned(),
                inputs: vec!["join_prod".to_owned()],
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
                id: "grp_cat".to_owned(),
                inputs: vec!["map_cost".to_owned()],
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
                                    node_id: "map_cost".to_owned(),
                                    field_id: "row_cost".to_owned(),
                                },
                            }),
                            filter: None,
                        },
                        MeasureDef {
                            field_id: "orders".to_owned(),
                            op: AggOp::CountRows,
                            expr: None,
                            filter: None,
                        },
                        MeasureDef {
                            field_id: "distinct_skus".to_owned(),
                            op: AggOp::CountDistinct,
                            expr: Some(Expr::Column {
                                sheet_id: "s1".to_owned(),
                                column_id: "c2".to_owned(),
                            }),
                            filter: None,
                        },
                    ],
                },
            },
            GraphNode {
                id: "drv_profit".to_owned(),
                inputs: vec!["grp_cat".to_owned()],
                op: GraphNodeOp::Derive {
                    fields: vec![ComputedFieldDef {
                        field_id: "profit".to_owned(),
                        expr: Expr::Binary {
                            op: BinaryOp::Sub,
                            left: Box::new(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "grp_cat".to_owned(),
                                    field_id: "revenue".to_owned(),
                                },
                            }),
                            right: Box::new(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "grp_cat".to_owned(),
                                    field_id: "cost".to_owned(),
                                },
                            }),
                        },
                    }],
                },
            },
            GraphNode {
                id: "drv_margin".to_owned(),
                inputs: vec!["drv_profit".to_owned()],
                op: GraphNodeOp::Derive {
                    fields: vec![ComputedFieldDef {
                        field_id: "margin".to_owned(),
                        expr: Expr::Binary {
                            op: BinaryOp::Div,
                            left: Box::new(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "drv_profit".to_owned(),
                                    field_id: "profit".to_owned(),
                                },
                            }),
                            right: Box::new(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "grp_cat".to_owned(),
                                    field_id: "revenue".to_owned(),
                                },
                            }),
                        },
                    }],
                },
            },
        ],
        outputs: vec![GraphOutputSpec {
            request_id: "out_cat".to_owned(),
            node_id: "drv_margin".to_owned(),
            field_id: Some("margin".to_owned()),
            view: "table".to_owned(),
        }],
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
async fn phase_3_case_a_exact_execution_and_lineage() -> TestResult {
    let (bytes, scope) = build_case_a_fixture(CASE_A_ORDERS_CSV, PRODUCTS_CSV).await?;
    let validated = validate_graph(
        case_a_proposal(),
        scope.clone(),
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;

    // Graph hash is deterministic and unaffected by formula approval flags.
    let mut scope_with_approval = scope;
    scope_with_approval
        .formula_approved_cols
        .insert(("s1".to_owned(), "c4".to_owned()));
    let validated_approved = validate_graph(
        case_a_proposal(),
        scope_with_approval,
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    assert_eq!(validated.graph_hash(), validated_approved.graph_hash());

    let res = execute_graph(&bytes, &validated, CancellationToken::new()).await?;
    assert_eq!(res.join_stats.len(), 1);
    assert_eq!(res.join_stats[0].left_rows, 4);
    assert_eq!(res.join_stats[0].matched_rows, 4);
    assert_eq!(res.join_stats[0].unmatched_left_rows, 0);

    let table = res
        .tables
        .get("drv_margin")
        .ok_or("missing drv_margin output")?;
    assert_eq!(table.rows.len(), 3);

    for row in &table.rows {
        let cat = match row.fields.get("s2.c2") {
            Some(ExactValue::Text(s)) => s.as_str(),
            other => return Err(format!("unexpected category value: {other:?}").into()),
        };
        let rev = row.fields.get("revenue");
        let cost = row.fields.get("cost");
        let profit = row.fields.get("profit");
        let margin = row.fields.get("margin");
        let orders = row.fields.get("orders");
        let skus = row.fields.get("distinct_skus");

        match cat {
            "Alpha" => {
                assert_eq!(rev, Some(&ExactValue::Ratio(ExactRational::from_i128(420))));
                assert_eq!(
                    cost,
                    Some(&ExactValue::Ratio(ExactRational::from_i128(180)))
                );
                assert_eq!(
                    profit,
                    Some(&ExactValue::Ratio(ExactRational::from_i128(240)))
                );
                assert_eq!(margin, Some(&ExactValue::Ratio(ExactRational::new(4, 7)?)));
                assert_eq!(orders, Some(&ExactValue::Int(2)));
                assert_eq!(skus, Some(&ExactValue::Int(2)));
                // Alpha traces to Orders rows 2-3 and Products rows 2-3.
                assert!(
                    row.coords
                        .iter()
                        .any(|c| c.sheet_id == "s1" && c.row_num == 2)
                );
                assert!(
                    row.coords
                        .iter()
                        .any(|c| c.sheet_id == "s1" && c.row_num == 3)
                );
                assert!(
                    row.coords
                        .iter()
                        .any(|c| c.sheet_id == "s2" && c.row_num == 2)
                );
                assert!(
                    row.coords
                        .iter()
                        .any(|c| c.sheet_id == "s2" && c.row_num == 3)
                );
            }
            "Beta" => {
                assert_eq!(rev, Some(&ExactValue::Ratio(ExactRational::from_i128(200))));
                assert_eq!(cost, Some(&ExactValue::Ratio(ExactRational::from_i128(40))));
                assert_eq!(
                    profit,
                    Some(&ExactValue::Ratio(ExactRational::from_i128(160)))
                );
                assert_eq!(margin, Some(&ExactValue::Ratio(ExactRational::new(4, 5)?)));
                assert_eq!(orders, Some(&ExactValue::Int(1)));
                assert_eq!(skus, Some(&ExactValue::Int(1)));
            }
            "Gamma" => {
                assert_eq!(rev, Some(&ExactValue::Ratio(ExactRational::from_i128(150))));
                assert_eq!(
                    cost,
                    Some(&ExactValue::Ratio(ExactRational::from_i128(100)))
                );
                assert_eq!(
                    profit,
                    Some(&ExactValue::Ratio(ExactRational::from_i128(50)))
                );
                assert_eq!(margin, Some(&ExactValue::Ratio(ExactRational::new(1, 3)?)));
                assert_eq!(orders, Some(&ExactValue::Int(1)));
                assert_eq!(skus, Some(&ExactValue::Int(1)));
            }
            other => return Err(format!("unexpected category '{other}'").into()),
        }
    }
    Ok(())
}

#[tokio::test]
async fn phase_3_invalid_graphs_rejected_before_any_scan() -> TestResult {
    let (_bytes, scope) = build_case_a_fixture(CASE_A_ORDERS_CSV, PRODUCTS_CSV).await?;

    // 1. Bad version.
    let mut bad_ver = case_a_proposal();
    bad_ver.version = 99;
    assert!(matches!(
        validate_graph(
            bad_ver,
            scope.clone(),
            delivered_param(),
            SemanticPolicy::default(),
            GraphLimits::default()
        ),
        Err(AnalyticsError::InvalidPlan { .. })
    ));

    // 2. Self-reference / cycle.
    let self_ref = ProposalV1 {
        version: GRAPH_VERSION,
        nodes: vec![GraphNode {
            id: "n1".to_owned(),
            inputs: vec!["n1".to_owned()],
            op: GraphNodeOp::Filter {
                predicate: Predicate::IsNull {
                    expr: Box::new(Expr::Param {
                        id: "p_status".to_owned(),
                    }),
                },
            },
        }],
        outputs: vec![],
        omissions: vec![],
    };
    assert!(matches!(
        validate_graph(
            self_ref,
            scope.clone(),
            delivered_param(),
            SemanticPolicy::default(),
            GraphLimits::default()
        ),
        Err(AnalyticsError::InvalidPlan { .. })
    ));

    // 3. Forward edge rejected.
    let forward = ProposalV1 {
        version: GRAPH_VERSION,
        nodes: vec![
            GraphNode {
                id: "n1".to_owned(),
                inputs: vec!["n2".to_owned()],
                op: GraphNodeOp::Filter {
                    predicate: Predicate::IsNull {
                        expr: Box::new(Expr::Param {
                            id: "p_status".to_owned(),
                        }),
                    },
                },
            },
            GraphNode {
                id: "n2".to_owned(),
                inputs: vec![],
                op: GraphNodeOp::Source {
                    sheet_id: "s1".to_owned(),
                    columns: vec!["c1".to_owned()],
                },
            },
        ],
        outputs: vec![],
        omissions: vec![],
    };
    assert!(
        validate_graph(
            forward,
            scope.clone(),
            delivered_param(),
            SemanticPolicy::default(),
            GraphLimits::default()
        )
        .is_err()
    );

    // 4. Unconfirmed join rejected.
    let mut unconfirmed_scope = scope.clone();
    unconfirmed_scope.confirmed_joins.clear();
    assert!(
        validate_graph(
            case_a_proposal(),
            unconfirmed_scope,
            delivered_param(),
            SemanticPolicy::default(),
            GraphLimits::default()
        )
        .is_err()
    );

    // 5. Blocked formula column refused before scan.
    let mut blocked_scope = scope.clone();
    blocked_scope.sheets[0].columns[3].formula_status = FormulaColumnStatus::Blocked;
    assert!(matches!(
        validate_graph(
            case_a_proposal(),
            blocked_scope,
            delivered_param(),
            SemanticPolicy::default(),
            GraphLimits::default()
        ),
        Err(AnalyticsError::UnsupportedFormula { .. })
    ));

    // 6. Consent-required column refused without approval, accepted with explicit approval.
    let mut consent_scope = scope.clone();
    consent_scope.sheets[0].columns[3].formula_status = FormulaColumnStatus::RequiresCacheConsent;
    assert!(matches!(
        validate_graph(
            case_a_proposal(),
            consent_scope.clone(),
            delivered_param(),
            SemanticPolicy::default(),
            GraphLimits::default()
        ),
        Err(AnalyticsError::UnsupportedFormula { .. })
    ));
    consent_scope
        .formula_approved_cols
        .insert(("s1".to_owned(), "c4".to_owned()));
    assert!(
        validate_graph(
            case_a_proposal(),
            consent_scope,
            delivered_param(),
            SemanticPolicy::default(),
            GraphLimits::default()
        )
        .is_ok()
    );

    // 7. Incompatible currency addition rejected statically.
    let mut currency_scope = scope.clone();
    currency_scope.sheets[0].columns[3].currency = Some("INR".to_owned());
    currency_scope.sheets[1].columns[2].currency = Some("USD".to_owned());
    let mut bad_unit = case_a_proposal();
    bad_unit.nodes[4].op = GraphNodeOp::Map {
        fields: vec![ComputedFieldDef {
            field_id: "mixed".to_owned(),
            expr: Expr::Binary {
                op: BinaryOp::Add,
                left: Box::new(Expr::Column {
                    sheet_id: "s1".to_owned(),
                    column_id: "c4".to_owned(),
                }),
                right: Box::new(Expr::Column {
                    sheet_id: "s2".to_owned(),
                    column_id: "c3".to_owned(),
                }),
            },
        }],
    };
    assert!(matches!(
        validate_graph(
            bad_unit,
            currency_scope,
            delivered_param(),
            SemanticPolicy::default(),
            GraphLimits::default()
        ),
        Err(AnalyticsError::InvalidPlan { .. })
    ));

    // 8. Cost-model bound rejects oversized graph before any SQLite file is touched.
    let tiny_limits = GraphLimits {
        max_total_row_visits: 5,
        ..GraphLimits::default()
    };
    assert!(matches!(
        validate_graph(
            case_a_proposal(),
            scope,
            delivered_param(),
            SemanticPolicy::default(),
            tiny_limits
        ),
        Err(AnalyticsError::LimitExceeded { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn phase_3_fanout_incomplete_lookup_divzero_and_exact_sidecar() -> TestResult {
    // 1. Duplicate right-side key (fan-out) blocked at execution.
    let dup_products = "\
sku,category,unit_cost_inr
p1,Alpha,40
p1,Alpha,45
p2,Alpha,30
p3,Beta,20
p4,Gamma,50
";
    let (dup_bytes, dup_scope) = build_case_a_fixture(CASE_A_ORDERS_CSV, dup_products).await?;
    let dup_graph = validate_graph(
        case_a_proposal(),
        dup_scope,
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    assert!(matches!(
        execute_graph(&dup_bytes, &dup_graph, CancellationToken::new()).await,
        Err(AnalyticsError::InvalidPlan { .. })
    ));

    // 2. Missing lookup key fails under RequireCompleteLookup, marks MissingLookup under AllowNull.
    let missing_products = "\
sku,category,unit_cost_inr
p1,Alpha,40
p2,Alpha,30
p4,Gamma,50
";
    let (miss_bytes, miss_scope) =
        build_case_a_fixture(CASE_A_ORDERS_CSV, missing_products).await?;
    let strict_graph = validate_graph(
        case_a_proposal(),
        miss_scope.clone(),
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    assert!(matches!(
        execute_graph(&miss_bytes, &strict_graph, CancellationToken::new()).await,
        Err(AnalyticsError::InvalidPlan { .. })
    ));

    let mut allow_null_prop = case_a_proposal();
    if let GraphNodeOp::Join { missing_lookup, .. } = &mut allow_null_prop.nodes[3].op {
        *missing_lookup = MissingLookupPolicy::AllowNull;
    }
    let null_graph = validate_graph(
        allow_null_prop,
        miss_scope,
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    let null_res = execute_graph(&miss_bytes, &null_graph, CancellationToken::new()).await?;
    assert_eq!(null_res.join_stats[0].unmatched_left_rows, 1);
    let join_tbl = null_res
        .tables
        .get("join_prod")
        .ok_or("missing join_prod")?;
    assert!(join_tbl.rows.iter().any(|r| {
        matches!(
            r.columns.get(&("s2".to_owned(), "c3".to_owned())),
            Some(ExactValue::Missing(NullReason::MissingLookup))
        )
    }));

    // 3. Exact CSV decimal sidecar tokens: 0.1 + 0.2 == 0.3 (3/10), and 1 / 0 == Undefined.
    let dec_csv = "grp,amt,denom\nG,0.1,0\nG,0.2,0\n";
    let dec_wb = import_workbook_csv(dec_csv.as_bytes(), &AnalyticsLimits::default())?;
    let dec_sheet = dec_wb.sheets[0].clone();
    let dec_sealed = build_workbook_snapshot_sqlite(std::slice::from_ref(&dec_sheet)).await?;
    let dec_scope = GraphScope {
        dataset_id: "ds_dec".to_owned(),
        revision: 1,
        snapshot_digest: dec_sealed.sha256_hex,
        sheets: vec![dec_sheet.schema],
        confirmed_joins: BTreeMap::new(),
        formula_approved_cols: BTreeSet::new(),
    };
    let dec_prop = ProposalV1 {
        version: GRAPH_VERSION,
        nodes: vec![
            GraphNode {
                id: "src".to_owned(),
                inputs: vec![],
                op: GraphNodeOp::Source {
                    sheet_id: "s1".to_owned(),
                    columns: vec!["c1".to_owned(), "c2".to_owned(), "c3".to_owned()],
                },
            },
            GraphNode {
                id: "grp".to_owned(),
                inputs: vec!["src".to_owned()],
                op: GraphNodeOp::Group {
                    keys: vec!["s1.c1".to_owned()],
                    measures: vec![
                        MeasureDef {
                            field_id: "total_amt".to_owned(),
                            op: AggOp::Sum,
                            expr: Some(Expr::Column {
                                sheet_id: "s1".to_owned(),
                                column_id: "c2".to_owned(),
                            }),
                            filter: None,
                        },
                        MeasureDef {
                            field_id: "total_denom".to_owned(),
                            op: AggOp::Sum,
                            expr: Some(Expr::Column {
                                sheet_id: "s1".to_owned(),
                                column_id: "c3".to_owned(),
                            }),
                            filter: None,
                        },
                    ],
                },
            },
            GraphNode {
                id: "drv".to_owned(),
                inputs: vec!["grp".to_owned()],
                op: GraphNodeOp::Derive {
                    fields: vec![ComputedFieldDef {
                        field_id: "ratio".to_owned(),
                        expr: Expr::Binary {
                            op: BinaryOp::Div,
                            left: Box::new(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "grp".to_owned(),
                                    field_id: "total_amt".to_owned(),
                                },
                            }),
                            right: Box::new(Expr::Field {
                                field_ref: FieldRef {
                                    node_id: "grp".to_owned(),
                                    field_id: "total_denom".to_owned(),
                                },
                            }),
                        },
                    }],
                },
            },
        ],
        outputs: vec![],
        omissions: vec![],
    };
    let dec_graph = validate_graph(
        dec_prop,
        dec_scope,
        vec![],
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    let dec_res = execute_graph(
        &dec_sealed.sqlite_bytes,
        &dec_graph,
        CancellationToken::new(),
    )
    .await?;
    let row = &dec_res.tables.get("drv").ok_or("missing drv")?.rows[0];
    assert_eq!(
        row.fields.get("total_amt"),
        Some(&ExactValue::Ratio(ExactRational::new(3, 10)?))
    );
    assert_eq!(
        row.fields.get("ratio"),
        Some(&ExactValue::Undefined(UndefinedReason::ZeroDenominator))
    );

    // 4. Pre-cancelled token stops immediately.
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        execute_graph(&dec_sealed.sqlite_bytes, &dec_graph, cancel).await,
        Err(AnalyticsError::Cancelled)
    ));
    Ok(())
}

#[tokio::test]
async fn phase_3_review_regressions_node_ref_policy_mul_unit_and_corrupted_sidecar() -> TestResult {
    let (_bytes, scope) = build_case_a_fixture(CASE_A_ORDERS_CSV, PRODUCTS_CSV).await?;

    // 1. Fabricated field_ref.node_id must be rejected statically.
    let mut bad_ref = case_a_proposal();
    if let GraphNodeOp::Derive { fields } = &mut bad_ref.nodes[6].op {
        fields[0].expr = Expr::Binary {
            op: BinaryOp::Sub,
            left: Box::new(Expr::Field {
                field_ref: FieldRef {
                    node_id: "ghost_node".to_owned(),
                    field_id: "revenue".to_owned(),
                },
            }),
            right: Box::new(Expr::Field {
                field_ref: FieldRef {
                    node_id: "grp_cat".to_owned(),
                    field_id: "cost".to_owned(),
                },
            }),
        };
    }
    assert!(matches!(
        validate_graph(
            bad_ref,
            scope.clone(),
            delivered_param(),
            SemanticPolicy::default(),
            GraphLimits::default(),
        ),
        Err(AnalyticsError::InvalidPlan { .. })
    ));

    // 2. SemanticPolicy { currency_strict: false } propagates into Filter predicates.
    let mut mixed_scope = scope.clone();
    mixed_scope.sheets[0].columns[3].currency = Some("INR".to_owned());
    mixed_scope.sheets[1].columns[2].currency = Some("USD".to_owned());
    let mut pred_prop = case_a_proposal();
    pred_prop.nodes.insert(
        4,
        GraphNode {
            id: "flt_mixed".to_owned(),
            inputs: vec!["join_prod".to_owned()],
            op: GraphNodeOp::Filter {
                predicate: Predicate::Compare {
                    op: CompareOp::Gt,
                    left: Box::new(Expr::Binary {
                        op: BinaryOp::Add,
                        left: Box::new(Expr::Column {
                            sheet_id: "s1".to_owned(),
                            column_id: "c4".to_owned(),
                        }),
                        right: Box::new(Expr::Column {
                            sheet_id: "s2".to_owned(),
                            column_id: "c3".to_owned(),
                        }),
                    }),
                    right: Box::new(Expr::Column {
                        sheet_id: "s1".to_owned(),
                        column_id: "c4".to_owned(),
                    }),
                },
            },
        },
    );
    pred_prop.nodes[5].inputs = vec!["flt_mixed".to_owned()];
    assert!(
        validate_graph(
            pred_prop.clone(),
            mixed_scope.clone(),
            delivered_param(),
            SemanticPolicy {
                currency_strict: true,
                enforce_complete_lookup: true,
            },
            GraphLimits::default(),
        )
        .is_err()
    );
    assert!(
        validate_graph(
            pred_prop,
            mixed_scope.clone(),
            delivered_param(),
            SemanticPolicy {
                currency_strict: false,
                enforce_complete_lookup: true,
            },
            GraphLimits::default(),
        )
        .is_ok()
    );

    // 3. Multiplying two unit-bearing columns clears unit (INR * INR != INR).
    let mut mul_prop = case_a_proposal();
    mul_prop.nodes[4].op = GraphNodeOp::Map {
        fields: vec![ComputedFieldDef {
            field_id: "row_cost".to_owned(),
            expr: Expr::Binary {
                op: BinaryOp::Mul,
                left: Box::new(Expr::Column {
                    sheet_id: "s1".to_owned(),
                    column_id: "c4".to_owned(),
                }),
                right: Box::new(Expr::Column {
                    sheet_id: "s2".to_owned(),
                    column_id: "c3".to_owned(),
                }),
            },
        }],
    };
    let mul_graph = validate_graph(
        mul_prop,
        mixed_scope,
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    assert_eq!(
        mul_graph
            .node_schema("map_cost")
            .and_then(|s| s.fields.get("row_cost"))
            .and_then(|f| f.unit.as_deref()),
        None
    );

    // 4. Units * INR preserves INR.
    let mut unit_scope = scope.clone();
    unit_scope.sheets[1].columns[2].currency = Some("INR".to_owned());
    let case_a_graph = validate_graph(
        case_a_proposal(),
        unit_scope,
        delivered_param(),
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    assert_eq!(
        case_a_graph
            .node_schema("map_cost")
            .and_then(|s| s.fields.get("row_cost"))
            .and_then(|f| f.unit.as_deref()),
        Some("INR")
    );

    // 5. Join rejects non-source field collision between left and right computed fields.
    let dup_field_prop = ProposalV1 {
        version: GRAPH_VERSION,
        nodes: vec![
            GraphNode {
                id: "s_o".to_owned(),
                inputs: vec![],
                op: GraphNodeOp::Source {
                    sheet_id: "s1".to_owned(),
                    columns: vec!["c2".to_owned(), "c3".to_owned()],
                },
            },
            GraphNode {
                id: "s_p".to_owned(),
                inputs: vec![],
                op: GraphNodeOp::Source {
                    sheet_id: "s2".to_owned(),
                    columns: vec!["c1".to_owned(), "c3".to_owned()],
                },
            },
            GraphNode {
                id: "m_l".to_owned(),
                inputs: vec!["s_o".to_owned()],
                op: GraphNodeOp::Map {
                    fields: vec![ComputedFieldDef {
                        field_id: "tag".to_owned(),
                        expr: Expr::Column {
                            sheet_id: "s1".to_owned(),
                            column_id: "c3".to_owned(),
                        },
                    }],
                },
            },
            GraphNode {
                id: "m_r".to_owned(),
                inputs: vec!["s_p".to_owned()],
                op: GraphNodeOp::Map {
                    fields: vec![ComputedFieldDef {
                        field_id: "tag".to_owned(),
                        expr: Expr::Column {
                            sheet_id: "s2".to_owned(),
                            column_id: "c3".to_owned(),
                        },
                    }],
                },
            },
            GraphNode {
                id: "jn".to_owned(),
                inputs: vec!["m_l".to_owned(), "m_r".to_owned()],
                op: GraphNodeOp::Join {
                    join_type: GraphJoinType::Left,
                    relationship_id: "rel_sku".to_owned(),
                    missing_lookup: MissingLookupPolicy::AllowNull,
                },
            },
        ],
        outputs: vec![],
        omissions: vec![],
    };
    assert!(matches!(
        validate_graph(
            dup_field_prop,
            scope,
            vec![],
            SemanticPolicy::default(),
            GraphLimits::default(),
        ),
        Err(AnalyticsError::InvalidPlan { .. })
    ));

    // 6. Corrupted _zeo_exact_tokens sidecar fails loudly instead of falling back to REAL.
    let tmp_db = std::env::temp_dir().join(format!(
        "zeo-corrupt-tok-{}.db",
        uuid::Uuid::new_v4().simple()
    ));
    {
        let conn = rusqlite::Connection::open(&tmp_db)?;
        conn.execute_batch(
            "CREATE TABLE s1 (_row_num INTEGER PRIMARY KEY, c1 REAL);
             INSERT INTO s1 VALUES (2, 0.1);
             CREATE TABLE _zeo_exact_tokens (sheet_id TEXT, wrong_col TEXT);",
        )?;
    }
    let bad_bytes = std::fs::read(&tmp_db)?;
    let _ = std::fs::remove_file(&tmp_db);
    let wb = import_workbook_csv("amt\n0.1\n".as_bytes(), &AnalyticsLimits::default())?;
    let c_scope = GraphScope {
        dataset_id: "ds_corrupt".to_owned(),
        revision: 1,
        snapshot_digest: "deadbeef".to_owned(),
        sheets: vec![wb.sheets[0].schema.clone()],
        confirmed_joins: BTreeMap::new(),
        formula_approved_cols: BTreeSet::new(),
    };
    let c_prop = ProposalV1 {
        version: GRAPH_VERSION,
        nodes: vec![GraphNode {
            id: "src".to_owned(),
            inputs: vec![],
            op: GraphNodeOp::Source {
                sheet_id: "s1".to_owned(),
                columns: vec!["c1".to_owned()],
            },
        }],
        outputs: vec![],
        omissions: vec![],
    };
    let c_graph = validate_graph(
        c_prop,
        c_scope,
        vec![],
        SemanticPolicy::default(),
        GraphLimits::default(),
    )?;
    assert!(matches!(
        execute_graph(&bad_bytes, &c_graph, CancellationToken::new()).await,
        Err(AnalyticsError::ExecutionFailed { .. })
    ));

    Ok(())
}
