use zeo_security::headers::validate_idempotency_key;
use zeo_security::session::{sign_edge_assertion_v2, verify_edge_assertion_payload_v2};
use zeo_security::{
    EdgeAssertionError, ModelDataClass, OwnerId, Principal, Redacted, RequestId, ToolPermission,
    ToolPolicy, build_clear_session_cookie, build_session_cookie, constant_time_eq,
    derive_csrf_token, generate_opaque_storage_key, generate_opaque_token, is_origin_allowed,
    is_permitted_for_model_egress, parse_session_cookie_value, sha256_hex, sign_edge_assertion,
    validate_opaque_storage_key, verify_csrf_token_hash, verify_edge_assertion_payload,
    verify_request_origin,
};

#[test]
fn redacted_never_exposes_secret_in_debug_or_display() {
    let secret = Redacted::new("sk-super-secret-value-12345".to_owned());
    assert_eq!(format!("{secret:?}"), "[REDACTED]");
    assert_eq!(format!("{secret}"), "[REDACTED]");
    assert_eq!(secret.expose_str(), "sk-super-secret-value-12345");
}

#[test]
fn tool_and_ai_egress_policies_deny_sensitive_data_by_default() {
    let policy = ToolPolicy::default();
    assert!(policy.is_empty());
    assert!(!policy.is_allowed(ToolPermission::SearchSources));
    assert!(!policy.is_allowed(ToolPermission::InspectSchema));
    assert!(!policy.is_allowed(ToolPermission::Analyze));
    assert!(!policy.is_allowed(ToolPermission::RenderChart));
    assert!(!policy.is_allowed(ToolPermission::GenerateImage));

    let scoped = ToolPolicy::allow_only([ToolPermission::SearchSources]);
    assert!(scoped.is_allowed(ToolPermission::SearchSources));
    assert!(!scoped.is_allowed(ToolPermission::Analyze));
    assert!(!scoped.is_allowed(ToolPermission::GenerateImage));

    // AI provider data-egress boundary
    assert!(is_permitted_for_model_egress(
        ModelDataClass::AuthorizedDocumentChunks
    ));
    assert!(is_permitted_for_model_egress(
        ModelDataClass::SanitizedWorkbookSchema
    ));
    assert!(!is_permitted_for_model_egress(
        ModelDataClass::RawSpreadsheetCells
    ));
    assert!(!is_permitted_for_model_egress(
        ModelDataClass::RawFormulaMetadata
    ));
    assert!(!is_permitted_for_model_egress(
        ModelDataClass::StorageLocations
    ));
    assert!(!is_permitted_for_model_egress(
        ModelDataClass::CredentialsAndSecrets
    ));
}

#[test]
fn request_id_and_idempotency_key_reject_injection_and_oversized_values() {
    assert!(RequestId::parse("req_abc-123").is_ok());
    assert!(RequestId::parse("").is_err());
    assert!(RequestId::parse("bad\r\nheader").is_err());
    assert!(RequestId::parse("../etc/passwd").is_err());
    assert!(RequestId::parse("a b").is_err());
    assert!(RequestId::parse(&"x".repeat(65)).is_err());

    assert!(validate_idempotency_key("idem-key:2026.01_ok").is_ok());
    assert!(validate_idempotency_key("short").is_err());
    assert!(validate_idempotency_key("bad\nkey12345").is_err());
    assert!(validate_idempotency_key(&"k".repeat(129)).is_err());
}

#[test]
fn owner_id_and_principal_reject_invalid_inputs() {
    let owner = OwnerId::generate();
    assert_eq!(OwnerId::parse(&owner.to_string()), Ok(owner));
    assert!(OwnerId::parse("not-a-uuid").is_err());
    assert!(OwnerId::parse("").is_err());

    let principal = Principal::new(owner, "oidc|owner-subject");
    assert!(principal.is_ok());
    assert!(Principal::new(owner, "   ").is_err());
}

#[test]
fn opaque_tokens_csrf_derivation_and_session_cookies_enforce_invariants() {
    let Ok(tok1) = generate_opaque_token() else {
        panic!("csprng token generation should succeed");
    };
    let Ok(tok2) = generate_opaque_token() else {
        panic!("csprng token generation should succeed");
    };
    assert_ne!(tok1, tok2);
    assert!(tok1.len() >= 43);

    // Tab-safe deterministic CSRF derivation & hash verification
    let Ok(csrf_a) = derive_csrf_token(&tok1) else {
        panic!("csrf derivation should succeed");
    };
    let Ok(csrf_b) = derive_csrf_token(&tok1) else {
        panic!("csrf derivation should succeed");
    };
    let Ok(csrf_other) = derive_csrf_token(&tok2) else {
        panic!("csrf derivation should succeed");
    };
    assert_eq!(csrf_a, csrf_b);
    assert!(!constant_time_eq(&csrf_a, &csrf_other));

    let stored_hash = sha256_hex(csrf_a.as_bytes());
    assert!(verify_csrf_token_hash(&csrf_a, &stored_hash));
    assert!(!verify_csrf_token_hash(&csrf_other, &stored_hash));
    assert!(!verify_csrf_token_hash("", &stored_hash));

    // Cookie attributes & bounded parser
    let secure_cookie = build_session_cookie(&tok1, 3600, true);
    assert!(secure_cookie.contains("HttpOnly"));
    assert!(secure_cookie.contains("SameSite=Lax"));
    assert!(secure_cookie.contains("Secure"));
    let clear = build_clear_session_cookie(true);
    assert!(clear.contains("Max-Age=0"));

    assert_eq!(
        parse_session_cookie_value(&format!("theme=dark; zeo_session={tok1}; other=1")),
        Some(tok1)
    );
    assert_eq!(parse_session_cookie_value("zeo_session="), None);
    assert_eq!(
        parse_session_cookie_value(&format!("zeo_session={}", "a".repeat(300))),
        None
    );
}

#[test]
fn origin_policy_allows_dev_loopback_twins_and_locks_down_production() {
    assert!(is_origin_allowed(
        "http://localhost:3000",
        "http://127.0.0.1:3000",
        true
    ));
    assert!(is_origin_allowed(
        "http://127.0.0.1:3000",
        "http://localhost:3000",
        true
    ));
    assert!(!is_origin_allowed(
        "http://localhost:3001",
        "http://127.0.0.1:3000",
        true
    ));
    assert!(!is_origin_allowed(
        "https://evil.example",
        "http://127.0.0.1:3000",
        true
    ));
    // Production disables loopback-twin matching and requires an Origin header
    assert!(!is_origin_allowed(
        "http://localhost:3000",
        "http://127.0.0.1:3000",
        false
    ));
    assert!(!verify_request_origin(
        None,
        Some("https://zeo.example"),
        true
    ));
    assert!(verify_request_origin(
        Some("https://zeo.example"),
        Some("https://zeo.example"),
        true
    ));
}

#[test]
fn edge_assertion_hmac_enforces_skew_subject_allowlist_and_signature() {
    let secret = "edge-proxy-hmac-secret-at-least-32-bytes";
    let Ok(sig) = sign_edge_assertion(secret, "oidc|alice", "Alice", 1_700_000_000) else {
        panic!("edge signing should succeed");
    };

    assert_eq!(
        verify_edge_assertion_payload(
            secret,
            Some("oidc|alice"),
            Some(&sig),
            "oidc|alice",
            "Alice",
            1_700_000_000,
            1_700_000_030,
        ),
        Ok(())
    );
    // Clock skew > 60s
    assert_eq!(
        verify_edge_assertion_payload(
            secret,
            Some("oidc|alice"),
            Some(&sig),
            "oidc|alice",
            "Alice",
            1_700_000_000,
            1_700_000_120,
        ),
        Err(EdgeAssertionError::TimestampSkewExceeded)
    );
    // Wrong allowlisted subject
    assert_eq!(
        verify_edge_assertion_payload(
            secret,
            Some("oidc|bob"),
            Some(&sig),
            "oidc|alice",
            "Alice",
            1_700_000_000,
            1_700_000_010,
        ),
        Err(EdgeAssertionError::SubjectNotAllowlisted)
    );
    // Tampered display_name
    assert_eq!(
        verify_edge_assertion_payload(
            secret,
            None,
            Some(&sig),
            "oidc|alice",
            "Mallory",
            1_700_000_000,
            1_700_000_010,
        ),
        Err(EdgeAssertionError::InvalidSignature)
    );
    // Versioned v2 one-use assertion ID signing & validation
    let Ok(sig_v2) = sign_edge_assertion_v2(
        secret,
        "firebase|owner-1",
        "Owner",
        1_700_000_000,
        "asrt-001",
    ) else {
        panic!("v2 edge signing should succeed");
    };
    assert_eq!(
        verify_edge_assertion_payload_v2(
            secret,
            Some("firebase|owner-1"),
            Some(&sig_v2),
            "firebase|owner-1",
            "Owner",
            1_700_000_000,
            "asrt-001",
            1_700_000_030,
        ),
        Ok(())
    );
    assert_eq!(
        verify_edge_assertion_payload_v2(
            secret,
            Some("firebase|owner-1"),
            Some(&sig_v2),
            "firebase|owner-1",
            "Owner",
            1_700_000_000,
            "asrt-002",
            1_700_000_030,
        ),
        Err(EdgeAssertionError::InvalidSignature)
    );
    assert_eq!(
        verify_edge_assertion_payload_v2(
            secret,
            Some("firebase|owner-1"),
            Some(&sig_v2),
            "firebase|owner-1",
            "Owner",
            1_700_000_000,
            " ",
            1_700_000_030,
        ),
        Err(EdgeAssertionError::InvalidAssertionId)
    );
    assert_eq!(
        verify_edge_assertion_payload_v2(
            secret,
            Some("firebase|owner-1"),
            Some(&sig_v2),
            "firebase|owner-1",
            "Owner",
            1_700_000_000,
            "asrt-001",
            1_700_000_120,
        ),
        Err(EdgeAssertionError::TimestampSkewExceeded)
    );
}

#[test]
fn opaque_storage_keys_block_path_traversal_extensions_and_bad_chars() {
    let key = generate_opaque_storage_key("snap");
    assert!(key.starts_with("snap_"));
    assert!(validate_opaque_storage_key(&key).is_ok());

    for bad in [
        "",
        "short",
        "../secret_blob",
        "blob/../../etc/passwd",
        "blob\\windows\\system32",
        "blob_with.ext",
        "UPPERCASE_KEY_1234",
        "blob with spaces",
        "blob\0nul_byte",
    ] {
        assert!(
            validate_opaque_storage_key(bad).is_err(),
            "expected '{bad}' to be rejected"
        );
    }
}
