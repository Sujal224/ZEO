use zeo_security::{OwnerId, Principal, Redacted, RequestId, ToolPermission, ToolPolicy};

#[test]
fn redacted_never_exposes_secret_in_debug_or_display() {
    let secret = Redacted::new("sk-super-secret-value-12345");
    assert_eq!(format!("{secret:?}"), "[REDACTED]");
    assert_eq!(format!("{secret}"), "[REDACTED]");
    assert_eq!(*secret.expose(), "sk-super-secret-value-12345");
}

#[test]
fn tool_policy_denies_by_default() {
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
}

#[test]
fn request_id_rejects_injection_and_oversized_values() {
    assert!(RequestId::parse("req_abc-123").is_ok());
    assert!(RequestId::parse("").is_err());
    assert!(RequestId::parse("bad\r\nheader").is_err());
    assert!(RequestId::parse("../etc/passwd").is_err());
    assert!(RequestId::parse("a b").is_err());
    assert!(RequestId::parse(&"x".repeat(65)).is_err());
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
