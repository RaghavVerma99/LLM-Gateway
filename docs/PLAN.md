# Plan & Vision

## Vision

Make LLM Gateway the small, self-hosted gateway that is **boringly correct about money**.

The core promise is not "another proxy" — it is a gateway that can prove, under real failure modes, that spend is reserved before work starts, reconciled when usage is known, and never silently lost when a stream dies, a provider errors, or a client disconnects.

The demo should make that visible: run requests through a fake provider, flip failure modes, and watch the budget ledger stay honest.

## Current Status (audited)

**Audit date:** 2026-12-11  
**Audited against:** code in `src/`, `migrations/0001_init.sql`, tests in `tests/`, and README claims.

| Phase | Scope | Status | Evidence |
|---|---|---|---|
| Phase 1 — Proxy MVP | OpenAI-compatible `/v1/chat/completions`, streaming SSE passthrough, upstream forwarding, timeouts, request IDs | Complete | `src/api/chat.rs`, `src/api/stream.rs`, `src/provider/*`, `tests/e2e_proxy.rs` |
| Phase 2 — Control plane | Users/API keys, SHA-256 key auth, Redis fixed-window RPM, Postgres schema, admin CLI, config validation | Complete | `src/auth/*`, `src/limits/mod.rs`, `src/store/*`, `migrations/0001_init.sql`, `src/bin/gateway-admin.rs` |
| Phase 3 — Budget correctness | Reserve → settle ledger, unconfirmed on missing usage/drop, release on pre-body upstream failure, fake provider failure injection | Complete | `src/budget/*`, `src/fake/*`, `tests/ledger_pg.rs`, `tests/fake_provider.rs` |
| Phase 4 — Reliability & routing | Provider chain, retries, fallback, cache, decision metrics | Core implemented (2026-12-12) | `src/config.rs`, `src/api/chat.rs`, `src/cache/*`, `src/metrics.rs`, `tests/fallback.rs`, `tests/cache.rs` |
| Phase 5 — Product surface | Dashboard, demo panel, deployment polish, circuit breaker | Core implemented (2026-12-12) | `src/stats.rs`, `src/demo.rs`, `src/circuit.rs`, `Dockerfile`, `Makefile` |

### What is proven now

- Streaming and non-streaming proxy works end-to-end (`tests/e2e_proxy.rs`).
- Gateway injects `stream_options.include_usage` and defaults `max_tokens` (`src/provider/mod.rs`, tests).
- Unknown/unpriced models are rejected before upstream calls (`src/budget/pricing.rs`, e2e test).
- Parallel reservations cannot overspend the same budget row (`tests/ledger_pg.rs`).
- Settled, unconfirmed, and released ledger transitions are correct at the DB layer (`tests/ledger_pg.rs`).
- Fake provider can simulate `ok`, `error`, and `midstream` and the gateway handles them (`tests/fake_provider.rs`).
- Auth+DB HTTP path marks midstream missing-usage and read-timeout streams as `unconfirmed` (charged to reservation) and releases pre-body upstream errors (`tests/e2e_ledger.rs`, requires `TEST_DATABASE_URL` + `TEST_REDIS_URL`).
- Primary 5xx/transport failures fall back to a secondary provider before body commit; non-retryable 4xx responses do not fallback (`tests/fallback.rs`).
- Non-streaming cache hits return the same response without upstream call or extra budget reservation and are recorded as `cache_hit` (`tests/cache.rs`).

### Known gaps (remaining)

- Circuit breaker is simple/in-memory half-open (no distributed/shared state across instances).
- Retry policy is configurable by count but not per-provider/per-error policy.
- Rate limiting is fixed-window RPM only (no token-bucket, no spend-rate limit).
- Budgets are lifetime caps; monthly periods are deferred.
- Prompt token estimate is heuristic/conservative (`payload_bytes / 3 + 64`); actuals come from provider usage and can exceed reservation (overage is logged/metered).
- Price table is hardcoded.
- Cache is exact-match, non-streaming only, Redis TTL-based; no invalidation API.
- Dashboard is minimal (aggregates only; no latency histograms/charts).
- Ops endpoints are protected only by optional shared `ADMIN_TOKEN` (no RBAC/multi-user ops auth).
- Streaming usage scanner is best-effort (256KB tail, tolerant parsing); missing/unparseable usage becomes `unconfirmed`.
- No distributed reservation reaper coordination; reaper is periodic and conservative (marks stale reserved as unconfirmed).

## Phase 4 — Reliability & Cost-Safe Routing (core implemented)

**Goal:** make the gateway resilient to provider failures without weakening budget correctness.

### Implemented

1. **Provider chain**
   - Ordered provider chain via legacy envs, `FALLBACK_UPSTREAM_*`, or `PROVIDERS_JSON`.
   - Per-provider base URL/key/connect/read timeouts.
   - Selected provider recorded on ledger rows.

2. **Retries with budget safety**
   - Bounded retries on transport errors and retryable upstream statuses (408/429/5xx) before body/output commit.
   - No retry after partial stream output is sent to the client.
   - No second reservation for the same request.

3. **Fallback**
   - Eligible pre-body failures can fall back to the next provider.
   - If all providers fail before consumption, reservation is released.
   - Midstream/usage-missing failures settle as unconfirmed (no fallback after output starts).

4. **Exact-match cache (opt-in / constrained)**
   - Non-streaming only, enabled by `CACHE_ENABLED`.
   - Key includes user scope + model + canonicalized request payload.
   - Cache hits do not reserve budget or call upstream and are recorded as `cache_hit`.
   - Redis TTL via `CACHE_TTL_SECS`.

5. **Observability / ops**
   - Structured decision logs for reserve/settle/unconfirmed/release/fallback/cache-hit.
   - `/metrics` JSON snapshot endpoint.
   - Admin commands: `list-unconfirmed`, `resolve-unconfirmed`.

### Exit criteria (status)

- [x] A request can fail over from provider A to provider B and return a successful response.
- [x] A retry/fallback never double-charges or double-settles a reservation.
- [x] A midstream failure after bytes are sent never triggers a second upstream attempt.
- [x] Cache hit returns the same response without an upstream call and without reserving budget.
- [x] Tests cover primary 5xx fallback, transport fallback, non-retryable 4xx no-fallback, midstream unconfirmed, cache hit no upstream.

## Phase 5 — Product Surface & Ops Hardening (core implemented)

**Goal:** make the system easy to operate and demo.

### Implemented

- `/stats` DB-backed snapshot (tokens/spend/reserved/unconfirmed/provider mix) and `/dashboard` UI.
- Minimal `/demo` "Break it" panel wired to fake-provider failure modes.
- Simple in-memory circuit breaker/cooldown per provider (`CIRCUIT_BREAKER_*`).
- Configurable retry attempts (`RETRY_MAX_ATTEMPTS`) and optional `ADMIN_TOKEN` for stats.
- Dockerfile, Makefile, and env docs updated.

### Exit criteria (status)

- [x] A new user can run the gateway locally in minutes (docker-compose + env + admin CLI).
- [x] A demo can show a failure mode and inspect resulting ledger/metrics without a real provider (`/demo`, `/dashboard`, `/stats`, fake provider).
- [x] Dashboard shows real data from Postgres.

### Remaining polish

- Richer latency histograms/charts and auth for ops UI.
- Production deployment artifacts (image publish, monitoring, runbooks).
- Distributed circuit breaker / health scoring and configurable retry policies.

## Decision Backlog

- Retry policy: make retryable status set configurable.
- Circuit breaker: per-provider error threshold/window or simple cooldown first.
- Cache scope: per API key or per user? (current: per user).
- Streaming cache: defer until non-streaming cache is correct.
- Monthly budgets: add period key + rollover policy; keep lifetime cap as a guardrail.
- Unconfirmed reconciliation: manual admin command exists; automated heuristics later.
- Pricing source: keep hardcoded table, move to config file, or load from DB.
