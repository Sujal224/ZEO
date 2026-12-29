//! Strongly typed, validated application configuration.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use thiserror::Error;
use validator::Validate;
use zeo_security::Redacted;

const DEFAULT_BIND_HOST: &str = "127.0.0.1";
const DEFAULT_BIND_PORT: u16 = 8080;
const DEFAULT_LOG_LEVEL: &str = "info,zeo_backend=debug,tower_http=info";
const DEFAULT_BODY_LIMIT_BYTES: usize = 1_048_576; // 1 MiB for control-plane JSON
const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 30;
const DEFAULT_SHUTDOWN_TIMEOUT_SECS: u64 = 15;
const DEFAULT_DATABASE_MAX_CONNECTIONS: u32 = 5;
const DEFAULT_DATABASE_BUSY_TIMEOUT_MS: u64 = 5_000;
const DEFAULT_QDRANT_COLLECTION: &str = "zeo_text_768_v1";
const DEFAULT_QDRANT_VECTOR_SIZE: usize = 768;
const DEFAULT_QDRANT_TIMEOUT_SECS: u64 = 10;
const DEFAULT_SESSION_TTL_SECS: u64 = 43_200; // 12h absolute max
const DEFAULT_SESSION_IDLE_TIMEOUT_SECS: u64 = 1_800; // 30m idle timeout
const DEFAULT_SSE_HEARTBEAT_SECS: u64 = 15;
const DEFAULT_CHAT_DEADLINE_SECS: u64 = 120;
const DEFAULT_MAX_UPLOAD_BYTES: u64 = 25 * 1024 * 1024; // 25 MiB
const DEFAULT_WORKER_POLL_MS: u64 = 1_000;
const DEFAULT_WORKER_MAX_CONCURRENCY: usize = 2;
const DEFAULT_EMBED_TIMEOUT_SECS: u64 = 15;
const DEFAULT_EMBED_MAX_RETRIES: u32 = 2;
const DEFAULT_CHAT_CONTEXT_LIMIT_TOKENS: usize = 16_384;
const DEFAULT_CHAT_MAX_OUTPUT_TOKENS: usize = 4_096;
const DEFAULT_CHAT_TIMEOUT_SECS: u64 = 60;
const DEFAULT_CHAT_MAX_RETRIES: u32 = 1;
const DEFAULT_RAG_MAX_CANDIDATES: u32 = 40;
const DEFAULT_RAG_MAX_PASSAGES: usize = 12;
const DEFAULT_RAG_BROAD_MAX_PASSAGES: usize = 18;
const DEFAULT_RAG_EVIDENCE_TOKEN_BUDGET: usize = 6_000;
const DEFAULT_RAG_NEIGHBOR_WINDOW: u32 = 1;
const DEFAULT_RAG_MAX_NEIGHBOR_SEEDS: usize = 3;
const DEFAULT_RAG_MAX_LEXICAL_SCAN_CHUNKS: u32 = 1_000;

/// Deployment environment classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEnv {
    Development,
    Test,
    Production,
}

impl AppEnv {
    fn parse(raw: &str) -> Result<Self, ConfigError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "development" | "dev" => Ok(Self::Development),
            "test" => Ok(Self::Test),
            "production" | "prod" => Ok(Self::Production),
            other => Err(ConfigError::InvalidValue {
                key: "ZEO_ENV",
                reason: format!(
                    "unsupported value '{other}' (expected development|test|production)"
                ),
            }),
        }
    }
}

/// Structured log output mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Pretty,
    Json,
}

impl LogFormat {
    fn parse(raw: &str) -> Result<Self, ConfigError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pretty" | "compact" | "text" => Ok(Self::Pretty),
            "json" => Ok(Self::Json),
            other => Err(ConfigError::InvalidValue {
                key: "ZEO_LOG_FORMAT",
                reason: format!("unsupported value '{other}' (expected pretty|json)"),
            }),
        }
    }
}

/// Configuration loading and validation failures.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("invalid value for {key}: {reason}")]
    InvalidValue { key: &'static str, reason: String },

    #[error("configuration validation failed: {0}")]
    Validation(#[from] validator::ValidationErrors),
}

/// Validated backend configuration. Sensitive values are wrapped in `Redacted`.
#[derive(Clone, Validate)]
pub struct AppConfig {
    pub env: AppEnv,
    pub bind_host: IpAddr,
    #[validate(range(min = 1, max = 65535))]
    pub bind_port: u16,
    #[validate(length(min = 1, max = 256))]
    pub log_level: String,
    pub log_format: LogFormat,
    #[validate(range(min = 1_024, max = 33_554_432))]
    pub request_body_limit_bytes: usize,
    #[validate(range(min = 1, max = 300))]
    pub request_timeout_secs: u64,
    #[validate(range(min = 1, max = 120))]
    pub shutdown_timeout_secs: u64,
    pub public_origin: Option<String>,
    pub database_url: Option<Redacted<String>>,
    #[validate(range(min = 1, max = 32))]
    pub database_max_connections: u32,
    #[validate(range(min = 100, max = 30_000))]
    pub database_busy_timeout_ms: u64,
    pub qdrant_url: Option<String>,
    pub qdrant_api_key: Option<Redacted<String>>,
    #[validate(length(min = 1, max = 128))]
    pub qdrant_collection: String,
    #[validate(range(min = 64, max = 4_096))]
    pub qdrant_vector_size: usize,
    #[validate(range(min = 1, max = 60))]
    pub qdrant_timeout_secs: u64,
    #[validate(range(min = 300, max = 604_800))]
    pub session_ttl_secs: u64,
    #[validate(range(min = 60, max = 86_400))]
    pub session_idle_timeout_secs: u64,
    pub session_cookie_secure: bool,
    pub edge_assertion_secret: Option<Redacted<String>>,
    pub allowed_owner_subject: Option<String>,
    pub dev_insecure: bool,
    #[validate(range(min = 1, max = 60))]
    pub sse_heartbeat_secs: u64,
    #[validate(range(min = 5, max = 300))]
    pub chat_deadline_secs: u64,
    pub blob_dir: Option<Redacted<String>>,
    #[validate(range(min = 1_024, max = 104_857_600))]
    pub max_upload_bytes: u64,
    #[validate(range(min = 100, max = 30_000))]
    pub worker_poll_ms: u64,
    #[validate(range(min = 1, max = 16))]
    pub worker_max_concurrency: usize,
    pub embed_base_url: Option<String>,
    pub embed_api_key: Option<Redacted<String>>,
    pub embed_model: Option<String>,
    pub embed_profile_id: Option<String>,
    #[validate(range(min = 1, max = 120))]
    pub embed_timeout_secs: u64,
    #[validate(range(min = 0, max = 5))]
    pub embed_max_retries: u32,
    pub embed_query_prefix: Option<String>,
    pub embed_document_prefix: Option<String>,
    pub chat_base_url: Option<String>,
    pub chat_api_key: Option<Redacted<String>>,
    pub chat_model: Option<String>,
    #[validate(range(min = 512, max = 262_144))]
    pub chat_context_limit_tokens: usize,
    #[validate(range(min = 64, max = 32_768))]
    pub chat_max_output_tokens: usize,
    #[validate(range(min = 1, max = 300))]
    pub chat_timeout_secs: u64,
    #[validate(range(min = 0, max = 2))]
    pub chat_max_retries: u32,
    #[validate(range(min = 1, max = 100))]
    pub rag_max_candidates: u32,
    #[validate(range(min = 1, max = 64))]
    pub rag_max_passages: usize,
    #[validate(range(min = 1, max = 64))]
    pub rag_broad_max_passages: usize,
    #[validate(range(min = 256, max = 131_072))]
    pub rag_evidence_token_budget: usize,
    #[validate(range(min = 0, max = 4))]
    pub rag_neighbor_window: u32,
    #[validate(range(min = 0, max = 16))]
    pub rag_max_neighbor_seeds: usize,
    pub rag_hybrid_enabled: bool,
    #[validate(range(min = 0, max = 2_000))]
    pub rag_max_lexical_scan_chunks: u32,
    pub rag_adaptive_enabled: bool,
    pub readiness_require_database: bool,
    pub readiness_require_qdrant: bool,
    pub readiness_require_engine: bool,
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field("env", &self.env)
            .field("bind_host", &self.bind_host)
            .field("bind_port", &self.bind_port)
            .field("log_level", &self.log_level)
            .field("log_format", &self.log_format)
            .field("request_body_limit_bytes", &self.request_body_limit_bytes)
            .field("request_timeout_secs", &self.request_timeout_secs)
            .field("shutdown_timeout_secs", &self.shutdown_timeout_secs)
            .field("public_origin", &self.public_origin)
            .field("database_url", &self.database_url)
            .field("database_max_connections", &self.database_max_connections)
            .field("database_busy_timeout_ms", &self.database_busy_timeout_ms)
            .field("qdrant_url", &self.qdrant_url)
            .field("qdrant_api_key", &self.qdrant_api_key)
            .field("qdrant_collection", &self.qdrant_collection)
            .field("qdrant_vector_size", &self.qdrant_vector_size)
            .field("qdrant_timeout_secs", &self.qdrant_timeout_secs)
            .field("session_ttl_secs", &self.session_ttl_secs)
            .field("session_idle_timeout_secs", &self.session_idle_timeout_secs)
            .field("session_cookie_secure", &self.session_cookie_secure)
            .field("edge_assertion_secret", &self.edge_assertion_secret)
            .field("allowed_owner_subject", &self.allowed_owner_subject)
            .field("dev_insecure", &self.dev_insecure)
            .field("sse_heartbeat_secs", &self.sse_heartbeat_secs)
            .field("chat_deadline_secs", &self.chat_deadline_secs)
            .field("blob_dir", &self.blob_dir)
            .field("max_upload_bytes", &self.max_upload_bytes)
            .field("worker_poll_ms", &self.worker_poll_ms)
            .field("worker_max_concurrency", &self.worker_max_concurrency)
            .field("embed_base_url", &self.embed_base_url)
            .field("embed_api_key", &self.embed_api_key)
            .field("embed_model", &self.embed_model)
            .field("embed_profile_id", &self.embed_profile_id)
            .field("embed_timeout_secs", &self.embed_timeout_secs)
            .field("embed_max_retries", &self.embed_max_retries)
            .field("chat_base_url", &self.chat_base_url)
            .field("chat_api_key", &self.chat_api_key)
            .field("chat_model", &self.chat_model)
            .field("chat_context_limit_tokens", &self.chat_context_limit_tokens)
            .field("chat_max_output_tokens", &self.chat_max_output_tokens)
            .field("chat_timeout_secs", &self.chat_timeout_secs)
            .field("chat_max_retries", &self.chat_max_retries)
            .field("rag_max_candidates", &self.rag_max_candidates)
            .field("rag_max_passages", &self.rag_max_passages)
            .field("rag_broad_max_passages", &self.rag_broad_max_passages)
            .field("rag_evidence_token_budget", &self.rag_evidence_token_budget)
            .field("rag_neighbor_window", &self.rag_neighbor_window)
            .field("rag_max_neighbor_seeds", &self.rag_max_neighbor_seeds)
            .field("rag_hybrid_enabled", &self.rag_hybrid_enabled)
            .field(
                "rag_max_lexical_scan_chunks",
                &self.rag_max_lexical_scan_chunks,
            )
            .field("rag_adaptive_enabled", &self.rag_adaptive_enabled)
            .field(
                "readiness_require_database",
                &self.readiness_require_database,
            )
            .field("readiness_require_qdrant", &self.readiness_require_qdrant)
            .field("readiness_require_engine", &self.readiness_require_engine)
            .finish()
    }
}

impl AppConfig {
    /// Load and validate configuration from process environment variables.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Pure configuration loader accepting an arbitrary lookup closure for safe testing.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let env = match non_empty(&lookup, "ZEO_ENV") {
            Some(v) => AppEnv::parse(&v)?,
            None => AppEnv::Development,
        };

        let bind_host_raw =
            non_empty(&lookup, "ZEO_BIND_HOST").unwrap_or_else(|| DEFAULT_BIND_HOST.to_owned());
        let bind_host: IpAddr = bind_host_raw
            .parse()
            .map_err(|_| ConfigError::InvalidValue {
                key: "ZEO_BIND_HOST",
                reason: "must be a valid IPv4 or IPv6 address".to_owned(),
            })?;

        let bind_port = parse_num(&lookup, "ZEO_BIND_PORT", DEFAULT_BIND_PORT)?;
        let log_level =
            non_empty(&lookup, "ZEO_LOG_LEVEL").unwrap_or_else(|| DEFAULT_LOG_LEVEL.to_owned());

        let log_format = match non_empty(&lookup, "ZEO_LOG_FORMAT") {
            Some(v) => LogFormat::parse(&v)?,
            None => {
                if env == AppEnv::Production {
                    LogFormat::Json
                } else {
                    LogFormat::Pretty
                }
            }
        };

        let request_body_limit_bytes = parse_num(
            &lookup,
            "ZEO_REQUEST_BODY_LIMIT_BYTES",
            DEFAULT_BODY_LIMIT_BYTES,
        )?;
        let request_timeout_secs = parse_num(
            &lookup,
            "ZEO_REQUEST_TIMEOUT_SECS",
            DEFAULT_REQUEST_TIMEOUT_SECS,
        )?;
        let shutdown_timeout_secs = parse_num(
            &lookup,
            "ZEO_SHUTDOWN_TIMEOUT_SECS",
            DEFAULT_SHUTDOWN_TIMEOUT_SECS,
        )?;

        let public_origin =
            non_empty(&lookup, "PUBLIC_ORIGIN").or_else(|| non_empty(&lookup, "ZEO_PUBLIC_ORIGIN"));
        let database_url = non_empty(&lookup, "DATABASE_URL")
            .or_else(|| non_empty(&lookup, "ZEO_DATABASE_URL"))
            .map(Redacted::new);
        let database_max_connections = parse_num(
            &lookup,
            "ZEO_DATABASE_MAX_CONNECTIONS",
            DEFAULT_DATABASE_MAX_CONNECTIONS,
        )?;
        let database_busy_timeout_ms = parse_num(
            &lookup,
            "ZEO_DATABASE_BUSY_TIMEOUT_MS",
            DEFAULT_DATABASE_BUSY_TIMEOUT_MS,
        )?;

        let qdrant_url =
            non_empty(&lookup, "QDRANT_URL").or_else(|| non_empty(&lookup, "ZEO_QDRANT_URL"));
        let qdrant_api_key = non_empty(&lookup, "QDRANT_API_KEY")
            .or_else(|| non_empty(&lookup, "ZEO_QDRANT_API_KEY"))
            .map(Redacted::new);
        let qdrant_collection = non_empty(&lookup, "QDRANT_COLLECTION")
            .unwrap_or_else(|| DEFAULT_QDRANT_COLLECTION.to_owned());
        let qdrant_vector_size = match non_empty(&lookup, "QDRANT_VECTOR_SIZE")
            .or_else(|| non_empty(&lookup, "EMBED_DIMENSIONS"))
        {
            Some(raw) => raw
                .parse::<usize>()
                .map_err(|_| ConfigError::InvalidValue {
                    key: "QDRANT_VECTOR_SIZE",
                    reason: format!("could not parse numeric value '{raw}'"),
                })?,
            None => DEFAULT_QDRANT_VECTOR_SIZE,
        };
        let qdrant_timeout_secs =
            parse_num(&lookup, "QDRANT_TIMEOUT_SECS", DEFAULT_QDRANT_TIMEOUT_SECS)?;
        let session_ttl_secs =
            parse_num(&lookup, "ZEO_SESSION_TTL_SECS", DEFAULT_SESSION_TTL_SECS)?;
        let session_idle_timeout_secs = parse_num(
            &lookup,
            "ZEO_SESSION_IDLE_TIMEOUT_SECS",
            DEFAULT_SESSION_IDLE_TIMEOUT_SECS,
        )?;
        let default_cookie_secure = env == AppEnv::Production
            || public_origin
                .as_deref()
                .is_some_and(|o| o.starts_with("https://"));
        let session_cookie_secure =
            parse_bool(&lookup, "ZEO_SESSION_COOKIE_SECURE", default_cookie_secure)?;
        let edge_assertion_secret =
            non_empty(&lookup, "ZEO_EDGE_ASSERTION_SECRET").map(Redacted::new);
        let allowed_owner_subject = non_empty(&lookup, "ZEO_ALLOWED_OWNER_SUBJECT");
        let dev_insecure = parse_bool(&lookup, "ZEO_DEV_INSECURE", false)?;
        let sse_heartbeat_secs = parse_num(
            &lookup,
            "ZEO_SSE_HEARTBEAT_SECS",
            DEFAULT_SSE_HEARTBEAT_SECS,
        )?;
        let chat_deadline_secs = parse_num(
            &lookup,
            "ZEO_CHAT_DEADLINE_SECS",
            DEFAULT_CHAT_DEADLINE_SECS,
        )?;
        let blob_dir = non_empty(&lookup, "ZEO_BLOB_DIR").map(Redacted::new);
        let max_upload_bytes =
            parse_num(&lookup, "ZEO_MAX_UPLOAD_BYTES", DEFAULT_MAX_UPLOAD_BYTES)?;
        let worker_poll_ms = parse_num(&lookup, "ZEO_WORKER_POLL_MS", DEFAULT_WORKER_POLL_MS)?;
        let worker_max_concurrency = parse_num(
            &lookup,
            "ZEO_WORKER_MAX_CONCURRENCY",
            DEFAULT_WORKER_MAX_CONCURRENCY,
        )?;

        let embed_base_url = non_empty(&lookup, "EMBED_BASE_URL");
        let embed_api_key = non_empty(&lookup, "EMBED_API_KEY").map(Redacted::new);
        let embed_model = non_empty(&lookup, "EMBED_MODEL");
        let embed_profile_id = non_empty(&lookup, "EMBED_PROFILE_ID");
        let embed_timeout_secs =
            parse_num(&lookup, "EMBED_TIMEOUT_SECS", DEFAULT_EMBED_TIMEOUT_SECS)?;
        let embed_max_retries = parse_num(&lookup, "EMBED_MAX_RETRIES", DEFAULT_EMBED_MAX_RETRIES)?;
        let embed_query_prefix = non_empty_preserve_spaces(&lookup, "EMBED_QUERY_PREFIX");
        let embed_document_prefix = non_empty_preserve_spaces(&lookup, "EMBED_DOCUMENT_PREFIX");

        let chat_base_url = non_empty(&lookup, "CHAT_BASE_URL");
        let chat_api_key = non_empty(&lookup, "CHAT_API_KEY").map(Redacted::new);
        let chat_model = non_empty(&lookup, "CHAT_MODEL");
        let chat_context_limit_tokens = parse_num(
            &lookup,
            "CHAT_CONTEXT_LIMIT_TOKENS",
            DEFAULT_CHAT_CONTEXT_LIMIT_TOKENS,
        )?;
        let chat_max_output_tokens = parse_num(
            &lookup,
            "CHAT_MAX_OUTPUT_TOKENS",
            DEFAULT_CHAT_MAX_OUTPUT_TOKENS,
        )?;
        let chat_timeout_secs = parse_num(&lookup, "CHAT_TIMEOUT_SECS", DEFAULT_CHAT_TIMEOUT_SECS)?;
        let chat_max_retries = parse_num(&lookup, "CHAT_MAX_RETRIES", DEFAULT_CHAT_MAX_RETRIES)?;

        let rag_max_candidates =
            parse_num(&lookup, "RAG_MAX_CANDIDATES", DEFAULT_RAG_MAX_CANDIDATES)?;
        let rag_max_passages = parse_num(&lookup, "RAG_MAX_PASSAGES", DEFAULT_RAG_MAX_PASSAGES)?;
        let rag_broad_max_passages = parse_num(
            &lookup,
            "RAG_BROAD_MAX_PASSAGES",
            DEFAULT_RAG_BROAD_MAX_PASSAGES,
        )?;
        let rag_evidence_token_budget = parse_num(
            &lookup,
            "RAG_EVIDENCE_TOKEN_BUDGET",
            DEFAULT_RAG_EVIDENCE_TOKEN_BUDGET,
        )?;
        let rag_neighbor_window =
            parse_num(&lookup, "RAG_NEIGHBOR_WINDOW", DEFAULT_RAG_NEIGHBOR_WINDOW)?;
        let rag_max_neighbor_seeds = parse_num(
            &lookup,
            "RAG_MAX_NEIGHBOR_SEEDS",
            DEFAULT_RAG_MAX_NEIGHBOR_SEEDS,
        )?;
        let rag_hybrid_enabled = parse_bool(&lookup, "RAG_HYBRID_ENABLED", true)?;
        let rag_max_lexical_scan_chunks = parse_num(
            &lookup,
            "RAG_MAX_LEXICAL_SCAN_CHUNKS",
            DEFAULT_RAG_MAX_LEXICAL_SCAN_CHUNKS,
        )?;
        let rag_adaptive_enabled = parse_bool(&lookup, "RAG_ADAPTIVE_ENABLED", true)?;

        let readiness_require_database =
            parse_bool(&lookup, "ZEO_READINESS_REQUIRE_DATABASE", true)?;
        let readiness_require_qdrant = parse_bool(&lookup, "ZEO_READINESS_REQUIRE_QDRANT", true)?;
        let readiness_require_engine = parse_bool(&lookup, "ZEO_READINESS_REQUIRE_ENGINE", true)?;

        let config = Self {
            env,
            bind_host,
            bind_port,
            log_level,
            log_format,
            request_body_limit_bytes,
            request_timeout_secs,
            shutdown_timeout_secs,
            public_origin,
            database_url,
            database_max_connections,
            database_busy_timeout_ms,
            qdrant_url,
            qdrant_api_key,
            qdrant_collection,
            qdrant_vector_size,
            qdrant_timeout_secs,
            session_ttl_secs,
            session_idle_timeout_secs,
            session_cookie_secure,
            edge_assertion_secret,
            allowed_owner_subject,
            dev_insecure,
            sse_heartbeat_secs,
            chat_deadline_secs,
            blob_dir,
            max_upload_bytes,
            worker_poll_ms,
            worker_max_concurrency,
            embed_base_url,
            embed_api_key,
            embed_model,
            embed_profile_id,
            embed_timeout_secs,
            embed_max_retries,
            embed_query_prefix,
            embed_document_prefix,
            chat_base_url,
            chat_api_key,
            chat_model,
            chat_context_limit_tokens,
            chat_max_output_tokens,
            chat_timeout_secs,
            chat_max_retries,
            rag_max_candidates,
            rag_max_passages,
            rag_broad_max_passages,
            rag_evidence_token_budget,
            rag_neighbor_window,
            rag_max_neighbor_seeds,
            rag_hybrid_enabled,
            rag_max_lexical_scan_chunks,
            rag_adaptive_enabled,
            readiness_require_database,
            readiness_require_qdrant,
            readiness_require_engine,
        };

        config.validate()?;
        config.validate_cross_field_rules()?;
        Ok(config)
    }

    /// Socket address to bind the Axum TCP listener on.
    #[must_use]
    pub fn socket_addr(&self) -> SocketAddr {
        SocketAddr::new(self.bind_host, self.bind_port)
    }

    /// Request timeout as a `Duration`.
    #[must_use]
    pub fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.request_timeout_secs)
    }

    /// Graceful shutdown drain timeout as a `Duration`.
    #[must_use]
    pub fn shutdown_timeout(&self) -> Duration {
        Duration::from_secs(self.shutdown_timeout_secs)
    }

    /// Qdrant REST request timeout as a `Duration`.
    #[must_use]
    pub fn qdrant_timeout(&self) -> Duration {
        Duration::from_secs(self.qdrant_timeout_secs)
    }

    /// SSE heartbeat comment interval as a `Duration`.
    #[must_use]
    pub fn sse_heartbeat(&self) -> Duration {
        Duration::from_secs(self.sse_heartbeat_secs)
    }

    /// Maximum run execution & SSE stream lifetime as a `Duration`.
    #[must_use]
    pub fn chat_deadline(&self) -> Duration {
        Duration::from_secs(self.chat_deadline_secs)
    }

    /// HTTP embedding request timeout as a `Duration`.
    #[must_use]
    pub fn embed_timeout(&self) -> Duration {
        Duration::from_secs(self.embed_timeout_secs)
    }

    /// HTTP chat provider timeout as a `Duration`.
    #[must_use]
    pub fn chat_timeout(&self) -> Duration {
        Duration::from_secs(self.chat_timeout_secs)
    }

    /// True only when `ZEO_DEV_INSECURE=1` is explicitly enabled outside production
    /// and every configured bind/public host is strictly loopback (`localhost`, `127.0.0.1`, `::1`).
    #[must_use]
    pub fn dev_insecure_loopback_active(&self) -> bool {
        self.dev_insecure
            && self.env != AppEnv::Production
            && self.bind_host.is_loopback()
            && self
                .public_origin
                .as_deref()
                .is_none_or(is_loopback_origin_host)
    }

    fn validate_cross_field_rules(&self) -> Result<(), ConfigError> {
        if self.dev_insecure {
            if self.env == AppEnv::Production {
                return Err(ConfigError::InvalidValue {
                    key: "ZEO_DEV_INSECURE",
                    reason: "ZEO_DEV_INSECURE is forbidden when ZEO_ENV=production".to_owned(),
                });
            }
            if !self.bind_host.is_loopback() {
                return Err(ConfigError::InvalidValue {
                    key: "ZEO_DEV_INSECURE",
                    reason: "ZEO_DEV_INSECURE requires a loopback bind host (127.0.0.1 or ::1)"
                        .to_owned(),
                });
            }
            if let Some(origin) = &self.public_origin
                && !is_loopback_origin_host(origin)
            {
                return Err(ConfigError::InvalidValue {
                    key: "ZEO_DEV_INSECURE",
                    reason: "ZEO_DEV_INSECURE requires a loopback PUBLIC_ORIGIN (localhost, 127.0.0.1, or ::1)".to_owned(),
                });
            }
        }

        let allowlist_present = self
            .allowed_owner_subject
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !allowlist_present && !self.dev_insecure_loopback_active() {
            return Err(ConfigError::InvalidValue {
                key: "ZEO_ALLOWED_OWNER_SUBJECT",
                reason: "ZEO_ALLOWED_OWNER_SUBJECT is required (set ZEO_DEV_INSECURE=1 only on loopback dev hosts)".to_owned(),
            });
        }

        if let Some(origin) = &self.public_origin {
            let valid_scheme = origin.starts_with("https://")
                || (self.env != AppEnv::Production && origin.starts_with("http://"));
            if !valid_scheme {
                return Err(ConfigError::InvalidValue {
                    key: "PUBLIC_ORIGIN",
                    reason: "PUBLIC_ORIGIN must use https:// (http:// is allowed only outside production)".to_owned(),
                });
            }
        } else if self.env == AppEnv::Production {
            return Err(ConfigError::InvalidValue {
                key: "PUBLIC_ORIGIN",
                reason: "PUBLIC_ORIGIN is required when ZEO_ENV=production".to_owned(),
            });
        }

        if self.env == AppEnv::Production {
            if !self.session_cookie_secure {
                return Err(ConfigError::InvalidValue {
                    key: "ZEO_SESSION_COOKIE_SECURE",
                    reason: "ZEO_SESSION_COOKIE_SECURE must be true when ZEO_ENV=production"
                        .to_owned(),
                });
            }
            if let Some(secret) = &self.edge_assertion_secret
                && secret.expose_str().len() < 32
            {
                return Err(ConfigError::InvalidValue {
                    key: "ZEO_EDGE_ASSERTION_SECRET",
                    reason: "ZEO_EDGE_ASSERTION_SECRET must be at least 32 bytes in production"
                        .to_owned(),
                });
            }
            for (key, maybe_url) in [
                ("CHAT_BASE_URL", self.chat_base_url.as_deref()),
                ("EMBED_BASE_URL", self.embed_base_url.as_deref()),
            ] {
                if let Some(url) = maybe_url
                    && !url.starts_with("https://")
                {
                    return Err(ConfigError::InvalidValue {
                        key,
                        reason: format!("{key} must use https:// when ZEO_ENV=production"),
                    });
                }
            }
        }

        if let Some(url) = &self.qdrant_url {
            validate_http_url("QDRANT_URL", url)?;
        }
        if let Some(url) = &self.embed_base_url {
            validate_http_url("EMBED_BASE_URL", url)?;
        }
        if let Some(url) = &self.chat_base_url {
            validate_http_url("CHAT_BASE_URL", url)?;
        }

        if self.chat_max_output_tokens >= self.chat_context_limit_tokens {
            return Err(ConfigError::InvalidValue {
                key: "CHAT_MAX_OUTPUT_TOKENS",
                reason: "CHAT_MAX_OUTPUT_TOKENS must be smaller than CHAT_CONTEXT_LIMIT_TOKENS"
                    .to_owned(),
            });
        }

        if !self
            .qdrant_collection
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(ConfigError::InvalidValue {
                key: "QDRANT_COLLECTION",
                reason: "QDRANT_COLLECTION must contain only ASCII letters, digits, '_', or '-'"
                    .to_owned(),
            });
        }

        Ok(())
    }
}

fn is_loopback_origin_host(origin: &str) -> bool {
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_bracket.split_once(']') else {
            return false;
        };
        if !tail.is_empty() && !tail.starts_with(':') {
            return false;
        }
        ipv6
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1"
    )
}

fn validate_http_url(key: &'static str, url: &str) -> Result<(), ConfigError> {
    let after_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let host = after_scheme
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or_default();
    if host.is_empty() || url.chars().any(char::is_whitespace) {
        return Err(ConfigError::InvalidValue {
            key,
            reason: format!("{key} must use http:// or https:// with a non-empty host"),
        });
    }
    Ok(())
}

fn non_empty<F: Fn(&str) -> Option<String>>(lookup: &F, key: &str) -> Option<String> {
    lookup(key)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Preserve intentional leading/trailing spaces (e.g. BGE/E5 query prefixes like `"query: "`)
/// while stripping CR/LF line endings and treating whitespace-only values as unset.
fn non_empty_preserve_spaces<F: Fn(&str) -> Option<String>>(
    lookup: &F,
    key: &str,
) -> Option<String> {
    lookup(key)
        .map(|s| s.trim_matches(['\r', '\n']).to_owned())
        .filter(|s| !s.trim().is_empty())
}

fn parse_num<T, F>(lookup: &F, key: &'static str, default: T) -> Result<T, ConfigError>
where
    T: std::str::FromStr,
    F: Fn(&str) -> Option<String>,
{
    match non_empty(lookup, key) {
        Some(raw) => raw.parse::<T>().map_err(|_| ConfigError::InvalidValue {
            key,
            reason: format!("could not parse numeric value '{raw}'"),
        }),
        None => Ok(default),
    }
}

fn parse_bool<F: Fn(&str) -> Option<String>>(
    lookup: &F,
    key: &'static str,
    default: bool,
) -> Result<bool, ConfigError> {
    match non_empty(lookup, key) {
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Ok(true),
            "false" | "0" | "no" => Ok(false),
            _ => Err(ConfigError::InvalidValue {
                key,
                reason: format!("expected true|false, got '{raw}'"),
            }),
        },
        None => Ok(default),
    }
}
