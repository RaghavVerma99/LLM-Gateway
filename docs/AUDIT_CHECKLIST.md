# Audit Checklist

**Audit date:** 2026-12-22  
**Audited commit:** `cd4185c` (local)  
**Checks:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` pass (DB/Redis suites require `TEST_DATABASE_URL`/`TEST_REDIS_URL`).

## Phase Status

| Phase | State | Summary |
|---|---|---|
| 1. Proxy MVP | `[x]` | Chat completions proxy, streaming SSE, request IDs, timeout/body limits, usage/max-token normalization |
| 2. Control plane | `[x]` | Users/keys (hashed), auth middleware, Redis RPM, Postgres schema/migrations, admin CLI |
| 3. Budget correctness | `[x]` core | Atomic reserve/settle/release/unconfirmed, drop guard, stale reaper, fake-provider failure paths |
| 4. Reliability & routing | `[~]` | Provider chain + pre-body retry/fallback + cache + metrics; policy/observability hardening remains |
| 5. Product/ops | `[~]` | Stats/dashboard/demo/health/CI/Dockerfile present; deployment/auth/UI polish remains |

## Fixed In Current Pass

- [x] 4xx client errors do not open circuit breaker.
- [x] Half-open probe lease reclaim prevents wedged breaker.
- [x] Stale reaper excludes active in-process reservations.
- [x] `max_completion_tokens` no longer conflicts with injected `max_tokens`.
- [x] Ledger request ID correlates with HTTP `x-request-id`.
- [x] Unconfirmed transitions record explicit reasons.
- [x] README/.env/plan drift corrected.

## Remaining Checklist

### Correctness / safety
- [ ] Define/enforce overage policy (actual > reserved).
- [ ] Cross-instance reaper coordination (heartbeat/lease) and safer admin reap semantics.
- [ ] Constant-time admin token compare + stronger ops auth/RBAC.
- [ ] Key expiry/scopes/rotation and auth-cache strategy.

### Reliability / scale
- [ ] Per-provider retry/backoff/Retry-After policy.
- [ ] Circuit breaker windows and distributed/shared state.
- [ ] Cache invalidation API + cache response headers.
- [ ] Prometheus/latency metrics and richer decision telemetry.

### Product / ops
- [ ] Public demo deployment (zero real-provider cost).
- [ ] Dashboard charts/latency/filters/ledger explorer + safer rendering.
- [ ] Non-root Docker image, healthcheck, full compose stack, image publish CI.
- [ ] Monitoring/alerts/runbooks/backups.

### Roadmap
- [ ] Monthly/rolling budgets.
- [ ] Configurable pricing/token estimation.
- [ ] Automated reconciliation.
- [ ] Broader OpenAI-compatible API surface.
- [ ] Multi-tenancy.

## Evidence (quick)

- Proxy/stream: `tests/e2e_proxy.rs`
- Budget invariants: `tests/ledger_pg.rs`, `tests/e2e_ledger.rs`
- Fallback/circuit: `tests/fallback.rs`, `src/circuit.rs` tests
- Cache: `tests/cache.rs`
- Failure injection: `tests/fake_provider.rs`
- Ops surface: `src/stats.rs`, `src/demo.rs`, `src/metrics.rs`, `.github/workflows/ci.yml`
