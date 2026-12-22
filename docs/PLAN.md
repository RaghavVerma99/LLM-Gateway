# Plan & Status

## Vision

LLM Gateway is a small, self-hosted gateway that is **boringly correct about money**.

The core promise: reserve before upstream work, settle actual usage when known, and never silently free spend when streams fail, providers error, or clients disconnect.

## Current Status (audited)

- **Audit date:** 2026-12-22
- **Audited commit:** `cd4185c` (local working branch)
- **Verification:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` pass. DB/Redis suites (`ledger_pg`, `e2e_ledger`, `cache`) require `TEST_DATABASE_URL`/`TEST_REDIS_URL`.

| Phase | Status | Notes |
|---|---|---|
| 1. Proxy MVP | Complete | OpenAI-compatible chat completions, SSE passthrough, timeouts, request IDs, usage injection/default max tokens |
| 2. Control plane | Complete | Users/API keys (hashed), auth middleware, Redis RPM limits, Postgres schema, admin CLI, config validation |
| 3. Budget correctness | Complete (core) | Reserve/settle/unconfirmed/release, drop-guard finalization, stale-reservation reaper, fake provider failure modes |
| 4. Reliability & routing | Core implemented | Provider chain, bounded pre-body retry/fallback, cache, metrics, circuit breaker (in-memory) |
| 5. Product/ops surface | Core implemented | `/stats` + `/dashboard`, `/demo`, Dockerfile, Makefile, CI, admin ops commands |

## What Is Proven

- Streaming and non-streaming proxy behavior (`tests/e2e_proxy.rs`).
- Auth+DB ledger correctness for reserve/settle/unconfirmed/release (`tests/ledger_pg.rs`, `tests/e2e_ledger.rs`).
- Pre-body fallback on 5xx/transport errors; no fallback on non-retryable 4xx (`tests/fallback.rs`).
- Client 4xx responses do not open provider circuit; stale half-open probes are reclaimable (`tests/fallback.rs`, `src/circuit.rs` tests).
- Cache hit serves same response with no upstream call and no budget reservation (`tests/cache.rs`).
- Fake provider `ok/error/midstream` modes for safe demos (`tests/fake_provider.rs`).

## Recent Hardening (2026-12-22)

- Correlate ledger `request_id` with HTTP `x-request-id`.
- Do not count 4xx client/request errors as provider circuit failures.
- Reclaim stale half-open circuit probes (cancelled-request safety).
- Skip active in-process reservations during stale-row reaping.
- Record explicit reasons for unconfirmed transitions (`missing_usage`, `body_read_error`, `dropped_guard`, `reaped_stale_reservation`).
- Avoid injecting `max_tokens` when `max_completion_tokens` is supplied.

## Remaining Gaps

### P0/P1 (next)

- Overage policy: actual settled cost may exceed reservation (metered/logged only).
- Reaper is process-local; admin CLI `reap-reserved` is age-based/manual (no cross-instance heartbeat/coordination).
- Retry policy is global (not per-provider/per-error), no Retry-After/jitter policy.
- Circuit breaker is in-memory/consecutive-failure only (no distributed/shared state).
- Admin/ops auth is a single optional shared token; no RBAC/audit log.
- Test gaps: stats/auth/readyz/402/429/disconnect/reaper/admin-CLI paths.

### P2 (product/ops)

- Public demo deployment (gateway + fake provider + Postgres/Redis).
- Dashboard charts/latency/histograms, filters, ledger explorer, safer rendering/auth UX.
- Production artifacts: non-root image + healthcheck, full compose stack, image publish CI, monitoring/runbooks.
- Cache invalidation API/headers; Prometheus/latency metrics.

### P3 (roadmap)

- Monthly/rolling budgets and rollover policy.
- Configurable pricing source and tokenizer-based estimation.
- Automated unconfirmed reconciliation.
- Broader OpenAI-compatible surface (`/v1/models`, embeddings, etc.).
- CORS/header policy and multi-tenancy.

## Decision Backlog

- Overage semantics: allow-and-flag vs cap vs pre-request buffer.
- Retry policy: per-provider/per-class, retryable status set, backoff + Retry-After.
- Circuit breaker: consecutive vs windowed/error-rate; distributed state model.
- Cache scope/invalidation: per-user vs per-key; manual/TTL/versioned invalidation.
- Budget periods/pricing source: monthly model + lifetime guardrail; config/DB pricing.
- Reconciliation: manual only vs automated provider-usage import.
