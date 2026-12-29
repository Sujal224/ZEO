use std::collections::HashMap;
use std::io::{Cursor, Write};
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
use zeo_engine::ingestion::IngestionLimits;
use zeo_security::OwnerId;
use zip::write::SimpleFileOptions;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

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

async fn read_json(resp: axum::response::Response) -> TestResult<Value> {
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

fn build_case_a_xlsx() -> TestResult<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut buf);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);

    zip.start_file("[Content_Types].xml", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
    )?;
    zip.start_file("_rels/.rels", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
    )?;
    zip.start_file("xl/workbook.xml", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Orders" sheetId="1" r:id="rId1"/>
    <sheet name="Products" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#,
    )?;
    zip.start_file("xl/_rels/workbook.xml.rels", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#,
    )?;
    zip.start_file("xl/worksheets/sheet1.xml", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>order_id</t></is></c>
      <c r="B1" t="inlineStr"><is><t>sku</t></is></c>
      <c r="C1" t="inlineStr"><is><t>units</t></is></c>
      <c r="D1" t="inlineStr"><is><t>net_inr</t></is></c>
      <c r="E1" t="inlineStr"><is><t>status</t></is></c>
    </row>
    <row r="2"><c r="A2" t="inlineStr"><is><t>A1</t></is></c><c r="B2" t="inlineStr"><is><t>p1</t></is></c><c r="C2"><v>3</v></c><c r="D2"><v>300</v></c><c r="E2" t="inlineStr"><is><t>Delivered</t></is></c></row>
    <row r="3"><c r="A3" t="inlineStr"><is><t>A2</t></is></c><c r="B3" t="inlineStr"><is><t>p2</t></is></c><c r="C3"><v>2</v></c><c r="D3"><v>120</v></c><c r="E3" t="inlineStr"><is><t>Delivered</t></is></c></row>
    <row r="4"><c r="A4" t="inlineStr"><is><t>A3</t></is></c><c r="B4" t="inlineStr"><is><t>p3</t></is></c><c r="C4"><v>2</v></c><c r="D4"><v>200</v></c><c r="E4" t="inlineStr"><is><t>Delivered</t></is></c></row>
    <row r="5"><c r="A5" t="inlineStr"><is><t>A4</t></is></c><c r="B5" t="inlineStr"><is><t>p4</t></is></c><c r="C5"><v>2</v></c><c r="D5"><v>150</v></c><c r="E5" t="inlineStr"><is><t>Delivered</t></is></c></row>
    <row r="6"><c r="A6" t="inlineStr"><is><t>A5</t></is></c><c r="B6" t="inlineStr"><is><t>p4</t></is></c><c r="C6"><v>1</v></c><c r="D6"><v>999</v></c><c r="E6" t="inlineStr"><is><t>Cancelled</t></is></c></row>
  </sheetData>
</worksheet>"#,
    )?;
    zip.start_file("xl/worksheets/sheet2.xml", opts)?;
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>sku</t></is></c>
      <c r="B1" t="inlineStr"><is><t>category</t></is></c>
      <c r="C1" t="inlineStr"><is><t>unit_cost_inr</t></is></c>
    </row>
    <row r="2"><c r="A2" t="inlineStr"><is><t>p1</t></is></c><c r="B2" t="inlineStr"><is><t>Alpha</t></is></c><c r="C2"><v>40</v></c></row>
    <row r="3"><c r="A3" t="inlineStr"><is><t>p2</t></is></c><c r="B3" t="inlineStr"><is><t>Alpha</t></is></c><c r="C3"><v>30</v></c></row>
    <row r="4"><c r="A4" t="inlineStr"><is><t>p3</t></is></c><c r="B4" t="inlineStr"><is><t>Beta</t></is></c><c r="C4"><v>20</v></c></row>
    <row r="5"><c r="A5" t="inlineStr"><is><t>p4</t></is></c><c r="B5" t="inlineStr"><is><t>Gamma</t></is></c><c r="C5"><v>50</v></c></row>
  </sheetData>
</worksheet>"#,
    )?;
    zip.finish()?;
    Ok(buf.into_inner())
}

fn case_a_graph_payload(workbook_id: &str, revision: u32, status_filter: &str) -> Value {
    json!({
        "kind": "calculation_graph_v1",
        "workbook_id": workbook_id,
        "revision": revision,
        "parameters": [{
            "id": "p_status",
            "value": { "kind": "string", "value": status_filter }
        }],
        "confirmed_joins": {
            "rel_sku": {
                "left_sheet_id": "s1",
                "right_sheet_id": "s2",
                "left_keys": ["c2"],
                "right_keys": ["c1"]
            }
        },
        "proposal": {
            "version": 1,
            "nodes": [
                { "id": "src_o", "inputs": [], "op": "source", "sheet_id": "s1", "columns": ["c1","c2","c3","c4","c5"] },
                { "id": "src_p", "inputs": [], "op": "source", "sheet_id": "s2", "columns": ["c1","c2","c3"] },
                {
                    "id": "flt", "inputs": ["src_o"], "op": "filter",
                    "predicate": {
                        "kind": "compare", "op": "eq",
                        "left": { "kind": "column", "sheet_id": "s1", "column_id": "c5" },
                        "right": { "kind": "param", "id": "p_status" }
                    }
                },
                {
                    "id": "jn", "inputs": ["flt","src_p"], "op": "join",
                    "join_type": "left", "relationship_id": "rel_sku",
                    "missing_lookup": "require_complete_lookup"
                },
                {
                    "id": "mp", "inputs": ["jn"], "op": "map",
                    "fields": [{
                        "field_id": "row_cost",
                        "expr": {
                            "kind": "binary", "op": "mul",
                            "left": { "kind": "column", "sheet_id": "s1", "column_id": "c3" },
                            "right": { "kind": "column", "sheet_id": "s2", "column_id": "c3" }
                        }
                    }]
                },
                {
                    "id": "grp", "inputs": ["mp"], "op": "group",
                    "keys": ["s2.c2"],
                    "measures": [
                        { "field_id": "revenue", "op": "sum", "expr": { "kind": "column", "sheet_id": "s1", "column_id": "c4" } },
                        { "field_id": "cost", "op": "sum", "expr": { "kind": "field", "node_id": "mp", "field_id": "row_cost" } }
                    ]
                },
                {
                    "id": "drv_p", "inputs": ["grp"], "op": "derive",
                    "fields": [{
                        "field_id": "profit",
                        "expr": {
                            "kind": "binary", "op": "sub",
                            "left": { "kind": "field", "node_id": "grp", "field_id": "revenue" },
                            "right": { "kind": "field", "node_id": "grp", "field_id": "cost" }
                        }
                    }]
                },
                {
                    "id": "drv_m", "inputs": ["drv_p"], "op": "derive",
                    "fields": [{
                        "field_id": "margin",
                        "expr": {
                            "kind": "binary", "op": "div",
                            "left": { "kind": "field", "node_id": "drv_p", "field_id": "profit" },
                            "right": { "kind": "field", "node_id": "grp", "field_id": "revenue" }
                        }
                    }]
                },
                { "id": "sh", "inputs": ["drv_m"], "op": "share", "field_id": "profit", "out_field_id": "profit_share" },
                { "id": "max_p", "inputs": ["drv_m"], "op": "arg_max", "by_field_id": "profit", "key_fields": ["s2.c2"] },
                { "id": "max_m", "inputs": ["drv_m"], "op": "arg_max", "by_field_id": "margin", "key_fields": ["s2.c2"] },
                { "id": "cmp", "inputs": ["max_p","max_m"], "op": "compare", "compare_op": "set_equal", "out_field_id": "same_leader" }
            ],
            "outputs": [
                { "request_id": "out_table", "node_id": "sh", "view": "table" },
                { "request_id": "out_cmp", "node_id": "cmp", "field_id": "same_leader", "view": "assertion" }
            ]
        }
    })
}

#[tokio::test]
async fn phase_7_graph_api_case_a_replay_auth_and_stale_revision() -> TestResult {
    let tmp = TempDirGuard::new("zeo-phase7-graph");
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

    // Upload and ingest Case A workbook for Alice.
    let xlsx_bytes = build_case_a_xlsx()?;
    let boundary = "zeobound7";
    let body = multipart_body(boundary, "case_a.xlsx", &xlsx_bytes);
    let upload_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "upload-case-a")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body))?,
        )
        .await?;
    assert_eq!(upload_resp.status(), StatusCode::ACCEPTED);
    let uploaded = read_json(upload_resp).await?;
    let doc_id = uploaded["document_id"]
        .as_str()
        .ok_or("missing document_id")?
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

    // 1. Execute Case A calculation_graph_v1 via POST /api/v1/analytics/query.
    let payload = case_a_graph_payload(&wb_id, 1, "Delivered");
    let q_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/query")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&payload)?))?,
        )
        .await?;
    assert_eq!(q_resp.status(), StatusCode::OK);
    let res1 = read_json(q_resp).await?;
    assert_eq!(res1["kind"], "calculation_graph_v1");
    let hash1 = res1["evidence"]["graph_hash"]
        .as_str()
        .ok_or("missing graph_hash")?
        .to_owned();
    assert_eq!(
        res1["evidence"]["sections"].as_array().map(Vec::len),
        Some(2)
    );
    let cmp_cells = res1["evidence"]["sections"][1]["cells"]
        .as_array()
        .ok_or("missing cmp cells")?;
    assert!(
        cmp_cells
            .iter()
            .any(|c| c["key"]["field_id"] == "same_leader" && c["exact_value"] == "false")
    );

    // 2. Replay agrees on identical graph_hash.
    let replay_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/query")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&payload)?))?,
        )
        .await?;
    assert_eq!(replay_resp.status(), StatusCode::OK);
    let res2 = read_json(replay_resp).await?;
    assert_eq!(res2["evidence"]["graph_hash"], hash1);

    // 3. Parameter override (follow-up) produces a DIFFERENT graph_hash.
    let followup_payload = case_a_graph_payload(&wb_id, 1, "Cancelled");
    let fu_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/query")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&followup_payload)?))?,
        )
        .await?;
    assert_eq!(fu_resp.status(), StatusCode::OK);
    let fu_res = read_json(fu_resp).await?;
    assert_ne!(fu_res["evidence"]["graph_hash"], hash1);

    // 4. Wrong owner (Bob) is denied (404 NotFound).
    let wrong_owner_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/query")
                .header("cookie", &cookie_b)
                .header(CSRF_HEADER_NAME, &sess_b.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&payload)?))?,
        )
        .await?;
    assert_eq!(wrong_owner_resp.status(), StatusCode::NOT_FOUND);

    // 5. Stale/wrong revision is denied (404 NotFound).
    let stale_payload = case_a_graph_payload(&wb_id, 99, "Delivered");
    let stale_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/query")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&stale_payload)?))?,
        )
        .await?;
    assert_eq!(stale_resp.status(), StatusCode::NOT_FOUND);

    Ok(())
}
