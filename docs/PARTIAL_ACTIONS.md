# Partial Implementation & Recommended Actions Checklist

**Audit date:** 2026-12-21  
**Code state:** unchanged since `d732bb9` (only `docs/AUDIT_CHECKLIST.md` is new).  
**Baseline checks:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` pass; DB/Redis suites (`ledger_pg`, `e2e_ledger`, `cache`) skip unless `TEST_DATABASE_URL` and `TEST_REDIS_URL` are set.

Legend: `[ ]` pending · `[~]` partial · Priority: P0 (correctness/security) → P3 (roadmap)

---

## P0 — Fix Before Adding Features

### [ ] 1. Circuit breaker opens on non-retryable client errors
- **Where:** `src/api/chat.rs` (~L214–221)
- **Problem:** Any non-success status (including 400/404/422) calls `circuit.record_failure`, so bad client requests can open a healthy provider's circuit.
- **Recommended action:** Only record provider failures for transport errors and provider/retryable statuses (5xx, 408, 429, optionally 401/403 for auth misconfig). Treat 4xx client errors as neutral. Add a test in `tests/fallback.rs` proving repeated 400s never open the circuit.

### [ ] 2. Half-open circuit probe can wedge forever
- **Where:** `src/circuit.rs` (`allow`, `record_success`, `record_failure`)
- **Problem:** `half_open_probe_in_flight` is cleared only by `record_*`; a cancelled/dropped request leaves it stuck `true`, blocking the provider permanently after cooldown.
- **Recommended action:** Return a probe permit/guard whose `Drop` clears the flag (and reopens or re-arms cooldown if no outcome was recorded), or use a lease deadline. Add tests for probe success, probe failure, and cancelled probe.

### [ ] 3. Stale-reservation reaper can reap active long streams
- **Where:** `src/budget/ledger.rs` (`reap_stale_reserved`), `src/main.rs` (reaper task)
- **Problem:** Rows older than `STALE_RESERVATION_MAX_AGE_SECS` (default 300s) are marked `unconfirmed` even if a stream is still active (read timeout is per-read, not total). The later `settle` is then ignored because the row is no longer `reserved`.
- **Recommended action:** Track reservation activity (e.g. `last_activity_at` column bumped on start/chunks, or an in-process active-reservation registry checked before reaping). Reap only rows with no activity within the window; document that max age must exceed the longest expected stream. Add a reaper test with an active vs orphaned row.

### [ ] 4. `max_completion_tokens` payload conflict
- **Where:** `src/provider/mod.rs` (`prepare_payload`), `src/api/chat.rs` (`requested_max_tokens`)
- **Problem:** Reservation honors `max_completion_tokens`, but `prepare_payload` only checks `max_tokens` and injects a default `max_tokens` when only `max_completion_tokens` was supplied. Upstream receives both fields.
- **Recommended action:** Treat either `max_tokens` or `max_completion_tokens` as an explicit client bound; do not inject `max_tokens` when `max_completion_tokens` is present. Add unit + proxy tests for both fields.

### [ ] 5. Ledger request ID not correlated with HTTP request ID
- **Where:** `src/api/chat.rs` (generates fresh UUID), `src/app.rs` (`x-request-id` middleware)
- **Problem:** `x-request-id` returned to clients does not match `usage_ledger.request_id`, complicating log/ledger tracing.
- **Recommended action:** Read the middleware-set `x-request-id` from request headers/extensions and use it (or store both) as the ledger `request_id`; ensure it is echoed on success, stream, and error responses. Add a test asserting header == ledger row.

### [ ] 6. Documentation and env drift
- **Where:** `README.md`, `docs/PLAN.md`, `.env.example`
- **Problem:** README says prompt estimate is `bytes/4 + 16`; code/PLAN use `bytes/3 + 64`. Config table omits `STALE_RESERVATION_*`, `FAKE_ADMIN_TOKEN`, `FAKE_PORT`; `.env.example` omits `FAKE_PORT`. Hardening status notes are stale.
- **Recommended action:** Align formula/docs, complete env reference (or point to `.env.example`), update Phase 4/5 status wording after fixes.

---

## P1 — Budget & Control Plane Hardening

### [ ] 7. Define and enforce budget overage policy
- **Where:** `src/budget/ledger.rs` (`settle`), `src/api/chat.rs`, `src/api/stream.rs`
- **Current state:** Actual cost above the reservation is allowed and only logged + metered (`budget_overages`); in-flight requests can push `spent_micro` past `limit_micro`.
- **Recommended action:** Choose and document policy: allow settled actual cost (provider already consumed) but flag user over-limit and block future requests (current reserve check already blocks once spent > limit), or cap/reject. Add explicit config/flag, metrics, and tests for overage settlement + subsequent 402.

### [ ] 8. Record reason for all `unconfirmed` ledger transitions
- **Where:** `src/budget/ledger.rs` (`unconfirmed`), callers in `api/chat.rs`, `api/stream.rs`, `budget/mod.rs` drop guard
- **Problem:** Only CLI reaping writes an `error` reason; disconnect/timeout/missing-usage rows have no reason, limiting ops triage.
- **Recommended action:** Pass a reason string into `unconfirmed` (e.g. `missing_usage`, `client_disconnect`, `read_timeout`, `body_read_error`, `dropped_guard`, `reaped_stale`) and store in `error`. Update tests and admin list output.

### [ ] 9. Strengthen admin/ops auth
- **Where:** `src/stats.rs` (`require_admin`), `src/app.rs`, docs
- **Current state:** Single optional shared `ADMIN_TOKEN` compared with `==`; `/dashboard` and `/demo` pages are public; no RBAC/rotation/audit.
- **Recommended action:** Use constant-time comparison; support multiple/scoped tokens or RBAC; decide whether dashboard/demo pages should require auth or remain read-only shells; document token handling. Add auth tests for `/stats` and `/metrics`.

### [ ] 10. Fill admin CLI and management gaps
- **Where:** `src/bin/gateway-admin.rs`
- **Missing:** list users, disable/delete user, update key RPM/name, rotate key, ledger/usage explorer, relative budget adjustments, budget overview.
- **Recommended action:** Add the highest-value commands (list users, update key, list ledger per user, show budget) and document the CLI in README. Consider an admin HTTP API later.

### [ ] 11. Auth/key lookup and lifecycle hardening
- **Where:** `src/auth/mod.rs`, `src/auth/keys.rs`, `migrations/`
- **Partial:** Per-request Postgres lookup, no key expiry/scopes, per-key RPM only (no per-user limit), no key cache/negative cache.
- **Recommended action:** Add key expiry column + check, optional Redis cache for key auth with short TTL/invalidation on revoke, and document Redis/Postgres fail-closed behavior. Add auth middleware tests (revoked key, `x-api-key`, expired key).

---

## P1 — Reliability, Routing & Caching

### [ ] 12. Configurable retry policy and backoff
- **Where:** `src/config.rs`, `src/provider/mod.rs`, `src/api/chat.rs`
- **Current state:** Global `RETRY_MAX_ATTEMPTS`; hardcoded retryable statuses 408/429/5xx; fixed `100ms * attempt` sleep.
- **Recommended action:** Add per-provider retry settings (attempts, retryable status set, backoff base/max/jitter, honor `Retry-After`), validate config, add tests for retry count, backoff/Retry-After, and no retry after output commit.

### [ ] 13. Cache hardening and lifecycle
- **Where:** `src/cache/mod.rs`, `src/api/chat.rs`, `src/bin/gateway-admin.rs`
- **Partial:** Exact-match, non-streaming, user-scoped only; no invalidation API/command; no `X-Cache`/`Age` headers; no cache admin stats; stale bypass comment.
- **Recommended action:** Add admin cache invalidation/clear command + endpoint (scoped by user/model), response cache headers, tests for `Cache-Control`/`metadata.no_cache` bypass, disabled cache, cache errors, streaming never cached, and cache store failure not breaking response. Fix stale comment.

### [ ] 14. Circuit breaker improvements and observability
- **Where:** `src/circuit.rs`, `src/metrics.rs`, `src/stats.rs`
- **Partial:** In-memory per-instance only; consecutive-failure count only; `half_open` snapshot shown for elapsed cooldown even without probe; no per-provider thresholds; not on dashboard.
- **Recommended action:** After P0 fixes, add configurable per-provider thresholds/windows, error-rate option, shared/distributed state (Redis) or documented single-instance limitation, accurate state snapshot, and circuit states in dashboard/metrics tests.

### [ ] 15. Metrics and tracing depth
- **Where:** `src/metrics.rs`, `src/stats.rs`, `src/api/*`
- **Partial:** JSON snapshot only, counters only; no latency histograms, per-provider/status/model breakdowns, token counters, cache hit ratio, retry counts, Prometheus format.
- **Recommended action:** Add request/upstream/stream latency histograms and provider/status/model labels, retry/fallback counters, token counters, Prometheus text endpoint (or adapter), and tests. Consider OpenTelemetry/JSON log mode.

---

## P2 — Product Surface, Demo & Deployment

### [ ] 16. Dashboard UI and auth
- **Where:** `src/stats.rs`
- **Partial:** Minimal aggregate cards/tables; manual admin token input; no charts, time ranges, per-user/key views, ledger explorer, auto-refresh, circuit/cache panels; `innerHTML` rendering of table data.
- **Recommended action:** Add charts/latency panels, filters/time windows, per-user/key breakdown, ledger explorer, auto-refresh, HTML escaping for rendered values, and an auth flow (token entry is fine for local, but document production auth).

### [ ] 17. Demo page and public deployment
- **Where:** `src/demo.rs`, README, deployment
- **Partial:** Manual URLs/key entry; no one-click scenarios or live ledger/metrics view; public demo deployment checkbox still open.
- **Recommended action:** Add preset failure scenarios + post-request ledger/metrics readout, link dashboard/demo, add compose services for gateway + fake provider (with fake provider bound internally in production), and deploy a zero-real-cost public demo.

### [ ] 18. Production deployment artifacts
- **Where:** `Dockerfile`, `docker-compose.yml`, `.github/workflows/ci.yml`
- **Partial:** Dockerfile runs as root with no healthcheck; compose only has Postgres/Redis; CI runs tests only (no image build/publish); no reverse proxy/TLS, monitoring, runbooks, backup/restore.
- **Recommended action:** Add non-root user + `HEALTHCHECK`, full-stack compose (gateway, fake provider, postgres, redis), CI Docker build (+ publish on tag), deployment/monitoring/runbook docs, and backup/migration guidance.

### [ ] 19. Test coverage gaps
- **Where:** `tests/`
- **Missing coverage:** stats values/auth, `/readyz`, auth middleware paths, 429 + `Retry-After`, 402 budget rejection, client disconnect/drop guard, reaper, admin CLI resolve/reap, cache bypass/disabled, circuit half-open/4xx, metrics overage/rejection counters, provider env parsing.
- **Recommended action:** Add targeted tests for each P0/P1 item and make local test output explicit about skipped DB suites (or have `make test` use `test-all` when infra is available).

---

## P3 — Roadmap / Deferred Decisions

- [ ] **Monthly/rolling budgets** — add period key + rollover policy, keep lifetime cap as guardrail.
- [ ] **Configurable pricing** — move hardcoded table (`src/budget/pricing.rs`) to config file or DB with admin management.
- [ ] **Tokenizer-based prompt estimate** — replace `bytes/3 + 64` heuristic or calibrate per model.
- [ ] **Automated unconfirmed reconciliation** — provider usage/billing import or heuristic resolution beyond manual CLI.
- [ ] **Broader OpenAI API surface** — `/v1/models`, embeddings, completions/responses, streaming cache (after non-streaming semantics settle).
- [ ] **CORS / client header policy** for the gateway.
- [ ] **Multi-tenancy** — organizations/teams/projects, per-user budgets/limits.
- [ ] **Decision backlog** — cache scope (key vs user vs global), retry policy shape, circuit breaker window vs consecutive, overage semantics, distributed reaper coordination.

---

## Recommended Execution Order

1. **Week 1 (P0):** items 1–6 (circuit correctness, reaper race, payload conflict, request IDs, docs drift).
2. **Week 2 (P1 budget/control):** items 7–11 (overage policy, unconfirmed reasons, admin auth/CLI, key lifecycle).
3. **Week 3 (P1 reliability):** items 12–15 (retry policy, cache hardening, circuit/metrics depth).
4. **Week 4 (P2 product):** items 16–19 (dashboard/demo, deployment artifacts, test gaps).
5. **Then P3 roadmap items** based on product priorities.
