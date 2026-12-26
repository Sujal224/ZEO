//! Streaming chat endpoint (`POST /api/v1/chat`) implementing `Agent.md` Section 6.
//!
//! Guarantees:
//! - Requires valid session cookie, CSRF + Origin checks, and `Idempotency-Key`.
//! - Validates modes, outputs, and grounded source scopes before opening SSE.
//! - Reserves idempotency key + run + user message in one atomic SQLite transaction.
//! - Matching idempotency replay returns `200 application/json` (no duplicate run/call).
//! - Conflicting payload with same key returns `409 KEY_CONFLICT`.
//! - New run returns `200 text/event-stream` with bounded channel, 15s heartbeats,
//!   monotonic `id`, cancellation propagation, and atomic DB commit BEFORE terminal event.

use std::collections::BTreeSet;
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, State};
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use zeo_engine::{
    EngineError, EngineEventPayload, EngineMode, EngineRequest, ExecutionBudget, ExecutionScope,
    ModelAlias, OutcomeKind, OutputKind, RunId, SourceRevisionRef,
};
use zeo_security::{RequestId, ToolPolicy};

use crate::auth::{
    authenticate_session, extract_idempotency_key, sha256_hex, verify_csrf_and_origin,
};
use crate::error::AppError;
use crate::http_embedder::is_slow_network_reason;
use crate::repositories::runs_repo::{self, FinishRunParams, NewRunSource, ReserveChatOutcome};
use crate::repositories::{RepoError, auth_repo, documents_repo};
use crate::state::AppState;
use crate::streaming::{
    SSE_CHANNEL_CAPACITY, encode_engine_event, format_sse_event, format_sse_heartbeat,
    run_cancelled_payload, run_completed_payload, run_failed_payload, run_started_payload,
    sse_response, stage_payload,
};

const MAX_MESSAGE_CHARS: usize = 16_000;
const MAX_SOURCE_IDS: usize = 32;
const MAX_SHEET_IDS: usize = 20;

/// Request body accepted by `POST /api/v1/chat`.
#[derive(Debug, Deserialize)]
pub struct ChatRequest {
    pub conversation_id: String,
    pub message: String,
    pub mode: EngineMode,
    #[serde(default)]
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub sheet_ids: Vec<String>,
    #[serde(default = "default_model_alias")]
    pub model: ModelAlias,
    #[serde(default)]
    pub allow_fallback: bool,
    #[serde(default = "default_outputs")]
    pub output: Vec<OutputKind>,
}

fn default_model_alias() -> ModelAlias {
    ModelAlias::Primary
}

fn default_outputs() -> Vec<OutputKind> {
    vec![OutputKind::Text, OutputKind::Citations]
}

/// JSON body returned when an `Idempotency-Key` matches an existing run.
#[derive(Debug, Serialize)]
pub struct IdempotentRunResponse {
    pub run_id: String,
    pub state: String,
    pub status_url: String,
}

/// `POST /api/v1/chat` — reserves a run atomically and returns SSE or idempotent JSON.
pub async fn post_chat(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
    Json(payload): Json<ChatRequest>,
) -> Result<Response, AppError> {
    let session = authenticate_session(state.db.as_ref(), &headers, &request_id).await?;
    verify_csrf_and_origin(&state.config, &session, &headers, &request_id)?;
    let idempotency_key = extract_idempotency_key(&headers, &request_id)?;

    let Some(db) = state.db.as_ref() else {
        return Err(AppError::DependencyUnavailable { request_id });
    };

    let (normalized_sources, normalized_sheet_ids) = validate_chat_request(&payload, &request_id)?;
    let digest = canonical_chat_digest(&payload, &normalized_sources, &normalized_sheet_ids);

    let mode_str = enum_snake_case(&payload.mode);
    let model_str = enum_snake_case(&payload.model);

    // Authorize and pin document revisions from SQLite BEFORE reserving the run.
    let authorized_revisions = if normalized_sources.is_empty() {
        Vec::new()
    } else {
        documents_repo::resolve_authorized_revisions(
            db.pool(),
            session.owner_id,
            &normalized_sources,
        )
        .await
        .map_err(|err| map_repo_error(err, &request_id))?
    };

    if authorized_revisions
        .iter()
        .any(|r| matches!(r.kind.as_str(), "xlsx" | "csv"))
        && !matches!(
            payload.mode,
            EngineMode::Auto | EngineMode::Mixed | EngineMode::Analytics
        )
    {
        return Err(AppError::InvalidRequest { request_id });
    }
    let run_id_typed = RunId::generate();
    let run_id_str = run_id_typed.to_string();

    let reservation = runs_repo::reserve_chat_run(
        db.pool(),
        session.owner_id,
        payload.conversation_id.trim(),
        &idempotency_key,
        &digest,
        &model_str,
        &mode_str,
        payload.message.trim(),
        &run_id_str,
    )
    .await
    .map_err(|err| map_repo_error(err, &request_id))?;

    match reservation {
        ReserveChatOutcome::Existing { run_id, state } => {
            let status_url = format!("/api/v1/runs/{run_id}");
            Ok((
                StatusCode::OK,
                Json(IdempotentRunResponse {
                    run_id,
                    state,
                    status_url,
                }),
            )
                .into_response())
        }
        ReserveChatOutcome::Created { run_id, .. } => {
            let _ = auth_repo::write_audit_event(
                db.pool(),
                Some(session.owner_id),
                Some(request_id.as_str()),
                "chat.run_started",
                Some("run"),
                Some(&run_id),
                "accepted",
                &serde_json::json!({ "mode": mode_str, "model": model_str }).to_string(),
            )
            .await;

            if !state.chat_limiter.check(
                &session.owner_id.to_string(),
                crate::clock::current_unix_secs(),
            ) {
                let _ = runs_repo::finish_run_atomic(
                    db.pool(),
                    FinishRunParams {
                        owner_id: session.owner_id,
                        run_id: &run_id,
                        conversation_id: payload.conversation_id.trim(),
                        target_state: "failed",
                        outcome: None,
                        failure_code: Some("RATE_LIMITED"),
                        assistant_content: None,
                        message_status: "interrupted",
                        input_tokens: None,
                        output_tokens: None,
                        cost_micro_usd: None,
                        model_alias: &model_str,
                    },
                )
                .await;
                return Err(AppError::RateLimited { request_id });
            }

            let Some(cancel_token) = state.active_runs.try_register_owned(
                &run_id,
                session.owner_id,
                &state.shutdown,
                crate::streaming::MAX_ACTIVE_RUNS_PER_OWNER,
                crate::streaming::MAX_ACTIVE_RUNS_GLOBAL,
            ) else {
                let _ = runs_repo::finish_run_atomic(
                    db.pool(),
                    FinishRunParams {
                        owner_id: session.owner_id,
                        run_id: &run_id,
                        conversation_id: payload.conversation_id.trim(),
                        target_state: "failed",
                        outcome: None,
                        failure_code: Some("RATE_LIMITED"),
                        assistant_content: None,
                        message_status: "interrupted",
                        input_tokens: None,
                        output_tokens: None,
                        cost_micro_usd: None,
                        model_alias: &model_str,
                    },
                )
                .await;
                return Err(AppError::RateLimited { request_id });
            };
            let (tx, rx) = mpsc::channel(SSE_CHANNEL_CAPACITY);

            let pinned_sources = authorized_revisions
                .iter()
                .map(|r| SourceRevisionRef {
                    source_id: r.document_id.clone(),
                    revision: r.revision_number,
                })
                .collect();

            let engine_request = EngineRequest {
                scope: ExecutionScope {
                    owner_id: session.owner_id,
                    run_id: run_id_typed,
                    pinned_sources,
                    tool_policy: ToolPolicy::deny_all(),
                },
                mode: payload.mode,
                model: payload.model,
                allow_fallback: payload.allow_fallback,
                outputs: payload.output,
                message: payload.message.trim().to_owned(),
                budget: ExecutionBudget {
                    deadline: state.config.chat_deadline(),
                    ..ExecutionBudget::default()
                },
            };

            let task_state = state.clone();
            let task_db = db.clone();
            let task_cancel = cancel_token.clone();
            let task_run_id = run_id.clone();
            let task_conv_id = payload.conversation_id.trim().to_owned();
            let task_owner = session.owner_id;
            let task_session_id = session.session_id.clone();
            let task_idle_secs = state.config.session_idle_timeout_secs;
            let heartbeat_every = state.config.sse_heartbeat();
            let deadline = state.config.chat_deadline();

            tokio::spawn(async move {
                drive_sse_run(
                    SseRunContext {
                        state: task_state,
                        db: task_db,
                        owner_id: task_owner,
                        session_id: task_session_id,
                        idle_timeout_secs: task_idle_secs,
                        conversation_id: task_conv_id,
                        run_id: task_run_id,
                        run_id_typed,
                        model_str,
                        revisions: authorized_revisions,
                        sheet_ids: normalized_sheet_ids,
                        cancel: task_cancel,
                        heartbeat_every,
                        deadline,
                        tx,
                    },
                    engine_request,
                )
                .await;
            });

            Ok(sse_response(rx, cancel_token, run_id, state.active_runs))
        }
    }
}

struct SseRunContext {
    state: AppState,
    db: crate::db::Database,
    owner_id: zeo_security::OwnerId,
    session_id: String,
    idle_timeout_secs: u64,
    conversation_id: String,
    run_id: String,
    run_id_typed: RunId,
    model_str: String,
    revisions: Vec<documents_repo::AuthorizedRevision>,
    sheet_ids: Vec<String>,
    cancel: tokio_util::sync::CancellationToken,
    heartbeat_every: Duration,
    deadline: Duration,
    tx: mpsc::Sender<axum::body::Bytes>,
}

async fn send_event_cancellable(
    tx: &mpsc::Sender<axum::body::Bytes>,
    cancel: &tokio_util::sync::CancellationToken,
    seq: &mut u64,
    event_name: &str,
    data: &serde_json::Value,
) -> bool {
    *seq += 1;
    let frame = format_sse_event(*seq, event_name, data);
    tokio::select! {
        _ = cancel.cancelled() => false,
        res = tx.send(frame) => res.is_ok(),
    }
}

async fn send_event(
    tx: &mpsc::Sender<axum::body::Bytes>,
    seq: &mut u64,
    event_name: &str,
    data: &serde_json::Value,
) -> bool {
    *seq += 1;
    let frame = format_sse_event(*seq, event_name, data);
    tx.send(frame).await.is_ok()
}

async fn drive_sse_run(ctx: SseRunContext, mut engine_request: EngineRequest) {
    let mut seq = 0u64;
    let _ = runs_repo::transition_run_state(ctx.db.pool(), ctx.owner_id, &ctx.run_id, "executing")
        .await;

    let started = run_started_payload(&ctx.run_id, &ctx.model_str, engine_request.mode);
    if !send_event(&ctx.tx, &mut seq, "run.started", &started).await {
        let _ = runs_repo::finish_run_atomic(
            ctx.db.pool(),
            FinishRunParams {
                owner_id: ctx.owner_id,
                run_id: &ctx.run_id,
                conversation_id: &ctx.conversation_id,
                target_state: "cancelled",
                outcome: None,
                failure_code: Some("CLIENT_DISCONNECTED"),
                assistant_content: None,
                message_status: "cancelled",
                input_tokens: None,
                output_tokens: None,
                cost_micro_usd: None,
                model_alias: &ctx.model_str,
            },
        )
        .await;
        ctx.state.active_runs.remove(&ctx.run_id);
        return;
    }

    let stage = stage_payload(&ctx.run_id, "executing");
    if !send_event_cancellable(&ctx.tx, &ctx.cancel, &mut seq, "stage", &stage).await {
        let _ = runs_repo::finish_run_atomic(
            ctx.db.pool(),
            FinishRunParams {
                owner_id: ctx.owner_id,
                run_id: &ctx.run_id,
                conversation_id: &ctx.conversation_id,
                target_state: "cancelled",
                outcome: None,
                failure_code: Some("CLIENT_DISCONNECTED"),
                assistant_content: None,
                message_status: "cancelled",
                input_tokens: None,
                output_tokens: None,
                cost_micro_usd: None,
                model_alias: &ctx.model_str,
            },
        )
        .await;
        ctx.state.active_runs.remove(&ctx.run_id);
        return;
    }

    let (event_tx, mut event_rx) = mpsc::channel(SSE_CHANNEL_CAPACITY);
    let mut heartbeat = tokio::time::interval(ctx.heartbeat_every);
    heartbeat.tick().await; // consume immediate first tick
    let deadline_sleep = tokio::time::sleep(ctx.deadline);
    tokio::pin!(deadline_sleep);

    let mut accumulated_text = String::new();
    let mut source_refs: Vec<String> = Vec::new();
    let mut completed_source_refs: Option<Vec<String>> = None;
    let mut output_tokens: Option<i64> = None;
    let mut terminal_outcome: Option<OutcomeKind> = None;
    let mut terminal_failure: Option<(String, bool)> = None;
    let mut terminal_cancelled: Option<String> = None;
    let mut engine_done = false;
    let mut engine_err: Option<EngineError> = None;

    let sheets: Vec<_> = ctx
        .revisions
        .iter()
        .filter(|r| matches!(r.kind.as_str(), "xlsx" | "csv"))
        .collect();
    let mut skip_engine = false;
    let mut sheet_ref = None;
    if engine_request.mode == EngineMode::Analytics
        || (!sheets.is_empty()
            && matches!(engine_request.mode, EngineMode::Auto | EngineMode::Mixed))
    {
        let mixed =
            sheets.len() < ctx.revisions.len() && engine_request.mode != EngineMode::Analytics;
        let calculation = crate::analytics::answer(
            &ctx.state,
            &engine_request,
            &sheets,
            &ctx.sheet_ids,
            mixed,
            ctx.cancel.clone(),
        );
        let answer = tokio::select! {
            _=ctx.cancel.cancelled()=>{terminal_cancelled=Some("cancelled_by_user".into());None}
            _=&mut deadline_sleep=>{ctx.cancel.cancel(); terminal_failure=Some(("DEADLINE_EXCEEDED".into(),true));None}
            result=calculation=>match result{Ok(answer)=>Some(answer),Err(())=>{terminal_failure=Some(("CALCULATION_FAILED".into(),false));None}}
        };
        if let Some(mut answer) = answer {
            sheet_ref = answer.reference;
            skip_engine = !mixed || sheet_ref.is_none();
            terminal_outcome = Some(answer.outcome);
            if !skip_engine {
                engine_request
                    .scope
                    .pinned_sources
                    .retain(|p| !sheets.iter().any(|s| s.document_id == p.source_id));
                engine_request.mode = EngineMode::Documents;
                engine_request.outputs = vec![OutputKind::Text, OutputKind::Citations];
                let question = engine_request
                    .message
                    .split_once(';')
                    .map_or(engine_request.message.as_str(), |(_, q)| q);
                engine_request.message = format!(
                    "Report only what the documents say about this question. Do not infer spreadsheet values or compare against unseen data. {question}"
                );
                answer.text.push_str("\n\n**Document evidence**\n\n");
            }
            accumulated_text = answer.text;
            answer
                .frames
                .push(serde_json::json!({"type":"text.delta","text":accumulated_text}));
            for mut frame in answer.frames {
                frame["run_id"] = serde_json::json!(ctx.run_id);
                frame["v"] = serde_json::json!(1);
                if !send_event_cancellable(
                    &ctx.tx,
                    &ctx.cancel,
                    &mut seq,
                    frame["type"].as_str().unwrap_or_default(),
                    &frame,
                )
                .await
                {
                    terminal_cancelled = Some("client_disconnected".into());
                    break;
                }
            }
        }
    }
    let mut engine_fut = std::pin::pin!(async {
        ctx.state
            .engine
            .execute_stream(engine_request, ctx.cancel.clone(), event_tx)
            .await
    });
    while !skip_engine && terminal_failure.is_none() && terminal_cancelled.is_none() {
        tokio::select! {
            res = &mut engine_fut, if !engine_done => {
                engine_done = true;
                if let Err(err) = res {
                    engine_err = Some(err);
                }
            }
            _ = ctx.cancel.cancelled() => {
                terminal_cancelled = Some("cancelled_by_user".to_owned());
                break;
            }
            _ = &mut deadline_sleep => {
                ctx.cancel.cancel();
                terminal_failure = Some(("DEADLINE_EXCEEDED".to_owned(), true));
                break;
            }
            _ = heartbeat.tick() => {
                let sent = tokio::select! {
                    _ = ctx.cancel.cancelled() => false,
                    r = ctx.tx.send(format_sse_heartbeat()) => r.is_ok(),
                };
                if !sent {
                    ctx.cancel.cancel();
                    terminal_cancelled = Some("client_disconnected".to_owned());
                    break;
                }
            }
            maybe_ev = event_rx.recv() => {
                let Some(ev) = maybe_ev else {
                    if engine_done {
                        break;
                    }
                    continue;
                };

                match &ev.payload {
                    EngineEventPayload::RunStarted { .. } => {
                        // Backend already emitted canonical run.started frame.
                        continue;
                    }
                    EngineEventPayload::TextDelta { text } => {
                        accumulated_text.push_str(text);
                    }
                    EngineEventPayload::Citation {
                        source_ref,
                        source_id,
                        revision,chunk_id,qdrant_point_id,excerpt,..
                    } => {
                        let Some(pin)=ctx.revisions.iter().find(|r|r.document_id==*source_id && r.revision_number==*revision) else{
                            terminal_failure=Some(("STALE_REVISION".into(),false));break;
                        };
                        let (_,citation)=encode_engine_event(&ctx.run_id_typed,&ev.payload);
                        if runs_repo::record_run_source(ctx.db.pool(), NewRunSource {
                            owner_id:ctx.owner_id,run_id:&ctx.run_id,source_ref,document_id:source_id,
                            revision_id:&pin.revision_id,chunk_id:Some(chunk_id),qdrant_point_id:Some(qdrant_point_id),
                            result:None,locator_json:&citation.to_string(),evidence_hash:&sha256_hex(excerpt.as_deref().unwrap_or_default().as_bytes())
                        }).await.is_err(){
                            terminal_failure=Some(("STALE_REVISION".into(),false));break;
                        }
                        source_refs.push(source_ref.clone());
                    }
                    EngineEventPayload::Metrics {
                        output_tokens: ot, ..
                    } => {
                        output_tokens = ot.and_then(|v| i64::try_from(v).ok());
                    }
                    EngineEventPayload::RunCompleted {
                        outcome,
                        source_refs: refs,
                        ..
                    } => {
                        terminal_outcome = Some(if sheet_ref.is_some() && (*outcome!=OutcomeKind::Answer || terminal_outcome!=Some(OutcomeKind::Answer)){OutcomeKind::Partial}else{*outcome});
                        completed_source_refs = Some(refs.clone());
                        continue; // Hold until atomic DB commit finishes.
                    }
                    EngineEventPayload::RunFailed { code, retryable } => {
                        terminal_failure = Some((code.clone(), *retryable));
                        continue;
                    }
                    EngineEventPayload::RunCancelled { reason } => {
                        terminal_cancelled = Some(reason.clone());
                        continue;
                    }
                    _ => {}
                }

                let (name, data) = encode_engine_event(&ctx.run_id_typed, &ev.payload);
                if !send_event_cancellable(&ctx.tx, &ctx.cancel, &mut seq, name, &data).await {
                    ctx.cancel.cancel();
                    terminal_cancelled = Some("client_disconnected".to_owned());
                    break;
                }
            }
        }
    }

    if terminal_cancelled.is_none()
        && terminal_failure.is_none()
        && let Some(err) = engine_err
    {
        let (code, retryable) = match &err {
            EngineError::Unavailable { reason } if is_slow_network_reason(reason) => {
                ("NETWORK_TIMEOUT", true)
            }
            EngineError::Unavailable { .. } => ("DEPENDENCY_UNAVAILABLE", true),
            EngineError::Cancelled => ("CANCELLED_BY_USER", false),
            EngineError::DeadlineExceeded => ("DEADLINE_EXCEEDED", true),
            EngineError::InvalidInput { .. } => ("INVALID_REQUEST", false),
            EngineError::BudgetExceeded => ("BUDGET_EXCEEDED", false),
            EngineError::PolicyDenied => ("POLICY_DENIED", false),
        };
        if code != "CANCELLED_BY_USER" {
            tracing::warn!(
                run_id = %ctx.run_id,
                error_code = code,
                retryable,
                "engine run ended with error"
            );
        }
        if code == "CANCELLED_BY_USER" {
            terminal_cancelled = Some("cancelled_by_user".to_owned());
        } else {
            terminal_failure = Some((code.to_owned(), retryable));
        }
    }

    // Atomic DB commit BEFORE sending terminal SSE frame (Agent.md §6).
    if let Some(reason) = terminal_cancelled {
        let failure_code = if reason == "client_disconnected" {
            "CLIENT_DISCONNECTED"
        } else {
            "CANCELLED_BY_USER"
        };
        let _ = runs_repo::finish_run_atomic(
            ctx.db.pool(),
            FinishRunParams {
                owner_id: ctx.owner_id,
                run_id: &ctx.run_id,
                conversation_id: &ctx.conversation_id,
                target_state: "cancelled",
                outcome: None,
                failure_code: Some(failure_code),
                assistant_content: None,
                message_status: "cancelled",
                input_tokens: None,
                output_tokens,
                cost_micro_usd: None,
                model_alias: &ctx.model_str,
            },
        )
        .await;
        let data = run_cancelled_payload(&ctx.run_id, &reason);
        let _ = send_event(&ctx.tx, &mut seq, "run.cancelled", &data).await;
    } else if let Some((code, retryable)) = terminal_failure {
        let _ = runs_repo::finish_run_atomic(
            ctx.db.pool(),
            FinishRunParams {
                owner_id: ctx.owner_id,
                run_id: &ctx.run_id,
                conversation_id: &ctx.conversation_id,
                target_state: "failed",
                outcome: None,
                failure_code: Some(&code),
                assistant_content: None,
                message_status: "interrupted",
                input_tokens: None,
                output_tokens,
                cost_micro_usd: None,
                model_alias: &ctx.model_str,
            },
        )
        .await;
        let data = run_failed_payload(&ctx.run_id, &code, retryable);
        let _ = send_event(&ctx.tx, &mut seq, "run.failed", &data).await;
    } else {
        // Re-verify the caller's session is still active before persisting a completed answer
        // so revocation during streaming never commits late output (AstraCyber Phase 02).
        let now_iso = crate::clock::utc_now_iso8601();
        let idle_i64 = i64::try_from(ctx.idle_timeout_secs).unwrap_or(1_800);
        let idle_cutoff_iso = crate::clock::utc_offset_iso8601(-idle_i64);
        let still_active = auth_repo::is_session_active(
            ctx.db.pool(),
            &ctx.session_id,
            ctx.owner_id,
            &now_iso,
            &idle_cutoff_iso,
        )
        .await
        .unwrap_or(false);
        if !still_active {
            let _ = runs_repo::finish_run_atomic(
                ctx.db.pool(),
                FinishRunParams {
                    owner_id: ctx.owner_id,
                    run_id: &ctx.run_id,
                    conversation_id: &ctx.conversation_id,
                    target_state: "cancelled",
                    outcome: None,
                    failure_code: Some("SESSION_REVOKED"),
                    assistant_content: None,
                    message_status: "cancelled",
                    input_tokens: None,
                    output_tokens,
                    cost_micro_usd: None,
                    model_alias: &ctx.model_str,
                },
            )
            .await;
            let data = run_cancelled_payload(&ctx.run_id, "session_revoked");
            let _ = send_event(&ctx.tx, &mut seq, "run.cancelled", &data).await;
            return;
        }

        let outcome = terminal_outcome.unwrap_or(OutcomeKind::Answer);
        let outcome_str = enum_snake_case(&outcome);
        let finish = runs_repo::finish_run_atomic(
            ctx.db.pool(),
            FinishRunParams {
                owner_id: ctx.owner_id,
                run_id: &ctx.run_id,
                conversation_id: &ctx.conversation_id,
                target_state: "completed",
                outcome: Some(&outcome_str),
                failure_code: None,
                assistant_content: Some(&accumulated_text),
                message_status: "complete",
                input_tokens: None,
                output_tokens,
                cost_micro_usd: None,
                model_alias: &ctx.model_str,
            },
        )
        .await;

        match finish {
            Ok(done) if done.applied => {
                let message_id = done.message_id.unwrap_or_default();
                let mut final_refs = completed_source_refs.unwrap_or(source_refs);
                final_refs.extend(sheet_ref);
                let data =
                    run_completed_payload(&ctx.run_id, &outcome_str, &message_id, &final_refs);
                let _ = send_event(&ctx.tx, &mut seq, "run.completed", &data).await;
            }
            Ok(done) if done.state == "cancelled" => {
                let data = run_cancelled_payload(&ctx.run_id, "cancelled");
                let _ = send_event(&ctx.tx, &mut seq, "run.cancelled", &data).await;
            }
            _ => {
                let data = run_failed_payload(&ctx.run_id, "INTERNAL_ERROR", false);
                let _ = send_event(&ctx.tx, &mut seq, "run.failed", &data).await;
            }
        }
    }

    ctx.state.active_runs.remove(&ctx.run_id);
}

fn validate_chat_request(
    payload: &ChatRequest,
    request_id: &RequestId,
) -> Result<(Vec<String>, Vec<String>), AppError> {
    if payload.conversation_id.trim().is_empty() {
        return Err(AppError::InvalidRequest {
            request_id: request_id.clone(),
        });
    }
    let msg_len = payload.message.trim().chars().count();
    if msg_len == 0 || msg_len > MAX_MESSAGE_CHARS {
        return Err(AppError::InvalidRequest {
            request_id: request_id.clone(),
        });
    }
    if payload.output.is_empty() {
        return Err(AppError::InvalidRequest {
            request_id: request_id.clone(),
        });
    }
    if payload.source_ids.len() > MAX_SOURCE_IDS || payload.sheet_ids.len() > MAX_SHEET_IDS {
        return Err(AppError::InvalidRequest {
            request_id: request_id.clone(),
        });
    }

    let mut unique_sources = BTreeSet::new();
    for raw in &payload.source_ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 128 {
            return Err(AppError::InvalidRequest {
                request_id: request_id.clone(),
            });
        }
        unique_sources.insert(trimmed.to_owned());
    }

    let mut unique_sheets = BTreeSet::new();
    for raw in &payload.sheet_ids {
        let trimmed = raw.trim();
        let valid_sheet = trimmed
            .strip_prefix('s')
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
        if !valid_sheet {
            return Err(AppError::InvalidRequest {
                request_id: request_id.clone(),
            });
        }
        unique_sheets.insert(trimmed.to_owned());
    }

    let requires_sources = matches!(
        payload.mode,
        EngineMode::Documents | EngineMode::Analytics | EngineMode::Mixed
    );
    if requires_sources && unique_sources.is_empty() {
        return Err(AppError::InvalidRequest {
            request_id: request_id.clone(),
        });
    }

    let has_chart = payload.output.contains(&OutputKind::Chart);
    let has_table = payload.output.contains(&OutputKind::Table);
    if has_chart && !has_table {
        return Err(AppError::InvalidRequest {
            request_id: request_id.clone(),
        });
    }

    if payload.mode == EngineMode::Chat && payload.output.contains(&OutputKind::Image) {
        return Err(AppError::InvalidRequest {
            request_id: request_id.clone(),
        });
    }

    Ok((
        unique_sources.into_iter().collect(),
        unique_sheets.into_iter().collect(),
    ))
}

fn canonical_chat_digest(
    payload: &ChatRequest,
    sorted_sources: &[String],
    sorted_sheet_ids: &[String],
) -> String {
    let mut outputs: Vec<String> = payload.output.iter().map(enum_snake_case).collect();
    outputs.sort();
    outputs.dedup();
    let mut canonical = serde_json::json!({
        "conversation_id": payload.conversation_id.trim(),
        "message": payload.message.trim(),
        "mode": enum_snake_case(&payload.mode),
        "source_ids": sorted_sources,
        "model": enum_snake_case(&payload.model),
        "allow_fallback": payload.allow_fallback,
        "output": outputs,
    });
    if !sorted_sheet_ids.is_empty() {
        canonical["sheet_ids"] = serde_json::json!(sorted_sheet_ids);
    }
    sha256_hex(canonical.to_string().as_bytes())
}

fn enum_snake_case<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn map_repo_error(err: RepoError, request_id: &RequestId) -> AppError {
    match err {
        RepoError::NotFound => AppError::NotFound {
            request_id: request_id.clone(),
        },
        RepoError::SourceNotReady => AppError::SourceNotReady {
            request_id: request_id.clone(),
        },
        RepoError::KeyConflict => AppError::KeyConflict {
            request_id: request_id.clone(),
        },
        RepoError::StaleRevision => AppError::StaleRevision {
            request_id: request_id.clone(),
        },
        RepoError::InvalidInput(_) => AppError::InvalidRequest {
            request_id: request_id.clone(),
        },
        RepoError::Database(e) => AppError::Internal {
            request_id: request_id.clone(),
            reason: e.to_string(),
        },
    }
}
