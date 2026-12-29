//! Static CI/CD and software supply-chain policy checks (AstraCyber Phase 10).

use std::collections::BTreeMap;

const CI_YAML: &str = include_str!("../../.github/workflows/ci.yml");
const DENY_TOML: &str = include_str!("../../deny.toml");
const CODEOWNERS: &str = include_str!("../../.github/CODEOWNERS");
const PR_TEMPLATE: &str = include_str!("../../.github/pull_request_template.md");
const DEPENDABOT: &str = include_str!("../../.github/dependabot.yml");
const CODERABBIT: &str = include_str!("../../.coderabbit.yaml");
const DEEP_REVIEW_CHECKLIST: &str = include_str!("../../.github/deep-review-checklist.md");
const START_TUNNEL_SCRIPT: &str = include_str!("../../infra/scripts/start-tunnel-stack.ps1");

fn is_40_hex_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Strip an unquoted trailing YAML `# comment` so inline comments cannot hide values or forge tokens.
fn strip_yaml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double && escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_single
                && !in_double
                && (idx == 0 || line.as_bytes()[idx - 1].is_ascii_whitespace()) =>
            {
                // In YAML, `#` starts a comment only at line start or after whitespace.
                return line[..idx].trim_end();
            }
            _ => {}
        }
    }
    line.trim_end()
}

fn unquote_yaml_scalar(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn indent_of(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

/// Split a YAML mapping line (`key: value`), handling optional sequence marker `- key: value`.
fn parse_yaml_kv(clean_line: &str) -> Option<(usize, bool, &str, &str)> {
    let base_indent = indent_of(clean_line);
    let trimmed = &clean_line[base_indent..];
    let (is_seq_item, rest) = if let Some(after_dash) = trimmed.strip_prefix("- ") {
        (true, after_dash)
    } else {
        (false, trimmed)
    };
    let (key, value) = rest.split_once(':')?;
    let key = key.trim();
    if key.is_empty() || key.contains(' ') {
        return None;
    }
    Some((base_indent, is_seq_item, key, value.trim()))
}

fn validate_ci_workflow(raw_yaml: &str) -> Result<(), String> {
    let ci_yaml = raw_yaml.replace("\r\n", "\n");
    for required in [
        "cargo fmt --all -- --check",
        "cargo clippy --workspace --all-targets --locked -- -D warnings",
        "cargo test --workspace --locked",
        "pnpm install --frozen-lockfile",
        "pnpm typecheck",
        "pnpm lint",
        "pnpm build",
        "docker compose -f infra/compose.yaml config -q",
    ] {
        if !ci_yaml.contains(required) {
            return Err(format!("missing required CI command '{required}'"));
        }
    }

    for forbidden in [
        "write-all",
        "pull_request_target",
        "workflow_run",
        "secrets.",
        "secrets[",
        "toJSON(secrets",
    ] {
        if ci_yaml.contains(forbidden) {
            return Err(format!(
                "untrusted CI workflow must not contain '{forbidden}'"
            ));
        }
    }

    let mut workflow_contents_read = false;
    let mut job_names: Vec<String> = Vec::new();
    let mut found_cargo_deny_action = false;
    let mut in_jobs = false;
    let mut current_job_indent: Option<usize> = None;
    let mut in_permissions_block_indent: Option<usize> = None;
    let mut in_block_scalar_indent: Option<usize> = None;
    let mut section_stack: Vec<(usize, String)> = Vec::new();

    for raw_line in ci_yaml.lines() {
        let clean = strip_yaml_comment(raw_line);
        if clean.trim().is_empty() {
            continue;
        }
        let indent = indent_of(clean);

        // Skip literal/folded block scalars (e.g., `run: |`).
        if let Some(block_indent) = in_block_scalar_indent {
            if indent > block_indent {
                continue;
            }
            in_block_scalar_indent = None;
        }

        if let Some(perm_indent) = in_permissions_block_indent {
            if indent <= perm_indent {
                in_permissions_block_indent = None;
            } else if let Some((_, _, perm_key, perm_val)) = parse_yaml_kv(clean) {
                let val = unquote_yaml_scalar(perm_val);
                if !val.eq_ignore_ascii_case("read") && !val.eq_ignore_ascii_case("none") {
                    return Err(format!(
                        "CI workflow must not grant non-read permission '{perm_key}: {val}'"
                    ));
                }
                if perm_indent == 0 && perm_key == "contents" && val == "read" {
                    workflow_contents_read = true;
                }
                continue;
            }
        }

        while let Some((s_indent, _)) = section_stack.last() {
            if indent <= *s_indent {
                section_stack.pop();
            } else {
                break;
            }
        }

        let Some((line_indent, is_seq_item, key, value)) = parse_yaml_kv(clean) else {
            continue;
        };
        let key_indent = if is_seq_item {
            line_indent + 2
        } else {
            line_indent
        };

        if key == "permissions" {
            if value.is_empty() {
                in_permissions_block_indent = Some(line_indent);
            } else {
                let normalized = unquote_yaml_scalar(value);
                if !normalized.eq_ignore_ascii_case("read-all") {
                    return Err(format!(
                        "CI workflow must not use scalar permission '{normalized}'"
                    ));
                }
            }
            continue;
        }

        if value == "|" || value == ">" || value == "|-" || value == ">-" {
            in_block_scalar_indent = Some(line_indent);
            continue;
        }

        if line_indent == 0 {
            in_jobs = key == "jobs";
            current_job_indent = None;
            section_stack.push((line_indent, key.to_owned()));
            continue;
        }

        if in_jobs {
            if let Some(j_indent) = current_job_indent {
                if line_indent == j_indent && !is_seq_item {
                    // Entering the next job under `jobs:`.
                    current_job_indent = Some(line_indent);
                } else if key == "name" && line_indent == j_indent + 2 && !is_seq_item {
                    // Direct `name:` field on a job (not a step name).
                    let top_parent = section_stack.last().map(|(_, k)| k.as_str());
                    if top_parent != Some("steps") {
                        job_names.push(unquote_yaml_scalar(value).to_owned());
                    }
                }
            } else if !is_seq_item {
                current_job_indent = Some(line_indent);
            }
        }

        if key == "uses" {
            let reference = unquote_yaml_scalar(value);
            if reference.starts_with("EmbarkStudios/cargo-deny-action@") {
                found_cargo_deny_action = true;
            }
            let Some((_, rev)) = reference.split_once('@') else {
                return Err(format!("action reference missing '@': '{reference}'"));
            };
            if !is_40_hex_sha(rev) {
                return Err(format!(
                    "GitHub Action must be pinned to a 40-char commit SHA: '{reference}'"
                ));
            }
        }

        if value.is_empty() {
            section_stack.push((key_indent, key.to_owned()));
        }
    }

    if !workflow_contents_read {
        return Err("workflow top-level permissions must set 'contents: read'".to_owned());
    }
    if !found_cargo_deny_action {
        return Err("CI workflow must invoke EmbarkStudios/cargo-deny-action".to_owned());
    }

    // Keep exact job names aligned with the protect-main GitHub ruleset.
    for required_check in [
        "Rust checks & security tests",
        "Frontend typecheck & lint",
        "Supply-chain dependency check (cargo-deny)",
        "Secret leak & container policy checks",
    ] {
        if !job_names.iter().any(|name| name == required_check) {
            return Err(format!(
                "CI workflow missing exact required job name '{required_check}' (found: {job_names:?})"
            ));
        }
    }

    if !ci_yaml.contains(".env($|\\.)")
        || !ci_yaml.contains(".env\\.example$")
        || !ci_yaml.contains("-----BEGIN (RSA |EC |DSA |OPENSSH |ENCRYPTED |PGP )?PRIVATE KEY")
        || ci_yaml.contains(":!*.rs")
        || ci_yaml.contains(":!*.md")
        || ci_yaml.contains(":!*.yaml")
    {
        return Err(
            "secret-leak guard regex must cover .env.* and full PEM headers without blanket skips"
                .to_owned(),
        );
    }

    Ok(())
}

/// Evaluate effective CODEOWNERS ownership using GitHub's last-matching-rule semantics,
/// preserving ownerless rules (which clear earlier ownership for that path).
fn effective_codeowner<'a>(raw_codeowners: &'a str, target_pattern: &str) -> Option<&'a str> {
    let mut matched: Option<&'a str> = None;
    for raw_line in raw_codeowners.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(pattern) = parts.next() else {
            continue;
        };
        if pattern == "*" || pattern == target_pattern {
            // An ownerless rule explicitly clears ownership.
            matched = parts.next();
        }
    }
    matched
}

fn validate_dependabot(raw_yaml: &str) -> Result<(), String> {
    let mut updates: Vec<BTreeMap<String, String>> = Vec::new();
    let mut in_updates = false;
    let mut in_schedule = false;
    let mut schedule_indent = 0usize;

    for raw_line in raw_yaml.lines() {
        let clean = strip_yaml_comment(raw_line);
        if clean.trim().is_empty() {
            continue;
        }
        let Some((line_indent, is_seq_item, key, value)) = parse_yaml_kv(clean) else {
            continue;
        };
        if line_indent == 0 {
            in_updates = key == "updates";
            in_schedule = false;
            continue;
        }
        if !in_updates {
            continue;
        }
        if is_seq_item && key == "package-ecosystem" {
            let mut map = BTreeMap::new();
            map.insert(key.to_owned(), unquote_yaml_scalar(value).to_owned());
            updates.push(map);
            in_schedule = false;
            continue;
        }
        let Some(current) = updates.last_mut() else {
            continue;
        };
        if in_schedule && line_indent <= schedule_indent {
            in_schedule = false;
        }
        if key == "schedule" && value.is_empty() {
            in_schedule = true;
            schedule_indent = line_indent;
        } else if in_schedule && key == "interval" {
            current.insert(
                "schedule.interval".to_owned(),
                unquote_yaml_scalar(value).to_owned(),
            );
        } else if key == "directory" {
            current.insert(
                "directory".to_owned(),
                unquote_yaml_scalar(value).to_owned(),
            );
        }
    }

    for (ecosystem, expected_dir) in [
        ("cargo", "/"),
        ("npm", "/frontend"),
        ("github-actions", "/"),
    ] {
        let entry = updates
            .iter()
            .find(|u| u.get("package-ecosystem").map(String::as_str) == Some(ecosystem))
            .ok_or_else(|| format!("dependabot missing ecosystem '{ecosystem}'"))?;
        if entry.get("directory").map(String::as_str) != Some(expected_dir) {
            return Err(format!(
                "dependabot ecosystem '{ecosystem}' must target directory '{expected_dir}'"
            ));
        }
        if entry.get("schedule.interval").map(String::as_str) != Some("weekly") {
            return Err(format!(
                "dependabot ecosystem '{ecosystem}' must use weekly schedule"
            ));
        }
    }
    Ok(())
}

fn validate_coderabbit(raw_yaml: &str) -> Result<(), String> {
    let mut path: Vec<(usize, String)> = Vec::new();
    let mut auto_review_enabled: Option<String> = None;
    let mut auto_incremental_review: Option<String> = None;
    let mut ignore_dependabot = false;
    let mut request_changes_workflow: Option<String> = None;

    for raw_line in raw_yaml.lines() {
        let clean = strip_yaml_comment(raw_line);
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line_indent = indent_of(clean);
        while let Some((p_indent, _)) = path.last() {
            if line_indent <= *p_indent {
                path.pop();
            } else {
                break;
            }
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            let keys: Vec<&str> = path.iter().map(|(_, k)| k.as_str()).collect();
            if keys == ["reviews", "auto_review", "ignore_usernames"]
                && unquote_yaml_scalar(item) == "dependabot[bot]"
            {
                ignore_dependabot = true;
            }
            continue;
        }
        let Some((_, is_seq_item, key, value)) = parse_yaml_kv(clean) else {
            continue;
        };
        if is_seq_item {
            continue;
        }
        if value.is_empty() {
            path.push((line_indent, key.to_owned()));
            continue;
        }
        let keys: Vec<&str> = path.iter().map(|(_, k)| k.as_str()).collect();
        let val = unquote_yaml_scalar(value);
        if keys == ["reviews", "auto_review"] && key == "enabled" {
            auto_review_enabled = Some(val.to_owned());
        } else if keys == ["reviews", "auto_review"] && key == "auto_incremental_review" {
            auto_incremental_review = Some(val.to_owned());
        } else if keys == ["reviews"] && key == "request_changes_workflow" {
            request_changes_workflow = Some(val.to_owned());
        }
    }

    if auto_review_enabled.as_deref() != Some("true") {
        return Err("coderabbit reviews.auto_review.enabled must be true".to_owned());
    }
    if auto_incremental_review.as_deref() != Some("false") {
        return Err(
            "coderabbit reviews.auto_review.auto_incremental_review must be false".to_owned(),
        );
    }
    if !ignore_dependabot {
        return Err(
            "coderabbit reviews.auto_review.ignore_usernames must include dependabot[bot]"
                .to_owned(),
        );
    }
    if request_changes_workflow.as_deref() != Some("false") {
        return Err("coderabbit reviews.request_changes_workflow must be false".to_owned());
    }
    Ok(())
}

#[test]
fn ci_workflow_defaults_to_read_only_pins_shas_and_uses_locked_builds() {
    assert_eq!(validate_ci_workflow(CI_YAML), Ok(()));
}

#[test]
fn ci_workflow_validator_catches_commented_write_seq_uses_and_renamed_jobs() {
    let normalized = CI_YAML.replace("\r\n", "\n");
    let seq_uses = normalized.replace(
        "- name: Check out source\n        uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4",
        "- uses: actions/checkout@v4",
    );
    assert_ne!(seq_uses, normalized);
    assert!(validate_ci_workflow(&seq_uses).is_err());

    let commented_write = normalized.replace(
        "  rust:\n    name: Rust checks & security tests",
        "  rust:\n    name: Rust checks & security tests\n    permissions:\n      contents: write # required by job",
    );
    assert_ne!(commented_write, normalized);
    assert!(validate_ci_workflow(&commented_write).is_err());

    let renamed_job = normalized.replace(
        "name: Rust checks & security tests",
        "name: Rust checks & security tests renamed",
    );
    assert_ne!(renamed_job, normalized);
    assert!(validate_ci_workflow(&renamed_job).is_err());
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
        let owner = effective_codeowner(CODEOWNERS, boundary);
        assert!(
            owner.is_some_and(|o| o.starts_with('@')),
            "effective CODEOWNERS match for '{boundary}' must be an @owner, got {owner:?}"
        );
    }

    // Negative check: trailing ownerless rule clears ownership.
    let cleared = format!("{CODEOWNERS}\n/backend/\n");
    assert_eq!(effective_codeowner(&cleared, "/backend/"), None);

    assert!(PR_TEMPLATE.contains("## Verification"));
    assert!(PR_TEMPLATE.contains("## Security & Contract Checklist"));
    assert!(PR_TEMPLATE.contains("CodeRabbit"));
    assert!(PR_TEMPLATE.contains("Antigravity deep review"));

    let dependabot_norm = DEPENDABOT.replace("\r\n", "\n");
    assert_eq!(validate_dependabot(&dependabot_norm), Ok(()));
    let daily_npm = dependabot_norm.replace(
        "directory: \"/frontend\"\n    schedule:\n      interval: \"weekly\"",
        "directory: \"/frontend\"\n    schedule:\n      interval: \"daily\"",
    );
    assert_ne!(daily_npm, dependabot_norm);
    assert!(validate_dependabot(&daily_npm).is_err());

    let coderabbit_norm = CODERABBIT.replace("\r\n", "\n");
    assert_eq!(validate_coderabbit(&coderabbit_norm), Ok(()));
    let disabled_review =
        coderabbit_norm.replace("enabled: true", "enabled: false # previously enabled: true");
    assert_ne!(disabled_review, coderabbit_norm);
    assert!(validate_coderabbit(&disabled_review).is_err());

    assert!(DEEP_REVIEW_CHECKLIST.contains("Layer 2 Deep Review"));
    assert!(DEEP_REVIEW_CHECKLIST.contains("OwnerId"));
}

#[test]
fn tunnel_start_script_refuses_to_start_when_dev_insecure_is_set() {
    assert!(START_TUNNEL_SCRIPT.contains("$env:ZEO_DEV_INSECURE"));
    assert!(START_TUNNEL_SCRIPT.contains("$k -eq \"ZEO_DEV_INSECURE\""));
    assert!(START_TUNNEL_SCRIPT.contains("Refusing to start tunnel stack"));
}
