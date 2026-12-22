# Partial Implementation & Recommended Actions

**Updated:** 2026-12-22 (post-`cd4185c` local fixes)  
**Baseline:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` pass. DB/Redis suites need `TEST_DATABASE_URL`/`TEST_REDIS_URL`.

## Fixed (P0)

- [x] **4xx no longer opens circuit breaker** — only 408/429/5xx/transport failures count (`src/api/chat.rs`, `tests/fallback.rs`).
- [x] **Half-open probe reclaim** — stale/cancelled probe leases are reclaimed; elapsed cooldown with no probe reports `closed` (`src/circuit.rs`).
- [x] **Reaper skips active in-process streams** — active reservation IDs tracked and excluded from stale reaping (`src/state.rs`, `src/budget/mod.rs`, `src/budget/ledger.rs`, `src/main.rs`).
- [x] **`max_completion_tokens` handled** — no default `max_tokens` injected when `max_completion_tokens` is present (`src/provider/mod.rs`).
- [x] **Request ID correlation** — ledger uses HTTP `x-request-id` when present (`src/api/chat.rs`).
- [x] **Docs/env drift** — prompt-estimate formula and env docs aligned (`README.md`, `.env.example`, `docs/PLAN.md`).
- [x] **Unconfirmed reasons recorded** — `missing_usage`, `body_read_error`, `dropped_guard`, `reaped_stale_reservation`.

## Remaining Actions

### P1 — Correctness & control

- [ ] **Overage policy**: define behavior when actual cost > reserved (allow+flag/block-next/cap); add tests.
- [ ] **Cross-instance reaper safety**: heartbeat/last-activity or distributed lease; make admin reap safer for active rows.
- [ ] **Admin auth hardening**: constant-time token compare, rotation/RBAC option, audit log; protect ops surfaces appropriately.
- [ ] **Admin CLI/API gaps**: list users, key update/rotate, budget/ledger views, usage summaries.
- [ ] **Auth lifecycle**: key expiry/scopes, optional auth cache, explicit fail-closed docs/tests.
- [ ] **Unconfirmed tooling**: richer reason surfacing in stats/admin output; reconciliation workflow.

### P1 — Reliability

- [ ] **Retry policy**: per-provider/per-class config, backoff+jitter, Retry-After support.
- [ ] **Circuit breaker**: per-provider/windowed policy, distributed/shared state or explicit single-instance limitation.
- [ ] **Cache**: invalidation command/API, response cache headers, bypass/error tests, scope decision.
- [ ] **Metrics**: latency histograms, provider/model/status labels, Prometheus format, retry/fallback counters.

### P2 — Product & ops

- [ ] **Dashboard**: charts/latency, filters, ledger explorer, auto-refresh, safe rendering, auth UX.
- [ ] **Demo**: preset failure scenarios + live ledger/metrics panel; public demo deployment.
- [ ] **Deployment**: non-root image + healthcheck, full compose stack, CI image build/publish, monitoring/runbooks/backups.
- [ ] **Tests**: stats/auth/readyz/402/429/disconnect/reaper/admin-CLI/cache-bypass/circuit-edge cases.

### P3 — Roadmap

- [ ] Monthly/rolling budgets and rollover.
- [ ] Configurable pricing + tokenizer-based estimates.
- [ ] Automated reconciliation.
- [ ] Broader OpenAI-compatible endpoints and CORS/header policy.
- [ ] Multi-tenancy and stronger isolation.

## Suggested Order

1. Overage policy + tests
2. Retry/circuit policy hardening + metrics
3. Admin auth/CLI and dashboard improvements
4. Deployment artifacts + public demo
5. Roadmap features (budgets/pricing/API surface)
