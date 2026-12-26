//! Static CI/CD and software supply-chain policy checks (AstraCyber Phase 10).

const CI_YAML: &str = include_str!("../../.github/workflows/ci.yml");
const DENY_TOML: &str = include_str!("../../deny.toml");

#[test]
fn ci_workflow_defaults_to_read_only_and_uses_locked_builds() {
    assert!(CI_YAML.contains("permissions:\n  contents: read"));
    assert!(CI_YAML.contains("cargo fmt --all -- --check"));
    assert!(CI_YAML.contains("cargo clippy --workspace --all-targets --locked -- -D warnings"));
    assert!(CI_YAML.contains("cargo test --workspace --locked"));
    assert!(CI_YAML.contains("pnpm install --frozen-lockfile"));
    assert!(CI_YAML.contains("docker compose -f infra/compose.yaml config -q"));

    for forbidden in ["permissions: write-all", "pull_request_target", "secrets."] {
        assert!(
            !CI_YAML.contains(forbidden),
            "untrusted CI workflow must not contain '{forbidden}'"
        );
    }
}

#[test]
fn cargo_deny_blocks_wildcards_yanked_crates_and_unknown_sources() {
    assert!(DENY_TOML.contains("yanked = \"deny\""));
    assert!(DENY_TOML.contains("wildcards = \"deny\""));
    assert!(DENY_TOML.contains("unknown-registry = \"deny\""));
    assert!(DENY_TOML.contains("unknown-git = \"deny\""));
}
