//! Static container and Compose security invariant checks (AstraCyber Phase 09).
//! Verifies Dockerfiles, .dockerignore, Caddyfile, and compose.yaml without requiring
//! a live Docker daemon.

const DOCKERIGNORE: &str = include_str!("../../.dockerignore");
const BACKEND_DOCKERFILE: &str = include_str!("../../infra/backend.Dockerfile");
const FRONTEND_DOCKERFILE: &str = include_str!("../../infra/frontend.Dockerfile");
const COMPOSE_YAML: &str = include_str!("../../infra/compose.yaml");
const CADDYFILE: &str = include_str!("../../infra/Caddyfile");

#[test]
fn dockerignore_excludes_secrets_data_and_build_artifacts() {
    for pattern in [
        ".env",
        "data/",
        "target/",
        "frontend/node_modules/",
        ".git",
        "AstraCyber.md",
    ] {
        assert!(
            DOCKERIGNORE.contains(pattern),
            ".dockerignore must exclude '{pattern}'"
        );
    }
}

#[test]
fn dockerfiles_use_locked_builds_and_non_root_runtime_user() {
    assert!(BACKEND_DOCKERFILE.contains("cargo build --release --locked"));
    assert!(BACKEND_DOCKERFILE.contains("USER 10001:10001"));
    assert!(BACKEND_DOCKERFILE.contains("HEALTHCHECK"));
    assert!(BACKEND_DOCKERFILE.contains("ZEO_WORKER_MAX_CONCURRENCY=1"));

    assert!(FRONTEND_DOCKERFILE.contains("pnpm install --frozen-lockfile"));
    assert!(FRONTEND_DOCKERFILE.contains("USER 10001:10001"));
    assert!(FRONTEND_DOCKERFILE.contains("HEALTHCHECK"));

    for df in [BACKEND_DOCKERFILE, FRONTEND_DOCKERFILE] {
        assert!(
            !df.contains(":latest"),
            "must never use mutable :latest tag"
        );
        assert!(
            !df.contains("BEGIN PRIVATE KEY"),
            "must never embed private keys"
        );
    }
}

#[test]
fn compose_enforces_least_privilege_isolation_and_resource_limits() {
    // Forbidden dangerous container settings.
    for forbidden in [
        "privileged: true",
        "network_mode: host",
        "/var/run/docker.sock",
        ":latest",
    ] {
        assert!(
            !COMPOSE_YAML.contains(forbidden),
            "compose.yaml must never contain '{forbidden}'"
        );
    }

    // Required hardening controls.
    for required in [
        "no-new-privileges:true",
        "cap_drop:",
        "read_only: true",
        "pids_limit:",
        "mem_limit:",
        "stop_grace_period: 30s",
        "internal: true",
        "max-size:",
        "ZEO_WORKER_MAX_CONCURRENCY: \"1\"",
    ] {
        assert!(
            COMPOSE_YAML.contains(required),
            "compose.yaml missing required control '{required}'"
        );
    }
}

#[test]
fn caddyfile_strips_server_banner_and_sets_security_headers() {
    assert!(CADDYFILE.contains("X-Content-Type-Options \"nosniff\""));
    assert!(CADDYFILE.contains("X-Frame-Options \"DENY\""));
    assert!(CADDYFILE.contains("Referrer-Policy"));
    assert!(CADDYFILE.contains("Permissions-Policy"));
    assert!(CADDYFILE.contains("-Server"));
    assert!(CADDYFILE.contains("flush_interval -1"));
}
