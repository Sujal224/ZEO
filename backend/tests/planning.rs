use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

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
use zeo_engine::analytics::planner::{
    PlannerFuture, PlanningError, ProposedModelPlan, SchemaOnlyPlanRequest, SchemaOnlyPlannerPort,
    resolve_relative_period,
};
use zeo_engine::analytics::{
    AnalyticsPlan, FilterExpression, FilterOp, FilterSpec, FilterValue, MeasureOp, MeasureSpec,
    TextMatchMode,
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

#[derive(Debug)]
struct MockSchemaPlanner {
    calls: AtomicUsize,
    last_request: Mutex<Option<SchemaOnlyPlanRequest>>,
    response: Mutex<Option<Result<ProposedModelPlan, PlanningError>>>,
}

impl MockSchemaPlanner {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            last_request: Mutex::new(None),
            response: Mutex::new(None),
        }
    }

    fn set_response(&self, resp: Result<ProposedModelPlan, PlanningError>) {
        if let Ok(mut guard) = self.response.lock() {
            *guard = Some(resp);
        }
    }
}

impl SchemaOnlyPlannerPort for MockSchemaPlanner {
    fn propose_plan<'a>(
        &'a self,
        request: SchemaOnlyPlanRequest,
    ) -> PlannerFuture<'a, ProposedModelPlan> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = self.last_request.lock() {
            *guard = Some(request);
        }
        let resp = self
            .response
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .unwrap_or(Err(PlanningError::Unavailable));
        Box::pin(async move { resp })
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

fn build_sales_regions_xlsx() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Date</t></is></c>
      <c r="B1" t="inlineStr"><is><t>Region</t></is></c>
      <c r="C1" t="inlineStr"><is><t>Channel</t></is></c>
      <c r="D1" t="inlineStr"><is><t>RevenuePaise</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>2026-01-10</t></is></c>
      <c r="B2" t="inlineStr"><is><t>East</t></is></c>
      <c r="C2" t="inlineStr"><is><t>Online</t></is></c>
      <c r="D2"><v>100000</v></c>
    </row>
    <row r="3">
      <c r="A3" t="inlineStr"><is><t>2026-02-15</t></is></c>
      <c r="B3" t="inlineStr"><is><t>West</t></is></c>
      <c r="C3" t="inlineStr"><is><t>Retail</t></is></c>
      <c r="D3"><v>50000</v></c>
    </row>
    <row r="4">
      <c r="A4" t="inlineStr"><is><t>2026-04-05</t></is></c>
      <c r="B4" t="inlineStr"><is><t>North</t></is></c>
      <c r="C4" t="inlineStr"><is><t>Online Enterprise</t></is></c>
      <c r="D4"><v>200000</v></c>
    </row>
    <row r="5">
      <c r="A5" t="inlineStr"><is><t>2026-05-01</t></is></c>
      <c r="B5" t="inlineStr"><is><t>South</t></is></c>
      <c r="D5"><v>40000</v></c>
    </row>
    <row r="6">
      <c r="A6" t="inlineStr"><is><t>2026-05-20</t></is></c>
      <c r="B6" t="inlineStr"><is><t>East</t></is></c>
      <c r="C6" t="inlineStr"><is><t>Partner</t></is></c>
      <c r="D6"><v>60000</v></c>
    </row>
  </sheetData>
</worksheet>"#;

    let workbook_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Sales" sheetId="1" r:id="rId1"/></sheets>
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

#[test]
fn relative_period_resolution_handles_leap_years_and_boundaries() {
    let (lm, _) = resolve_relative_period("sum revenue last month", "2024-03-15")
        .unwrap_or_else(|| panic!("expected leap-year last month"));
    assert_eq!(lm.start_inclusive, "2024-02-01");
    assert_eq!(lm.end_exclusive, "2024-03-01");

    let (lq, _) = resolve_relative_period("sum revenue last quarter", "2026-02-10")
        .unwrap_or_else(|| panic!("expected Q4 rollover"));
    assert_eq!(lq.start_inclusive, "2025-10-01");
    assert_eq!(lq.end_exclusive, "2026-01-01");

    let (ytd, _) = resolve_relative_period("sum revenue ytd", "2026-05-20")
        .unwrap_or_else(|| panic!("expected ytd"));
    assert_eq!(ytd.start_inclusive, "2026-01-01");
    assert_eq!(ytd.end_exclusive, "2026-05-21");

    let (d7, _) = resolve_relative_period("sum revenue last 7 days", "2026-05-20")
        .unwrap_or_else(|| panic!("expected 7 days"));
    assert_eq!(d7.start_inclusive, "2026-05-14");
    assert_eq!(d7.end_exclusive, "2026-05-21");
}

#[tokio::test]
async fn compound_filters_relative_periods_ranking_having_followups_and_schema_only_model_planning()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDirGuard::new("zeo-planning");
    let db = Database::connect(&tmp.sqlite_url(), 3, 5_000).await?;
    db.migrate().await?;

    let blobs = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let mock_planner = Arc::new(MockSchemaPlanner::new());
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
        .with_blob_store(Arc::clone(&blobs) as Arc<dyn BlobStore>)
        .with_schema_planner(Arc::clone(&mock_planner) as Arc<dyn SchemaOnlyPlannerPort>),
    );

    let xlsx = build_sales_regions_xlsx()?;
    let boundary = "planboundary";
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-plan-001")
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
                .uri(format!("/api/v1/documents/{doc_id}/schema"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    let ds_id = read_json(schema_resp).await?["sheets"][0]["dataset_id"]
        .as_str()
        .ok_or("missing dataset_id")?
        .to_owned();

    let post_plan = |cookie: &str, csrf: &str, body: Value| {
        let app = app.clone();
        let cookie = cookie.to_owned();
        let csrf = csrf.to_owned();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/analytics/plan")
                        .header("cookie", cookie)
                        .header(CSRF_HEADER_NAME, csrf)
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))?,
                )
                .await;
            Ok::<_, Box<dyn std::error::Error>>(match resp {
                Ok(r) => r,
            })
        }
    };
    let exec_plan = |plan: &Value| {
        let app = app.clone();
        let cookie = cookie_a.clone();
        let csrf = sess_a.csrf_token.clone();
        let body = plan.to_string();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/analytics/query")
                        .header("cookie", cookie)
                        .header(CSRF_HEADER_NAME, csrf)
                        .header("content-type", "application/json")
                        .body(Body::from(body))?,
                )
                .await;
            Ok::<_, Box<dyn std::error::Error>>(match resp {
                Ok(r) => r,
            })
        }
    };

    // Wrong owner gets 404 on /api/v1/analytics/plan.
    assert_eq!(
        post_plan(
            &cookie_b,
            &sess_b.csrf_token,
            serde_json::json!({
                "dataset_id": ds_id, "revision": 1, "sheet_id": "s1",
                "message": "Sum revenue", "reference_date": "2026-05-20"
            })
        )
        .await?
        .status(),
        StatusCode::NOT_FOUND
    );

    // 1. Compound WHERE: nested OR/AND, IN, CONTAINS, IS NOT NULL + execution.
    let p_resp = post_plan(
        &cookie_a,
        &sess_a.csrf_token,
        serde_json::json!({
            "dataset_id": ds_id, "revision": 1, "sheet_id": "s1",
            "message": "Sum revenue where (region IN ('East', 'North') AND channel CONTAINS 'Online') OR (region = 'South' AND channel IS NULL)",
            "reference_date": "2026-05-20",
            "use_model_fallback": true
        }),
    )
    .await?;
    assert_eq!(p_resp.status(), StatusCode::OK);
    let p_json = read_json(p_resp).await?;
    assert_eq!(p_json["status"], "planned");
    assert_eq!(p_json["source"], "local");
    // Local planning resolved cleanly â€” model MUST NOT have been called!
    assert_eq!(mock_planner.calls.load(Ordering::SeqCst), 0);

    let q_json = read_json(exec_plan(&p_json["plan"]).await?).await?;
    // Matches: East/Online (100k) + North/Online Enterprise (200k) + South/NULL (40k) = 340k!
    assert_eq!(
        q_json["rows"][0]["metric"], 340_000,
        "plan={p_json} result={q_json}"
    );
    assert_eq!(q_json["rows_matched"], 3);

    // 2. Relative period + grouping + HAVING + top N ranking.
    let r_resp = post_plan(
        &cookie_a,
        &sess_a.csrf_token,
        serde_json::json!({
            "dataset_id": ds_id, "revision": 1, "sheet_id": "s1",
            "message": "Top 1 sum revenue by region this year where date BETWEEN '2026-01-01' AND '2026-05-31' having metric > 100000",
            "reference_date": "2026-05-20"
        }),
    )
    .await?;
    let r_json = read_json(r_resp).await?;
    assert_eq!(r_json["status"], "planned", "{r_json}");
    let rq_json = read_json(exec_plan(&r_json["plan"]).await?).await?;
    assert_eq!(rq_json["rows"].as_array().map(Vec::len), Some(1));
    assert_eq!(rq_json["rows"][0]["c2"], "North");
    assert_eq!(rq_json["rows"][0]["metric"], 200_000);

    // 3. Follow-up refinement: add filter onto prior plan on same sheet revision.
    let f_resp = post_plan(
        &cookie_a,
        &sess_a.csrf_token,
        serde_json::json!({
            "dataset_id": ds_id, "revision": 1, "sheet_id": "s1",
            "message": "and region = 'East'",
            "reference_date": "2026-05-20",
            "previous_plan": p_json["plan"]
        }),
    )
    .await?;
    let f_json = read_json(f_resp).await?;
    assert_eq!(f_json["status"], "planned");
    assert_eq!(f_json["source"], "follow_up");
    let fq_json = read_json(exec_plan(&f_json["plan"]).await?).await?;
    assert_eq!(fq_json["rows"][0]["metric"], 100_000);

    // 4. Stale / unrecognized restriction NEVER silently drops into unfiltered total!
    let bad_resp = post_plan(
        &cookie_a,
        &sess_a.csrf_token,
        serde_json::json!({
            "dataset_id": ds_id, "revision": 1, "sheet_id": "s1",
            "message": "Sum revenue excluding refunds",
            "reference_date": "2026-05-20"
        }),
    )
    .await?;
    assert_eq!(read_json(bad_resp).await?["status"], "clarification");

    // 5. Filter depth > 8 rejected cleanly as clarification.
    let deep = "((((((((((region = 'East'))))))))))";
    let deep_resp = post_plan(
        &cookie_a,
        &sess_a.csrf_token,
        serde_json::json!({
            "dataset_id": ds_id, "revision": 1, "sheet_id": "s1",
            "message": format!("Sum revenue where {deep}"),
            "reference_date": "2026-05-20"
        }),
    )
    .await?;
    assert_eq!(read_json(deep_resp).await?["status"], "clarification");

    // 6. Wildcard injection inside CONTAINS rejected.
    let wild_resp = post_plan(
        &cookie_a,
        &sess_a.csrf_token,
        serde_json::json!({
            "dataset_id": ds_id, "revision": 1, "sheet_id": "s1",
            "message": "Sum revenue where channel CONTAINS '%Online%'",
            "reference_date": "2026-05-20"
        }),
    )
    .await?;
    assert_eq!(read_json(wild_resp).await?["status"], "clarification");

    // 7. Optional schema-only model fallback: receives schema ONLY (zero rows/cells/notes)!
    mock_planner.set_response(Ok(ProposedModelPlan {
        plan: AnalyticsPlan {
            dataset_id: ds_id.clone(),
            revision: 1,
            sheet_id: "s1".to_owned(),
            dimensions: vec![],
            measures: vec![MeasureSpec {
                column: Some("c4".to_owned()),
                op: MeasureOp::Sum,
                alias: "metric".to_owned(),
                filter: None,
            }],
            derived_metrics: vec![],
            filters: vec![FilterSpec {
                column: "c2".to_owned(),
                op: FilterOp::Eq,
                value: Some(FilterValue::Text("East".to_owned())),
            }],
            filter_expr: Some(FilterExpression::TextMatch {
                column: "c3".to_owned(),
                mode: TextMatchMode::StartsWith,
                pattern: "Part".to_owned(),
                negated: false,
            }),
            having: vec![],
            order: vec![],
            limit: 10,
            // Maliciously request cached formulas â€” validator MUST force false!
            allow_cached_formulas: true,
        },
        assumptions: vec!["Mapped Partner channel prefix".to_owned()],
    }));
    let m_resp = post_plan(
        &cookie_a,
        &sess_a.csrf_token,
        serde_json::json!({
            "dataset_id": ds_id, "revision": 1, "sheet_id": "s1",
            "message": "Need partner East total please",
            "reference_date": "2026-05-20",
            "use_model_fallback": true
        }),
    )
    .await?;
    let m_json = read_json(m_resp).await?;
    assert_eq!(m_json["status"], "planned");
    assert_eq!(m_json["source"], "model_schema_only");
    assert_eq!(m_json["plan"]["allow_cached_formulas"], false);
    assert_eq!(mock_planner.calls.load(Ordering::SeqCst), 1);

    // Inspect payload sent to mock model planner: zero row values, zero notes!
    let sent_json = {
        let guard = mock_planner.last_request.lock().map_err(|_| "lock")?;
        serde_json::to_string(guard.as_ref().ok_or("missing captured request")?)?
    };
    assert!(!sent_json.contains("Online Enterprise"));
    assert!(!sent_json.contains("200000"));
    assert!(sent_json.contains("RevenuePaise"));

    let mq_json = read_json(exec_plan(&m_json["plan"]).await?).await?;
    assert_eq!(mq_json["rows"][0]["metric"], 60_000);

    // 8. Malicious model proposal referencing unauthorized dataset_id is rejected fail-closed!
    mock_planner.set_response(Ok(ProposedModelPlan {
        plan: AnalyticsPlan {
            dataset_id: "ds_other_owner".to_owned(),
            revision: 1,
            sheet_id: "s1".to_owned(),
            dimensions: vec![],
            measures: vec![MeasureSpec {
                column: Some("c4".to_owned()),
                op: MeasureOp::Sum,
                alias: "metric".to_owned(),
                filter: None,
            }],
            derived_metrics: vec![],
            filters: vec![],
            filter_expr: None,
            having: vec![],
            order: vec![],
            limit: 10,
            allow_cached_formulas: false,
        },
        assumptions: vec![],
    }));
    let evil_resp = post_plan(
        &cookie_a,
        &sess_a.csrf_token,
        serde_json::json!({
            "dataset_id": ds_id, "revision": 1, "sheet_id": "s1",
            "message": "Another ambiguous question needing fallback",
            "reference_date": "2026-05-20",
            "use_model_fallback": true
        }),
    )
    .await?;
    assert_eq!(read_json(evil_resp).await?["status"], "clarification");

    db.close().await;
    Ok(())
}

#[tokio::test]
async fn spreadsheet_chat_gates_formula_disclaimer_and_routes_through_planner()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDirGuard::new("zeo-sheet-chat-plan");
    let db = Database::connect(&tmp.sqlite_url(), 3, 5_000).await?;
    db.migrate().await?;

    let blobs = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let mock_planner = Arc::new(MockSchemaPlanner::new());
    let alice = auth_repo::upsert_owner(db.pool(), "oidc|alice", "Alice").await?;
    let sess_a = issue_session(&db, alice, 3600)
        .await
        .map_err(|e| e.to_string())?;
    let cookie_a = format!("zeo_session={}", sess_a.raw_session_token);

    let cfg = Arc::new(config_with(&[("ZEO_ENV", "test")])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone())
        .with_blob_store(Arc::clone(&blobs) as Arc<dyn BlobStore>)
        .with_schema_planner(Arc::clone(&mock_planner) as Arc<dyn SchemaOnlyPlannerPort>),
    );

    let xlsx = build_sales_regions_xlsx()?;
    let boundary = "chatplanboundary";
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie_a)
                .header(CSRF_HEADER_NAME, &sess_a.csrf_token)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-chat-plan-001")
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
                .uri(format!("/api/v1/documents/{doc_id}/schema"))
                .header("cookie", &cookie_a)
                .body(Body::empty())?,
        )
        .await?;
    let ds_id = read_json(schema_resp).await?["sheets"][0]["dataset_id"]
        .as_str()
        .ok_or("missing dataset_id")?
        .to_owned();

    let cv =
        zeo_backend::repositories::conversations_repo::create_conversation(db.pool(), alice, None)
            .await?;

    let send_chat = |idem: &str, message: &str| {
        let app = app.clone();
        let cookie_a = cookie_a.clone();
        let csrf = sess_a.csrf_token.clone();
        let cv_id = cv.id.clone();
        let doc_id = doc_id.clone();
        let idem = idem.to_owned();
        let message = message.to_owned();
        async move {
            let payload = serde_json::json!({
                "conversation_id": cv_id,
                "source_ids": [doc_id],
                "mode": "analytics",
                "message": message,
                "output": ["text", "table"]
            });
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/chat")
                        .header("cookie", &cookie_a)
                        .header(CSRF_HEADER_NAME, &csrf)
                        .header(IDEMPOTENCY_KEY_HEADER, idem)
                        .header("content-type", "application/json")
                        .body(Body::from(payload.to_string()))?,
                )
                .await?;
            assert_eq!(resp.status(), StatusCode::OK);
            let raw = String::from_utf8(resp.into_body().collect().await?.to_bytes().to_vec())?;
            let events: Vec<Value> = raw
                .lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<Vec<Value>, Box<dyn std::error::Error>>(events)
        }
    };

    // 1. Formula-free sheet + unconfigured/unavailable planner => clarification WITHOUT formula disclaimer.
    let ev1 = send_chat(
        "idem-chat-1",
        "Tell me something interesting about these numbers",
    )
    .await?;
    let text1: String = ev1
        .iter()
        .filter(|e| e["type"] == "text.delta")
        .filter_map(|e| e["text"].as_str())
        .collect();
    assert!(!text1.is_empty(), "expected clarification text.delta");
    assert!(!text1.contains("Unsupported cached formulas"));
    assert!(!text1.contains("blocked formulas"));
    assert_eq!(mock_planner.calls.load(Ordering::SeqCst), 1);

    // Verify planner received schema + scope only, never raw row values.
    let captured_req = mock_planner
        .last_request
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .ok_or("missing captured request")?;
    assert_eq!(captured_req.dataset_id.as_deref(), Some(ds_id.as_str()));
    assert_eq!(captured_req.revision, Some(1));
    let sent_json = serde_json::to_string(&captured_req)?;
    assert!(!sent_json.contains("Online Enterprise"));
    assert!(!sent_json.contains("200000"));
    assert!(sent_json.contains("RevenuePaise"));

    // 2. Schema-only planner returns valid scoped plan => executed and answered via chat!
    mock_planner.set_response(Ok(ProposedModelPlan {
        plan: AnalyticsPlan {
            dataset_id: ds_id.clone(),
            revision: 1,
            sheet_id: "s1".to_owned(),
            dimensions: vec![],
            measures: vec![MeasureSpec {
                column: Some("c4".to_owned()),
                op: MeasureOp::Sum,
                alias: "metric".to_owned(),
                filter: None,
            }],
            derived_metrics: vec![],
            filters: vec![FilterSpec {
                column: "c2".to_owned(),
                op: FilterOp::Eq,
                value: Some(FilterValue::Text("West".to_owned())),
            }],
            filter_expr: None,
            having: vec![],
            order: vec![],
            limit: 10,
            allow_cached_formulas: false,
        },
        assumptions: vec!["Filtered Region to West".to_owned()],
    }));
    let ev2 = send_chat("idem-chat-2", "How much did West make overall").await?;
    assert!(
        ev2.iter().any(|e| e["type"] == "table"),
        "expected table frame from planner fallback, got: {ev2:?}"
    );
    let done2 = ev2
        .iter()
        .find(|e| e["type"] == "run.completed")
        .ok_or("missing run.completed event")?;
    assert_eq!(done2["outcome"], "answer");

    // 3. Cross-dataset proposal from planner is rejected fail-closed without formula disclaimer.
    mock_planner.set_response(Ok(ProposedModelPlan {
        plan: AnalyticsPlan {
            dataset_id: "ds_other_owner".to_owned(),
            revision: 1,
            sheet_id: "s1".to_owned(),
            dimensions: vec![],
            measures: vec![MeasureSpec {
                column: Some("c4".to_owned()),
                op: MeasureOp::Sum,
                alias: "metric".to_owned(),
                filter: None,
            }],
            derived_metrics: vec![],
            filters: vec![],
            filter_expr: None,
            having: vec![],
            order: vec![],
            limit: 10,
            allow_cached_formulas: false,
        },
        assumptions: vec![],
    }));
    let ev3 = send_chat("idem-chat-3", "Another vague phrasing").await?;
    let done3 = ev3
        .iter()
        .find(|e| e["type"] == "run.completed")
        .ok_or("missing run.completed event")?;
    assert_eq!(done3["outcome"], "clarification");
    let text3: String = ev3
        .iter()
        .filter(|e| e["type"] == "text.delta")
        .filter_map(|e| e["text"].as_str())
        .collect();
    assert!(!text3.is_empty(), "expected clarification text.delta");
    assert!(!text3.contains("Unsupported cached formulas"));

    // 4. Consent-only formula warning: mentions approval, NOT blocked formulas.
    sqlx::query(
        "UPDATE datasets SET warnings_json = '[\"FORMULA_CACHE_CONSENT_REQUIRED:c4\"]' WHERE id = ?1",
    )
    .bind(&ds_id)
    .execute(db.pool())
    .await?;
    let ev4 = send_chat("idem-chat-4", "Tell me something ambiguous here").await?;
    let done4 = ev4
        .iter()
        .find(|e| e["type"] == "run.completed")
        .ok_or("missing run.completed event")?;
    assert_eq!(done4["outcome"], "clarification");
    assert!(
        ev4.iter().any(|e| e["type"] == "formula.warning"),
        "expected formula.warning frame when dataset has formula warnings"
    );
    let text4: String = ev4
        .iter()
        .filter(|e| e["type"] == "text.delta")
        .filter_map(|e| e["text"].as_str())
        .collect();
    assert!(
        text4.contains("Unsupported cached formulas require explicit approval."),
        "expected consent-only disclaimer, got: {text4}"
    );
    assert!(
        !text4.to_ascii_lowercase().contains("blocked formulas"),
        "consent-only sheet must not claim formulas are blocked: {text4}"
    );

    // 5. Blocked-only formula warning: mentions blocked, NOT explicit approval.
    sqlx::query(
        "UPDATE datasets SET warnings_json = '[\"FORMULA_BLOCKED_CYCLE:c4\"]' WHERE id = ?1",
    )
    .bind(&ds_id)
    .execute(db.pool())
    .await?;
    let ev5 = send_chat("idem-chat-5", "Tell me something ambiguous here").await?;
    let text5: String = ev5
        .iter()
        .filter(|e| e["type"] == "text.delta")
        .filter_map(|e| e["text"].as_str())
        .collect();
    assert!(
        text5.contains("Blocked formulas cannot be queried."),
        "expected blocked-only disclaimer, got: {text5}"
    );
    assert!(
        !text5.to_ascii_lowercase().contains("explicit approval"),
        "blocked-only sheet must not offer approval: {text5}"
    );

    // 6. Mixed blocked + consent warning: mentions both distinctly.
    sqlx::query(
        "UPDATE datasets SET warnings_json = '[\"FORMULA_BLOCKED_CYCLE:c4\",\"FORMULA_CACHE_CONSENT_REQUIRED:c3\"]' WHERE id = ?1",
    )
    .bind(&ds_id)
    .execute(db.pool())
    .await?;
    let ev6 = send_chat("idem-chat-6", "Tell me something ambiguous here").await?;
    let text6: String = ev6
        .iter()
        .filter(|e| e["type"] == "text.delta")
        .filter_map(|e| e["text"].as_str())
        .collect();
    assert!(text6.contains("Blocked formulas cannot be queried."));
    assert!(text6.contains("explicit approval"));

    db.close().await;
    Ok(())
}

#[derive(Debug)]
struct CompositeMockPlanner {
    response: Mutex<zeo_engine::analytics::planner::ProposedCompositePlan>,
}

impl SchemaOnlyPlannerPort for CompositeMockPlanner {
    fn propose_plan<'a>(
        &'a self,
        _request: SchemaOnlyPlanRequest,
    ) -> PlannerFuture<'a, ProposedModelPlan> {
        Box::pin(async { Err(PlanningError::Unavailable) })
    }

    fn propose_composite_plan<'a>(
        &'a self,
        _request: SchemaOnlyPlanRequest,
    ) -> PlannerFuture<'a, zeo_engine::analytics::planner::ProposedCompositePlan> {
        let resp = self
            .response
            .lock()
            .ok()
            .map(|g| g.clone())
            .ok_or(PlanningError::Unavailable);
        Box::pin(async move { resp })
    }
}

#[tokio::test]
async fn composite_multi_metric_ratios_rankings_and_reload_work()
-> Result<(), Box<dyn std::error::Error>> {
    use serde_json::json;
    use zeo_engine::analytics::planner::{
        CompositeSectionPlan, ProposedCompositePlan, SectionVisualKind,
    };
    use zeo_engine::analytics::{
        DerivedFormat, DerivedMetricSpec, DerivedOp, DimensionSpec, DimensionTransform, OrderSpec,
        SortDirection,
    };

    let tmp = TempDirGuard::new("zeo-composite");
    let db = Database::connect(&tmp.sqlite_url(), 4, 5_000).await?;
    db.migrate().await?;

    let blobs = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let planner = Arc::new(CompositeMockPlanner {
        response: Mutex::new(ProposedCompositePlan {
            sections: vec![],
            plan: None,
            assumptions: vec![],
            omitted: vec![],
        }),
    });

    let cfg = Arc::new(config_with(&[
        ("ZEO_ENV", "test"),
        ("ZEO_WORKER_MAX_CONCURRENCY", "1"),
    ])?);
    let state = AppState::new(
        Arc::clone(&cfg),
        Arc::new(UnavailableEngine::default()),
        DatabaseStatus::Ready,
        CancellationToken::new(),
    )
    .with_database(db.clone())
    .with_blob_store(Arc::clone(&blobs) as Arc<dyn BlobStore>)
    .with_knowledge(Arc::new(UnconfiguredKnowledgeStore))
    .with_embedder(Arc::new(UnconfiguredEmbedder::default()) as Arc<dyn Embedder>)
    .with_schema_planner(planner.clone());

    let app = build_router(state);
    let alice = auth_repo::upsert_owner(db.pool(), "oidc|comp", "Composite Owner").await?;
    let sess = issue_session(&db, alice, 3600)
        .await
        .map_err(|e| e.to_string())?;
    let cookie = format!("zeo_session={}", sess.raw_session_token);
    let csrf = sess.csrf_token.clone();

    let csv = concat!(
        "Player ID,Platform,Result,Minutes,Kills,Deaths,Spend\n",
        "P1,PC,Win,30,12,4,20\n",
        "P1,PC,Loss,20,6,6,10\n",
        "P2,Console,Win,25,9,3,15\n",
        "P3,Switch,Win,15,5,0,5\n"
    );
    let boundary = "----zeocomposite";
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &csrf)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-comp-upload-1")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart_body(
                    boundary,
                    "sessions.csv",
                    csv.as_bytes(),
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
                .uri(format!("/api/v1/documents/{doc_id}/schema"))
                .header("cookie", &cookie)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(schema_resp.status(), StatusCode::OK);
    let schema_json = read_json(schema_resp).await?;
    let ds_id = schema_json["sheets"][0]["dataset_id"]
        .as_str()
        .ok_or("missing dataset_id")?
        .to_owned();
    let rev = schema_json["sheets"][0]["revision"]
        .as_u64()
        .or_else(|| schema_json["revision"].as_u64())
        .unwrap_or(1) as u32;

    if let Ok(mut guard) = planner.response.lock() {
        *guard = ProposedCompositePlan {
            sections: vec![
                CompositeSectionPlan {
                    title: "Overview".to_owned(),
                    visual: SectionVisualKind::Kpi,
                    plan: AnalyticsPlan {
                        dataset_id: ds_id.clone(),
                        revision: rev,
                        sheet_id: "s1".to_owned(),
                        dimensions: vec![],
                        measures: vec![
                            MeasureSpec {
                                column: Some("c7".to_owned()),
                                op: MeasureOp::Sum,
                                alias: "total_spend".to_owned(),
                                filter: None,
                            },
                            MeasureSpec {
                                column: Some("c1".to_owned()),
                                op: MeasureOp::DistinctCount,
                                alias: "unique_players".to_owned(),
                                filter: None,
                            },
                            MeasureSpec {
                                column: Some("c4".to_owned()),
                                op: MeasureOp::Avg,
                                alias: "avg_minutes".to_owned(),
                                filter: None,
                            },
                            MeasureSpec {
                                column: None,
                                op: MeasureOp::RowCount,
                                alias: "total_matches".to_owned(),
                                filter: None,
                            },
                            MeasureSpec {
                                column: None,
                                op: MeasureOp::RowCount,
                                alias: "wins".to_owned(),
                                filter: Some(FilterSpec {
                                    column: "c3".to_owned(),
                                    op: FilterOp::Eq,
                                    value: Some(FilterValue::Text("Win".to_owned())),
                                }),
                            },
                            MeasureSpec {
                                column: Some("c5".to_owned()),
                                op: MeasureOp::Sum,
                                alias: "total_kills".to_owned(),
                                filter: None,
                            },
                            MeasureSpec {
                                column: Some("c6".to_owned()),
                                op: MeasureOp::Sum,
                                alias: "total_deaths".to_owned(),
                                filter: None,
                            },
                        ],
                        derived_metrics: vec![
                            DerivedMetricSpec {
                                alias: "win_rate".to_owned(),
                                label: Some("Win rate".to_owned()),
                                left_alias: "wins".to_owned(),
                                op: DerivedOp::Divide,
                                right_alias: "total_matches".to_owned(),
                                format: DerivedFormat::Percent,
                                decimals: 1,
                            },
                            DerivedMetricSpec {
                                alias: "kd_ratio".to_owned(),
                                label: Some("K/D ratio".to_owned()),
                                left_alias: "total_kills".to_owned(),
                                op: DerivedOp::Divide,
                                right_alias: "total_deaths".to_owned(),
                                format: DerivedFormat::Ratio,
                                decimals: 2,
                            },
                        ],
                        filters: vec![],
                        filter_expr: None,
                        having: vec![],
                        order: vec![],
                        limit: 10,
                        allow_cached_formulas: false,
                    },
                },
                CompositeSectionPlan {
                    title: "Top 2 players by kills".to_owned(),
                    visual: SectionVisualKind::Ranking,
                    plan: AnalyticsPlan {
                        dataset_id: ds_id.clone(),
                        revision: rev,
                        sheet_id: "s1".to_owned(),
                        dimensions: vec![DimensionSpec {
                            column: "c1".to_owned(),
                            transform: DimensionTransform::Identity,
                        }],
                        measures: vec![MeasureSpec {
                            column: Some("c5".to_owned()),
                            op: MeasureOp::Sum,
                            alias: "total_kills".to_owned(),
                            filter: None,
                        }],
                        derived_metrics: vec![],
                        filters: vec![],
                        filter_expr: None,
                        having: vec![],
                        order: vec![OrderSpec {
                            field: "total_kills".to_owned(),
                            direction: SortDirection::Desc,
                        }],
                        limit: 2,
                        allow_cached_formulas: false,
                    },
                },
                CompositeSectionPlan {
                    title: "Platforms by win rate".to_owned(),
                    visual: SectionVisualKind::Ranking,
                    plan: AnalyticsPlan {
                        dataset_id: ds_id.clone(),
                        revision: rev,
                        sheet_id: "s1".to_owned(),
                        dimensions: vec![DimensionSpec {
                            column: "c2".to_owned(),
                            transform: DimensionTransform::Identity,
                        }],
                        measures: vec![
                            MeasureSpec {
                                column: None,
                                op: MeasureOp::RowCount,
                                alias: "matches".to_owned(),
                                filter: None,
                            },
                            MeasureSpec {
                                column: None,
                                op: MeasureOp::RowCount,
                                alias: "wins".to_owned(),
                                filter: Some(FilterSpec {
                                    column: "c3".to_owned(),
                                    op: FilterOp::Eq,
                                    value: Some(FilterValue::Text("Win".to_owned())),
                                }),
                            },
                            MeasureSpec {
                                column: Some("c5".to_owned()),
                                op: MeasureOp::Sum,
                                alias: "kills".to_owned(),
                                filter: None,
                            },
                            MeasureSpec {
                                column: Some("c6".to_owned()),
                                op: MeasureOp::Sum,
                                alias: "deaths".to_owned(),
                                filter: None,
                            },
                        ],
                        derived_metrics: vec![
                            DerivedMetricSpec {
                                alias: "win_rate".to_owned(),
                                label: Some("Win rate".to_owned()),
                                left_alias: "wins".to_owned(),
                                op: DerivedOp::Divide,
                                right_alias: "matches".to_owned(),
                                format: DerivedFormat::Percent,
                                decimals: 1,
                            },
                            DerivedMetricSpec {
                                alias: "kd_ratio".to_owned(),
                                label: Some("K/D".to_owned()),
                                left_alias: "kills".to_owned(),
                                op: DerivedOp::Divide,
                                right_alias: "deaths".to_owned(),
                                format: DerivedFormat::Ratio,
                                decimals: 2,
                            },
                        ],
                        filters: vec![],
                        filter_expr: None,
                        having: vec![],
                        order: vec![OrderSpec {
                            field: "win_rate".to_owned(),
                            direction: SortDirection::Desc,
                        }],
                        limit: 5,
                        allow_cached_formulas: false,
                    },
                },
            ],
            plan: None,
            assumptions: vec!["Mapped revenue to Spend column".to_owned()],
            omitted: vec!["Retention cohort requires a signup date column.".to_owned()],
        };
    }

    let cv = zeo_backend::repositories::conversations_repo::create_conversation(
        db.pool(),
        alice,
        Some("Composite"),
    )
    .await?;

    let chat_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/chat")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &csrf)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-composite-1")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "conversation_id": cv.id,
                        "message": "Analyze total spend, unique players, avg minutes, win rate, K/D ratio, top 2 players by kills, platform win rate, and retention cohort",
                        "source_ids": [doc_id],
                        "mode": "analytics",
                        "output": ["text", "citations", "table", "chart"]
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(chat_resp.status(), StatusCode::OK);
    let raw_sse = String::from_utf8(chat_resp.into_body().collect().await?.to_bytes().to_vec())?;
    let events: Vec<Value> = raw_sse
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;

    let comp = events
        .iter()
        .find(|e| e["type"] == "analytics.composite")
        .ok_or("missing analytics.composite SSE event")?;
    let kpis = comp["kpis"].as_array().ok_or("missing kpis array")?;
    assert!(
        kpis.iter()
            .any(|k| k["label"] == "Unique Players" && k["formatted"] == "3"),
        "expected unique players = 3, got: {kpis:?}"
    );
    assert!(
        kpis.iter()
            .any(|k| k["label"] == "Win rate" && k["formatted"] == "75.0%"),
        "expected win rate = 75.0% (3/4), got: {kpis:?}"
    );
    assert!(
        kpis.iter()
            .any(|k| k["label"] == "K/D ratio" && k["formatted"] == "2.46×"),
        "expected K/D = 2.46× (32/13), got: {kpis:?}"
    );

    let sections = comp["sections"].as_array().ok_or("missing sections")?;
    assert_eq!(sections.len(), 2);
    let top_players = sections[0]["rank_items"]
        .as_array()
        .ok_or("missing rank_items")?;
    assert_eq!(top_players.len(), 2);
    assert_eq!(top_players[0]["label"], "P1");
    assert_eq!(top_players[0]["formatted"], "18");

    let platform_rows = sections[1]["table"]["rows"]
        .as_array()
        .ok_or("missing platform rows")?;
    let switch_row = platform_rows
        .iter()
        .find(|r| r["c2"] == "Switch")
        .ok_or("missing Switch row")?;
    assert!(
        switch_row["kd_ratio"].is_null(),
        "expected NULL kd_ratio for 0 deaths"
    );

    let done = events
        .iter()
        .find(|e| e["type"] == "run.completed")
        .ok_or("missing run.completed")?;
    assert_eq!(done["outcome"], "partial");

    let reload = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/conversations/{}", cv.id))
                .header("cookie", &cookie)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(reload.status(), StatusCode::OK);
    let reload_json = read_json(reload).await?;
    let assistant_msg = reload_json["messages"]
        .as_array()
        .ok_or("missing messages")?
        .iter()
        .find(|m| m["role"] == "assistant")
        .ok_or("missing assistant message")?;
    assert_eq!(
        assistant_msg["citations"].as_array().map(Vec::len),
        Some(1),
        "expected exactly 1 S1 citation on reload"
    );
    assert!(
        assistant_msg["reports"].as_array().is_some_and(|rs| rs
            .iter()
            .any(|r| r["composite"]["type"] == "analytics.composite")),
        "expected persisted composite dashboard on reload"
    );

    db.close().await;
    Ok(())
}

fn build_orders_products_xlsx() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut buf = Cursor::new(Vec::new());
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
  <Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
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
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Orders" sheetId="1" r:id="rId1"/>
    <sheet name="Products" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#,
        )?;

        zip.start_file("xl/_rels/workbook.xml.rels", opts)?;
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#,
        )?;

        zip.start_file("xl/worksheets/sheet1.xml", opts)?;
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
  <row r="1">
    <c r="A1" t="inlineStr"><is><t>order_id</t></is></c>
    <c r="B1" t="inlineStr"><is><t>sku</t></is></c>
    <c r="C1" t="inlineStr"><is><t>status</t></is></c>
    <c r="D1" t="inlineStr"><is><t>units</t></is></c>
    <c r="E1" t="inlineStr"><is><t>net_inr</t></is></c>
  </row>
  <row r="2">
    <c r="A2" t="inlineStr"><is><t>A1</t></is></c>
    <c r="B2" t="inlineStr"><is><t>p1</t></is></c>
    <c r="C2" t="inlineStr"><is><t>Delivered</t></is></c>
    <c r="D2"><v>3</v></c>
    <c r="E2"><v>300</v></c>
  </row>
  <row r="3">
    <c r="A3" t="inlineStr"><is><t>A2</t></is></c>
    <c r="B3" t="inlineStr"><is><t>p2</t></is></c>
    <c r="C3" t="inlineStr"><is><t>Delivered</t></is></c>
    <c r="D3"><v>2</v></c>
    <c r="E3"><v>120</v></c>
  </row>
</sheetData></worksheet>"#,
        )?;

        zip.start_file("xl/worksheets/sheet2.xml", opts)?;
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
  <row r="1">
    <c r="A1" t="inlineStr"><is><t>sku</t></is></c>
    <c r="B1" t="inlineStr"><is><t>category</t></is></c>
    <c r="C1" t="inlineStr"><is><t>unit_cost_inr</t></is></c>
  </row>
  <row r="2">
    <c r="A2" t="inlineStr"><is><t>p1</t></is></c>
    <c r="B2" t="inlineStr"><is><t>Alpha</t></is></c>
    <c r="C2"><v>40</v></c>
  </row>
  <row r="3">
    <c r="A3" t="inlineStr"><is><t>p2</t></is></c>
    <c r="B3" t="inlineStr"><is><t>Alpha</t></is></c>
    <c r="C3"><v>30</v></c>
  </row>
</sheetData></worksheet>"#,
        )?;

        zip.finish()?;
    }
    Ok(buf.into_inner())
}

#[tokio::test]
async fn phase_1_verified_formula_empty_proposal_and_join_review_clarification()
-> Result<(), Box<dyn std::error::Error>> {
    use serde_json::json;
    use zeo_engine::analytics::planner::{
        CompositeRejectionKind, CompositeSectionPlan, ProposedCompositePlan, SectionVisualKind,
        validate_composite_plan_detailed,
    };

    let tmp = TempDirGuard::new("zeo-phase1-scope");
    let db = Database::connect(&tmp.sqlite_url(), 4, 5_000).await?;
    db.migrate().await?;

    let blobs = Arc::new(LocalBlobStore::open(tmp.blob_dir())?);
    let planner = Arc::new(CompositeMockPlanner {
        response: Mutex::new(ProposedCompositePlan {
            sections: vec![],
            plan: None,
            assumptions: vec![],
            omitted: vec!["unit_cost_inr and category are not present on Orders.".to_owned()],
        }),
    });

    let cfg = Arc::new(config_with(&[("ZEO_ENV", "test")])?);
    let app = build_router(
        AppState::new(
            cfg,
            Arc::new(UnavailableEngine::default()),
            DatabaseStatus::Ready,
            CancellationToken::new(),
        )
        .with_database(db.clone())
        .with_blob_store(Arc::clone(&blobs) as Arc<dyn BlobStore>)
        .with_schema_planner(planner.clone()),
    );

    let alice = auth_repo::upsert_owner(db.pool(), "oidc|phase1", "Phase1 Owner").await?;
    let sess = issue_session(&db, alice, 3600)
        .await
        .map_err(|e| e.to_string())?;
    let cookie = format!("zeo_session={}", sess.raw_session_token);
    let csrf = sess.csrf_token.clone();

    let xlsx = build_orders_products_xlsx()?;
    let boundary = "phase1boundary";
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/documents")
                .header("cookie", &cookie)
                .header(CSRF_HEADER_NAME, &csrf)
                .header(IDEMPOTENCY_KEY_HEADER, "idem-p1-upload")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart_body(boundary, "Orders.xlsx", &xlsx)))?,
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

    // Mark Orders.net_inr (c5) as verified recalculated with zero consent/block flags.
    sqlx::query(
        "UPDATE datasets SET warnings_json = '[\"FORMULA_CELLS_DETECTED:c5\",\"FORMULA_RECALCULATED:c5\"]' WHERE sheet_id = 's1'",
    )
    .execute(db.pool())
    .await?;

    let cv = zeo_backend::repositories::conversations_repo::create_conversation(
        db.pool(),
        alice,
        Some("Phase 1"),
    )
    .await?;

    let ask = |idem: &str, sheet_ids: Vec<&str>| {
        let app = app.clone();
        let cookie = cookie.clone();
        let csrf = csrf.clone();
        let cv_id = cv.id.clone();
        let doc_id = doc_id.clone();
        let idem = idem.to_owned();
        let sheet_ids: Vec<String> = sheet_ids.into_iter().map(str::to_owned).collect();
        async move {
            let payload = json!({
                "conversation_id": cv_id,
                "source_ids": [doc_id],
                "sheet_ids": sheet_ids,
                "mode": "analytics",
                "message": "For delivered orders, compute total cost = SUM(units * unit_cost_inr) and gross margin by category.",
                "output": ["text", "table"]
            });
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/v1/chat")
                        .header("cookie", &cookie)
                        .header(CSRF_HEADER_NAME, &csrf)
                        .header(IDEMPOTENCY_KEY_HEADER, idem)
                        .header("content-type", "application/json")
                        .body(Body::from(payload.to_string()))?,
                )
                .await?;
            assert_eq!(resp.status(), StatusCode::OK);
            let raw = String::from_utf8(resp.into_body().collect().await?.to_bytes().to_vec())?;
            let events: Vec<Value> = raw
                .lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<Vec<Value>, Box<dyn std::error::Error>>(events)
        }
    };

    // 1. Single sheet selected (s1 Orders) + verified formula + empty proposal:
    //    neutral formula status, NO blocked/approval sentence, points to Products (s2) & sku,
    //    preserves omitted note, executes zero queries.
    let ev1 = ask("idem-p1-single", vec!["s1"]).await?;
    let fw1 = ev1
        .iter()
        .find(|e| e["type"] == "formula.warning")
        .ok_or("expected neutral formula.warning frame")?;
    assert_eq!(fw1["requires_consent"], false);
    assert_eq!(fw1["blocked"], false);
    let text1: String = ev1
        .iter()
        .filter(|e| e["type"] == "text.delta")
        .filter_map(|e| e["text"].as_str())
        .collect();
    assert!(!text1.to_ascii_lowercase().contains("blocked"));
    assert!(!text1.to_ascii_lowercase().contains("approval"));
    assert!(
        text1.contains("Products"),
        "expected Products hint: {text1}"
    );
    assert!(text1.contains("sku"), "expected sku hint: {text1}");
    assert!(
        text1.contains("unit_cost_inr and category are not present on Orders"),
        "expected preserved omission: {text1}"
    );
    assert!(
        ev1.iter()
            .any(|e| e["type"] == "analysis.clarification" && e["kind"] == "relationship")
    );
    let result_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM results")
        .fetch_one(db.pool())
        .await?;
    assert_eq!(
        result_count, 0,
        "must execute zero queries on clarification"
    );

    // 2. Both sheets selected (s1 + s2): specific join review clarification listing sku key.
    let ev2 = ask("idem-p1-both", vec!["s1", "s2"]).await?;
    let clar2 = ev2
        .iter()
        .find(|e| e["type"] == "analysis.clarification")
        .ok_or("expected relationship review clarification")?;
    assert_eq!(clar2["kind"], "relationship");
    let text2: String = ev2
        .iter()
        .filter(|e| e["type"] == "text.delta")
        .filter_map(|e| e["text"].as_str())
        .collect();
    assert!(text2.contains("Orders.sku ↔ Products.sku"), "got: {text2}");
    assert!(!text2.to_ascii_lowercase().contains("blocked"));

    // 3. Detailed composite validator preserves over-budget and all-invalid reasons.
    let dummy_schema = zeo_engine::analytics::DatasetSheetSchema {
        sheet_id: "s1".to_owned(),
        sheet_name: "Orders".to_owned(),
        range: "A1:E3".to_owned(),
        row_count: 2,
        header_row: 1,
        date_system: "1900".to_owned(),
        has_formulas: false,
        formula_cell_count: 0,
        formula_discrepancy_count: 0,
        columns: vec![zeo_engine::analytics::DatasetColumnSchema {
            id: "c1".to_owned(),
            original_name: "units".to_owned(),
            col_type: zeo_engine::analytics::ColumnType::Integer,
            unit: None,
            currency: None,
            minor_unit_digits: None,
            nullable: false,
            null_count: 0,
            has_formulas: false,
            formula_status: zeo_engine::analytics::FormulaColumnStatus::None,
            precision: zeo_engine::analytics::PrecisionStatus::Exact,
            exact_scale: Some(0),
            notes: None,
        }],
    };
    let bad_section = |title: &str| CompositeSectionPlan {
        title: title.to_owned(),
        visual: SectionVisualKind::Kpi,
        plan: AnalyticsPlan {
            dataset_id: "wrong".to_owned(),
            revision: 1,
            sheet_id: "s1".to_owned(),
            dimensions: vec![],
            measures: vec![],
            derived_metrics: vec![],
            filters: vec![],
            filter_expr: None,
            having: vec![],
            order: vec![],
            limit: 10,
            allow_cached_formulas: false,
        },
    };
    let seven_invalid = ProposedCompositePlan {
        sections: (1..=7).map(|i| bad_section(&format!("Sec {i}"))).collect(),
        plan: None,
        assumptions: vec![],
        omitted: vec!["Missing margin".to_owned()],
    };
    let Err(rej) = validate_composite_plan_detailed(
        &seven_invalid,
        "ds_ok",
        1,
        &dummy_schema,
        &zeo_engine::analytics::AnalyticsLimits::default(),
    ) else {
        return Err("expected all-invalid rejection".into());
    };
    assert_eq!(rej.kind, CompositeRejectionKind::AllInvalid);
    assert!(
        rej.omitted
            .iter()
            .any(|o| o.contains("beyond the limit of 6")),
        "expected over-budget omission: {:?}",
        rej.omitted
    );
    assert!(
        rej.omitted.iter().any(|o| o.contains("Missing margin")),
        "expected preserved model omission: {:?}",
        rej.omitted
    );
    assert!(!rej.reasons.is_empty());

    db.close().await;
    Ok(())
}
