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
| Phase 4 — Reliability & routing | Multi-provider routing, retries, fallback, cache | Planned (next) | — |
| Phase 5 — Product surface | Metrics/dashboard, deployment polish, demo UX | Planned | — |

### What is proven now

- Streaming and non-streaming proxy works end-to-end (`tests/e2e_proxy.rs`).
- Gateway injects `stream_options.include_usage` and defaults `max_tokens` (`src/provider/mod.rs`, tests).
- Unknown/unpriced models are rejected before upstream calls (`src/budget/pricing.rs`, e2e test).
- Parallel reservations cannot overspend the same budget row (`tests/ledger_pg.rs`).
- Settled, unconfirmed, and released ledger transitions are correct at the DB layer (`tests/ledger_pg.rs`).
- Fake provider can simulate `ok`, `error`, and `midstream` and the gateway handles them (`tests/fake_provider.rs`).
- Auth+DB HTTP path marks midstream missing-usage and read-timeout streams as `unconfirmed` (charged to reservation) and releases pre-body upstream errors (`tests/e2e_ledger.rs`, requires `TEST_DATABASE_URL` + `TEST_REDIS_URL`).

### Known gaps (honest)

- Only one upstream provider is configured; no retries/fallback/circuit breaking.
- Rate limiting is fixed-window RPM only (no token-bucket, no spend-rate limit).
- Budget caps are lifetime only (no monthly periods/reset).
- Prompt token estimate is heuristic (`payload_bytes / 4 + 16`); actuals come from provider usage.
- Price table is hardcoded.
- No response cache.
- No dashboard/metrics UI. The "Break it" panel mentioned in earlier notes is not built.
- No production deployment artifacts beyond docker-compose for Postgres/Redis.
- Unconfirmed reconciliation workflow is manual/undefined (rows are marked, but there is no operator tooling yet).

## Next Phase: Phase 4 — Reliability & Cost-Safe Routing

**Goal:** make the gateway resilient to provider failures without weakening budget correctness.

### Scope

1. **Provider chain**
   - Support an ordered list of OpenAI-compatible providers (primary + fallback).
   - Per-provider connect/read timeout and base URL/key config.
   - Record which provider handled a request in the ledger (`provider` column already exists).

2. **Retries with budget safety**
   - Retry only safe, bounded cases (e.g. connect failure / 5xx before any response body is consumed).
   - Never retry after partial stream output has been sent to the client.
   - Never create a second reservation for the same request; retries reuse the existing reservation.
   - Make retry/idempotency behavior explicit in tests.

3. **Fallback**
   - On eligible primary failure before body/stream commit, try the next provider.
   - If all providers fail before consumption, release the reservation.
   - If a provider fails after partial output, settle/unconfirm based on usage availability — no fallback after output starts.

4. **Exact-match cache (opt-in / constrained)**
   - Cache only deterministic, non-streaming responses (or explicitly defined streaming policy; default non-streaming first).
   - Key must include user/key scope + model + normalized request payload.
   - Cache hits must not create upstream spend and must be recorded as `cache_hit` (schema addition required).
   - Define TTL and invalidation rules; keep Redis as the store.

5. **Observability for decisions**
   - Structured logs for reserve/settle/unconfirmed/release/retry/fallback/cache-hit.
   - Expose basic counters (requests, failures, unconfirmed, cache hits) via logs or a minimal metrics endpoint.

### Exit criteria

- A request can fail over from provider A to provider B and return a successful response.
- A retry/fallback never double-charges or double-settles a reservation.
- A midstream failure after bytes are sent never triggers a second upstream attempt.
- Cache hit returns the same response without an upstream call and without reserving budget.
- Tests cover: primary 500 before body -> fallback success; primary connect timeout -> retry/fallback; midstream failure -> no retry, unconfirmed; cache hit -> no upstream call.

## Phase 5 — Product Surface

**Goal:** make the system easy to operate and demo.

### Scope

- Minimal dashboard (tokens, spend, reserved, unconfirmed, requests, latency, provider mix).
- "Break it" demo panel wired to fake-provider failure modes.
- Deployment docs/artifacts (Docker image, env reference, health checks, migrations).
- Optional monthly budget windows and reconciliation workflow for `unconfirmed` rows.

### Exit criteria

- A new user can run the gateway locally in minutes.
- A demo can show a failure mode and the resulting ledger state without touching a real provider.
- Dashboard shows real data from Postgres/Redis.

## Decision Backlog

- Retry policy: which HTTP/status/transport errors are retryable?
- Circuit breaker: per-provider error threshold/window or simple cooldown first?
- Cache scope: per API key or per user? (default recommendation: per user, opt-in).
- Streaming cache: defer until non-streaming cache is correct.
- Monthly budgets: add period key + rollover policy; keep lifetime cap as a guardrail.
- Unconfirmed reconciliation: manual admin command first, automated heuristics later.
- Pricing source: keep hardcoded table, move to config file, or load from DB.
