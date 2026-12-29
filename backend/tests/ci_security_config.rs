//! Static CI/CD and software supply-chain policy checks (AstraCyber Phase 10).

const CI_YAML: &str = include_str!("../../.github/workflows/ci.yml");
const DENY_TOML: &str = include_str!("../../deny.toml");
const CODEOWNERS: &str = include_str!("../../.github/CODEOWNERS");
const PR_TEMPLATE: &str = include_str!("../../.github/pull_request_template.md");
const DEPENDABOT: &str = include_str!("../../.github/dependabot.yml");
const CODERABBIT: &str = include_str!("../../.coderabbit.yaml");
const DEEP_REVIEW_CHECKLIST: &str = include_str!("../../.github/deep-review-checklist.md");

fn is_40_hex_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

#[test]
fn ci_workflow_defaults_to_read_only_pins_shas_and_uses_locked_builds() {
    let ci_yaml = CI_YAML.replace("\r\n", "\n");
    assert!(ci_yaml.contains("permissions:\n  contents: read"));
    assert!(ci_yaml.contains("cargo fmt --all -- --check"));
    assert!(ci_yaml.contains("cargo clippy --workspace --all-targets --locked -- -D warnings"));
    assert!(ci_yaml.contains("cargo test --workspace --locked"));
    assert!(ci_yaml.contains("pnpm install --frozen-lockfile"));
    assert!(ci_yaml.contains("pnpm typecheck"));
    assert!(ci_yaml.contains("pnpm lint"));
    assert!(ci_yaml.contains("pnpm build"));
    assert!(ci_yaml.contains("EmbarkStudios/cargo-deny-action@"));
    assert!(ci_yaml.contains("docker compose -f infra/compose.yaml config -q"));

    // Keep exact job names aligned with the protect-main GitHub ruleset.
    for required_check in [
        "name: Rust checks & security tests",
        "name: Frontend typecheck & lint",
        "name: Supply-chain dependency check (cargo-deny)",
        "name: Secret leak & container policy checks",
    ] {
        assert!(
            ci_yaml.contains(required_check),
            "CI workflow must preserve required check '{required_check}'"
        );
    }

    for forbidden in [
        "write-all",
        "pull_request_target",
        "workflow_run",
        "secrets.",
        "secrets[",
        "toJSON(secrets",
    ] {
        assert!(
            !ci_yaml.contains(forbidden),
            "untrusted CI workflow must not contain '{forbidden}'"
        );
    }

    for line in ci_yaml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        assert!(
            !trimmed.ends_with(": write"),
            "untrusted CI workflow must not grant write permission: '{trimmed}'"
        );
        if let Some(rest) = trimmed.strip_prefix("uses:") {
            let reference = rest.split('#').next().unwrap_or("").trim();
            let (_, rev) = reference
                .split_once('@')
                .unwrap_or_else(|| panic!("action reference missing '@': '{reference}'"));
            assert!(
                is_40_hex_sha(rev),
                "GitHub Action must be pinned to a 40-char commit SHA: '{reference}'"
            );
        }
    }

    // Secret-leak guard must cover .env.* (except .env.example) and full PEM headers without blanket skips.
    assert!(ci_yaml.contains(".env($|\\.)"));
    assert!(ci_yaml.contains(".env\\.example$"));
    assert!(ci_yaml.contains("-----BEGIN (RSA |EC |DSA |OPENSSH |ENCRYPTED |PGP )?PRIVATE KEY"));
    assert!(!ci_yaml.contains(":!*.rs"));
    assert!(!ci_yaml.contains(":!*.md"));
    assert!(!ci_yaml.contains(":!*.yaml"));
}

#[test]
fn cargo_deny_blocks_wildcards_yanked_crates_and_unknown_sources() {
    assert!(DENY_TOML.contains("yanked = \"deny\""));
    assert!(DENY_TOML.contains("wildcards = \"deny\""));
    assert!(DENY_TOML.contains("allow-wildcard-paths = true"));
    assert!(DENY_TOML.contains("[licenses.private]"));
    assert!(DENY_TOML.contains("ignore = true"));
    assert!(DENY_TOML.contains("unknown-registry = \"deny\""));
    assert!(DENY_TOML.contains("unknown-git = \"deny\""));
}

#[test]
fn pr_governance_and_two_layer_review_files_cover_core_boundaries() {
    let active_rules: Vec<(&str, &str)> = CODEOWNERS
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let path = parts.next()?;
            let owner = parts.next()?;
            Some((path, owner))
        })
        .collect();

    for boundary in [
        "/security/",
        "/backend/",
        "/ZeoTopia/",
        "/frontend/",
        "/contracts/",
        "/infra/",
        "/.github/",
        "/Cargo.toml",
        "/Cargo.lock",
        "/deny.toml",
        "/rust-toolchain.toml",
        "/.gitignore",
        "/.dockerignore",
        "/.coderabbit.yaml",
    ] {
        assert!(
            active_rules
                .iter()
                .any(|(path, owner)| *path == boundary && owner.starts_with('@')),
            "CODEOWNERS must actively assign an @owner for '{boundary}'"
        );
    }

    assert!(PR_TEMPLATE.contains("## Verification"));
    assert!(PR_TEMPLATE.contains("## Security & Contract Checklist"));
    assert!(PR_TEMPLATE.contains("CodeRabbit"));
    assert!(PR_TEMPLATE.contains("Antigravity deep review"));

    assert!(DEPENDABOT.contains("package-ecosystem: \"cargo\""));
    assert!(DEPENDABOT.contains("package-ecosystem: \"npm\""));
    assert!(DEPENDABOT.contains("directory: \"/frontend\""));
    assert!(DEPENDABOT.contains("package-ecosystem: \"github-actions\""));
    assert!(DEPENDABOT.contains("interval: \"weekly\""));

    assert!(CODERABBIT.contains("auto_review:"));
    assert!(CODERABBIT.contains("enabled: true"));
    assert!(CODERABBIT.contains("request_changes_workflow: false"));
    assert!(DEEP_REVIEW_CHECKLIST.contains("Layer 2 Deep Review"));
    assert!(DEEP_REVIEW_CHECKLIST.contains("OwnerId"));
}
