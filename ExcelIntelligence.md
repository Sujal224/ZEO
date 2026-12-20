# ZEO Checkpoint 4.5 — Excel intelligence

## Agent handoff

Read this alongside the local Agent.md and any applicable AGENTS.md before editing. Check the working tree and preserve other work. This is a roadmap. Only checked milestones with verification entries are complete. Update the ledger after each milestone with affected modules, checks, limitations and next steps. Keep secrets, private prompts, spreadsheet data and provider responses out of Git, logs and reports.

The goal is to answer reproducible questions about one CSV or XLSX workbook in chat. A user can select visible sheets, combine data, review assumptions, open evidence and reproduce calculations after reload. Do not expand selection to other workbooks. Continue supporting document retrieval and mixed questions.

## Delivery checklist

- [x] **4.5.0 — Architecture.** Extract the existing single-sheet behavior into the engine, application services and repositories. Preserve public imports, errors, event payloads, authorization, cancellation, history and the attachment replacement fix. No migrations or new workbook features.
- [ ] **4.5.1 — Workbook discovery.** Query individual visible sheets in a multi-sheet upload. Publish a sealed versioned workbook snapshot, verify all sheets and support legacy upgrade.
- [ ] **4.5.2 — Cross-sheet compiler.** Compare independent totals, stack compatible tables and confirm safe joins.
- [ ] **4.5.3 — Planning.** Resolve compound filters locally and validate optional schema-only model plans.
- [ ] **4.5.4 — Formulas.** Evaluate the safe subset, report discrepancies and enforce cache consent.
- [ ] **4.5.5 — Finance.** Verify business, investment and scenario calculations independently.
- [ ] **4.5.6 — Interface.** Deliver responsive workbook controls, confirmation cards, accessible charts and tables.
- [ ] **4.5.7 — Persistence.** Reauthorize follow-ups, reproduce results and enforce deletion and revision policies.
- [ ] **4.5.8 — Release checks.** Run accuracy, security, performance and browser suites. Record evidence before Checkpoint 5 deployment.

## Ownership and target layout

Keep the three-crate Rust workspace. Create modules only when the relevant behavior lands. Split growing files by responsibility and preserve public APIs through re-exports. Keep internal types private or crate-visible. Document invariants, units and public interfaces. Avoid unrelated moves and empty scaffolding.

| Area | Responsibilities and target modules |
|---|---|
| ZeoTopia/src/analytics | Pure types, errors, limits, importer, planner, compiler, SQL validator, executor and results. No Axum, HTTP clients, Qdrant clients, provider secrets or operational SQLx. |
| workbook/ | Schema registry, profiling, relationships, validation and snapshot construction. |
| planner/ | Intent, schema resolution, filters, time periods, follow-ups, proposed model plans and validation. Grow planner.rs into this directory when needed. |
| compiler/ | Expressions, predicates, aggregation, joins, unions and bound parameters. Grow compiler.rs in place with compatibility exports. |
| formula/ | Lexer, AST, parser, references, dependency graph, evaluation policy and function families. Delegate financial functions to finance/. |
| finance/ | Money, profitability, growth, variance, cash flow, investments, lending, ratios, sensitivity and bounded solvers. |
| result/ | Explanations, verification, chart specifications and provenance. Never generate executable chart options. |
| backend/src/analytics | Application service, authorization, snapshot loading, events, future model adapter, confirmations, worker IPC and persistence coordination. Preserve zeo_backend::analytics imports. |
| backend/src/routes | Authenticate, validate HTTP inputs, dispatch services, coordinate SSE lifecycle and translate errors. Chat and direct queries share execution. |
| backend/src/repositories | Owner-scoped SQLx operations. Keep workbook, plan and result persistence here. SQLite uses WAL and foreign keys. Qdrant remains the primary document and vector store. |
| backend/src/bin/query_worker.rs | Future restricted worker. Bounded IPC, no credentials, network or unrelated data, read-only execution, cancellation and process limits. Fail closed when required isolation is unavailable. |
| security/ | Shared identity, authorization primitives and security policy. |
| frontend/src | Keep app pages thin. Put workbook controls in components/analytics, chart validation and options in components/charts, reusable renderers in components/content and selection in components/composer. Hooks coordinate API queries, source selection, planning and streaming. lib/analytics owns Zod contracts, reducer and formatting. TanStack Query owns server state, Zustand shared UI selections only. |
| contracts/ | Keep openapi.yaml, schemas and versioned events/v1 definitions synchronized with Rust payloads and TypeScript. |
| evaluation/ | Synthetic analytics workbooks in fixtures/analytics, labeled JSONL cases in cases and redacted measurements in reports. |
| infra/ | Deployment and recovery in Checkpoint 5. |

## Workbook execution

1. Authorize the owner and pin the active workbook revision. Resolve visible sheet IDs, column types, units, original coordinates, header mappings, nulls, Excel 1900/1904 dates, formulas and warnings. Exclude hidden sheets. Reject unsupported hidden rows or columns, ambiguous headers and unsafe layouts.
2. Build one immutable SQLite snapshot per workbook revision with internal tables s1, s2 and so on. Per-sheet datasets share its key and hash. Reopen read-only and verify counts before atomic publication. Retain legacy single-sheet reads. Offer an authorized upgrade from the original blob and retain the prior active revision on failure.
3. Auto-select clear matches within explicit scope. Offer manual sheet selection. Suggest relationships from normalized names, types, uniqueness, null counts and local key overlap. Show keys, cardinality, unmatched rows and duplication risk for confirmation. Allow composite inner and left joins, independent comparisons and compatible UNION ALL stacking. Reject uncontrolled many-to-many multiplication. Aggregate to a common grain first.
4. Resolve natural language locally first. Support aliases, multiple measures and dimensions, nested AND/OR/NOT, comparisons, ranges, membership, null checks, text matching, dates, relative periods, HAVING, ranking, top/bottom N, ratios and follow-ups. Never silently omit a restriction. Ask when interpretation changes results.
5. When needed, allow one bounded planning call with the question and selected schema only. Never send rows, cell values, formulas, caches, paths, secrets or full workbooks. The model proposes a typed plan. Rust verifies identifiers, types, permissions and budgets. Compile fixed SQL templates with bound literals. No arbitrary SQL, code or model arithmetic.
6. Preserve AnalyticsPlan compatibility. Add versioned WorkbookSchema, WorksheetSchema, SheetRelationship, WorkbookAnalysisPlan, FilterExpression, JoinSpec, UnionSpec, DerivedMeasure, FormulaExpression, FormulaDependencyGraph, FinancialMetric, FinancialAssumptions, CalculationProvenance and WorkbookAnalysisResult as required.
7. Target limits are 20 sheets, 100,000 rows per sheet, one million workbook cells, six joins, filter depth eight, 32 predicates, 1,000 returned rows, 2 MiB results, five seconds for execution and 60 seconds per interactive run. Preserve tighter existing limits until validated. Bound recursion, intermediate rows, memory and CPU. Stop on cancellation and report truncation.

## Formula policy

Track cell references, formula text, cached-value presence, dependencies and evaluation status privately. Parse relative, absolute and mixed references, bounded rectangles and visible cross-sheet dependencies. Evaluate topologically during import, detect cycles, materialize verified values and keep query snapshots sealed.

Support arithmetic, powers, percentages, parentheses, SUM, AVERAGE, MIN, MAX, COUNT, COUNTA, IF, IFERROR, AND, OR, NOT, SUMIF/S, COUNTIF/S, AVERAGEIF, exact VLOOKUP and XLOOKUP, INDEX, MATCH, ROUND, ROUNDUP, ROUNDDOWN, ABS, YEAR, MONTH, DAY, DATE, EOMONTH and the financial functions below.

Prefer recalculated values and flag cache mismatches. Unsupported eligible formulas require explicit approval bound to revision and plan before using saved values. Persist warnings. Block absent caches, cycles, hidden dependencies, external references, macros, VBA, linked refreshes and network functions. Do not claim full Excel compatibility.

## Financial conventions

- Use checked fixed-scale decimals or integer minor units. Keep identifiers intact, distinguish missing from zero and round at the reporting boundary. Transmit unsafe JavaScript integers as strings. Validate component mappings and compute margins from aggregated components.
- Calendar years by default. Ask for missing fiscal start, currency, rates, taxes, sign conventions and material assumptions. Reject incompatible currencies without an explicit conversion rule. Preserve refunds, exclude confirmed subtotals and report undefined denominators.
- Cover revenue, average order value, contribution, gross/operating/net profit and margins, MoM/QoQ/YoY, CAGR, actual minus budget and percentage variance, expense analysis, cash inflows/outflows/net/cumulative balances, break-even units, contribution margin, working capital, current/quick ratios, ROI, ROA and ROE.
- Implement NPV, IRR, XNPV, XIRR, PV, FV, PMT, simple and discounted payback and sensitivity to discount rate, revenue, costs and growth. Use end-of-period periodic flows with a separate time-zero investment. Dated flows use a 365-day basis. Bound root searches and report invalid signs, non-convergence or ambiguous roots. Compare against independent Excel fixtures.
- Explain verified changes and contributions without inventing causes. Show units, time windows, assumptions, rounding and source evidence.

## API, UI and persistence

Extend GET /api/v1/documents/{id}/schema with relationships and warnings. POST /api/v1/chat accepts selected sheets, assumptions and confirmed plan references. Add POST /api/v1/analytics/plan for validated previews. Extend POST /api/v1/analytics/query and GET /api/v1/runs/{id}/results/{result} for versioned plans and provenance.

Preserve existing citation, table, chart, text.delta and terminal events. Add workbook.resolved, analysis.plan, analysis.clarification, formula.warning, analysis.progress and financial.summary. A confirmation closes the stream with a clarification. Resume in a new idempotent request after reauthorization. Never hold transactions or connections open for user decisions.

Use additive migrations for manifests, relationships, formula metadata, plans, approvals and provenance. Never rewrite applied migrations. Retain sheet ranges, keys, filters, units, assumptions, matched/excluded/missing counts, formula status, compiler version, plan hash, warnings, tables and charts. Reauthorize prior plans on follow-up, reject stale scope and hide dependent data on deletion.

Preserve KINETIC styling. Show actual workbook metadata, manual selection, mappings, relationship preview, formula warnings and calculation details. Support grouped/stacked bars, lines, areas, waterfalls, cash flow, KPI cards and sensitivity tables. Use trusted ECharts configuration, exact tooltips, accessible table alternatives and gaps for missing periods. Bind all outputs to one verified result ID.

## Verification and handoff

Use Windows PowerShell 5.1, separate commands and pnpm.cmd. Stop only the workspace backend executable before rebuilding it, restore the running service and check readiness. Keep unsafe_code forbidden and Clippy warning-free. Avoid production unwrap, expect, todo and unimplemented. Keep public errors plain, redact private data and use mock providers in automated tests.

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --offline
pnpm.cmd --dir frontend run typecheck
pnpm.cmd --dir frontend run lint
pnpm.cmd --dir frontend run test
pnpm.cmd --dir frontend exec playwright test spreadsheet.spec.ts
```

For release also run the full frontend test:e2e and build scripts. Keep live provider checks separate. Test synthetic CSV and XLSX revenue with ₹1,200 Q1, ₹1,000 Q2, ₹2,200 total, five matched rows and four values. Verify four-sheet discovery, safe unions and joins, duplicate keys, exact compound filters, formula cycles and cache decisions, hidden dependencies, mismatched currencies and irregular dates. Verify ₹100,000 revenue less ₹60,000 cost gives 40% gross margin, ₹92,000 actual versus ₹80,000 budget gives 15% overspend, and −₹100,000 followed by ₹110,000 one year later gives 10% IRR. Add property tests for accounting identities, rounding and solver convergence. Cover cancellation, wrong owners, deletion, stale plans, document regressions, reloads, replacement and mobile use.

### Verification ledger

- **Phase 4.5.0 — Architecture (`2026-12-20`):**
  - `cargo fmt --all -- --check`: pass (0 diffs).
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`: pass (0 warnings/errors).
  - `cargo test --workspace --offline`: pass (`zeo-backend`: 2 unit + 6 adaptive_retrieval + 4 analytics + 4 api_v1 + 3 database + 7 foundation + 5 ingestion + 8 knowledge + 3 phase_03_6_live_pipeline passed; `zeo-engine`: 5 unit + 1 ignored local private-blob test + 9 adaptive_retrieval + 2 engine_boundary + 5 rag_and_citations + 7 sql_validator passed; `zeo-security`: 4 security_invariants passed).
  - `pnpm.cmd --dir frontend run typecheck`: pass (`tsc --noEmit`).
  - `pnpm.cmd --dir frontend run lint`: pass (`eslint .`).
  - `pnpm.cmd --dir frontend run test`: pass (4 files, 15/15 unit tests passed).
  - `pnpm.cmd --dir frontend run build`: pass (`next build` production bundle compiled cleanly).
  - `PLAYWRIGHT_PORT=3010 pnpm.cmd --dir frontend exec playwright test spreadsheet.spec.ts`: 2 passed (`[mobile]` 5.1s, `[desktop]` 5.8s; Playwright webServer teardown hung after reporting both passes and the task was terminated).
