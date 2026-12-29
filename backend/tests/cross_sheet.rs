use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeo_backend::auth::{CSRF_HEADER_NAME, IDEMPOTENCY_KEY_HEADER};
use zeo_backend::ingestion_worker::{WorkerStepResult, process_next_job};
use zeo_backend::repositories::auth_repo;
use zeo_backend::{
    AppConfig, AppState, BlobStore, Database, DatabaseStatus, Embedder, LocalBlobStore,
    UnconfiguredEmbedder, UnconfiguredKnowledgeStore, build_router, issue_session,
};
use zeo_engine::UnavailableEngine;
use zeo_engine::analytics::{
    CompareSheetBranch, CompareTotalsSpec, CrossSheetOperation, DimensionSpec, DimensionTransform,
    JoinClause, JoinDimensionSpec, JoinKeyPair, JoinMeasureSpec, JoinSpec, JoinType, MeasureOp,
    MeasureSpec, OrderSpec, SortDirection, UnionColumnMapping, UnionSourceSpec, UnionSpec,
    WORKBOOK_COMPILER_VERSION, WORKBOOK_PLAN_VERSION, WorkbookAnalysisPlan,
};
use zeo_engine::ingestion::IngestionLimits;
use zeo_security::OwnerId;
use zip::write::SimpleFileOptions;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", OwnerId::generate()));
        let _ = std::fs::create_dir_all(&path);
        Self { path }
    }

    fn sqlite_url(&self) -> String {
        let p = self.path.join("zeo.db");
        format!("sqlite://{}", p.to_string_lossy().replace('\\', "/"))
    }

    fn blob_dir(&self) -> PathBuf {
        self.path.join("blobs")
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn config_with(pairs: &[(&str, &str)]) -> Result<AppConfig, zeo_backend::ConfigError> {
    let mut map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    map.entry("ZEO_ALLOWED_OWNER_SUBJECT".to_owned())
        .or_insert_with(|| "test|owner".to_owned());
    AppConfig::from_lookup(|key| map.get(key).cloned())
}

async fn read_json(resp: axum::response::Response) -> Result<Value, Box<dyn std::error::Error>> {
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(serde_json::from_slice(&bytes)?)
}

fn multipart_body(boundary: &str, filename: &str, bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

enum Cell<'a> {
    Str(&'a str),
    Num(i64),
    Empty,
}

fn sheet_xml(headers: &[&str], rows: &[Vec<Cell<'_>>]) -> String {
    let col_letter = |idx: usize| -> char { (b'A' + idx as u8) as char };
    let mut data = String::from(r#"<row r="1">"#);
    for (c_idx, h) in headers.iter().enumerate() {
        data.push_str(&format!(
            r#"<c r="{}1" t="inlineStr"><is><t>{h}</t></is></c>"#,
            col_letter(c_idx)
        ));
    }
    data.push_str("</row>");
    for (r_idx, row) in rows.iter().enumerate() {
        let r = r_idx + 2;
        data.push_str(&format!(r#"<row r="{r}">"#));
        for (c_idx, cell) in row.iter().enumerate() {
            let coord = format!("{}{r}", col_letter(c_idx));
            match cell {
                Cell::Str(s) => data.push_str(&format!(
                    r#"<c r="{coord}" t="inlineStr"><is><t>{s}</t></is></c>"#
                )),
                Cell::Num(n) => data.push_str(&format!(r#"<c r="{coord}"><v>{n}</v></c>"#)),
                Cell::Empty => {}
            }
        }
        data.push_str("</row>");
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>{data}</sheetData>
</worksheet>"#
    )
}

fn build_workbook(sheets: &[(&str, String)]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut wb_sheets = String::new();
    let mut rels = String::new();
    let mut cts = String::new();
    for (idx, (name, _)) in sheets.iter().enumerate() {
        let n = idx + 1;
        wb_sheets.push_str(&format!(
            r#"<sheet name="{name}" sheetId="{n}" r:id="rId{n}"/>"#
        ));
        rels.push_str(&format!(
            r#"<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#
        ));
        cts.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
        ));
    }
    let workbook_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>{wb_sheets}</sheets>
</workbook>"#
    );
    let workbook_rels = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#
    );
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;
    let content_types = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  {cts}
</Types>"#
    );

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default();
        zip.start_file("[Content_Types].xml", opts)?;
        zip.write_all(content_types.as_bytes())?;
        zip.start_file("_rels/.rels", opts)?;
        zip.write_all(root_rels.as_bytes())?;
        zip.start_file("xl/workbook.xml", opts)?;
        zip.write_all(workbook_xml.as_bytes())?;
        zip.start_file("xl/_rels/workbook.xml.rels", opts)?;
        zip.write_all(workbook_rels.as_bytes())?;
        for (idx, (_, xml)) in sheets.iter().enumerate() {
            zip.start_file(format!("xl/worksheets/sheet{}.xml", idx + 1), opts)?;
            zip.write_all(xml.as_bytes())?;
        }
        zip.finish()?;
    }
    Ok(cursor.into_inner())
}

#[tokio::test]
async fn cross_sheet_compare_union_relationships_and_safe_joins()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDirGuard::new("zeo-cross-sheet");
    let db = Database::connect(&tmp.sqlite_url(), 3, 5_000).await?;
    db.migrate().await?;

    let blobs = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let alice = auth_repo::upsert_owner(db.pool(), "oidc|alice", "Alice").await?;
    let bob = auth_repo::upsert_owner(db.pool(), "oidc|bob", "Bob").await?;
    let sess_a = issue_session(&db, alice, 3600)
        .await
        .map_err(|e| e.to_string())?;
    let sess_b = issue_session(&db, bob, 3600)
        .await
        .map_err(|e| e.to_string())?;
    let cookie_a = format!("zeo_session={}", sess_a.raw_session_token);
    let cookie_b = format!("zeo_session={}", sess_b.raw_session_token);

    let cfg = Arc::new(config_with(&[("ZEO_ENV", "test")])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone())
        .with_blob_store(Arc::clone(&blobs) as Arc<dyn BlobStore>),
    );

    // s1: Customers (id, name) — unique key
    let s1 = sheet_xml(
        &["ID", "CustomerName"],
        &[
            vec![Cell::Str("C1"), Cell::Str("Acme")],
            vec![Cell::Str("C2"), Cell::Str("Beta")],
            vec![Cell::Str("C3"), Cell::Str("Unused")],
        ],
    );
    // s2: Orders (order_id, customer_id, date, region, revenue_paise)
    let s2 = sheet_xml(
        &["OrderID", "CustomerID", "Date", "Region", "RevenuePaise"],
        &[
            vec![
                Cell::Str("O1"),
                Cell::Str("C1"),
                Cell::Str("2026-01-10"),
                Cell::Str("East"),
                Cell::Num(120_000),
            ],
            vec![
                Cell::Str("O2"),
                Cell::Str("C2"),
                Cell::Str("2026-04-10"),
                Cell::Str("West"),
                Cell::Num(100_000),
            ],
            vec![
                Cell::Str("O3"),
                Cell::Str("C9"),
                Cell::Str("2026-05-01"),
                Cell::Str("East"),
                Cell::Num(50_000),
            ],
        ],
    );
    // s3: OrderItems (order_id, item_paise) — 1:N child of Orders!
    let s3 = sheet_xml(
        &["OrderID", "ItemPaise"],
        &[
            vec![Cell::Str("O1"), Cell::Num(70_000)],
            vec![Cell::Str("O1"), Cell::Num(50_000)],
            vec![Cell::Str("O2"), Cell::Num(100_000)],
        ],
    );
    // s4: Expenses (date, region, expenses_paise)
    let s4 = sheet_xml(
        &["Date", "Region", "ExpensesPaise"],
        &[
            vec![
                Cell::Str("2026-02-01"),
                Cell::Str("East"),
                Cell::Num(40_000),
            ],
            vec![
                Cell::Str("2026-05-01"),
                Cell::Str("West"),
                Cell::Num(35_000),
            ],
        ],
    );
    // s5: UsdOrders (date, amount_cents) — USD currency for mismatch checks
    let s5 = sheet_xml(
        &["Date", "AmountCents"],
        &[vec![Cell::Str("2026-02-15"), Cell::Num(50_000)]],
    );
    // s6 & s7: TagsA / TagsB — duplicate keys on both sides (M:N!)
    let s6 = sheet_xml(
        &["TagCode", "Score"],
        &[
            vec![Cell::Str("T1"), Cell::Num(1)],
            vec![Cell::Str("T1"), Cell::Num(2)],
        ],
    );
    let s7 = sheet_xml(
        &["TagCode", "Weight"],
        &[
            vec![Cell::Str("T1"), Cell::Num(10)],
            vec![Cell::Str("T1"), Cell::Num(20)],
        ],
    );
    // s8: EastBudget (region, date, revenue_paise) — compatible with s2 for composite join & UNION ALL
    let s8 = sheet_xml(
        &["Region", "Date", "RevenuePaise"],
        &[
            vec![
                Cell::Str("East"),
                Cell::Str("2026-01-10"),
                Cell::Num(90_000),
            ],
            vec![
                Cell::Str("West"),
                Cell::Str("2026-04-10"),
                Cell::Num(80_000),
            ],
            vec![Cell::Str("East"), Cell::Empty, Cell::Num(10_000)],
        ],
    );

    let xlsx = build_workbook(&[
        ("Customers", s1),
        ("Orders", s2),
        ("OrderItems", s3),
        ("Expenses", s4),
        ("UsdOrders", s5),
        ("TagsA", s6),
        ("TagsB", s7),
        ("Budget", s8),
    ])?;

    let boundary = "crossboundary";
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-cross-001")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart_body(boundary, "Cross.xlsx", &xlsx)))?,
        )
        .await?;
    assert_eq!(up.status(), StatusCode::ACCEPTED);
    let doc_id = read_json(up).await?["document_id"]
        .as_str()
        .ok_or("missing doc_id")?
        .to_owned();

    let step = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::new(UnconfiguredKnowledgeStore),
        Arc::new(UnconfiguredEmbedder::default()) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(step, WorkerStepResult::Published { .. }));

    // 1. Relationship discovery on GET /api/v1/documents/{id}/schema.
    let schema_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/documents/{doc_id}/schema"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(schema_resp.status(), StatusCode::OK);
    let schema_json = read_json(schema_resp).await?;
    let wb_id = schema_json["workbook"]["workbook_id"]
        .as_str()
        .ok_or("missing workbook_id")?
        .to_owned();
    let rels = schema_json["relationships"]
        .as_array()
        .ok_or("missing relationships array")?;

    let order_items_rel = rels
        .iter()
        .find(|r| r["left_sheet_id"] == "s2" && r["right_sheet_id"] == "s3")
        .ok_or("missing Orders -> OrderItems relationship")?;
    assert_eq!(order_items_rel["cardinality"], "one_to_many");
    assert_eq!(order_items_rel["duplication_risk"], true);
    assert_eq!(order_items_rel["requires_confirmation"], true);
    assert_eq!(order_items_rel["unmatched_left_rows"], 1);

    let mn_rel = rels
        .iter()
        .find(|r| r["left_sheet_id"] == "s6" && r["right_sheet_id"] == "s7")
        .ok_or("missing TagsA -> TagsB relationship")?;
    assert_eq!(mn_rel["cardinality"], "many_to_many");
    assert!(
        mn_rel["warnings"]
            .as_array()
            .is_some_and(|w| w.iter().any(|v| v == "MANY_TO_MANY_BLOCKED"))
    );

    let run_query = |cookie: &str, csrf: &str, plan: &WorkbookAnalysisPlan| {
        let app = app.clone();
        let cookie = cookie.to_owned();
        let csrf = csrf.to_owned();
        let payload = serde_json::to_string(plan).unwrap_or_default();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/analytics/query")
                        .header("cookie", cookie)
                        .header(CSRF_HEADER_NAME, csrf)
                        .header("content-type", "application/json")
                        .body(Body::from(payload))?,
                )
                .await;
            Ok::<_, Box<dyn std::error::Error>>(match resp {
                Ok(r) => r,
            })
        }
    };

    // 2. CompareTotals across Orders (s2) and Expenses (s4) — independent totals, no multiplication.
    let compare_plan = WorkbookAnalysisPlan {
        plan_version: WORKBOOK_PLAN_VERSION,
        workbook_id: wb_id.clone(),
        revision: 1,
        allow_cached_formulas: false,
        operation: CrossSheetOperation::CompareTotals(CompareTotalsSpec {
            branches: vec![
                CompareSheetBranch {
                    alias: "orders_rev".to_owned(),
                    sheet_id: "s2".to_owned(),
                    measure: MeasureSpec {
                        column: Some("c5".to_owned()),
                        op: MeasureOp::Sum,
                        alias: "rev".to_owned(),
                        filter: None,
                    },
                    dimension: None,
                    filters: vec![],
                },
                CompareSheetBranch {
                    alias: "expenses_total".to_owned(),
                    sheet_id: "s4".to_owned(),
                    measure: MeasureSpec {
                        column: Some("c3".to_owned()),
                        op: MeasureOp::Sum,
                        alias: "exp".to_owned(),
                        filter: None,
                    },
                    dimension: None,
                    filters: vec![],
                },
            ],
            order: vec![OrderSpec {
                field: "branch".to_owned(),
                direction: SortDirection::Asc,
            }],
            limit: 10,
        }),
    };

    // Wrong owner gets 404.
    assert_eq!(
        run_query(&cookie_b, &sess_b.csrf_token, &compare_plan)
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );

    let cmp_resp = run_query(&cookie_a, &sess_a.csrf_token, &compare_plan).await?;
    assert_eq!(cmp_resp.status(), StatusCode::OK);
    let cmp_json = read_json(cmp_resp).await?;
    assert_eq!(cmp_json["compiler_version"], WORKBOOK_COMPILER_VERSION);
    assert_eq!(cmp_json["operation"], "compare_totals");
    assert_eq!(cmp_json["rows"][0]["branch"], "expenses_total");
    assert_eq!(cmp_json["rows"][0]["metric"], 75_000);
    assert_eq!(cmp_json["rows"][1]["branch"], "orders_rev");
    assert_eq!(cmp_json["rows"][1]["metric"], 270_000);

    // Mixed currency CompareTotals emits warning.
    let mixed_cmp = WorkbookAnalysisPlan {
        plan_version: WORKBOOK_PLAN_VERSION,
        workbook_id: wb_id.clone(),
        revision: 1,
        allow_cached_formulas: false,
        operation: CrossSheetOperation::CompareTotals(CompareTotalsSpec {
            branches: vec![
                CompareSheetBranch {
                    alias: "inr_orders".to_owned(),
                    sheet_id: "s2".to_owned(),
                    measure: MeasureSpec {
                        column: Some("c5".to_owned()),
                        op: MeasureOp::Sum,
                        alias: "rev".to_owned(),
                        filter: None,
                    },
                    dimension: None,
                    filters: vec![],
                },
                CompareSheetBranch {
                    alias: "usd_orders".to_owned(),
                    sheet_id: "s5".to_owned(),
                    measure: MeasureSpec {
                        column: Some("c2".to_owned()),
                        op: MeasureOp::Sum,
                        alias: "usd".to_owned(),
                        filter: None,
                    },
                    dimension: None,
                    filters: vec![],
                },
            ],
            order: vec![],
            limit: 10,
        }),
    };
    let mixed_resp = run_query(&cookie_a, &sess_a.csrf_token, &mixed_cmp).await?;
    assert_eq!(mixed_resp.status(), StatusCode::OK);
    let mixed_json = read_json(mixed_resp).await?;
    assert!(
        mixed_json["warnings"]
            .as_array()
            .is_some_and(|w| w.iter().any(|v| v == "INCOMPATIBLE_CURRENCY_COMPARISON"))
    );

    // 3. UnionAll stacking Orders (s2) + Budget (s8) grouped by quarter.
    let union_plan = WorkbookAnalysisPlan {
        plan_version: WORKBOOK_PLAN_VERSION,
        workbook_id: wb_id.clone(),
        revision: 1,
        allow_cached_formulas: false,
        operation: CrossSheetOperation::UnionAll(UnionSpec {
            sources: vec![
                UnionSourceSpec {
                    sheet_id: "s2".to_owned(),
                    filters: vec![],
                },
                UnionSourceSpec {
                    sheet_id: "s8".to_owned(),
                    filters: vec![],
                },
            ],
            column_mappings: vec![
                UnionColumnMapping {
                    alias: "region".to_owned(),
                    source_columns: vec!["c4".to_owned(), "c1".to_owned()],
                },
                UnionColumnMapping {
                    alias: "amount".to_owned(),
                    source_columns: vec!["c5".to_owned(), "c3".to_owned()],
                },
            ],
            include_source_sheet: true,
            dimensions: vec![DimensionSpec {
                column: "region".to_owned(),
                transform: DimensionTransform::Identity,
            }],
            measures: vec![MeasureSpec {
                column: Some("amount".to_owned()),
                op: MeasureOp::Sum,
                alias: "total".to_owned(),
                filter: None,
            }],
            order: vec![OrderSpec {
                field: "region".to_owned(),
                direction: SortDirection::Asc,
            }],
            limit: 20,
        }),
    };
    let u_resp = run_query(&cookie_a, &sess_a.csrf_token, &union_plan).await?;
    assert_eq!(u_resp.status(), StatusCode::OK);
    let u_json = read_json(u_resp).await?;
    assert_eq!(u_json["rows"][0]["region"], "East");
    assert_eq!(u_json["rows"][0]["total"], 270_000);
    assert_eq!(u_json["rows"][1]["region"], "West");
    assert_eq!(u_json["rows"][1]["total"], 180_000);

    // Incompatible currency UNION ALL rejected (INR vs USD).
    let bad_union = WorkbookAnalysisPlan {
        plan_version: WORKBOOK_PLAN_VERSION,
        workbook_id: wb_id.clone(),
        revision: 1,
        allow_cached_formulas: false,
        operation: CrossSheetOperation::UnionAll(UnionSpec {
            sources: vec![
                UnionSourceSpec {
                    sheet_id: "s2".to_owned(),
                    filters: vec![],
                },
                UnionSourceSpec {
                    sheet_id: "s5".to_owned(),
                    filters: vec![],
                },
            ],
            column_mappings: vec![UnionColumnMapping {
                alias: "amount".to_owned(),
                source_columns: vec!["c5".to_owned(), "c2".to_owned()],
            }],
            include_source_sheet: true,
            dimensions: vec![],
            measures: vec![],
            order: vec![],
            limit: 20,
        }),
    };
    assert_eq!(
        run_query(&cookie_a, &sess_a.csrf_token, &bad_union)
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    // 4. Join safety: unconfirmed join rejected.
    let unconfirmed_join = WorkbookAnalysisPlan {
        plan_version: WORKBOOK_PLAN_VERSION,
        workbook_id: wb_id.clone(),
        revision: 1,
        allow_cached_formulas: false,
        operation: CrossSheetOperation::Join(JoinSpec {
            base_sheet_id: "s2".to_owned(),
            joins: vec![JoinClause {
                join_type: JoinType::Left,
                right_sheet_id: "s1".to_owned(),
                on: vec![JoinKeyPair {
                    left_sheet_id: "s2".to_owned(),
                    left_column: "c2".to_owned(),
                    right_column: "c1".to_owned(),
                }],
                aggregate_right_first: false,
                right_filters: vec![],
            }],
            confirmed: false,
            dimensions: vec![],
            measures: vec![JoinMeasureSpec {
                sheet_id: Some("s2".to_owned()),
                column: Some("c5".to_owned()),
                op: MeasureOp::Sum,
                alias: "rev".to_owned(),
            }],
            filters: vec![],
            order: vec![],
            limit: 20,
        }),
    };
    assert_eq!(
        run_query(&cookie_a, &sess_a.csrf_token, &unconfirmed_join)
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    // Confirmed safe many-to-one LEFT JOIN (Orders -> Customers) succeeds and preserves unmatched row!
    let mut safe_join = unconfirmed_join;
    if let CrossSheetOperation::Join(ref mut j) = safe_join.operation {
        j.confirmed = true;
        j.dimensions = vec![JoinDimensionSpec {
            sheet_id: "s1".to_owned(),
            column: "c2".to_owned(),
            transform: DimensionTransform::Identity,
            alias: Some("customer".to_owned()),
        }];
        j.order = vec![OrderSpec {
            field: "rev".to_owned(),
            direction: SortDirection::Desc,
        }];
    }
    let j_resp = run_query(&cookie_a, &sess_a.csrf_token, &safe_join).await?;
    assert_eq!(j_resp.status(), StatusCode::OK);
    let j_json = read_json(j_resp).await?;
    assert_eq!(j_json["rows"].as_array().map(Vec::len), Some(3));
    assert_eq!(j_json["rows"][0]["customer"], "Acme");
    assert_eq!(j_json["rows"][0]["rev"], 120_000);
    assert!(j_json["rows"].as_array().is_some_and(|rows| {
        rows.iter()
            .any(|r| r["customer"].is_null() && r["rev"] == 50_000)
    }));

    // Uncontrolled many-to-many join blocked!
    let mn_join = WorkbookAnalysisPlan {
        plan_version: WORKBOOK_PLAN_VERSION,
        workbook_id: wb_id.clone(),
        revision: 1,
        allow_cached_formulas: false,
        operation: CrossSheetOperation::Join(JoinSpec {
            base_sheet_id: "s6".to_owned(),
            joins: vec![JoinClause {
                join_type: JoinType::Inner,
                right_sheet_id: "s7".to_owned(),
                on: vec![JoinKeyPair {
                    left_sheet_id: "s6".to_owned(),
                    left_column: "c1".to_owned(),
                    right_column: "c1".to_owned(),
                }],
                aggregate_right_first: false,
                right_filters: vec![],
            }],
            confirmed: true,
            dimensions: vec![],
            measures: vec![JoinMeasureSpec {
                sheet_id: Some("s6".to_owned()),
                column: Some("c2".to_owned()),
                op: MeasureOp::Sum,
                alias: "score".to_owned(),
            }],
            filters: vec![],
            order: vec![],
            limit: 10,
        }),
    };
    assert_eq!(
        run_query(&cookie_a, &sess_a.csrf_token, &mn_join)
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    // One-to-many fan-out (Orders summing RevenuePaise across unaggregated OrderItems) blocked!
    let fanout_join = WorkbookAnalysisPlan {
        plan_version: WORKBOOK_PLAN_VERSION,
        workbook_id: wb_id.clone(),
        revision: 1,
        allow_cached_formulas: false,
        operation: CrossSheetOperation::Join(JoinSpec {
            base_sheet_id: "s2".to_owned(),
            joins: vec![JoinClause {
                join_type: JoinType::Left,
                right_sheet_id: "s3".to_owned(),
                on: vec![JoinKeyPair {
                    left_sheet_id: "s2".to_owned(),
                    left_column: "c1".to_owned(),
                    right_column: "c1".to_owned(),
                }],
                aggregate_right_first: false,
                right_filters: vec![],
            }],
            confirmed: true,
            dimensions: vec![],
            measures: vec![
                JoinMeasureSpec {
                    sheet_id: Some("s2".to_owned()),
                    column: Some("c5".to_owned()),
                    op: MeasureOp::Sum,
                    alias: "order_rev".to_owned(),
                },
                JoinMeasureSpec {
                    sheet_id: Some("s3".to_owned()),
                    column: Some("c2".to_owned()),
                    op: MeasureOp::Sum,
                    alias: "items_total".to_owned(),
                },
            ],
            filters: vec![],
            order: vec![],
            limit: 10,
        }),
    };
    assert_eq!(
        run_query(&cookie_a, &sess_a.csrf_token, &fanout_join)
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    // Enabling aggregate_right_first prevents duplication: exact 270_000 and 220_000!
    let mut safe_preagg = fanout_join;
    if let CrossSheetOperation::Join(ref mut j) = safe_preagg.operation {
        j.joins[0].aggregate_right_first = true;
    }
    let pa_resp = run_query(&cookie_a, &sess_a.csrf_token, &safe_preagg).await?;
    assert_eq!(pa_resp.status(), StatusCode::OK);
    let pa_json = read_json(pa_resp).await?;
    assert_eq!(pa_json["rows"][0]["order_rev"], 270_000);
    assert_eq!(pa_json["rows"][0]["items_total"], 220_000);

    // Composite key join (Orders s2.region + s2.date == Budget s8.region + s8.date).
    let composite_join = WorkbookAnalysisPlan {
        plan_version: WORKBOOK_PLAN_VERSION,
        workbook_id: wb_id,
        revision: 1,
        allow_cached_formulas: false,
        operation: CrossSheetOperation::Join(JoinSpec {
            base_sheet_id: "s2".to_owned(),
            joins: vec![JoinClause {
                join_type: JoinType::Inner,
                right_sheet_id: "s8".to_owned(),
                on: vec![
                    JoinKeyPair {
                        left_sheet_id: "s2".to_owned(),
                        left_column: "c4".to_owned(),
                        right_column: "c1".to_owned(),
                    },
                    JoinKeyPair {
                        left_sheet_id: "s2".to_owned(),
                        left_column: "c3".to_owned(),
                        right_column: "c2".to_owned(),
                    },
                ],
                aggregate_right_first: false,
                right_filters: vec![],
            }],
            confirmed: true,
            dimensions: vec![],
            measures: vec![
                JoinMeasureSpec {
                    sheet_id: Some("s2".to_owned()),
                    column: Some("c5".to_owned()),
                    op: MeasureOp::Sum,
                    alias: "actual".to_owned(),
                },
                JoinMeasureSpec {
                    sheet_id: Some("s8".to_owned()),
                    column: Some("c3".to_owned()),
                    op: MeasureOp::Sum,
                    alias: "budget".to_owned(),
                },
            ],
            filters: vec![],
            order: vec![],
            limit: 10,
        }),
    };
    let comp_resp = run_query(&cookie_a, &sess_a.csrf_token, &composite_join).await?;
    assert_eq!(comp_resp.status(), StatusCode::OK);
    let comp_json = read_json(comp_resp).await?;
    assert_eq!(comp_json["rows"][0]["actual"], 220_000);
    assert_eq!(comp_json["rows"][0]["budget"], 170_000);

    db.close().await;
    Ok(())
}
