# Audit & Pending Work Checklist

**Audit date:** 2026-12-20
**Audited commit:** `d732bb9` (`fix: add half-open circuit breaker and budget overage safeguards`)
**Scope:** `src/`, `migrations/`, `tests/`, `docs/PLAN.md`, `README.md`, `.env.example`, `Dockerfile`, `.github/workflows/ci.yml`.

**Verification run:**
- `cargo fmt --all -- --check` — pass
- `cargo clippy --all-targets -- -D warnings` — pass
- `cargo test` — pass, but Postgres/Redis-backed suites (`ledger_pg`, `e2e_ledger`, `cache`) exit early without `TEST_DATABASE_URL`/`TEST_REDIS_URL`. They only execute in CI (`make test-all`) or locally with storage running.

**Status legend:** `[x]` verified implemented · `[~]` partial / hardening needed · `[ ]` pending / missing

---

## 1. Overall Phase Status

| Phase | Core status | Residual work |
|---|---|---|
| Phase 1 — Proxy MVP | `[x]` Complete for OpenAI chat completions | Partial OpenAI surface, CORS, request-ID correlation, payload normalization |
| Phase 2 — Control plane | `[x]` Complete | Admin/user management gaps, RBAC/ops auth, auth hardening |
| Phase 3 — Budget correctness | `[x]` Core proven | Overage policy, monthly budgets, tokenizer, reaper race, reconciliation automation |
| Phase 4 — Reliability & routing | `[~]` Core implemented | Retry policy, circuit breaker correctness/distribution, cache invalidation, richer metrics |
| Phase 5 — Product surface | `[~]` Core implemented | Charts/histograms, ops auth, deployment artifacts, public demo deployment |
| Phase 6+ — Production readiness | `[ ]` Not started | Observability stack, security hardening, compatibility, runbooks |

---

## 2. Audit Findings — Bugs / Discrepancies To Fix First

- [ ] **Circuit opens on client errors** — `src/api/chat.rs` records a provider failure for non-retryable 4xx responses (`status.is_success()` else branch). Bad client requests (400/401/404) can open the provider circuit. Client/request errors should not count toward provider health.
- [ ] **Half-open probe can wedge permanently** — `CircuitBreaker::allow` sets `half_open_probe_in_flight = true`; only `record_success`/`record_failure` clears it. If the caller is cancelled/drops before recording an outcome, the provider is skipped forever after cooldown. Needs a guard/RAII reset or timeout.
- [ ] **Reaper can reap active long streams** — `Ledger::reap_stale_reserved` marks any `reserved` row older than `STALE_RESERVATION_MAX_AGE_SECS` (default 300s) as `unconfirmed`. Streaming requests use a per-read timeout (not total), so valid streams can exceed 5 minutes and be charged as unconfirmed mid-flight; the later `settle` becomes a no-op. Reap only genuinely orphaned rows (in-process active-request tracking, heartbeat/last-activity timestamp, or much safer default).
- [ ] **`max_completion_tokens` conflict** — `provider::prepare_payload` only checks `max_tokens`. If a client sends only `max_completion_tokens`, the gateway still injects `max_tokens` (reservation honors `max_completion_tokens`, payload gets both). Normalize the payload consistently and avoid sending both when the client used `max_completion_tokens`.
- [ ] **Ledger `request_id` != HTTP `x-request-id`** — `chat.rs` generates its own UUID for the ledger; the middleware-generated `x-request-id` is not reused or returned alongside it. Makes log/ledger correlation harder.
- [ ] **Documentation drift** — README says prompt estimate is `bytes/4 + 16`; code (`src/budget/pricing.rs`) and PLAN say `bytes/3 + 64`. README config table is missing `STALE_RESERVATION_*`, `FAKE_ADMIN_TOKEN`, `FAKE_PORT`; `.env.example` is missing `FAKE_PORT`. README "Phase 4/5 hardening pass" wording is stale relative to `d732bb9`.
- [ ] **Minor cleanup** — comment on `cache_bypass_requested` says HTTP Cache-Control is unavailable, but it is now handled separately. `CircuitState` reports `half_open` for any elapsed cooldown even when no probe is in flight.

---

## 3. Phase 1 — Proxy MVP Checklist

Core (verified):
- [x] `POST /v1/chat/completions` non-streaming + SSE streaming passthrough
- [x] Upstream connect timeout + per-read timeout (safe for long SSE)
- [x] `MAX_BODY_BYTES` body limit and `x-request-id` middleware
- [x] Unknown/unpriced model rejected before upstream call
- [x] `stream_options.include_usage` injection and default `max_tokens`

Pending / partial:
- [ ] Reuse/propagate HTTP `x-request-id` as ledger `request_id` and return it consistently on streaming/error responses
- [ ] Handle `max_completion_tokens` correctly (see findings)
- [ ] Broaden OpenAI-compatible surface: `/v1/models`, `/v1/completions`, `/v1/embeddings`, `/v1/responses` (or explicitly document chat-only scope)
- [ ] Preserve useful upstream error body/details on final pre-body failure (currently 502 generic `Upstream` message for transport/retry exhaustion)
- [ ] Configurable CORS for the gateway (tower-http `cors` feature is enabled but only used by the fake provider)
- [ ] Forward/drop client headers policy (e.g. `OpenAI-Organization`, `Idempotency-Key`) and document it
- [ ] Request validation beyond `model` (e.g. `messages` presence/shape) and clearer 400 responses
- [ ] OpenAI SDK compatibility tests / examples

---

## 4. Phase 2 — Control Plane Checklist

Core (verified):
- [x] Users, API keys (`sk-gw-...`), SHA-256 hashed storage, display prefix, revocation
- [x] Bearer and `x-api-key` auth middleware; revoked keys rejected; `last_used_at` best-effort
- [x] Redis fixed-window per-key RPM with atomic Lua `INCR`/`EXPIRE` and `Retry-After`
- [x] Postgres schema + migrations (users, api_keys, budgets, usage_ledger, cache_hit, reconciled)
- [x] Admin CLI: create-user, create-key, set-budget, list-keys, revoke-key, unconfirmed/reserved list + reap/resolve
- [x] Config validation for auth mode, storage URLs, providers, timeouts, retry/cache bounds

Pending / partial:
- [ ] Admin CLI gaps: list users, delete/disable user, update key RPM/name, rotate key, ledger explorer per user/key, show budget/usage summary, update budget relative delta
- [ ] No admin HTTP API / management UI (CLI only)
- [ ] Ops auth is a single optional shared `ADMIN_TOKEN` (no RBAC, multi-user, scoped tokens, rotation); use constant-time compare
- [ ] User/key auth does a Postgres lookup per request (no Redis/API-key cache or negative cache)
- [ ] Key lifecycle: expiry, scopes/permissions, per-user RPM (currently per-key only)
- [ ] Redis/Postgres dependency failure behavior is fail-closed with 500; document or add graceful behavior
- [ ] Organization/team/project tenancy (currently flat users only)
- [ ] Document that `AUTH_MODE=off` skips all enforcement and should never be exposed

---

## 5. Phase 3 — Budget Correctness Checklist

Core (verified):
- [x] Atomic reserve with affordability check (`reserved + spent + estimate <= limit`)
- [x] Settle / unconfirmed / release transitions, idempotent on non-`reserved` rows
- [x] Drop guard marks abandoned reservations `unconfirmed` (never silently freed)
- [x] Streaming missing-usage and read-timeout → `unconfirmed`; pre-body failure → `released`
- [x] Parallel reservation test and failure-path E2E tests (when infra available)
- [x] Fake provider `ok` / `error` / `midstream` injection

Pending / partial:
- [ ] Overage policy: actual cost can exceed reservation and push `spent_micro + reserved_micro` past the limit; currently only metric/log + settle. Decide policy (allow debt with flag, cap charge, block next requests, alert) and document
- [ ] Monthly / rolling budget periods with rollover policy and per-period ledger keys (lifetime cap retained as guardrail)
- [ ] Pricing from config file/DB instead of hardcoded 4-model table; admin update + cache/restart story
- [ ] Better token estimation (tokenizer or per-model heuristics) and docs aligned with implementation
- [ ] Reaper race with active streams (see findings); add heartbeat/last-activity or active-request registry
- [ ] Reaper batching beyond 500 rows per tick / observability of reap errors
- [ ] Automated reconciliation heuristics (provider usage/billing import) beyond manual `resolve-unconfirmed`; resolve should also support `reserved` orphan decisions if needed
- [ ] Record reason/error detail on all `unconfirmed` transitions (disconnect, timeout, missing usage) — currently only reaper CLI writes `error`
- [ ] Spend-rate / concurrent-request limits (currently only RPM)
- [ ] Budget tests for overage, reaper, drop-guard/client disconnect, resolve-unconfirmed delta accounting

---

## 6. Phase 4 — Reliability & Routing Checklist

Core (verified):
- [x] Ordered provider chain via legacy env, fallback env, `PROVIDERS_JSON` with validation
- [x] Per-provider base URL/key/connect/read timeouts; selected provider recorded on ledger
- [x] Bounded retries on transport errors + 408/429/5xx before body commit; no retry after output; no double reservation
- [x] Pre-body fallback to next provider; release when all providers fail
- [x] Exact-match, user-scoped, non-streaming Redis cache; hits skip reserve/upstream and act as `cache_hit`
- [x] Cache bypass via `Cache-Control: no-cache/no-store` and `metadata.no_cache`
- [x] Structured decision logs + JSON `/metrics` snapshot (counters + circuit states)
- [x] Tests for 5xx/transport fallback, non-retryable 4xx no-fallback, circuit open/skip, cache hit skip

Pending / partial:
- [ ] Retry policy configurable per provider and per status/error class; configurable retryable status set (currently hardcoded 408/429/5xx, global attempts)
- [ ] Backoff: jitter, cap, honor `Retry-After` on 429/503 (currently fixed `100ms * attempt`)
- [ ] Circuit breaker: exclude non-retryable client errors from failures; fix half-open wedge; expose per-provider threshold/window; consider error-rate window + health scoring
- [ ] Distributed/shared circuit state for multi-instance deployments (Redis/DB or derived from shared metrics)
- [ ] Per-provider routing policy: model mapping, capability/price awareness, weighted/load-balanced selection, per-provider quotas
- [ ] Cache: invalidation/clear API + admin command; cache stats/size; `Age`/`X-Cache` response headers; per-key/global scope decision; streaming cache; configurable bypass/TTL per model
- [ ] Cache tests: bypass headers/metadata, `CACHE_ENABLED=false`, cache errors, streaming never cached, cache store failure does not break response
- [ ] Circuit breaker tests: cooldown expiration + half-open success/failure, cancellation, 4xx does not open circuit, threshold/window, snapshot states
- [ ] Metrics: Prometheus exposition format in addition to JSON; latency histograms (request/upstream/stream duration); counters by provider/status/model; retry/fallback breakdown; token counts; cache hit ratio gauges
- [ ] `upstream_failures` / fallback metrics correctness for every path (retry exhaustion, skipped-open-circuit, final non-success)
- [ ] Durable attempt/fallback audit trail (currently only the winning provider is recorded on ledger)

---

## 7. Phase 5 — Product Surface & Ops Hardening Checklist

Core (verified):
- [x] `/stats` DB-backed snapshot (totals, by status, by provider) + `/dashboard` page
- [x] `/demo` "Break it" page wired to fake-provider admin API
- [x] In-memory circuit breaker/cooldown configurable via env
- [x] `RETRY_MAX_ATTEMPTS`, `ADMIN_TOKEN` protection for `/stats` and `/metrics`
- [x] `/healthz`, `/readyz` (Postgres + Redis checks when configured)
- [x] Dockerfile (gateway + admin + fake provider binaries), Makefile, `.env.example` (mostly), CI workflow with Postgres/Redis

Pending / partial:
- [ ] Public demo deployment (gateway + fake provider + Postgres/Redis) with zero real-provider cost (README unchecked)
- [ ] Dashboard polish: latency histograms/charts, time-range filters, per-user/key breakdown, ledger explorer, auto-refresh, circuit/cache panels
- [ ] Dashboard/ops UI auth flow (currently manual token entry; dashboard and demo pages themselves are public)
- [ ] Escape/validate all data rendered through `innerHTML` in dashboard tables (defense in depth)
- [ ] Demo polish: one-click / preset scenarios, live ledger/metrics view after failure, documented hosted URL, link to/from dashboard
- [ ] Stronger admin auth / RBAC for ops endpoints and UI
- [ ] Production deployment artifacts: compose services for gateway/fake-provider, reverse proxy/TLS, image publish workflow (CI currently test-only, no docker build/publish), non-root Docker image + healthcheck, monitoring/alerting, runbooks, backup/restore
- [ ] Update README/PLAN to remove stale claims and document all env vars, security model, and operational limits
- [ ] Test coverage gaps: stats values & admin token enforcement, `/readyz`, auth middleware (revoked key, `x-api-key`), 429 + `Retry-After`, 402 budget rejection, client-disconnect guard, reaper, admin CLI resolve/reap, metrics overage/rejection counters
- [ ] Make `make test` / local test runs explicit about skipped DB suites (or auto-start/require infra)

---

## 8. Cross-Cutting / Future Phase (Not Started)

- [ ] Observability stack: OpenTelemetry traces/metrics export, JSON structured log mode, Prometheus/Grafana, alerting
- [ ] Security hardening: TLS termination guidance, secrets management, admin audit log, rate limiting on admin endpoints, dependency/security scanning in CI
- [ ] API contract: OpenAPI spec, versioning/compatibility policy, error schema documentation
- [ ] Load/soak testing: concurrent streams, DB pool exhaustion, Redis outage, failover under load
- [ ] Multi-instance correctness review: reaper coordination, cache/rate-limit/circuit shared state
- [ ] Documentation: architecture diagrams, troubleshooting guide, operator runbook, contribution guide

---

## 9. Decision Backlog (Deferred — Confirm Before Building)

- [ ] Retry policy shape: per-provider vs per-error-class, configurable retryable statuses, backoff/`Retry-After`
- [ ] Circuit breaker model: failure window vs consecutive failures; distributed state strategy; health scoring
- [ ] Cache scope: per API key vs per user vs global; invalidation API semantics
- [ ] Streaming cache: still deferred until non-streaming cache semantics are settled
- [ ] Budget periods: monthly reset implementation + rollover + lifetime guardrail
- [ ] Unconfirmed reconciliation: automated vs manual-only; provider usage import source
- [ ] Pricing source: hardcoded vs config file vs DB-managed table
- [ ] Overage semantics: hard cap vs allow-and-flag debt vs pre-request reservation buffer

---

## 10. Suggested Priority Order

1. **P0 correctness/security:** circuit 4xx failure bug, half-open wedge, reaper vs active streams, `max_completion_tokens` conflict, README/env drift.
2. **P1 budget/ops safety:** overage policy + tests, request-id correlation, unconfirmed reason logging, admin token constant-time compare.
3. **P1 product/demo:** public demo deployment, dashboard auth + charts, deployment artifacts.
4. **P2 scalability:** distributed circuit breaker/cache invalidation/retry policies, Prometheus + latency metrics.
5. **P3 roadmap:** monthly budgets, configurable pricing, broader OpenAI surface, multi-tenancy.
