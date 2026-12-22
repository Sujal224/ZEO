//! Schema-only HTTP analytics planner implementing `zeo_engine::analytics::planner::SchemaOnlyPlannerPort`.
//!
//! Compatible with OpenAI `/v1/chat/completions` JSON endpoints.
//!
//! Security guarantees:
//! - Receives `SchemaOnlyPlanRequest` only (zero rows, cell values, formulas, caches,
//!   paths, secrets, or column `notes`).
//! - API key wrapped in `Redacted<String>` (never logged or returned in errors).
//! - Single bounded call with no automatic retries and redirects disabled.
//! - Response size capped before JSON deserialization.
//! - Discards unknown vendor fields and private reasoning fields (`reasoning_content`, `reasoning`).
//! - Fails closed on any network error, HTTP error, timeout, or malformed JSON.
//! - Every returned `ProposedModelPlan` is still untrusted and MUST be validated by
//!   `validate_proposed_plan` and compiled strictly before any SQL executes.

use std::fmt;
use std::time::{Duration, Instant};

use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use zeo_engine::analytics::planner::{
    PlannerFuture, PlanningError, ProposedCompositePlan, ProposedModelPlan, SchemaOnlyPlanRequest,
    SchemaOnlyPlannerPort,
};
use zeo_security::Redacted;

use crate::http_embedder::{classify_reqwest_error, safe_error_hint};

const MAX_CONNECT_TIMEOUT_SECS: u64 = 10;
const MAX_RESPONSE_BYTES: usize = 128 * 1024;
const MAX_OUTPUT_TOKENS: u32 = 4_096;

const SYSTEM_PROMPT: &str = r#"You are a schema-only spreadsheet analytics planner.
You receive ONLY the user's question, an optional reference_date, optional dataset_id/revision scope, optional prior_plan summary, and column schemas (never row data or cell values).
Respond with ONLY a single raw JSON object (no markdown fences, no commentary) matching:
{
  "plan": {
    "dataset_id": "<exact dataset_id from request>",
    "revision": <exact integer revision from request>,
    "sheet_id": "<exact sheet_id from request schema>",
    "dimensions": [{"column": "<column id>", "transform": "identity|calendar_quarter|calendar_month|calendar_year"}],
    "measures": [{"column": "<column id or null for row_count>", "op": "sum|avg|min|max|row_count|non_null_count|distinct_count", "alias": "<snake_case_alias>"}],
    "filters": [{"column": "<column id>", "op": "eq|ne|gt|gte|lt|lte|is_null|is_not_null", "value": <literal or null>}],
    "filter_expr": null,
    "having": [],
    "order": [{"field": "<projected alias>", "direction": "asc|desc"}],
    "limit": <integer 1..=100>,
    "allow_cached_formulas": false
  },
  "assumptions": ["<short assumption string>"]
}
Rules:
- Echo dataset_id, revision, and sheet_id exactly from the request.
- Use ONLY column ids from sheet_schemas[0].columns.
- Never reference columns whose formula_status is "blocked" or "requires_cache_consent".
- Always set allow_cached_formulas to false.
- If the question cannot be mapped safely to the provided schema, return invalid/empty measures and dimensions."#;

const COMPOSITE_SYSTEM_PROMPT: &str = r#"You are a schema-only spreadsheet analytics planner.
You receive ONLY the user's question, optional reference_date, dataset_id/revision scope, optional prior_plan summary, and column schemas (never row data or cell values).
You can return 1 to 6 independent sections in a single JSON object so multi-metric prompts (KPIs + distinct counts + derived ratios + top-N rankings) execute completely in one turn.
Respond with ONLY a single raw JSON object (no markdown fences, no commentary) matching:
{
  "sections": [
    {
      "title": "<short 2-5 word section title>",
      "visual": "kpi|ranking|bar|line|table",
      "plan": {
        "dataset_id": "<exact dataset_id from request>",
        "revision": <exact integer revision from request>,
        "sheet_id": "<exact sheet_id from request schema>",
        "dimensions": [{"column": "<column id>", "transform": "identity|calendar_quarter|calendar_month|calendar_year"}],
        "measures": [{"column": "<column id or null for row_count>", "op": "sum|avg|min|max|row_count|non_null_count|distinct_count", "alias": "<snake_case_alias>", "filter": {"column": "<col id>", "op": "eq|ne|gt|gte|lt|lte|is_null|is_not_null", "value": <literal or null>}}],
        "derived_metrics": [{"alias": "<snake_case_alias>", "label": "<Human Label>", "left_alias": "<base measure alias>", "op": "divide|add|subtract|multiply", "right_alias": "<base measure alias>", "format": "percent|ratio|number", "decimals": 1}],
        "filters": [],
        "filter_expr": null,
        "having": [],
        "order": [{"field": "<projected alias>", "direction": "asc|desc"}],
        "limit": <integer 1..=100>,
        "allow_cached_formulas": false
      }
    }
  ],
  "assumptions": ["<short assumption string>"],
  "omitted": ["<short note if any requested metric cannot be mapped to visible columns>"]
}
Rules:
- Put scalar overview metrics (totals, averages, distinct counts, conditional counts, derived ratios like win rate or K/D) in ONE section with "visual": "kpi" and "dimensions": [].
- Use "filter" on a measure ONLY when conditional aggregation is needed (omit "filter" or set null otherwise). Example win rate: measure total_matches (row_count, column null), measure wins (row_count, column null, filter {"column": "<result col>", "op": "eq", "value": "Win"}), derived_metrics win_rate = wins / total_matches with format "percent", decimals 1.
- Example K/D ratio: measure total_kills (sum), measure total_deaths (sum), derived_metrics kd_ratio = total_kills / total_deaths with format "ratio", decimals 2.
- Put each requested ranking or breakdown (e.g., "Top 5 players by kills", "Revenue by country", "Win rate by platform") in its own section with "visual": "ranking" (or "bar"/"line" for trends) and matching order + limit.
- Echo dataset_id, revision, and sheet_id EXACTLY from the request.
- Use ONLY column ids from sheet_schemas[0].columns. Max 8 measures and 8 derived_metrics per section, max 6 sections total.
- Map revenue/spend synonyms sensibly (e.g. "Spend (USD)" or "Total (USD)") and state that mapping in "assumptions".
- Never reference columns whose formula_status is "blocked" or "requires_cache_consent".
- Always set allow_cached_formulas to false.
- If a requested metric has no matching column, explain it briefly in "omitted" rather than inventing a column."#;

/// Configuration for `HttpSchemaPlanner`.
#[derive(Clone)]
pub struct HttpSchemaPlannerConfig {
    /// Base URL (e.g. `https://api.deepseek.com` or `http://127.0.0.1:8082`).
    pub base_url: String,
    /// Optional Bearer API key (wrapped in `Redacted`).
    pub api_key: Option<Redacted<String>>,
    /// Configured upstream model ID.
    pub model: String,
    /// Bounded per-request timeout.
    pub timeout: Duration,
}

impl fmt::Debug for HttpSchemaPlannerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpSchemaPlannerConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key)
            .field("model", &self.model)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Concrete schema-only HTTP analytics planner implementing `SchemaOnlyPlannerPort`.
#[derive(Clone)]
pub struct HttpSchemaPlanner {
    client: Client,
    endpoint_url: String,
    config: HttpSchemaPlannerConfig,
}

impl fmt::Debug for HttpSchemaPlanner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpSchemaPlanner")
            .field("endpoint_url", &self.endpoint_url)
            .field("config", &self.config)
            .finish()
    }
}

#[derive(Debug, Serialize)]
struct PlannerChatRequest<'a> {
    model: &'a str,
    messages: [PlannerMessage<'a>; 2],
    stream: bool,
    max_tokens: u32,
    temperature: f32,
}

#[derive(Debug, Serialize)]
struct PlannerMessage<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Debug, Deserialize)]
struct OpenAiCompletionResponse {
    #[serde(default)]
    choices: Vec<OpenAiCompletionChoice>,
}

#[derive(Debug, Deserialize)]
struct OpenAiCompletionChoice {
    #[serde(default)]
    message: Option<OpenAiCompletionMessage>,
}

/// Deliberately ignores `reasoning_content`, `reasoning`, and unknown vendor fields.
#[derive(Debug, Deserialize)]
struct OpenAiCompletionMessage {
    #[serde(default)]
    content: Option<String>,
}

impl HttpSchemaPlanner {
    /// Construct a validated `HttpSchemaPlanner`.
    pub fn new(config: HttpSchemaPlannerConfig) -> Result<Self, PlanningError> {
        let base = config.base_url.trim().trim_end_matches('/');
        if !(base.starts_with("https://") || base.starts_with("http://"))
            || base.chars().any(char::is_whitespace)
        {
            return Err(PlanningError::InvalidOutput {
                reason: "schema planner base_url must use http:// or https://".to_owned(),
            });
        }
        if config.model.trim().is_empty() {
            return Err(PlanningError::InvalidOutput {
                reason: "schema planner model must be non-empty".to_owned(),
            });
        }
        if config.timeout.is_zero() {
            return Err(PlanningError::InvalidOutput {
                reason: "schema planner timeout must be greater than zero".to_owned(),
            });
        }

        let endpoint_url =
            if base.ends_with("/v1/chat/completions") || base.ends_with("/chat/completions") {
                base.to_owned()
            } else if base.ends_with("/v1") {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/v1/chat/completions")
            };

        let client = Client::builder()
            .connect_timeout(
                config
                    .timeout
                    .min(Duration::from_secs(MAX_CONNECT_TIMEOUT_SECS)),
            )
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| PlanningError::InvalidOutput {
                reason: format!("failed to build HTTP schema planner client: {err}"),
            })?;

        Ok(Self {
            client,
            endpoint_url,
            config,
        })
    }
}

fn strip_markdown_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = if let Some(prefix) = rest.get(..4) {
            if prefix.eq_ignore_ascii_case("json") {
                rest.get(4..).unwrap_or("")
            } else {
                rest
            }
        } else {
            rest
        }
        .trim_start();
        if let Some(inner) = after_lang.strip_suffix("```") {
            return inner.trim();
        }
    }
    trimmed
}

fn is_unavailable_status(status: StatusCode) -> bool {
    status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
}

impl HttpSchemaPlanner {
    async fn call_completion(
        &self,
        system_prompt: &str,
        request: &SchemaOnlyPlanRequest,
    ) -> Result<String, PlanningError> {
        let user_payload =
            serde_json::to_string(request).map_err(|_| PlanningError::InvalidOutput {
                reason: "failed to serialize schema-only planning request".to_owned(),
            })?;

        let body = PlannerChatRequest {
            model: &self.config.model,
            messages: [
                PlannerMessage {
                    role: "system",
                    content: system_prompt,
                },
                PlannerMessage {
                    role: "user",
                    content: &user_payload,
                },
            ],
            stream: false,
            max_tokens: MAX_OUTPUT_TOKENS,
            temperature: 0.0,
        };

        let mut req = self.client.post(&self.endpoint_url).json(&body);
        if let Some(key) = &self.config.api_key {
            req = req.bearer_auth(key.expose());
        }

        let deadline = Instant::now() + self.config.timeout;
        let remaining = || deadline.saturating_duration_since(Instant::now());

        let send_budget = remaining();
        if send_budget.is_zero() {
            return Err(PlanningError::Timeout);
        }
        let mut response = match tokio::time::timeout(send_budget, req.send()).await {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => {
                let (kind, _msg) = classify_reqwest_error("schema_planner", &err);
                let hint = safe_error_hint(&err);
                tracing::warn!(
                    kind,
                    is_connect = err.is_connect(),
                    is_timeout = err.is_timeout(),
                    hint = %hint,
                    "schema-only planner request failed"
                );
                return if err.is_timeout() {
                    Err(PlanningError::Timeout)
                } else {
                    Err(PlanningError::Unavailable)
                };
            }
            Err(_) => {
                tracing::warn!(
                    timeout_secs = self.config.timeout.as_secs(),
                    "schema-only planner request timed out"
                );
                return Err(PlanningError::Timeout);
            }
        };

        let status = response.status();
        if !status.is_success() {
            tracing::warn!(
                status = status.as_u16(),
                "schema-only planner returned non-success status"
            );
            return if is_unavailable_status(status) {
                Err(PlanningError::Unavailable)
            } else {
                Err(PlanningError::InvalidOutput {
                    reason: format!("planner provider rejected request ({})", status.as_u16()),
                })
            };
        }

        if response
            .content_length()
            .is_some_and(|len| len > MAX_RESPONSE_BYTES as u64)
        {
            return Err(PlanningError::InvalidOutput {
                reason: "planner response exceeded safety size cap".to_owned(),
            });
        }

        let mut raw_bytes = Vec::with_capacity(
            response
                .content_length()
                .and_then(|len| usize::try_from(len).ok())
                .map_or(0, |len| len.min(MAX_RESPONSE_BYTES)),
        );
        loop {
            let chunk_budget = remaining();
            if chunk_budget.is_zero() {
                return Err(PlanningError::Timeout);
            }
            let next = match tokio::time::timeout(chunk_budget, response.chunk()).await {
                Ok(Ok(chunk)) => chunk,
                Ok(Err(err)) => {
                    let (kind, _msg) = classify_reqwest_error("schema_planner body", &err);
                    let hint = safe_error_hint(&err);
                    tracing::warn!(kind, hint = %hint, "schema-only planner body read failed");
                    return if err.is_timeout() {
                        Err(PlanningError::Timeout)
                    } else {
                        Err(PlanningError::Unavailable)
                    };
                }
                Err(_) => return Err(PlanningError::Timeout),
            };
            let Some(chunk) = next else {
                break;
            };
            if raw_bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(PlanningError::InvalidOutput {
                    reason: "planner response exceeded safety size cap".to_owned(),
                });
            }
            raw_bytes.extend_from_slice(&chunk);
        }

        let envelope: OpenAiCompletionResponse =
            serde_json::from_slice(&raw_bytes).map_err(|_| PlanningError::InvalidOutput {
                reason: "planner response was not valid JSON".to_owned(),
            })?;

        let content = envelope
            .choices
            .into_iter()
            .find_map(|c| c.message.and_then(|m| m.content))
            .ok_or_else(|| PlanningError::InvalidOutput {
                reason: "planner response did not contain completion content".to_owned(),
            })?;

        let json_text = strip_markdown_fence(&content);
        if json_text.is_empty() {
            return Err(PlanningError::InvalidOutput {
                reason: "planner response content was empty".to_owned(),
            });
        }

        Ok(json_text.to_owned())
    }
}

impl SchemaOnlyPlannerPort for HttpSchemaPlanner {
    fn propose_plan<'a>(
        &'a self,
        request: SchemaOnlyPlanRequest,
    ) -> PlannerFuture<'a, ProposedModelPlan> {
        Box::pin(async move {
            let json_text = self.call_completion(SYSTEM_PROMPT, &request).await?;
            serde_json::from_str::<ProposedModelPlan>(&json_text).map_err(|_| {
                PlanningError::InvalidOutput {
                    reason: "planner completion did not match ProposedModelPlan JSON schema"
                        .to_owned(),
                }
            })
        })
    }

    fn propose_composite_plan<'a>(
        &'a self,
        request: SchemaOnlyPlanRequest,
    ) -> PlannerFuture<'a, ProposedCompositePlan> {
        Box::pin(async move {
            let json_text = self
                .call_completion(COMPOSITE_SYSTEM_PROMPT, &request)
                .await?;
            serde_json::from_str::<ProposedCompositePlan>(&json_text).map_err(|_| {
                PlanningError::InvalidOutput {
                    reason: "planner completion did not match ProposedCompositePlan JSON schema"
                        .to_owned(),
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::State, http::HeaderMap, routing::post};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;
    use zeo_engine::analytics::{
        ColumnType, DatasetColumnSchema, DatasetSheetSchema, FormulaColumnStatus,
        planner::build_schema_only_request,
    };

    fn sample_schema() -> DatasetSheetSchema {
        DatasetSheetSchema {
            sheet_id: "s1".to_owned(),
            sheet_name: "Sales".to_owned(),
            range: "A1:B10".to_owned(),
            row_count: 9,
            header_row: 1,
            date_system: "1900".to_owned(),
            has_formulas: false,
            formula_cell_count: 0,
            formula_discrepancy_count: 0,
            columns: vec![DatasetColumnSchema {
                id: "c1".to_owned(),
                original_name: "Revenue".to_owned(),
                col_type: ColumnType::Decimal,
                unit: None,
                currency: Some("USD".to_owned()),
                minor_unit_digits: None,
                nullable: false,
                null_count: 0,
                has_formulas: false,
                formula_status: FormulaColumnStatus::None,
                precision: zeo_engine::analytics::PrecisionStatus::Exact,
                exact_scale: Some(2),
                notes: Some("SECRET_ROW_SAMPLE_42".to_owned()),
            }],
        }
    }

    fn valid_plan_json(ds_id: &str, rev: u32) -> Value {
        json!({
            "plan": {
                "dataset_id": ds_id,
                "revision": rev,
                "sheet_id": "s1",
                "dimensions": [],
                "measures": [{ "column": "c1", "op": "sum", "alias": "total_revenue" }],
                "filters": [],
                "order": [],
                "limit": 10,
                "allow_cached_formulas": false
            },
            "assumptions": ["Summed Revenue across all rows"]
        })
    }

    #[derive(Clone)]
    struct MockState {
        status: StatusCode,
        body: String,
        delay: Duration,
        captured_auth: Arc<Mutex<Option<String>>>,
        captured_body: Arc<Mutex<Option<String>>>,
    }

    async fn spawn_mock(state: MockState) -> Result<String, Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(
                    |State(st): State<MockState>, headers: HeaderMap, body: String| async move {
                        if let Ok(mut g) = st.captured_auth.lock() {
                            *g = headers
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_owned);
                        }
                        if let Ok(mut g) = st.captured_body.lock() {
                            *g = Some(body);
                        }
                        if !st.delay.is_zero() {
                            tokio::time::sleep(st.delay).await;
                        }
                        (st.status, st.body)
                    },
                ),
            )
            .with_state(state);

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(format!("http://{addr}"))
    }

    #[tokio::test]
    async fn parses_fenced_plan_and_sends_only_redacted_schema()
    -> Result<(), Box<dyn std::error::Error>> {
        let content = format!(
            "```json\n{}\n```",
            serde_json::to_string(&valid_plan_json("ds_1", 2))?
        );
        let auth_cap = Arc::new(Mutex::new(None));
        let body_cap = Arc::new(Mutex::new(None));
        let url = spawn_mock(MockState {
            status: StatusCode::OK,
            body: json!({
                "choices": [{
                    "message": {
                        "content": content,
                        "reasoning_content": "ignored private chain of thought"
                    }
                }]
            })
            .to_string(),
            delay: Duration::ZERO,
            captured_auth: Arc::clone(&auth_cap),
            captured_body: Arc::clone(&body_cap),
        })
        .await?;

        let planner = HttpSchemaPlanner::new(HttpSchemaPlannerConfig {
            base_url: url,
            api_key: Some(Redacted::new("sk-super-secret-key".to_owned())),
            model: "test-model".to_owned(),
            timeout: Duration::from_secs(5),
        })?;

        let debug_str = format!("{planner:?}");
        assert!(!debug_str.contains("sk-super-secret-key"));

        let req = build_schema_only_request(
            "What is total revenue?",
            Some("2026-05-01"),
            &[sample_schema()],
            None,
        )
        .with_scope("ds_1", 2);
        let proposed = planner.propose_plan(req).await?;
        assert_eq!(proposed.plan.dataset_id, "ds_1");
        assert_eq!(proposed.plan.revision, 2);
        assert_eq!(proposed.plan.sheet_id, "s1");
        assert_eq!(proposed.plan.measures.len(), 1);
        assert!(!proposed.plan.allow_cached_formulas);

        let sent_auth = auth_cap.lock().ok().and_then(|g| g.clone());
        assert_eq!(sent_auth.as_deref(), Some("Bearer sk-super-secret-key"));

        let sent_body = body_cap
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or("missing captured body")?;
        assert!(!sent_body.contains("SECRET_ROW_SAMPLE_42"));
        assert!(sent_body.contains("Revenue"));
        assert!(sent_body.contains("ds_1"));
        Ok(())
    }

    #[tokio::test]
    async fn fails_closed_on_invalid_json_status_and_timeout()
    -> Result<(), Box<dyn std::error::Error>> {
        let req = build_schema_only_request("total?", None, &[sample_schema()], None)
            .with_scope("ds_1", 1);

        // Malformed completion content
        let bad_url = spawn_mock(MockState {
            status: StatusCode::OK,
            body: json!({"choices": [{"message": {"content": "not json at all"}}]}).to_string(),
            delay: Duration::ZERO,
            captured_auth: Arc::new(Mutex::new(None)),
            captured_body: Arc::new(Mutex::new(None)),
        })
        .await?;
        let planner = HttpSchemaPlanner::new(HttpSchemaPlannerConfig {
            base_url: bad_url,
            api_key: None,
            model: "test-model".to_owned(),
            timeout: Duration::from_secs(5),
        })?;
        assert!(matches!(
            planner.propose_plan(req.clone()).await,
            Err(PlanningError::InvalidOutput { .. })
        ));

        // HTTP 503 -> Unavailable
        let unavail_url = spawn_mock(MockState {
            status: StatusCode::SERVICE_UNAVAILABLE,
            body: "busy".to_owned(),
            delay: Duration::ZERO,
            captured_auth: Arc::new(Mutex::new(None)),
            captured_body: Arc::new(Mutex::new(None)),
        })
        .await?;
        let planner = HttpSchemaPlanner::new(HttpSchemaPlannerConfig {
            base_url: unavail_url,
            api_key: None,
            model: "test-model".to_owned(),
            timeout: Duration::from_secs(5),
        })?;
        assert_eq!(
            planner.propose_plan(req.clone()).await,
            Err(PlanningError::Unavailable)
        );

        // HTTP 400 -> InvalidOutput
        let reject_url = spawn_mock(MockState {
            status: StatusCode::BAD_REQUEST,
            body: "bad request".to_owned(),
            delay: Duration::ZERO,
            captured_auth: Arc::new(Mutex::new(None)),
            captured_body: Arc::new(Mutex::new(None)),
        })
        .await?;
        let planner = HttpSchemaPlanner::new(HttpSchemaPlannerConfig {
            base_url: reject_url,
            api_key: None,
            model: "test-model".to_owned(),
            timeout: Duration::from_secs(5),
        })?;
        assert!(matches!(
            planner.propose_plan(req.clone()).await,
            Err(PlanningError::InvalidOutput { .. })
        ));

        // Timeout -> Timeout
        let slow_url = spawn_mock(MockState {
            status: StatusCode::OK,
            body: json!({"choices": []}).to_string(),
            delay: Duration::from_millis(250),
            captured_auth: Arc::new(Mutex::new(None)),
            captured_body: Arc::new(Mutex::new(None)),
        })
        .await?;
        let planner = HttpSchemaPlanner::new(HttpSchemaPlannerConfig {
            base_url: slow_url,
            api_key: None,
            model: "test-model".to_owned(),
            timeout: Duration::from_millis(50),
        })?;
        assert_eq!(
            planner.propose_plan(req.clone()).await,
            Err(PlanningError::Timeout)
        );

        // Oversized response body -> InvalidOutput
        let huge_url = spawn_mock(MockState {
            status: StatusCode::OK,
            body: "x".repeat(MAX_RESPONSE_BYTES + 1),
            delay: Duration::ZERO,
            captured_auth: Arc::new(Mutex::new(None)),
            captured_body: Arc::new(Mutex::new(None)),
        })
        .await?;
        let planner = HttpSchemaPlanner::new(HttpSchemaPlannerConfig {
            base_url: huge_url,
            api_key: None,
            model: "test-model".to_owned(),
            timeout: Duration::from_secs(5),
        })?;
        assert!(matches!(
            planner.propose_plan(req.clone()).await,
            Err(PlanningError::InvalidOutput { .. })
        ));

        // Empty choices -> InvalidOutput
        let empty_choices_url = spawn_mock(MockState {
            status: StatusCode::OK,
            body: json!({"choices": []}).to_string(),
            delay: Duration::ZERO,
            captured_auth: Arc::new(Mutex::new(None)),
            captured_body: Arc::new(Mutex::new(None)),
        })
        .await?;
        let planner = HttpSchemaPlanner::new(HttpSchemaPlannerConfig {
            base_url: empty_choices_url,
            api_key: None,
            model: "test-model".to_owned(),
            timeout: Duration::from_secs(5),
        })?;
        assert!(matches!(
            planner.propose_plan(req.clone()).await,
            Err(PlanningError::InvalidOutput { .. })
        ));

        // Whitespace-only content -> InvalidOutput
        let empty_content_url = spawn_mock(MockState {
            status: StatusCode::OK,
            body: json!({"choices": [{"message": {"content": "   \n  "}}]}).to_string(),
            delay: Duration::ZERO,
            captured_auth: Arc::new(Mutex::new(None)),
            captured_body: Arc::new(Mutex::new(None)),
        })
        .await?;
        let planner = HttpSchemaPlanner::new(HttpSchemaPlannerConfig {
            base_url: empty_content_url,
            api_key: None,
            model: "test-model".to_owned(),
            timeout: Duration::from_secs(5),
        })?;
        assert!(matches!(
            planner.propose_plan(req).await,
            Err(PlanningError::InvalidOutput { .. })
        ));

        Ok(())
    }

    #[test]
    fn strip_markdown_fence_handles_mixed_case_json() {
        assert_eq!(strip_markdown_fence("```Json\n{\"a\":1}\n```"), "{\"a\":1}");
        assert_eq!(strip_markdown_fence("```JSON\n{\"a\":1}\n```"), "{\"a\":1}");
        assert_eq!(strip_markdown_fence("```\n{\"a\":1}\n```"), "{\"a\":1}");
        assert_eq!(strip_markdown_fence("  {\"a\":1}  "), "{\"a\":1}");
    }
}
