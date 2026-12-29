## Summary

<!-- Describe what this change does and why in 1-3 plain sentences. -->

- Source branch (`Frontend` / `backend` / `engine` / feature branch):
- Related issue or phase (if any):

## Type of Change

- [ ] Feature
- [ ] Bug fix
- [ ] Security hardening
- [ ] Refactor / cleanup
- [ ] Infrastructure / CI / governance
- [ ] Documentation

## Verification

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `cargo test --workspace --locked`
- [ ] `cargo deny check` *(when dependencies or licenses change)*
- [ ] `pnpm --dir frontend typecheck && pnpm --dir frontend lint && pnpm --dir frontend build` *(when frontend changes)*

## Security & Contract Checklist

- [ ] No real `.env*` files, API keys, tokens, or private keys included
- [ ] Owner scoping (`OwnerId`) preserved across DB, Qdrant, and blob queries
- [ ] State-changing routes keep auth, CSRF, and idempotency protections
- [ ] Database migrations (if any) are additive and safe to roll back
- [ ] `contracts/`, `backend/`, and `frontend/` types stay in sync
- [ ] Untrusted CI workflows (`.github/workflows/ci.yml`) remain read-only and secret-free

## Two-Layer Review Checklist

- [ ] Layer 1 (**CodeRabbit**) inline threads reviewed and resolved
- [ ] Layer 2 (**Antigravity deep review**) run for high-risk, cross-crate, or security changes *(optional for small docs/UI edits)*

## Rollback Plan

<!-- Note how to revert safely if this change causes an issue (especially for schema, auth, or infra changes). -->
