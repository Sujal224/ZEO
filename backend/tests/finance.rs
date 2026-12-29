//! Phase 4.5.5 end-to-end backend tests: verified `POST /api/v1/analytics/finance`
//! (profitability, budget variance, XNPV/XIRR, sensitivity, owner/CSRF isolation),
//! safe `=XIRR`/`=XNPV` XLSX formula recalculation, and `financial.summary` SSE frames.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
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
use zeo_engine::analytics::importer::import_workbook_xlsx;
use zeo_engine::analytics::{AnalyticsLimits, FormulaColumnStatus};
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

struct SheetPart<'a> {
    name: &'a str,
    xml: String,
}

fn build_xlsx(sheets: &[SheetPart<'_>]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default();

        let mut ct_overrides = String::new();
        let mut wb_sheets = String::new();
        let mut wb_rels = String::new();
        for (idx, sheet) in sheets.iter().enumerate() {
            let n = idx + 1;
            ct_overrides.push_str(&format!(
                r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
            ));
            wb_sheets.push_str(&format!(
                r#"<sheet name="{}" sheetId="{n}" r:id="rId{n}"/>"#,
                sheet.name
            ));
            wb_rels.push_str(&format!(
                r#"<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#
            ));
        }

        zip.start_file("[Content_Types].xml", opts)?;
        zip.write_all(
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  {ct_overrides}
</Types>"#
            )
            .as_bytes(),
        )?;

        zip.start_file("_rels/.rels", opts)?;
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        )?;

        zip.start_file("xl/workbook.xml", opts)?;
        zip.write_all(
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>{wb_sheets}</sheets>
</workbook>"#
            )
            .as_bytes(),
        )?;

        zip.start_file("xl/_rels/workbook.xml.rels", opts)?;
        zip.write_all(
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  {wb_rels}
</Relationships>"#
            )
            .as_bytes(),
        )?;

        for (idx, sheet) in sheets.iter().enumerate() {
            let n = idx + 1;
            zip.start_file(format!("xl/worksheets/sheet{n}.xml"), opts)?;
            zip.write_all(sheet.xml.as_bytes())?;
        }

        zip.finish()?;
    }
    Ok(buf.into_inner())
}

#[tokio::test]
async fn finance_endpoint_formula_xirr_and_chat_financial_summary_sse_work()
-> Result<(), Box<dyn std::error::Error>> {
    // Sheet 1: PnL with refund preserved (-₹5,000 + ₹105,000 = ₹100,000 net revenue),
    // ₹60,000 COGS -> ₹40,000 Gross Profit & 40.00% Gross Margin,
    // ₹92,000 Actual vs ₹80,000 Budget -> +₹12,000 & +15.00% overspend!
    let pnl_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Item</t></is></c>
      <c r="B1" t="inlineStr"><is><t>RevenuePaise</t></is></c>
      <c r="C1" t="inlineStr"><is><t>CogsPaise</t></is></c>
      <c r="D1" t="inlineStr"><is><t>ActualPaise</t></is></c>
      <c r="E1" t="inlineStr"><is><t>BudgetPaise</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>Sales</t></is></c>
      <c r="B2"><v>10500000</v></c>
      <c r="C2"><v>6000000</v></c>
      <c r="D2"><v>9200000</v></c>
      <c r="E2"><v>8000000</v></c>
    </row>
    <row r="3">
      <c r="A3" t="inlineStr"><is><t>Refund</t></is></c>
      <c r="B3"><v>-500000</v></c>
      <c r="C3"><v>0</v></c>
      <c r="D3"><v>0</v></c>
      <c r="E3"><v>0</v></c>
    </row>
  </sheetData>
</worksheet>"#;

    // Sheet 2: Dated CashFlows + formula column verifying XIRR and XNPV inside formula engine!
    let cf_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Date</t></is></c>
      <c r="B1" t="inlineStr"><is><t>CashFlow</t></is></c>
      <c r="C1" t="inlineStr"><is><t>FormulaMetric</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>2025-01-01</t></is></c>
      <c r="B2"><v>-100000</v></c>
      <c r="C2"><f>ROUND(XIRR(B2:B3,A2:A3)*100,2)</f><v>10</v></c>
    </row>
    <row r="3">
      <c r="A3" t="inlineStr"><is><t>2026-01-01</t></is></c>
      <c r="B3"><v>110000</v></c>
      <c r="C3"><f>ROUND(XNPV(10%,B2:B3,A2:A3),2)</f><v>0</v></c>
    </row>
  </sheetData>
</worksheet>"#;

    let xlsx = build_xlsx(&[
        SheetPart {
            name: "PnL",
            xml: pnl_xml.to_owned(),
        },
        SheetPart {
            name: "CashFlows",
            xml: cf_xml.to_owned(),
        },
    ])?;

    // First verify =XIRR(...) and =XNPV(...) evaluate cleanly as Verified in the formula engine!
    let wb = import_workbook_xlsx(&xlsx, &AnalyticsLimits::default())?;
    assert_eq!(
        wb.sheets[1].schema.columns[2].formula_status,
        FormulaColumnStatus::Verified
    );

    let guard = TempDirGuard::new("zeo-finance");
    let db = Database::connect(&guard.sqlite_url(), 4, 5_000).await?;
    db.migrate().await?;
    let blobs = Arc::new(LocalBlobStore::open(guard.blob_dir())?);

    let alice = auth_repo::upsert_owner(db.pool(), "alice-finance", "Alice Finance").await?;
    let bob = auth_repo::upsert_owner(db.pool(), "bob-finance", "Bob Finance").await?;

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

    let boundary = "zeoFinBoundary";
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-fin-001")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart_body(
                    boundary,
                    "finance_acceptance.xlsx",
                    &xlsx,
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

    let schema_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/documents/{doc_id}/schema"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(schema_resp.status(), StatusCode::OK);
    let schema_json = read_json(schema_resp).await?;
    let pnl_ds = schema_json["sheets"][0]["dataset_id"]
        .as_str()
        .ok_or("missing pnl dataset_id")?
        .to_owned();
    let cf_ds = schema_json["sheets"][1]["dataset_id"]
        .as_str()
        .ok_or("missing cf dataset_id")?
        .to_owned();

    // 1. POST /api/v1/analytics/finance -> Profitability + 2D Sensitivity
    let prof_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/finance")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": pnl_ds,
                        "sheet_id": "s1",
                        "revision": 1,
                        "spec": {
                            "kind": "profitability",
                            "revenue_column": "c2",
                            "cogs_column": "c3",
                            "sensitivity_revenue_deltas": [-0.1, 0.0, 0.1],
                            "sensitivity_cost_deltas": [-0.05, 0.0, 0.05]
                        }
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(prof_resp.status(), StatusCode::OK);
    let prof_json = read_json(prof_resp).await?;
    assert_eq!(
        prof_json["summary"]["provenance"]["refund_rows_preserved"],
        1
    );
    let metrics = prof_json["summary"]["metrics"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        metrics
            .iter()
            .any(|m| { m["kind"] == "gross_profit" && m["value"]["formatted"] == "₹40,000.00" })
    );
    assert!(
        metrics
            .iter()
            .any(|m| { m["kind"] == "gross_margin" && m["value"]["formatted"] == "40.00%" })
    );
    assert_eq!(
        prof_json["sensitivity"]["cells"].as_array().map(Vec::len),
        Some(9)
    );

    // 2. POST /api/v1/analytics/finance -> Budget Variance (₹92,000 vs ₹80,000 = +15.00% overspend)
    let var_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/finance")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": pnl_ds,
                        "sheet_id": "s1",
                        "revision": 1,
                        "spec": {
                            "kind": "variance",
                            "label": "Operating Budget",
                            "account_kind": "expense",
                            "actual_column": "c4",
                            "budget_column": "c5"
                        }
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(var_resp.status(), StatusCode::OK);
    let var_json = read_json(var_resp).await?;
    let var_metrics = var_json["summary"]["metrics"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(var_metrics.iter().any(|m| {
        m["kind"] == "budget_variance"
            && m["value"]["formatted"] == "₹12,000.00"
            && m["favorable"] == false
    }));
    assert!(var_metrics.iter().any(|m| {
        m["kind"] == "budget_variance_pct"
            && m["value"]["formatted"] == "15.00%"
            && m["favorable"] == false
    }));

    // 3. POST /api/v1/analytics/finance -> Dated Investment (XIRR = 10.00%, XNPV at 10% = ₹0.00)
    let inv_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/finance")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": cf_ds,
                        "sheet_id": "s2",
                        "revision": 1,
                        "assumptions": {
                            "currency": "INR",
                            "discount_rate": 0.10
                        },
                        "spec": {
                            "kind": "investment",
                            "cash_flow_column": "c2",
                            "date_column": "c1"
                        }
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(inv_resp.status(), StatusCode::OK);
    let inv_json = read_json(inv_resp).await?;
    let inv_metrics = inv_json["summary"]["metrics"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        inv_metrics
            .iter()
            .any(|m| { m["kind"] == "xirr" && m["value"]["formatted"] == "10.00%" })
    );
    assert!(
        inv_metrics
            .iter()
            .any(|m| { m["kind"] == "xnpv" && m["value"]["formatted"] == "₹0.00" })
    );

    // 4. Cross-owner isolation -> 404 Not Found; missing CSRF -> 403 Forbidden
    let other_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/finance")
                .header("cookie", &cookie_b)
                .header(CSRF_HEADER_NAME, &sess_b.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": pnl_ds,
                        "sheet_id": "s1",
                        "revision": 1,
                        "spec": {
                            "kind": "profitability",
                            "revenue_column": "c2",
                            "cogs_column": "c3"
                        }
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(other_resp.status(), StatusCode::NOT_FOUND);

    let no_csrf_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/finance")
                .header("cookie", &cookie_a)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": pnl_ds,
                        "sheet_id": "s1",
                        "revision": 1,
                        "spec": {
                            "kind": "profitability",
                            "revenue_column": "c2",
                            "cogs_column": "c3"
                        }
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(no_csrf_resp.status(), StatusCode::FORBIDDEN);

    // 5. Spreadsheet chat emits `financial.summary` SSE frame!
    let conv_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/conversations")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"title":"Finance SSE"}"#))?,
        )
        .await?;
    assert_eq!(conv_resp.status(), StatusCode::CREATED);
    let conv_id = read_json(conv_resp).await?["id"]
        .as_str()
        .ok_or("missing conversation id")?
        .to_owned();

    let chat_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "fin-sse-test-0001")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": conv_id,
                        "message": "What is the gross margin?",
                        "mode": "analytics",
                        "source_ids": [doc_id],
                        "sheet_ids": ["s1"],
                        "output": ["text", "citations", "table"]
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(chat_resp.status(), StatusCode::OK);
    let sse = String::from_utf8(chat_resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(
        sse.contains("\"type\":\"financial.summary\""),
        "expected financial.summary SSE frame, got:\n{sse}"
    );
    assert!(sse.contains("40.00%"));
    assert!(sse.contains("₹40,000.00"));

    Ok(())
}
