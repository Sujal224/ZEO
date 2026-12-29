use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::Row;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeo_backend::auth::{CSRF_HEADER_NAME, IDEMPOTENCY_KEY_HEADER};
use zeo_backend::ingestion_worker::{WorkerStepResult, process_next_job};
use zeo_backend::repositories::auth_repo;
use zeo_backend::{
    AppConfig, AppState, BlobStore, Database, DatabaseStatus, Embedder, LocalBlobStore,
    UnconfiguredEmbedder, UnconfiguredKnowledgeStore, build_router, generate_blob_key,
    issue_session,
};
use zeo_engine::UnavailableEngine;
use zeo_engine::analytics::executor::execute_validated_sql;
use zeo_engine::analytics::importer::{build_snapshot_sqlite, import_workbook_xlsx};
use zeo_engine::analytics::sql_validator::{AuthorizedSchema, SqlValidationLimits};
use zeo_engine::analytics::workbook::{
    WORKBOOK_SNAPSHOT_FORMAT, build_workbook_snapshot_sqlite, verify_workbook_snapshot,
};
use zeo_engine::analytics::{
    AnalyticsError, AnalyticsLimits, AnalyticsPlan, DimensionSpec, DimensionTransform, FilterOp,
    FilterSpec, FilterValue, MeasureOp, MeasureSpec, SnapshotCell,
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

struct SheetSpec<'a> {
    name: &'a str,
    hidden: bool,
    xml: String,
}

fn build_xlsx(
    sheets: &[SheetSpec<'_>],
    date_1904: bool,
    extra_entries: &[(&str, &[u8])],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut wb_sheets_xml = String::new();
    let mut rels_xml = String::new();
    let mut ct_overrides = String::new();

    for (idx, sheet) in sheets.iter().enumerate() {
        let n = idx + 1;
        let state_attr = if sheet.hidden {
            r#" state="hidden""#
        } else {
            ""
        };
        wb_sheets_xml.push_str(&format!(
            r#"<sheet name="{}" sheetId="{n}"{state_attr} r:id="rId{n}"/>"#,
            sheet.name
        ));
        rels_xml.push_str(&format!(
            r#"<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#
        ));
        ct_overrides.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
        ));
    }

    let wb_pr = if date_1904 {
        r#"<workbookPr date1904="1"/>"#
    } else {
        r#"<workbookPr date1904="0"/>"#
    };
    let workbook_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  {wb_pr}
  <sheets>{wb_sheets_xml}</sheets>
</workbook>"#
    );
    let workbook_rels = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  {rels_xml}
</Relationships>"#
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
  {ct_overrides}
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
        for (idx, sheet) in sheets.iter().enumerate() {
            zip.start_file(format!("xl/worksheets/sheet{}.xml", idx + 1), opts)?;
            zip.write_all(sheet.xml.as_bytes())?;
        }
        for (name, content) in extra_entries {
            zip.start_file(*name, opts)?;
            zip.write_all(content)?;
        }
        zip.finish()?;
    }
    Ok(cursor.into_inner())
}

fn simple_sheet_xml(col2: &str, rows: &[(&str, i64)]) -> String {
    let mut body = format!(
        r#"<row r="1"><c r="A1" t="inlineStr"><is><t>Date</t></is></c><c r="B1" t="inlineStr"><is><t>{col2}</t></is></c></row>"#
    );
    for (idx, (date, val)) in rows.iter().enumerate() {
        let r = idx + 2;
        body.push_str(&format!(
            r#"<row r="{r}"><c r="A{r}" t="inlineStr"><is><t>{date}</t></is></c><c r="B{r}"><v>{val}</v></c></row>"#
        ));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>{body}</sheetData>
</worksheet>"#
    )
}

fn build_four_sheet_workbook() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    build_xlsx(
        &[
            SheetSpec {
                name: "Sales",
                hidden: false,
                xml: simple_sheet_xml(
                    "RevenuePaise",
                    &[("2026-01-10", 120_000), ("2026-04-10", 100_000)],
                ),
            },
            SheetSpec {
                name: "Expenses",
                hidden: false,
                xml: simple_sheet_xml(
                    "ExpensesPaise",
                    &[("2026-02-01", 40_000), ("2026-05-01", 35_000)],
                ),
            },
            SheetSpec {
                name: "Targets",
                hidden: false,
                xml: simple_sheet_xml(
                    "TargetPaise",
                    &[("2026-03-01", 150_000), ("2026-06-01", 150_000)],
                ),
            },
            SheetSpec {
                name: "Summary",
                hidden: false,
                xml: simple_sheet_xml("MarginPaise", &[("2026-06-30", 80_000)]),
            },
            SheetSpec {
                name: "InternalSecret",
                hidden: true,
                xml: simple_sheet_xml("SecretPaise", &[("2026-01-01", 999_999)]),
            },
        ],
        false,
        &[],
    )
}

#[tokio::test]
async fn four_sheet_discovery_sealed_snapshot_isolation_and_chat_selection()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDirGuard::new("zeo-wb-4sheet");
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

    let xlsx_bytes = build_four_sheet_workbook()?;
    let boundary = "wb4sheet";
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-wb4-001")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart_body(
                    boundary,
                    "Workbook.xlsx",
                    &xlsx_bytes,
                )))?,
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

    // Verify all 4 visible datasets share one workbook_id, snapshot_key, and snapshot_hash.
    let rows = sqlx::query(
        "SELECT id, workbook_id, sheet_id, sheet_index, snapshot_format, snapshot_key, snapshot_hash
         FROM datasets WHERE owner_id = ? ORDER BY sheet_index ASC",
    )
    .bind(alice.to_string())
    .fetch_all(db.pool())
    .await?;
    assert_eq!(rows.len(), 4);

    let shared_wb_id: String = rows[0].try_get("workbook_id")?;
    let shared_key: String = rows[0].try_get("snapshot_key")?;
    let shared_hash: String = rows[0].try_get("snapshot_hash")?;
    for (idx, row) in rows.iter().enumerate() {
        assert_eq!(row.try_get::<String, _>("workbook_id")?, shared_wb_id);
        assert_eq!(row.try_get::<String, _>("snapshot_key")?, shared_key);
        assert_eq!(row.try_get::<String, _>("snapshot_hash")?, shared_hash);
        assert_eq!(
            row.try_get::<String, _>("snapshot_format")?,
            WORKBOOK_SNAPSHOT_FORMAT
        );
        assert_eq!(row.try_get::<i64, _>("sheet_index")?, idx as i64);
        assert_eq!(
            row.try_get::<String, _>("sheet_id")?,
            format!("s{}", idx + 1)
        );
    }

    // Reopen the shared snapshot bytes read-only and verify cross-sheet authorizer isolation.
    let snap_bytes = blobs
        .get_bytes(&shared_key, Some(&shared_hash), 10 * 1024 * 1024)
        .await?;
    let imported = import_workbook_xlsx(&xlsx_bytes, &AnalyticsLimits::default())?;
    let schemas: Vec<_> = imported.sheets.iter().map(|s| s.schema.clone()).collect();
    verify_workbook_snapshot(&snap_bytes, &schemas).await?;

    let s2_only = AuthorizedSchema::empty().with_table("s2", ["_row_num", "c1", "c2"]);
    let cross_sheet = execute_validated_sql(
        &snap_bytes,
        "SELECT _row_num FROM s1 LIMIT 5",
        &[],
        &s2_only,
        5,
        &AnalyticsLimits::default(),
        &SqlValidationLimits::default(),
        CancellationToken::new(),
    )
    .await;
    assert!(cross_sheet.is_err());

    // Schema API reports workbook metadata, hidden_sheet_count=1, no hidden sheet name leakage.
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
    let schema_raw =
        String::from_utf8(schema_resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(!schema_raw.contains("InternalSecret"));
    let schema_json: Value = serde_json::from_str(&schema_raw)?;
    assert_eq!(schema_json["workbook"]["workbook_id"], shared_wb_id);
    assert_eq!(
        schema_json["workbook"]["snapshot_format"],
        WORKBOOK_SNAPSHOT_FORMAT
    );
    assert_eq!(schema_json["workbook"]["sheet_count"], 4);
    assert_eq!(schema_json["workbook"]["hidden_sheet_count"], 1);
    assert_eq!(schema_json["workbook"]["total_row_count"], 7);
    assert_eq!(schema_json["workbook"]["legacy_upgrade_available"], false);
    assert_eq!(schema_json["relationships"], serde_json::json!([]));
    assert!(
        schema_json["warnings"]
            .as_array()
            .is_some_and(|w| w.iter().any(|v| v == "HIDDEN_SHEETS_EXCLUDED"))
    );

    // Owner B cannot view Owner A's workbook schema.
    let bob_schema = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/documents/{doc_id}/schema"))
                .header("cookie", &cookie_b)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bob_schema.status(), StatusCode::NOT_FOUND);

    // Query each of the 4 sheets individually via POST /api/v1/analytics/query.
    let expected_totals = [220_000_i64, 75_000, 300_000, 80_000];
    for (idx, expected) in expected_totals.iter().enumerate() {
        let ds_id = schema_json["sheets"][idx]["dataset_id"]
            .as_str()
            .ok_or("missing sheet dataset_id")?;
        let plan = AnalyticsPlan {
            dataset_id: ds_id.to_owned(),
            revision: 1,
            sheet_id: format!("s{}", idx + 1),
            dimensions: vec![],
            measures: vec![MeasureSpec {
                column: Some("c2".to_owned()),
                op: MeasureOp::Sum,
                alias: "total".to_owned(),
                filter: None,
            }],
            derived_metrics: vec![],
            filters: vec![FilterSpec {
                column: "c1".to_owned(),
                op: FilterOp::Gte,
                value: Some(FilterValue::Text("2026-01-01".to_owned())),
            }],
            filter_expr: None,
            having: vec![],
            order: vec![],
            limit: 10,
            allow_cached_formulas: false,
        };
        let q_resp = app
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
        assert_eq!(q_resp.status(), StatusCode::OK);
        let q_json = read_json(q_resp).await?;
        assert_eq!(q_json["rows"][0]["total"], *expected);
    }

    // Chat discovery: ambiguous, explicit single sheet, auto-select unique column, hidden/multi/invalid.
    let cv =
        zeo_backend::repositories::conversations_repo::create_conversation(db.pool(), alice, None)
            .await?;

    let send_chat = |key: &str, body: Value| {
        let app = app.clone();
        let cookie = cookie_a.clone();
        let csrf = sess_a.csrf_token.clone();
        let key = key.to_owned();
        async move {
            let req = Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", cookie)
                .header(CSRF_HEADER_NAME, csrf)
                .header(IDEMPOTENCY_KEY_HEADER, key)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?;
            let resp = app.oneshot(req).await?;
            Ok::<_, Box<dyn std::error::Error>>(resp)
        }
    };

    let parse_sse = |raw: &str| -> Result<Vec<Value>, serde_json::Error> {
        raw.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(serde_json::from_str::<Value>)
            .collect()
    };

    // 1. Ambiguous "Count rows" -> clarification listing visible sheets only.
    let resp = send_chat(
        "wb4-ambig",
        serde_json::json!({
            "conversation_id": cv.id, "source_ids": [doc_id], "mode": "analytics",
            "message": "Count rows", "output": ["text", "table"]
        }),
    )
    .await?;
    let raw = String::from_utf8(resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(!raw.contains("InternalSecret"));
    let evs = parse_sse(&raw)?;
    assert!(
        evs.iter().any(|e| e["type"] == "workbook.resolved"),
        "{raw}"
    );
    assert_eq!(
        evs.iter()
            .find(|e| e["type"] == "run.completed")
            .map(|e| &e["outcome"]),
        Some(&serde_json::json!("clarification")),
        "{raw}"
    );
    assert!(raw.contains("Sales (s1)") && raw.contains("Expenses (s2)"));

    // 2. Explicit sheet selection s2 ("Expenses").
    let resp = send_chat(
        "wb4-select-s2",
        serde_json::json!({
            "conversation_id": cv.id, "source_ids": [doc_id], "sheet_ids": ["s2"],
            "mode": "analytics", "message": "Sum expenses for 2026", "output": ["text", "table"]
        }),
    )
    .await?;
    let raw = String::from_utf8(resp.into_body().collect().await?.to_bytes().to_vec())?;
    let evs = parse_sse(&raw)?;
    assert_eq!(
        evs.iter()
            .find(|e| e["type"] == "workbook.resolved")
            .map(|e| &e["selected_sheet_ids"]),
        Some(&serde_json::json!(["s2"])),
        "{raw}"
    );
    assert_eq!(
        evs.iter()
            .find(|e| e["type"] == "table")
            .map(|e| &e["totalMinorUnits"]),
        Some(&serde_json::json!(75000)),
        "{raw}"
    );
    assert_eq!(
        evs.iter()
            .find(|e| e["type"] == "run.completed")
            .map(|e| &e["outcome"]),
        Some(&serde_json::json!("answer")),
        "{raw}"
    );

    // 3. Auto-select unambiguous sheet s3 ("Targets") without sheet_ids.
    let resp = send_chat(
        "wb4-auto-s3",
        serde_json::json!({
            "conversation_id": cv.id, "source_ids": [doc_id],
            "mode": "analytics", "message": "Sum target for 2026", "output": ["text", "table"]
        }),
    )
    .await?;
    let raw = String::from_utf8(resp.into_body().collect().await?.to_bytes().to_vec())?;
    let evs = parse_sse(&raw)?;
    assert_eq!(
        evs.iter()
            .find(|e| e["type"] == "workbook.resolved")
            .map(|e| &e["selected_sheet_ids"]),
        Some(&serde_json::json!(["s3"])),
        "{raw}"
    );
    assert_eq!(
        evs.iter()
            .find(|e| e["type"] == "table")
            .map(|e| &e["totalMinorUnits"]),
        Some(&serde_json::json!(300000)),
        "{raw}"
    );
    assert_eq!(
        evs.iter()
            .find(|e| e["type"] == "run.completed")
            .map(|e| &e["outcome"]),
        Some(&serde_json::json!("answer")),
        "{raw}"
    );

    // 4. Hidden/missing sheet ID s5 -> clarification listing visible sheets.
    let resp = send_chat(
        "wb4-hidden",
        serde_json::json!({
            "conversation_id": cv.id, "source_ids": [doc_id], "sheet_ids": ["s5"],
            "mode": "analytics", "message": "Count rows", "output": ["text", "table"]
        }),
    )
    .await?;
    let raw = String::from_utf8(resp.into_body().collect().await?.to_bytes().to_vec())?;
    let evs = parse_sse(&raw)?;
    assert_eq!(
        evs.iter()
            .find(|e| e["type"] == "run.completed")
            .map(|e| &e["outcome"]),
        Some(&serde_json::json!("clarification")),
        "{raw}"
    );
    assert!(!raw.contains("InternalSecret"));

    // 5. Multiple sheets selected -> honest 4.5.1 clarification.
    let resp = send_chat(
        "wb4-multi",
        serde_json::json!({
            "conversation_id": cv.id, "source_ids": [doc_id], "sheet_ids": ["s1", "s2"],
            "mode": "analytics", "message": "Count rows", "output": ["text", "table"]
        }),
    )
    .await?;
    let raw = String::from_utf8(resp.into_body().collect().await?.to_bytes().to_vec())?;
    let evs = parse_sse(&raw)?;
    assert_eq!(
        evs.iter()
            .find(|e| e["type"] == "run.completed")
            .map(|e| &e["outcome"]),
        Some(&serde_json::json!("clarification")),
        "{raw}"
    );

    // 6. Malformed sheet_ids rejected with 400.
    let bad = send_chat(
        "wb4-bad-sheet",
        serde_json::json!({
            "conversation_id": cv.id, "source_ids": [doc_id], "sheet_ids": ["s1; DROP TABLE s1"],
            "mode": "analytics", "message": "Count rows", "output": ["text", "table"]
        }),
    )
    .await?;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    db.close().await;
    Ok(())
}

#[tokio::test]
async fn excel_1904_dates_and_unsafe_layouts_are_handled_strictly()
-> Result<(), Box<dyn std::error::Error>> {
    let limits = AnalyticsLimits::default();

    // Excel 1904 serial 44562 == 2026-01-02 (44562 - 24107 = 20455 unix days).
    let sheet_1904 = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Date</t></is></c><c r="B1" t="inlineStr"><is><t>RevenuePaise</t></is></c></row>
    <row r="2"><c r="A2" t="n"><v>44562</v></c><c r="B2"><v>1000</v></c></row>
  </sheetData>
</worksheet>"#;
    let xlsx_1904 = build_xlsx(
        &[SheetSpec {
            name: "MacSheet",
            hidden: false,
            xml: sheet_1904.to_owned(),
        }],
        true,
        &[],
    )?;
    let wb = import_workbook_xlsx(&xlsx_1904, &limits)?;
    assert_eq!(wb.date_system, "excel-1904");
    assert_eq!(wb.sheets[0].schema.date_system, "excel-1904");
    assert_eq!(wb.sheets[0].rows[0].1[0], SnapshotCell::Integer(44562));

    // Verify ExcelDate serial conversion for 1904 date style when calamine detects date format.
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="1"><font/></fonts>
  <fills count="1"><fill/></fills>
  <borders count="1"><border/></borders>
  <cellXfs count="2">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
    <xf numFmtId="14" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>"#;
    let styled_sheet = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Date</t></is></c><c r="B1" t="inlineStr"><is><t>RevenuePaise</t></is></c></row>
    <row r="2"><c r="A2" s="1"><v>44562</v></c><c r="B2"><v>1000</v></c></row>
  </sheetData>
</worksheet>"#;
    let styled_xlsx = build_xlsx(
        &[SheetSpec {
            name: "MacDates",
            hidden: false,
            xml: styled_sheet.to_owned(),
        }],
        true,
        &[("xl/styles.xml", styles_xml.as_bytes())],
    )?;
    let styled_wb = import_workbook_xlsx(&styled_xlsx, &limits)?;
    assert_eq!(
        styled_wb.sheets[0].rows[0].1[0],
        SnapshotCell::Text("2026-01-02".to_owned())
    );

    // Hidden row rejected.
    let hidden_row_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Date</t></is></c></row>
    <row r="2" hidden="1"><c r="A2" t="inlineStr"><is><t>2026-01-02</t></is></c></row>
  </sheetData>
</worksheet>"#;
    let hidden_row_xlsx = build_xlsx(
        &[SheetSpec {
            name: "S1",
            hidden: false,
            xml: hidden_row_xml.to_owned(),
        }],
        false,
        &[],
    )?;
    assert!(matches!(
        import_workbook_xlsx(&hidden_row_xlsx, &limits),
        Err(AnalyticsError::AmbiguousSchema { .. })
    ));

    // Hidden column rejected.
    let hidden_col_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cols><col min="2" max="2" hidden="1"/></cols>
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Date</t></is></c></row>
  </sheetData>
</worksheet>"#;
    let hidden_col_xlsx = build_xlsx(
        &[SheetSpec {
            name: "S1",
            hidden: false,
            xml: hidden_col_xml.to_owned(),
        }],
        false,
        &[],
    )?;
    assert!(matches!(
        import_workbook_xlsx(&hidden_col_xlsx, &limits),
        Err(AnalyticsError::AmbiguousSchema { .. })
    ));

    // Merged cell rejected.
    let merged_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Date</t></is></c></row>
  </sheetData>
  <mergeCells count="1"><mergeCell ref="A1:B1"/></mergeCells>
</worksheet>"#;
    let merged_xlsx = build_xlsx(
        &[SheetSpec {
            name: "S1",
            hidden: false,
            xml: merged_xml.to_owned(),
        }],
        false,
        &[],
    )?;
    assert!(matches!(
        import_workbook_xlsx(&merged_xlsx, &limits),
        Err(AnalyticsError::AmbiguousSchema { .. })
    ));

    // Macros and external workbook links rejected.
    let macro_xlsx = build_xlsx(
        &[SheetSpec {
            name: "S1",
            hidden: false,
            xml: simple_sheet_xml("Amount", &[("2026-01-01", 10)]),
        }],
        false,
        &[("xl/vbaProject.bin", b"vba")],
    )?;
    assert!(matches!(
        import_workbook_xlsx(&macro_xlsx, &limits),
        Err(AnalyticsError::MalformedSpreadsheet { .. })
    ));

    let ext_xlsx = build_xlsx(
        &[SheetSpec {
            name: "S1",
            hidden: false,
            xml: simple_sheet_xml("Amount", &[("2026-01-01", 10)]),
        }],
        false,
        &[("xl/externalLinks/externalLink1.xml", b"<externalLink/>")],
    )?;
    assert!(matches!(
        import_workbook_xlsx(&ext_xlsx, &limits),
        Err(AnalyticsError::MalformedSpreadsheet { .. })
    ));

    // Snapshot verifier rejects tampered row counts.
    let sealed = build_workbook_snapshot_sqlite(&wb.sheets).await?;
    let mut bad_schema = wb.sheets[0].schema.clone();
    bad_schema.row_count = 99;
    assert!(
        verify_workbook_snapshot(&sealed.sqlite_bytes, &[bad_schema])
            .await
            .is_err()
    );

    Ok(())
}

#[tokio::test]
async fn legacy_snapshot_upgrade_succeeds_and_retains_prior_revision_on_failure()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDirGuard::new("zeo-wb-legacy");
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

    // Seed a legacy revision 1 (no `workbooks` row, `legacy-single-sheet-v1`) backed by a 4-sheet blob.
    let xlsx_bytes = build_four_sheet_workbook()?;
    let imported = import_workbook_xlsx(&xlsx_bytes, &AnalyticsLimits::default())?;
    let legacy_snap = build_snapshot_sqlite(&imported.sheets[0]).await?;
    let orig_blob_key = generate_blob_key("doc");
    let orig_hash = zeo_engine::util::sha256_hex(&xlsx_bytes);
    let legacy_snap_key = generate_blob_key("snap");
    blobs
        .put_bytes(&orig_blob_key, &xlsx_bytes, 10 * 1024 * 1024)
        .await?;
    blobs
        .put_bytes(
            &legacy_snap_key,
            &legacy_snap.sqlite_bytes,
            10 * 1024 * 1024,
        )
        .await?;

    let now = "2026-12-20T00:00:00Z";
    sqlx::query(
        "INSERT INTO documents (id, owner_id, kind, display_name, active_revision, visibility, created_at, updated_at)
         VALUES ('doc_legacy', ?, 'xlsx', 'Legacy.xlsx', 1, 'active', ?, ?)",
    )
    .bind(alice.to_string())
    .bind(now)
    .bind(now)
    .execute(db.pool())
    .await?;
    sqlx::query(
        "INSERT INTO revisions (id, document_id, owner_id, revision_number, content_hash, parser_profile, blob_key, import_state, page_or_row_count, created_at, updated_at)
         VALUES ('rev_legacy_1', 'doc_legacy', ?, 1, ?, 'xlsx-v1', ?, 'ready', 2, ?, ?)",
    )
    .bind(alice.to_string())
    .bind(&orig_hash)
    .bind(&orig_blob_key)
    .bind(now)
    .bind(now)
    .execute(db.pool())
    .await?;
    let legacy_schema_json = serde_json::to_string(&imported.sheets[0].schema)?;
    sqlx::query(
        "INSERT INTO datasets (id, revision_id, owner_id, sheet_id, sheet_name, schema_json, snapshot_key, snapshot_hash, row_count, warnings_json, created_at)
         VALUES ('ds_legacy_1', 'rev_legacy_1', ?, 's1', 'Sales', ?, ?, ?, 2, '[]', ?)",
    )
    .bind(alice.to_string())
    .bind(&legacy_schema_json)
    .bind(&legacy_snap_key)
    .bind(&legacy_snap.sha256_hex)
    .bind(now)
    .execute(db.pool())
    .await?;

    // Schema reports legacy_upgrade_available: true and legacy revision still answers queries.
    let s1 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/documents/doc_legacy/schema")
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    let s1_json = read_json(s1).await?;
    assert_eq!(
        s1_json["workbook"]["snapshot_format"],
        "legacy-single-sheet-v1"
    );
    assert_eq!(s1_json["workbook"]["legacy_upgrade_available"], true);
    assert_eq!(s1_json["sheets"].as_array().map(Vec::len), Some(1));

    // Wrong owner cannot trigger upgrade -> 404.
    let bob_up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents/doc_legacy/reindex")
                .header("cookie", &cookie_b)
                .header(CSRF_HEADER_NAME, &sess_b.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-up-bob")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"expected_active_revision":1}"#))?,
        )
        .await?;
    assert_eq!(bob_up.status(), StatusCode::NOT_FOUND);

    // Stale expected_active_revision -> 409.
    let stale_up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents/doc_legacy/reindex")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-up-stale")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"expected_active_revision":99}"#))?,
        )
        .await?;
    assert_eq!(stale_up.status(), StatusCode::CONFLICT);

    // Authorized upgrade from original blob -> rev 2 sealed workbook-sqlite-v1 with all 4 sheets!
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents/doc_legacy/reindex")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-up-ok")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"expected_active_revision":1}"#))?,
        )
        .await?;
    assert_eq!(up.status(), StatusCode::ACCEPTED);
    let step = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::new(UnconfiguredKnowledgeStore),
        Arc::new(UnconfiguredEmbedder::default()) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(step, WorkerStepResult::Published { .. }));

    let s2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/documents/doc_legacy/schema")
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    let s2_json = read_json(s2).await?;
    assert_eq!(s2_json["workbook"]["revision_number"], 2);
    assert_eq!(
        s2_json["workbook"]["snapshot_format"],
        WORKBOOK_SNAPSHOT_FORMAT
    );
    assert_eq!(s2_json["workbook"]["legacy_upgrade_available"], false);
    assert_eq!(s2_json["workbook"]["sheet_count"], 4);
    assert_eq!(s2_json["workbook"]["hidden_sheet_count"], 1);
    assert_eq!(s2_json["sheets"].as_array().map(Vec::len), Some(4));

    // Seed a failing upgrade (corrupt original blob) and confirm active revision stays at 1.
    let bad_blob_key = generate_blob_key("doc");
    let bad_bytes = b"PK\x03\x04corrupted";
    let bad_hash = zeo_engine::util::sha256_hex(bad_bytes);
    blobs.put_bytes(&bad_blob_key, bad_bytes, 1024).await?;
    sqlx::query(
        "INSERT INTO documents (id, owner_id, kind, display_name, active_revision, visibility, created_at, updated_at)
         VALUES ('doc_bad_up', ?, 'xlsx', 'BadUpgrade.xlsx', 1, 'active', ?, ?)",
    )
    .bind(alice.to_string())
    .bind(now)
    .bind(now)
    .execute(db.pool())
    .await?;
    sqlx::query(
        "INSERT INTO revisions (id, document_id, owner_id, revision_number, content_hash, parser_profile, blob_key, import_state, page_or_row_count, created_at, updated_at)
         VALUES ('rev_bad_1', 'doc_bad_up', ?, 1, ?, 'xlsx-v1', ?, 'ready', 2, ?, ?)",
    )
    .bind(alice.to_string())
    .bind(&bad_hash)
    .bind(&bad_blob_key)
    .bind(now)
    .bind(now)
    .execute(db.pool())
    .await?;
    sqlx::query(
        "INSERT INTO datasets (id, revision_id, owner_id, sheet_id, sheet_name, schema_json, snapshot_key, snapshot_hash, row_count, warnings_json, created_at)
         VALUES ('ds_bad_1', 'rev_bad_1', ?, 's1', 'Sales', ?, ?, ?, 2, '[]', ?)",
    )
    .bind(alice.to_string())
    .bind(&legacy_schema_json)
    .bind(&legacy_snap_key)
    .bind(&legacy_snap.sha256_hex)
    .bind(now)
    .execute(db.pool())
    .await?;

    let fail_up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents/doc_bad_up/reindex")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-up-fail")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"expected_active_revision":1}"#))?,
        )
        .await?;
    assert_eq!(fail_up.status(), StatusCode::ACCEPTED);
    let fail_step = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::new(UnconfiguredKnowledgeStore),
        Arc::new(UnconfiguredEmbedder::default()) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(fail_step, WorkerStepResult::Failed { .. }));

    // Prior active revision 1 remains intact and queryable!
    let active_rev: i64 =
        sqlx::query_scalar("SELECT active_revision FROM documents WHERE id = 'doc_bad_up'")
            .fetch_one(db.pool())
            .await?;
    assert_eq!(active_rev, 1);

    let legacy_plan = AnalyticsPlan {
        dataset_id: "ds_bad_1".to_owned(),
        revision: 1,
        sheet_id: "s1".to_owned(),
        dimensions: vec![DimensionSpec {
            column: "c1".to_owned(),
            transform: DimensionTransform::CalendarQuarter,
        }],
        measures: vec![MeasureSpec {
            column: Some("c2".to_owned()),
            op: MeasureOp::Sum,
            alias: "rev".to_owned(),
            filter: None,
        }],
        derived_metrics: vec![],
        filters: vec![],
        filter_expr: None,
        having: vec![],
        order: vec![],
        limit: 10,
        allow_cached_formulas: false,
    };
    let still_ok = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/query")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_string(&legacy_plan)?))?,
        )
        .await?;
    assert_eq!(still_ok.status(), StatusCode::OK);

    db.close().await;
    Ok(())
}
