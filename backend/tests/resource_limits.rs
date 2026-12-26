//! Resource governance, rate limits, and SSE concurrency-cap regression tests.

use tokio_util::sync::CancellationToken;
use zeo_backend::auth::LoginRateLimiter;
use zeo_backend::streaming::{ActiveRuns, MAX_ACTIVE_RUNS_GLOBAL, MAX_ACTIVE_RUNS_PER_OWNER};
use zeo_security::OwnerId;

#[test]
fn login_rate_limiter_enforces_five_attempts_per_minute() {
    let limiter = LoginRateLimiter::default();
    for i in 0..5 {
        assert!(
            limiter.check("203.0.113.5", 1_000 + i),
            "attempt {i} should succeed"
        );
    }
    assert!(
        !limiter.check("203.0.113.5", 1_006),
        "6th login attempt inside 60s must be blocked"
    );
    // Different source IP stays independent.
    assert!(limiter.check("203.0.113.6", 1_006));
    // Window reset restores access.
    assert!(limiter.check("203.0.113.5", 1_061));
}

#[test]
fn chat_rate_limiter_isolates_owners_and_resets_after_window() {
    let limiter = LoginRateLimiter::new(10, 60);
    let alice = OwnerId::generate().to_string();
    let bob = OwnerId::generate().to_string();

    for i in 0..10 {
        assert!(limiter.check(&alice, 2_000 + i));
    }
    assert!(!limiter.check(&alice, 2_015));
    assert!(limiter.check(&bob, 2_015));
    assert!(limiter.check(&alice, 2_061));
}

#[test]
fn active_runs_enforce_per_owner_and_global_concurrency_caps_and_release() {
    let shutdown = CancellationToken::new();
    let runs = ActiveRuns::default();
    let alice = OwnerId::generate();
    let bob = OwnerId::generate();
    let carol = OwnerId::generate();

    // Alice fills her 2-run per-owner limit.
    let a1 = runs.try_register_owned(
        "a1",
        alice,
        &shutdown,
        MAX_ACTIVE_RUNS_PER_OWNER,
        MAX_ACTIVE_RUNS_GLOBAL,
    );
    let a2 = runs.try_register_owned(
        "a2",
        alice,
        &shutdown,
        MAX_ACTIVE_RUNS_PER_OWNER,
        MAX_ACTIVE_RUNS_GLOBAL,
    );
    let a3 = runs.try_register_owned(
        "a3",
        alice,
        &shutdown,
        MAX_ACTIVE_RUNS_PER_OWNER,
        MAX_ACTIVE_RUNS_GLOBAL,
    );
    assert!(a1.is_some());
    assert!(a2.is_some());
    assert!(a3.is_none(), "3rd concurrent run for Alice must be denied");

    // Bob fills the remaining 2 slots to hit the 4-run global ceiling.
    assert!(
        runs.try_register_owned(
            "b1",
            bob,
            &shutdown,
            MAX_ACTIVE_RUNS_PER_OWNER,
            MAX_ACTIVE_RUNS_GLOBAL,
        )
        .is_some()
    );
    assert!(
        runs.try_register_owned(
            "b2",
            bob,
            &shutdown,
            MAX_ACTIVE_RUNS_PER_OWNER,
            MAX_ACTIVE_RUNS_GLOBAL,
        )
        .is_some()
    );
    assert_eq!(runs.active_count_total(), 4);
    assert!(
        runs.try_register_owned(
            "c1",
            carol,
            &shutdown,
            MAX_ACTIVE_RUNS_PER_OWNER,
            MAX_ACTIVE_RUNS_GLOBAL,
        )
        .is_none(),
        "5th global concurrent run must be denied"
    );

    // Releasing one slot frees capacity immediately.
    runs.remove("a1");
    assert_eq!(runs.active_count_for_owner(alice), 1);
    assert_eq!(runs.active_count_total(), 3);
    assert!(
        runs.try_register_owned(
            "c1",
            carol,
            &shutdown,
            MAX_ACTIVE_RUNS_PER_OWNER,
            MAX_ACTIVE_RUNS_GLOBAL,
        )
        .is_some()
    );
}
