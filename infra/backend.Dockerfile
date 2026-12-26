# Multi-stage locked build for zeo-backend (Rust workspace).
# Runtime runs as non-root UID/GID 10001 with minimal attack surface.
# Pin base image digests in CI before production rollout (AstraCyber Phase 10).

FROM rust:1.97-slim-bookworm AS builder

WORKDIR /src

# Copy workspace manifests first for layer caching.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY security/Cargo.toml security/Cargo.toml
COPY ZeoTopia/Cargo.toml ZeoTopia/Cargo.toml
COPY backend/Cargo.toml backend/Cargo.toml

# Copy source and embedded migrations/contracts.
COPY security/ security/
COPY ZeoTopia/ ZeoTopia/
COPY backend/ backend/
COPY contracts/ contracts/

RUN cargo build --release --locked -p zeo-backend

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 zeo \
    && useradd --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin zeo \
    && mkdir -p /data/blobs \
    && chown -R 10001:10001 /data

COPY --from=builder --chown=10001:10001 /src/target/release/zeo-backend /usr/local/bin/zeo-backend

ENV ZEO_ENV=production \
    ZEO_BIND_HOST=0.0.0.0 \
    ZEO_BIND_PORT=8080 \
    ZEO_LOG_FORMAT=json \
    DATABASE_URL=sqlite:///data/zeo.db \
    ZEO_BLOB_DIR=/data/blobs \
    ZEO_WORKER_MAX_CONCURRENCY=1 \
    ZEO_SESSION_COOKIE_SECURE=true

USER 10001:10001
EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/health || exit 1

ENTRYPOINT ["/usr/local/bin/zeo-backend"]
