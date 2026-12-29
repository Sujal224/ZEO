//! Static CI/CD and software supply-chain policy checks (AstraCyber Phase 10).

const CI_YAML: &str = include_str!("../../.github/workflows/ci.yml");
const DENY_TOML: &str = include_str!("../../deny.toml");
const CODEOWNERS: &str = include_str!("../../.github/CODEOWNERS");
const PR_TEMPLATE: &str = include_str!("../../.github/pull_request_template.md");
const DEPENDABOT: &str = include_str!("../../.github/dependabot.yml");
const CODERABBIT: &str = include_str!("../../.coderabbit.yaml");
const DEEP_REVIEW_CHECKLIST: &str = include_str!("../../.github/deep-review-checklist.md");

#[test]
fn ci_workflow_defaults_to_read_only_and_uses_locked_builds() {
    let ci_yaml = CI_YAML.replace("\r\n", "\n");
    assert!(ci_yaml.contains("permissions:\n  contents: read"));
    assert!(ci_yaml.contains("cargo fmt --all -- --check"));
    assert!(ci_yaml.contains("cargo clippy --workspace --all-targets --locked -- -D warnings"));
    assert!(ci_yaml.contains("cargo test --workspace --locked"));
    assert!(ci_yaml.contains("pnpm install --frozen-lockfile"));
    assert!(ci_yaml.contains("pnpm build"));
    assert!(ci_yaml.contains("EmbarkStudios/cargo-deny-action@v2"));
    assert!(ci_yaml.contains("docker compose -f infra/compose.yaml config -q"));

    for forbidden in ["permissions: write-all", "pull_request_target", "secrets."] {
        assert!(
            !ci_yaml.contains(forbidden),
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

#[test]
fn pr_governance_and_two_layer_review_files_cover_core_boundaries() {
    for boundary in [
        "/security/",
        "/backend/",
        "/ZeoTopia/",
        "/frontend/",
        "/contracts/",
        "/infra/",
        "/.github/",
    ] {
        assert!(
            CODEOWNERS.contains(boundary),
            "CODEOWNERS must assign ownership for '{boundary}'"
        );
    }

    assert!(PR_TEMPLATE.contains("## Verification"));
    assert!(PR_TEMPLATE.contains("## Security & Contract Checklist"));
    assert!(PR_TEMPLATE.contains("CodeRabbit"));
    assert!(PR_TEMPLATE.contains("Antigravity deep review"));

    assert!(DEPENDABOT.contains("package-ecosystem: \"cargo\""));
    assert!(DEPENDABOT.contains("package-ecosystem: \"npm\""));
    assert!(DEPENDABOT.contains("package-ecosystem: \"github-actions\""));

    assert!(CODERABBIT.contains("auto_review:"));
    assert!(CODERABBIT.contains("request_changes_workflow: false"));
    assert!(DEEP_REVIEW_CHECKLIST.contains("Layer 2 Deep Review"));
    assert!(DEEP_REVIEW_CHECKLIST.contains("OwnerId"));
}
