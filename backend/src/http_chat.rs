//! Provider-neutral streaming HTTP chat adapter compatible with OpenAI `/v1/chat/completions`
//! SSE endpoints (e.g. DeepSeek `deepseek-flash`, Z.ai GLM-5.3 Flash, or local vLLM/Ollama).
//!
//! Guarantees:
//! - API key wrapped in `Redacted<String>` (never logged or returned in errors).
//! - Context-window preflight check before sending any billable request.
//! - Incremental SSE parser handling arbitrary TCP chunk splits.
//! - Discards unknown vendor fields and private reasoning fields (`reasoning_content`, `reasoning`).
//! - Bounded retry ONLY before any response stream opens on transient `429`/`502`/`503`/`504`;
//!   NEVER retries after ANY output delta is emitted or after ambiguous timeouts!
//! - Respects `CancellationToken` immediately mid-stream.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeo_engine::chat::{
    ChatChunk, ChatCompletionRequest, ChatProvider, ChatProviderError, ChatRole,
};
use zeo_engine::port::EngineHealth;
use zeo_engine::rag::estimate_tokens;
use zeo_security::Redacted;

use crate::http_embedder::{classify_reqwest_error, safe_error_hint};

const MAX_SSE_LINE_BYTES: usize = 65_536;
const MAX_CONNECT_TIMEOUT_SECS: u64 = 20;

/// Configuration for `HttpChatProvider`.
#[derive(Clone)]
pub struct HttpChatConfig {
    /// Base URL (e.g. `https://api.deepseek.com` or `http://127.0.0.1:8082`).
    pub base_url: String,
    /// Optional Bearer API key (wrapped in `Redacted`).
    pub api_key: Option<Redacted<String>>,
    /// Configured upstream model ID (e.g. `deepseek-flash`).
    pub model: String,
    /// Verified total context window limit in tokens.
    pub context_limit_tokens: usize,
    /// Per-request timeout guarding both handshake and stream reads.
    pub timeout: Duration,
    /// Pre-output retry count for transient HTTP status codes (never retries after bytes emit).
    pub max_pre_output_retries: u32,
    /// Base retry backoff duration.
    pub retry_base_backoff: Duration,
}

impl fmt::Debug for HttpChatConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpChatConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key)
            .field("model", &self.model)
            .field("context_limit_tokens", &self.context_limit_tokens)
            .field("timeout", &self.timeout)
            .field("max_pre_output_retries", &self.max_pre_output_retries)
            .finish()
    }
}

/// Concrete streaming HTTP chat provider implementing `zeo_engine::chat::ChatProvider`.
#[derive(Clone)]
pub struct HttpChatProvider {
    client: Client,
    endpoint_url: String,
    config: HttpChatConfig,
}

impl fmt::Debug for HttpChatProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpChatProvider")
            .field("endpoint_url", &self.endpoint_url)
            .field("config", &self.config)
            .finish()
    }
}

#[derive(Debug, Serialize)]
struct OpenAiChatRequest<'a> {
    model: &'a str,
    messages: Vec<OpenAiMessage<'a>>,
    stream: bool,
    max_tokens: u32,
    temperature: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
}

#[derive(Debug, Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Debug, Serialize)]
struct OpenAiMessage<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Debug, Deserialize)]
struct OpenAiStreamChunk {
    #[serde(default)]
    choices: Vec<OpenAiChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

#[derive(Debug, Deserialize)]
struct OpenAiChoice {
    #[serde(default)]
    delta: Option<OpenAiDelta>,
    #[serde(default)]
    finish_reason: Option<String>,
}

/// Deliberately ignores `reasoning_content`, `reasoning`, and unknown vendor fields.
#[derive(Debug, Deserialize)]
struct OpenAiDelta {
    #[serde(default)]
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
}

impl HttpChatProvider {
    /// Construct a validated `HttpChatProvider`.
    pub fn new(config: HttpChatConfig) -> Result<Self, ChatProviderError> {
        let base = config.base_url.trim().trim_end_matches('/');
        if !(base.starts_with("https://") || base.starts_with("http://"))
            || base.chars().any(char::is_whitespace)
        {
            return Err(ChatProviderError::Unavailable {
                reason: "chat base_url must use http:// or https://".to_owned(),
                retryable_pre_output: false,
            });
        }
        if config.model.trim().is_empty() {
            return Err(ChatProviderError::Unavailable {
                reason: "chat model must be non-empty".to_owned(),
                retryable_pre_output: false,
            });
        }
        if config.context_limit_tokens == 0 {
            return Err(ChatProviderError::Unavailable {
                reason: "chat context_limit_tokens must be greater than zero".to_owned(),
                retryable_pre_output: false,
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
            .map_err(|err| ChatProviderError::Unavailable {
                reason: format!("failed to build HTTP chat client: {err}"),
                retryable_pre_output: false,
            })?;

        Ok(Self {
            client,
            endpoint_url,
            config,
        })
    }

    fn backoff_for_attempt(&self, attempt: u32) -> Duration {
        let base_ms = u64::try_from(self.config.retry_base_backoff.as_millis())
            .unwrap_or(150)
            .max(1);
        let factor = 1u64.checked_shl(attempt.min(4)).unwrap_or(16);
        Duration::from_millis(base_ms.saturating_mul(factor).min(2_000))
    }
}

fn is_retryable_pre_output_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

impl ChatProvider for HttpChatProvider {
    fn model_id(&self) -> &str {
        &self.config.model
    }

    fn context_limit_tokens(&self) -> usize {
        self.config.context_limit_tokens
    }

    fn health(&self) -> EngineHealth {
        EngineHealth::Ready
    }

    fn stream_chat<'a>(
        &'a self,
        request: ChatCompletionRequest,
        cancel: CancellationToken,
        tx: mpsc::Sender<ChatChunk>,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChatProviderError>> + Send + 'a>> {
        Box::pin(async move {
            // Preflight context limit check before any upstream billable request.
            let prompt_tokens: usize = request
                .messages
                .iter()
                .map(|m| estimate_tokens(&m.content).saturating_add(8))
                .sum();
            let estimated = prompt_tokens.saturating_add(request.max_output_tokens as usize);
            if estimated > self.config.context_limit_tokens {
                return Err(ChatProviderError::ContextLimitExceeded {
                    estimated_tokens: estimated,
                    limit_tokens: self.config.context_limit_tokens,
                });
            }

            let wire_messages: Vec<OpenAiMessage<'_>> = request
                .messages
                .iter()
                .map(|m| OpenAiMessage {
                    role: match m.role {
                        ChatRole::System => "system",
                        ChatRole::User => "user",
                        ChatRole::Assistant => "assistant",
                    },
                    content: &m.content,
                })
                .collect();

            let body = OpenAiChatRequest {
                model: &self.config.model,
                messages: wire_messages,
                stream: true,
                max_tokens: request.max_output_tokens,
                temperature: request.temperature,
                stream_options: Some(StreamOptions {
                    include_usage: true,
                }),
            };

            // Phase 1: Establish SSE response (safe to retry pre-output ONLY on explicit transient HTTP statuses).
            let max_attempts = self.config.max_pre_output_retries.saturating_add(1);
            let mut resp_opt = None;

            for attempt in 0..max_attempts {
                if cancel.is_cancelled() {
                    return Err(ChatProviderError::Cancelled);
                }

                let mut req = self.client.post(&self.endpoint_url).json(&body);
                if let Some(key) = &self.config.api_key {
                    req = req.bearer_auth(key.expose());
                }

                let send_res = tokio::select! {
                    _ = cancel.cancelled() => return Err(ChatProviderError::Cancelled),
                    r = tokio::time::timeout(self.config.timeout, req.send()) => r,
                };

                let resp = match send_res {
                    Ok(Ok(r)) => r,
                    Ok(Err(err)) => {
                        let (kind, msg) = classify_reqwest_error("chat", &err);
                        let hint = safe_error_hint(&err);
                        tracing::warn!(
                            attempt = attempt + 1,
                            max_attempts,
                            kind,
                            is_connect = err.is_connect(),
                            is_timeout = err.is_timeout(),
                            hint = %hint,
                            reason = %msg,
                            "chat provider request failed"
                        );
                        if err.is_connect() && attempt + 1 < max_attempts {
                            tokio::time::sleep(self.backoff_for_attempt(attempt)).await;
                            continue;
                        }
                        if err.is_connect() {
                            return Err(ChatProviderError::Unavailable {
                                reason: msg,
                                retryable_pre_output: true,
                            });
                        }
                        if err.is_timeout() {
                            // Ambiguous timeout after TCP connect — never auto-retry paid inference!
                            return Err(ChatProviderError::Timeout { ambiguous: true });
                        }
                        return Err(ChatProviderError::Unavailable {
                            reason: msg,
                            retryable_pre_output: false,
                        });
                    }
                    Err(_) => {
                        tracing::warn!(
                            attempt = attempt + 1,
                            max_attempts,
                            timeout_secs = self.config.timeout.as_secs(),
                            "chat provider handshake timed out"
                        );
                        // Ambiguous handshake timeout — never auto-retry paid inference!
                        return Err(ChatProviderError::Timeout { ambiguous: true });
                    }
                };

                let status = resp.status();
                if status.is_success() {
                    resp_opt = Some(resp);
                    break;
                }

                if is_retryable_pre_output_status(status) && attempt + 1 < max_attempts {
                    tokio::time::sleep(self.backoff_for_attempt(attempt)).await;
                    continue;
                }

                return if is_retryable_pre_output_status(status) {
                    Err(ChatProviderError::Unavailable {
                        reason: format!("chat provider returned HTTP {}", status.as_u16()),
                        retryable_pre_output: true,
                    })
                } else {
                    Err(ChatProviderError::Rejected {
                        status: status.as_u16(),
                        reason: format!("chat provider rejected request ({})", status.as_u16()),
                    })
                };
            }

            let Some(mut response) = resp_opt else {
                return Err(ChatProviderError::Unavailable {
                    reason: "chat provider failed to open stream".to_owned(),
                    retryable_pre_output: true,
                });
            };

            // Phase 2: Stream SSE chunks incrementally. NEVER retry once reading starts!
            let mut buffer = String::new();
            let mut saw_done = false;
            let mut emitted_any_output = false;

            loop {
                let chunk_res = tokio::select! {
                    _ = cancel.cancelled() => return Err(ChatProviderError::Cancelled),
                    c = tokio::time::timeout(self.config.timeout, response.chunk()) => c,
                };

                let maybe_bytes = match chunk_res {
                    Ok(Ok(b)) => b,
                    Ok(Err(err)) => {
                        let (kind, msg) = classify_reqwest_error("chat stream", &err);
                        let hint = safe_error_hint(&err);
                        tracing::warn!(
                            kind,
                            is_connect = err.is_connect(),
                            is_timeout = err.is_timeout(),
                            hint = %hint,
                            emitted_any_output,
                            "chat stream read interrupted"
                        );
                        return Err(ChatProviderError::Unavailable {
                            reason: msg,
                            retryable_pre_output: !emitted_any_output,
                        });
                    }
                    Err(_) => {
                        tracing::warn!(
                            timeout_secs = self.config.timeout.as_secs(),
                            emitted_any_output,
                            "chat stream read timed out"
                        );
                        return Err(ChatProviderError::Timeout { ambiguous: true });
                    }
                };

                let Some(bytes) = maybe_bytes else {
                    break;
                };

                let piece =
                    std::str::from_utf8(&bytes).map_err(|_| ChatProviderError::InvalidStream {
                        reason: "chat stream contained invalid UTF-8".to_owned(),
                    })?;
                buffer.push_str(piece);

                while let Some(newline_idx) = buffer.find('\n') {
                    let line = buffer[..newline_idx].trim_end_matches('\r').to_owned();
                    buffer.drain(..=newline_idx);

                    if line.len() > MAX_SSE_LINE_BYTES {
                        return Err(ChatProviderError::InvalidStream {
                            reason: "chat SSE line exceeded safety cap".to_owned(),
                        });
                    }

                    if process_sse_data_line(&line, &tx, &mut emitted_any_output).await? {
                        saw_done = true;
                        break;
                    }
                }

                if buffer.len() > MAX_SSE_LINE_BYTES {
                    return Err(ChatProviderError::InvalidStream {
                        reason: "chat SSE frame exceeded safety cap".to_owned(),
                    });
                }

                if saw_done {
                    break;
                }
            }

            if !buffer.trim().is_empty() && !saw_done {
                let _ = process_sse_data_line(buffer.trim(), &tx, &mut emitted_any_output).await?;
            }

            Ok(())
        })
    }
}

async fn process_sse_data_line(
    line: &str,
    tx: &mpsc::Sender<ChatChunk>,
    emitted_any_output: &mut bool,
) -> Result<bool, ChatProviderError> {
    if line.is_empty() || line.starts_with(':') {
        return Ok(false);
    }
    let Some(raw_data) = line.strip_prefix("data:") else {
        return Ok(false);
    };
    let data = raw_data.trim();
    if data == "[DONE]" {
        let _ = tx
            .send(ChatChunk::Done {
                finish_reason: None,
            })
            .await;
        return Ok(true);
    }

    let parsed: OpenAiStreamChunk =
        serde_json::from_str(data).map_err(|_| ChatProviderError::InvalidStream {
            reason: "malformed OpenAI SSE JSON chunk".to_owned(),
        })?;

    for choice in parsed.choices {
        if let Some(delta) = choice.delta
            && let Some(content) = delta.content
            && !content.is_empty()
        {
            *emitted_any_output = true;
            if tx.send(ChatChunk::TextDelta(content)).await.is_err() {
                return Err(ChatProviderError::Cancelled);
            }
        }
        if choice.finish_reason.is_some() {
            let _ = tx
                .send(ChatChunk::Done {
                    finish_reason: choice.finish_reason,
                })
                .await;
        }
    }

    if let Some(usage) = parsed.usage
        && tx
            .send(ChatChunk::Usage {
                input_tokens: usage.prompt_tokens,
                output_tokens: usage.completion_tokens,
            })
            .await
            .is_err()
    {
        return Err(ChatProviderError::Cancelled);
    }

    Ok(false)
}
