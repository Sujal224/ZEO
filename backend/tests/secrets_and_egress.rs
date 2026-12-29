//! AstraCyber Phase 04 — Secret redaction, production TLS/key-strength guardrails,
//! AI data-egress policy, and secret-inventory hygiene checks.

use std::collections::HashMap;

use zeo_backend::AppConfig;
use zeo_security::{ModelDataClass, is_permitted_for_model_egress};

const SECRET_INVENTORY_YAML: &str = include_str!("../../contracts/secret-inventory.yaml");

fn config_from(pairs: &[(&str, &str)]) -> Result<AppConfig, zeo_backend::ConfigError> {
    let mut map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    map.entry("ZEO_ALLOWED_OWNER_SUBJECT".to_owned())
        .or_insert_with(|| "test|owner".to_owned());
    AppConfig::from_lookup(|k| map.get(k).cloned())
}

#[test]
fn phase_04_app_config_debug_never_leaks_canary_secrets() -> Result<(), zeo_backend::ConfigError> {
    let canary_edge = "canary-edge-secret-do-not-leak-0001";
    let canary_chat = "sk-canary-chat-key-do-not-leak-0002";
    let canary_embed = "sk-canary-embed-key-do-not-leak-0003";

    let cfg = config_from(&[
        ("ZEO_ENV", "production"),
        ("PUBLIC_ORIGIN", "https://zeo.example"),
        ("ZEO_EDGE_ASSERTION_SECRET", canary_edge),
        ("CHAT_BASE_URL", "https://openrouter.ai/api/v1"),
        ("CHAT_API_KEY", canary_chat),
        ("EMBED_BASE_URL", "https://openrouter.ai/api/v1"),
        ("EMBED_API_KEY", canary_embed),
    ])?;

    let debug_output = format!("{cfg:?}");
    assert!(!debug_output.contains(canary_edge));
    assert!(!debug_output.contains(canary_chat));
    assert!(!debug_output.contains(canary_embed));
    assert!(debug_output.contains("[REDACTED]"));
    Ok(())
}

#[test]
fn phase_04_production_rejects_weak_secrets_and_insecure_transport() {
    // Weak edge secret (< 32 bytes) rejected in production.
    assert!(
        config_from(&[
            ("ZEO_ENV", "production"),
            ("PUBLIC_ORIGIN", "https://zeo.example"),
            ("ZEO_EDGE_ASSERTION_SECRET", "too-short"),
        ])
        .is_err()
    );

    // Insecure cookie flag rejected in production.
    assert!(
        config_from(&[
            ("ZEO_ENV", "production"),
            ("PUBLIC_ORIGIN", "https://zeo.example"),
            ("ZEO_SESSION_COOKIE_SECURE", "false"),
        ])
        .is_err()
    );

    // Plain http:// AI provider URL rejected in production.
    assert!(
        config_from(&[
            ("ZEO_ENV", "production"),
            ("PUBLIC_ORIGIN", "https://zeo.example"),
            ("CHAT_BASE_URL", "http://insecure.example/api/v1"),
        ])
        .is_err()
    );
}

#[test]
fn phase_04_secret_inventory_is_complete_and_free_of_real_values() {
    for required_key in [
        "ZEO_EDGE_ASSERTION_SECRET",
        "ZEO_ALLOWED_OWNER_SUBJECT",
        "CHAT_API_KEY",
        "EMBED_API_KEY",
        "FIREBASE_PRIVATE_KEY",
        "DATABASE_URL",
        "QDRANT_URL",
    ] {
        assert!(
            SECRET_INVENTORY_YAML.contains(required_key),
            "missing '{required_key}' from contracts/secret-inventory.yaml"
        );
    }

    for forbidden_marker in [
        "BEGIN PRIVATE KEY",
        "AIza",
        "iam.gserviceaccount.com",
        "4636e43dad039994",
    ] {
        assert!(
            !SECRET_INVENTORY_YAML.contains(forbidden_marker),
            "secret-inventory.yaml must never contain real credential marker '{forbidden_marker}'"
        );
    }
}

#[test]
fn phase_04_model_egress_policy_blocks_secrets_and_raw_cells() {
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
