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
use zeo_engine::analytics::compiler::compile_plan;
use zeo_engine::analytics::executor::execute_compiled_query;
use zeo_engine::analytics::importer::{build_snapshot_sqlite, import_csv, import_xlsx};
use zeo_engine::analytics::{
    AnalyticsError, AnalyticsLimits, AnalyticsPlan, DimensionSpec, DimensionTransform, FilterOp,
    FilterSpec, FilterValue, MeasureOp, MeasureSpec, OrderSpec, SortDirection,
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

/// Build a real minimal standards-compliant OOXML `.xlsx` archive containing `Sales` sheet
/// matching the exact acceptance fixture in `Agent.md` Section 10.
fn build_sales_xlsx(include_formula_cell: bool) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let formula_row = if include_formula_cell {
        r#"<row r="8"><c r="A8" t="inlineStr"><is><t>2026-06-15</t></is></c><c r="B8"><f>SQRT(B4)</f><v>100000</v></c></row>"#
    } else {
        ""
    };
    let sheet_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Date</t></is></c>
      <c r="B1" t="inlineStr"><is><t>RevenuePaise</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>2026-01-02</t></is></c>
      <c r="B2"><v>125050</v></c>
    </row>
    <row r="3">
      <c r="A3" t="inlineStr"><is><t>2026-03-31</t></is></c>
      <c r="B3"><v>-5050</v></c>
    </row>
    <row r="4">
      <c r="A4" t="inlineStr"><is><t>2026-04-01</t></is></c>
      <c r="B4"><v>80000</v></c>
    </row>
    <row r="5">
      <c r="A5" t="inlineStr"><is><t>2026-06-30</t></is></c>
      <c r="B5"><v>20000</v></c>
    </row>
    <row r="6">
      <c r="A6" t="inlineStr"><is><t>2027-01-01</t></is></c>
      <c r="B6"><v>990000</v></c>
    </row>
    <row r="7">
      <c r="A7" t="inlineStr"><is><t>2026-05-14</t></is></c>
    </row>
    {formula_row}
  </sheetData>
</worksheet>"#
    );

    let workbook_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Sales" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;

    let workbook_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#;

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
        zip.start_file("xl/worksheets/sheet1.xml", opts)?;
        zip.write_all(sheet_xml.as_bytes())?;
        zip.finish()?;
    }
    Ok(cursor.into_inner())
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

fn sales_2026_quarter_plan(dataset_id: &str) -> AnalyticsPlan {
    AnalyticsPlan {
        dataset_id: dataset_id.to_owned(),
        revision: 1,
        sheet_id: "s1".to_owned(),
        dimensions: vec![DimensionSpec {
            column: "c1".to_owned(),
            transform: DimensionTransform::CalendarQuarter,
        }],
        measures: vec![MeasureSpec {
            column: Some("c2".to_owned()),
            op: MeasureOp::Sum,
            alias: "revenue_paise".to_owned(),
            filter: None,
        }],
        derived_metrics: vec![],
        filters: vec![
            FilterSpec {
                column: "c1".to_owned(),
                op: FilterOp::Gte,
                value: Some(FilterValue::Text("2026-01-01".to_owned())),
            },
            FilterSpec {
                column: "c1".to_owned(),
                op: FilterOp::Lt,
                value: Some(FilterValue::Text("2027-01-01".to_owned())),
            },
        ],
        order: vec![OrderSpec {
            field: "quarter".to_owned(),
            direction: SortDirection::Asc,
        }],
        filter_expr: None,
        having: vec![],
        limit: 20,
        allow_cached_formulas: false,
    }
}

#[tokio::test]
async fn sales_xlsx_acceptance_fixture_matches_paise_exactly()
-> Result<(), Box<dyn std::error::Error>> {
    let xlsx_bytes = build_sales_xlsx(false)?;
    let limits = AnalyticsLimits::default();
    let sheets = import_xlsx(&xlsx_bytes, &limits)?;
    assert_eq!(sheets.len(), 1);
    let sheet = &sheets[0];

    assert_eq!(sheet.schema.sheet_id, "s1");
    assert_eq!(sheet.schema.sheet_name, "Sales");
    assert_eq!(sheet.schema.range, "A1:B7");
    assert_eq!(sheet.schema.row_count, 6);
    assert!(!sheet.schema.has_formulas);
    assert_eq!(sheet.schema.columns[0].id, "c1");
    assert_eq!(sheet.schema.columns[0].original_name, "Date");
    assert_eq!(sheet.schema.columns[1].id, "c2");
    assert_eq!(sheet.schema.columns[1].original_name, "RevenuePaise");
    assert_eq!(sheet.schema.columns[1].currency.as_deref(), Some("INR"));
    assert_eq!(sheet.schema.columns[1].minor_unit_digits, Some(2));
    assert_eq!(sheet.schema.columns[1].null_count, 1);

    let sealed = build_snapshot_sqlite(sheet).await?;
    let plan = sales_2026_quarter_plan("ds_sales");
    let compiled = compile_plan(&plan, &sheet.schema, &limits)?;
    let res = execute_compiled_query(
        &sealed.sqlite_bytes,
        &plan,
        &compiled,
        sheet.warnings.clone(),
        &limits,
    )
    .await?;

    // Q3 and Q4 have no observations -> only Q1 and Q2 emitted (gaps preserved!).
    assert_eq!(res.rows.len(), 2);
    assert!(!res.truncated);
    assert_eq!(res.rows_matched, 5);

    assert_eq!(res.rows[0]["quarter"], "2026-Q1");
    assert_eq!(res.rows[0]["revenue_paise"], 120_000);
    assert_eq!(res.rows[0]["rows_matched"], 2);
    assert_eq!(res.rows[0]["amounts_counted"], 2);

    assert_eq!(res.rows[1]["quarter"], "2026-Q2");
    assert_eq!(res.rows[1]["revenue_paise"], 100_000);
    assert_eq!(res.rows[1]["rows_matched"], 3);
    assert_eq!(res.rows[1]["amounts_counted"], 2);

    let total: i64 = res
        .rows
        .iter()
        .filter_map(|r| r["revenue_paise"].as_i64())
        .sum();
    let total_amounts: i64 = res
        .rows
        .iter()
        .filter_map(|r| r["amounts_counted"].as_i64())
        .sum();
    assert_eq!(total, 220_000);
    assert_eq!(total_amounts, 4);

    // SQL injection / unsafe identifiers rejected by compiler
    let mut bad_col = plan.clone();
    bad_col.measures[0].column = Some("c2; DROP TABLE s1;--".to_owned());
    assert!(matches!(
        compile_plan(&bad_col, &sheet.schema, &limits),
        Err(AnalyticsError::InvalidPlan { .. })
    ));

    let mut bad_alias = plan.clone();
    bad_alias.measures[0].alias = "x; SELECT 1".to_owned();
    assert!(matches!(
        compile_plan(&bad_alias, &sheet.schema, &limits),
        Err(AnalyticsError::InvalidPlan { .. })
    ));

    let mut bad_sheet = plan;
    bad_sheet.sheet_id = "sqlite_master".to_owned();
    assert!(matches!(
        compile_plan(&bad_sheet, &sheet.schema, &limits),
        Err(AnalyticsError::InvalidPlan { .. })
    ));

    Ok(())
}

#[tokio::test]
async fn formula_guard_csv_warnings_and_leading_zeros_work()
-> Result<(), Box<dyn std::error::Error>> {
    let limits = AnalyticsLimits::default();

    // Formula cells are refused by default until user opts in via allow_cached_formulas.
    let formula_xlsx = build_sales_xlsx(true)?;
    let f_sheets = import_xlsx(&formula_xlsx, &limits)?;
    assert!(f_sheets[0].schema.has_formulas);
    assert!(
        f_sheets[0]
            .warnings
            .iter()
            .any(|w| w.starts_with("FORMULA_CELLS_DETECTED:"))
    );

    let plan = sales_2026_quarter_plan("ds_formula");
    assert!(matches!(
        compile_plan(&plan, &f_sheets[0].schema, &limits),
        Err(AnalyticsError::UnsupportedFormula { .. })
    ));

    let mut allowed = plan;
    allowed.allow_cached_formulas = true;
    assert!(compile_plan(&allowed, &f_sheets[0].schema, &limits).is_ok());

    // CSV keeps postal codes with leading zeros as strings and flags subtotal + mixed currency.
    let csv_bytes =
        b"PostalCode,AmountNote,AmountNote\n01234,$100,ok\nTotal,\"\xE2\x82\xB9200\",ok\n";
    let csv_sheets = import_csv(csv_bytes, &limits)?;
    let csv_sheet = &csv_sheets[0];
    assert_eq!(
        csv_sheet.schema.columns[0].col_type,
        zeo_engine::analytics::ColumnType::String
    );
    assert!(
        csv_sheet
            .warnings
            .iter()
            .any(|w| w.starts_with("DUPLICATE_HEADER:"))
    );
    assert!(
        csv_sheet
            .warnings
            .iter()
            .any(|w| w == "MIXED_CURRENCY_DETECTED")
    );
    assert!(
        csv_sheet
            .warnings
            .iter()
            .any(|w| w == "POSSIBLE_SUBTOTAL_ROW")
    );

    Ok(())
}

#[tokio::test]
async fn end_to_end_xlsx_upload_ingest_and_analytics_query_endpoint()
-> Result<(), Box<dyn std::error::Error>> {
    exercise_sheet_chat("Sales.xlsx", &build_sales_xlsx(false)?).await
}

#[tokio::test]
async fn end_to_end_csv_chat() -> Result<(), Box<dyn std::error::Error>> {
    exercise_sheet_chat("Sales.csv",b"Date,RevenuePaise\n2026-01-02,125050\n2026-03-31,-5050\n2026-04-01,80000\n2026-06-30,20000\n2027-01-01,990000\n2026-05-14,\n").await
}

async fn exercise_sheet_chat(
    filename: &str,
    bytes: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDirGuard::new("zeo-analytics-e2e");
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

    // Session reports honest analytics_execution: true when BlobStore + DB are ready.
    let sess_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/session")
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(
        read_json(sess_resp).await?["features"]["analytics_execution"],
        true
    );

    // Upload a synthetic workbook or CSV.
    let boundary = "xlsxboundary1";
    let body = multipart_body(boundary, filename, bytes);
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-xlsx-001")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body))?,
        )
        .await?;
    assert_eq!(up.status(), StatusCode::ACCEPTED);
    let doc_id = read_json(up).await?["document_id"]
        .as_str()
        .ok_or("missing doc_id")?
        .to_owned();

    // Run worker once (no Embedder needed for spreadsheets!) -> publishes snapshot & dataset row!
    let step = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::new(UnconfiguredKnowledgeStore),
        Arc::new(UnconfiguredEmbedder::default()) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(step, WorkerStepResult::Published { .. }));

    // Fetch schema preview to get generated dataset_id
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
    let ds_id = schema_json["sheets"][0]["dataset_id"]
        .as_str()
        .ok_or("missing dataset_id")?
        .to_owned();

    let plan = sales_2026_quarter_plan(&ds_id);

    // Owner B cannot query Owner A's dataset -> 404
    let bob_q = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/query")
                .header("cookie", &cookie_b)
                .header(CSRF_HEADER_NAME, &sess_b.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_string(&plan)?))?,
        )
        .await?;
    assert_eq!(bob_q.status(), StatusCode::NOT_FOUND);

    // Owner A runs typed analytics query -> exact paise [120000, 100000]
    let alice_q = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/query")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_string(&plan)?))?,
        )
        .await?;
    assert_eq!(alice_q.status(), StatusCode::OK);
    let q_json = read_json(alice_q).await?;
    assert_eq!(q_json["compiler_version"], "analytics-sql-v1");
    assert_eq!(q_json["rows"][0]["revenue_paise"], 120_000);
    assert_eq!(q_json["rows"][1]["revenue_paise"], 100_000);
    assert_eq!(q_json["rows_matched"], 5);
    assert_eq!(q_json["truncated"], false);

    let cv =
        zeo_backend::repositories::conversations_repo::create_conversation(db.pool(), alice, None)
            .await?;
    for (mode, question) in [
        ("auto", "Chart revenue by calendar quarter for 2026."),
        ("analytics", "Explain revenue by quarter for 2026"),
        ("mixed", "Chart quarterly revenue in 2026"),
        (
            "unsupported",
            "Revenue by quarter for 2026 excluding refunds",
        ),
    ] {
        let payload = serde_json::json!({"conversation_id":cv.id,"source_ids":[doc_id],"mode":if mode=="unsupported"{"auto"}else{mode},"message":question,"output":["text","table","chart"]});
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/chat")
                    .header("cookie", &cookie_a)
                    .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                    .header(IDEMPOTENCY_KEY_HEADER, format!("sheet-chat-{mode}"))
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let raw = String::from_utf8(response.into_body().collect().await?.to_bytes().to_vec())?;
        let events = raw
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        let frame = |kind: &str| {
            events
                .iter()
                .find(|v| v["type"] == kind)
                .ok_or("missing frame")
        };
        if mode == "unsupported" {
            assert_eq!(frame("run.completed")?["outcome"], "clarification");
            assert!(frame("table").is_err());
            continue;
        }
        assert_eq!(frame("run.completed")?["outcome"], "answer", "{raw}");
        let table = frame("table")?;
        assert_eq!(table["rows"][0]["metric"], 120000);
        assert_eq!(table["rows"][1]["metric"], 100000);
        assert_eq!(table["totalMinorUnits"], 220000);
        assert_eq!(table["rowsMatched"], 5);
        assert_eq!(table["amountsCounted"], 4);
        assert_eq!(frame("chart")?["result_id"], table["result_id"]);
        assert_eq!(frame("chart")?["spec"]["categories"][3], "2026-Q4");
        assert_eq!(frame("citation")?["result_id"], table["result_id"]);
        assert!(raw.contains("₹2,200.00"));
        let path = format!(
            "/api/v1/runs/{}/results/{}",
            table["run_id"].as_str().ok_or("run")?,
            table["result_id"].as_str().ok_or("result")?
        );
        for (cookie, status) in [
            (&cookie_a, StatusCode::OK),
            (&cookie_b, StatusCode::NOT_FOUND),
        ] {
            assert_eq!(
                app.clone()
                    .oneshot(
                        Request::builder()
                            .uri(&path)
                            .header("cookie", cookie)
                            .body(Body::empty())?
                    )
                    .await?
                    .status(),
                status
            );
        }
    }
    let history = zeo_backend::repositories::conversations_repo::get_conversation_with_messages(
        db.pool(),
        alice,
        &cv.id,
        20,
        0,
    )
    .await?;
    assert_eq!(
        history.messages[1].reports[0]["table"]["totalMinorUnits"],
        220000
    );
    assert_eq!(history.messages[1].citations[0]["ref"], "S1");
    let delete = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/documents/{doc_id}"))
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(delete.status(), StatusCode::ACCEPTED);
    let hidden = zeo_backend::repositories::conversations_repo::get_conversation_with_messages(
        db.pool(),
        alice,
        &cv.id,
        20,
        0,
    )
    .await?;
    assert!(hidden.messages[1].reports.is_empty());
    assert!(hidden.messages[1].citations.is_empty());
    let table = &history.messages[1].reports[0]["table"];
    assert!(
        zeo_backend::repositories::runs_repo::get_run_result(
            db.pool(),
            alice,
            history.messages[1].run_id.as_deref().ok_or("run")?,
            table["result_id"].as_str().ok_or("result")?
        )
        .await
        .is_err()
    );
    db.close().await;
    Ok(())
}
