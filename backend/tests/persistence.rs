//! Phase 4.5.7 end-to-end persistence tests:
//! - Persisted analytics plans (`plan_id` + `plan_hash`) and follow-up reauthorization.
//! - Cross-owner isolation (`404`) and stale scope/revision rejection (`409`).
//! - Full reload reproduction via `GET /api/v1/conversations/{id}` and
//!   `GET /api/v1/runs/{id}/results/{result}` with structured `analytics_provenance`.
//! - Revision upgrade invalidating prior-revision follow-up plans (`409`).
//! - Document deletion tombstoning dependent messages, citations, reports, results, and plans.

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

fn build_sales_xlsx() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default();

        zip.start_file("[Content_Types].xml", opts)?;
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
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
            br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Sales" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
        )?;

        zip.start_file("xl/_rels/workbook.xml.rels", opts)?;
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        )?;

        zip.start_file("xl/worksheets/sheet1.xml", opts)?;
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Date</t></is></c>
      <c r="B1" t="inlineStr"><is><t>Region</t></is></c>
      <c r="C1" t="inlineStr"><is><t>RevenuePaise</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>2026-01-15</t></is></c>
      <c r="B2" t="inlineStr"><is><t>East</t></is></c>
      <c r="C2"><v>120000</v></c>
    </row>
    <row r="3">
      <c r="A3" t="inlineStr"><is><t>2026-04-20</t></is></c>
      <c r="B3" t="inlineStr"><is><t>West</t></is></c>
      <c r="C3"><v>100000</v></c>
    </row>
  </sheetData>
</worksheet>"#,
        )?;

        zip.finish()?;
    }
    Ok(buf.into_inner())
}

#[tokio::test]
async fn persistence_reauthorizes_followups_reproduces_results_and_enforces_revision_and_deletion()
-> Result<(), Box<dyn std::error::Error>> {
    let guard = TempDirGuard::new("zeo-persistence");
    let db = Database::connect(&guard.sqlite_url(), 4, 5_000).await?;
    db.migrate().await?;
    let blobs = Arc::new(LocalBlobStore::open(guard.blob_dir())?);

    let alice = auth_repo::upsert_owner(db.pool(), "alice-persist", "Alice Persist").await?;
    let bob = auth_repo::upsert_owner(db.pool(), "bob-persist", "Bob Persist").await?;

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

    // 1. Upload & ingest workbook (revision 1)
    let xlsx = build_sales_xlsx()?;
    let boundary = "zeoPersistBoundary";
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-persist-001")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart_body(boundary, "Sales.xlsx", &xlsx)))?,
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
    let ds_id = read_json(schema_resp).await?["sheets"][0]["dataset_id"]
        .as_str()
        .ok_or("missing dataset_id")?
        .to_owned();

    // 2. Create initial persisted plan
    let plan1_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/plan")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": ds_id,
                        "sheet_id": "s1",
                        "revision": 1,
                        "message": "Sum revenue by region for 2026"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(plan1_resp.status(), StatusCode::OK);
    let plan1 = read_json(plan1_resp).await?;
    assert_eq!(plan1["status"], "planned");
    let plan_id = plan1["plan_id"]
        .as_str()
        .ok_or("missing plan_id")?
        .to_owned();
    assert!(plan1["plan_hash"].as_str().is_some());

    // 3. Follow-up referencing persisted previous_plan_id succeeds on active revision
    let follow_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/plan")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": ds_id,
                        "sheet_id": "s1",
                        "revision": 1,
                        "previous_plan_id": plan_id,
                        "message": "by quarter"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(follow_resp.status(), StatusCode::OK);
    let follow = read_json(follow_resp).await?;
    assert_eq!(follow["status"], "planned");
    assert_ne!(follow["plan_id"], plan_id);

    // 4. Cross-owner follow-up fails with 404 NotFound
    let cross_owner = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/plan")
                .header("cookie", &cookie_b)
                .header(CSRF_HEADER_NAME, &sess_b.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": ds_id,
                        "sheet_id": "s1",
                        "revision": 1,
                        "previous_plan_id": plan_id,
                        "message": "by quarter"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(cross_owner.status(), StatusCode::NOT_FOUND);

    // 5. Stale scope mismatch (different sheet_id) fails with 409 StaleRevision
    let stale_scope = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/plan")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": ds_id,
                        "sheet_id": "s2",
                        "revision": 1,
                        "previous_plan_id": plan_id,
                        "message": "by quarter"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(stale_scope.status(), StatusCode::CONFLICT);

    // 6. Execute spreadsheet chat and verify full reload reproduction + analytics_provenance
    let conv_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/conversations")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"title":"Persistence Check"}"#))?,
        )
        .await?;
    assert_eq!(conv_resp.status(), StatusCode::CREATED);
    let conv_id = read_json(conv_resp).await?["id"]
        .as_str()
        .ok_or("missing conv_id")?
        .to_owned();

    let chat_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-persist-chat-001")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": conv_id,
                        "message": "Sum revenue by quarter for 2026",
                        "mode": "analytics",
                        "source_ids": [doc_id],
                        "sheet_ids": ["s1"],
                        "output": ["text", "citations", "table", "chart"]
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(chat_resp.status(), StatusCode::OK);
    let _sse = chat_resp.into_body().collect().await?.to_bytes();

    // Reload conversation history -> reproduces citations and reports
    let detail_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/conversations/{conv_id}"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail = read_json(detail_resp).await?;
    let assistant = detail["messages"]
        .as_array()
        .and_then(|arr| arr.iter().find(|m| m["role"] == "assistant"))
        .ok_or("missing assistant message")?;
    let run_id = assistant["run_id"]
        .as_str()
        .ok_or("missing run_id")?
        .to_owned();
    let result_id = assistant["reports"][0]["table"]["result_id"]
        .as_str()
        .ok_or("missing result_id")?
        .to_owned();
    assert!(!assistant["citations"].as_array().is_none_or(Vec::is_empty));

    // Fetch result metadata -> includes structured analytics_provenance
    let res_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/runs/{run_id}/results/{result_id}"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(res_resp.status(), StatusCode::OK);
    let res_json = read_json(res_resp).await?;
    let prov = &res_json["analytics_provenance"];
    assert_eq!(prov["document_id"], doc_id);
    assert_eq!(prov["sheet_id"], "s1");
    assert_eq!(prov["rows_matched"], 2);
    assert!(prov["plan_hash"].as_str().is_some());
    assert!(prov["compiler_version"].as_str().is_some());

    // 7. Reindex document to revision 2 -> rev-1 previous_plan_id rejected with 409 StaleRevision
    let reindex_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/documents/{doc_id}/reindex"))
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-persist-reindex-001")
                .header("content-type", "application/json")
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(reindex_resp.status(), StatusCode::ACCEPTED);
    let step2 = process_next_job(
        &db,
        Arc::clone(&blobs) as Arc<dyn BlobStore>,
        Arc::new(UnconfiguredKnowledgeStore),
        Arc::new(UnconfiguredEmbedder::default()) as Arc<dyn Embedder>,
        &IngestionLimits::default(),
    )
    .await?;
    assert!(matches!(step2, WorkerStepResult::Published { .. }));

    let stale_after_reindex = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/plan")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": ds_id,
                        "sheet_id": "s1",
                        "revision": 1,
                        "previous_plan_id": plan_id,
                        "message": "by quarter"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(stale_after_reindex.status(), StatusCode::CONFLICT);

    // 8. Delete document -> hides dependent messages, citations, reports, results, and plans
    let del_resp = app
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
    assert_eq!(del_resp.status(), StatusCode::ACCEPTED);

    // Deleted plan follow-up -> 404 NotFound
    let after_del_plan = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/analytics/plan")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dataset_id": ds_id,
                        "sheet_id": "s1",
                        "revision": 2,
                        "previous_plan_id": plan_id,
                        "message": "by quarter"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(after_del_plan.status(), StatusCode::NOT_FOUND);

    // Deleted result -> 404 NotFound
    let after_del_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/runs/{run_id}/results/{result_id}"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(after_del_res.status(), StatusCode::NOT_FOUND);

    // Reload conversation -> dependent message scrubbed and reports/citations hidden
    let after_del_conv = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/conversations/{conv_id}"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(after_del_conv.status(), StatusCode::OK);
    let after_json = read_json(after_del_conv).await?;
    let hidden_msg = after_json["messages"]
        .as_array()
        .and_then(|arr| arr.iter().find(|m| m["role"] == "assistant"))
        .ok_or("missing hidden assistant message")?;
    assert_eq!(hidden_msg["hidden_reason"], "source_deleted");
    assert_eq!(hidden_msg["content"], "");
    assert_eq!(hidden_msg["citations"].as_array().map(Vec::len), Some(0));
    assert_eq!(hidden_msg["reports"].as_array().map(Vec::len), Some(0));

    Ok(())
}
