//! Static security invariants for the Cloudflare Tunnel proxy boundary
//! (AstraCyber Phase 11 — Your own PC + Cloudflare Tunnel).

const API_PROXY_TS: &str = include_str!("../../frontend/src/app/api/v1/[...path]/route.ts");
const FIREBASE_AUTH_TS: &str = include_str!("../../frontend/src/app/api/auth/firebase/route.ts");
const TUNNEL_CONFIG_EXAMPLE: &str = include_str!("../../infra/cloudflared/config.yml.example");

#[test]
fn api_proxy_blocks_external_session_establish() {
    assert!(API_PROXY_TS.contains("normalized[0] === \"session\""));
    assert!(API_PROXY_TS.contains("normalized[1] === \"establish\""));
    assert!(API_PROXY_TS.contains("status: 404"));
}

#[test]
fn firebase_login_route_forwards_cf_ip_and_preserves_rate_limit() {
    assert!(FIREBASE_AUTH_TS.contains("cf-connecting-ip"));
    assert!(FIREBASE_AUTH_TS.contains("x-forwarded-for"));
    assert!(FIREBASE_AUTH_TS.contains("est.status === 429"));
    assert!(FIREBASE_AUTH_TS.contains("Too many sign-in attempts"));
}

#[test]
fn cloudflared_example_routes_only_to_nextjs_and_ends_with_404() {
    assert!(TUNNEL_CONFIG_EXAMPLE.contains("service: http://127.0.0.1:3000"));
    assert!(TUNNEL_CONFIG_EXAMPLE.contains("service: http_status:404"));

    for forbidden_port in [":8080", ":6333", ":6334"] {
        assert!(
            !TUNNEL_CONFIG_EXAMPLE.contains(forbidden_port),
            "tunnel config must never expose internal port '{forbidden_port}'"
        );
    }

    for forbidden_secret in ["BEGIN PRIVATE KEY", "eyJh", "trycloudflare.com"] {
        assert!(
            !TUNNEL_CONFIG_EXAMPLE.contains(forbidden_secret),
            "tunnel example must not contain real credentials or temporary URLs: '{forbidden_secret}'"
        );
    }
}
