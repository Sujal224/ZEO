# Layer 2 Deep Review Checklist (Antigravity PR Reviewer Subagent)

This checklist defines the **Layer 2** review for `Sujal224/ZEO`.
It is intentionally **separate** from Layer 1 (**CodeRabbit** in `.coderabbit.yaml`):

- **Layer 1 (CodeRabbit):** Fast, automatic 24/7 line-by-line diff review on GitHub (bugs, edge cases, local function hygiene).
- **Layer 2 (Antigravity Subagent):** Deep, on-demand repository-wide review run when opening or checking significant, cross-crate, security, schema, or infra PRs.

## Rules for the Layer 2 Reviewer

1. **Read-only inspection:** Never push commits, edit files, approve, or merge a PR during review.
2. **Do not repeat Layer 1 nitpicks:** Skip formatting, naming tweaks, and small style notes already caught by `rustfmt`, `clippy`, `eslint`, or CodeRabbit.
3. **Comment-only on GitHub:** Post findings with `gh pr review <num> --comment --body-file <file>` (GitHub blocks self-approval when signed in as the PR author).
4. **Cite exact files and lines:** Every issue must name the exact file/line, explain the risk in plain English, and suggest a concrete fix.
5. **Separate verified vs. unverified:** Clearly list which checks/tests actually ran and passed vs. which could not run.

## Deep Audit Checklist

### 1. Architecture & Boundary Integrity
- Does the change respect ZEO's crate boundaries?
  - `security/` (`zeo-security`): shared primitives, no web/DB/provider logic.
  - `ZeoTopia/` (`zeo-engine`): pure retrieval, citation guard, bounded parsers, safe SQL analytics compiler (no Axum, SQLx, or provider secrets).
  - `backend/` (`zeo-backend`): composition root, auth, SQLx storage, SSE streaming, job worker.
  - `frontend/`: UI, stream reducer, server-only proxy routes (no provider keys or direct DB access).
- Do changes align with local design specs (`Agent.md`, `AstraCyber.md`, `ExcelIntelligence.md`) when present?

### 2. Security & Tenant/Owner Isolation
- Every DB, Qdrant, blob, and asset read/write filters by verified `OwnerId` (no cross-owner existence leaks).
- State-changing HTTP routes require valid session, CSRF token, and `Idempotency-Key` where specified.
- No raw model-authored SQL execution, unescaped HTML injection, or prompt text gaining tool authority.
- No hardcoded secrets, tracked `.env*` files, private keys, or internal stack traces in error payloads.
- Untrusted PR workflows (`.github/workflows/ci.yml`) keep `permissions: contents: read` and zero `pull_request_target` / `secrets.` exposure.

### 3. Contract & Data Safety
- Any API route, error code, or SSE event change stays synced across `contracts/`, `backend/`, and `frontend/`.
- SQLite migrations are additive, reversible or documented with a clear rollback plan, and keep foreign keys consistent.
- Deletion/tombstone invariants remain intact (deleted documents cannot reappear in retrieval or cached results).

### 4. Supply Chain & CI Health
- Lockfiles (`Cargo.lock`, `frontend/pnpm-lock.yaml`) stay consistent with manifests; no wildcard versions or unknown sources (`deny.toml`).
- New dependencies have a clear reason and acceptable license.
- Required GitHub Actions checks match `protect-main` ruleset check names exactly.

## Review Comment Output Format

```markdown
## Layer 2 Deep Review — ZEO Architecture & Security

**Verdict:** Ready to merge / Needs attention before merge / Blocked (critical issue)
**Scope reviewed:** <crates/paths and linked PR checks>

### Findings
- **[Critical | High | Medium | Low]** `path/to/file.rs:123` — Plain-English explanation of the risk and concrete fix.

*(Or: No cross-crate, security, or contract blockers found.)*

### Checks Verified
- `<command or CI check>` — pass / fail / not run (reason)

### Cross-Check vs. Layer 1 (CodeRabbit)
- Note any open CodeRabbit thread that still needs resolution before merging.
```
