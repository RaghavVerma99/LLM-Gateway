# Audit, Action Checklist, Pipeline & Deployment Plan

**Date:** 2026-12-26  
**Commit audited:** `38f7414` (`main`, clean working tree)  
**Scope:** source, migrations, tests, docs, Docker/Compose, CI, and operational readiness.

## Verification Status

| Check | Result |
|---|---|
| `git status` | Clean, up to date with `origin/main` |
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --all-targets -- -D warnings` | Not verified locally: build failed because `link.exe` (MSVC Build Tools) is missing on this machine |
| `cargo test` | Not verified locally (same linker blocker); DB/Redis suites also require `TEST_DATABASE_URL` / `TEST_REDIS_URL` |
| Docker build / compose | Not verified (`docker` not installed locally) |

CI (`.github/workflows/ci.yml`) is the current source of truth for compile, clippy, and tests.

---

## 1. Audit Summary

The architecture is coherent and the money-safety model is directionally strong: reserve worst-case cost before upstream work, settle/lock on missing usage, never silently free spend, and finalize via a `Drop` guard. The proxy/auth/ledger core is well covered for happy paths and several failure paths.

The main gaps are **multi-instance correctness**, **fail-open ops defaults**, **undefined overage policy**, **input bounds/timeouts**, and **production delivery** (image hardening, full compose, CI publish/scan, monitoring, runbooks).

### Findings by Severity

#### High (fix before public production or horizontal scaling)

1. **Multi-instance stale-reservation reaper can finalize another replica's active stream.**
   - `src/main.rs` reaper excludes only the local process's `active_reservations` (`src/state.rs`).
   - With 2+ replicas, replica A can reap a reservation actively streaming on replica B once it is older than `STALE_RESERVATION_MAX_AGE_SECS` (default 300s). Replica B's later settle returns `false` (`WHERE status = 'reserved'`), so the row stays `unconfirmed` at the full reserved amount even if actual usage was lower.
   - Money is not lost, but users can be overcharged and ledger data is inaccurate. The admin CLI `reap-reserved` has the same age-only behavior.
   - **Needed:** DB heartbeat/last-activity column updated during in-flight requests (or heartbeat table/lease + instance id); reaper reaps only rows with stale heartbeat. Document/disable multi-replica until fixed.

2. **Ops/admin endpoints fail open when `ADMIN_TOKEN` is unset.**
   - `require_admin` (`src/stats.rs`) returns `Ok(())` if no token is configured, exposing `/stats` and `/metrics` (usage, spend, provider/circuit state).
   - `/demo` is always public and can call the fake provider admin endpoint (CORS `Any` in `src/fake/mod.rs`), so anyone can flip failure modes on a public demo.
   - Docs correctly say `ADMIN_TOKEN` is optional, but production/demo defaults should be fail-closed or explicitly gated by an insecure-dev flag.
   - Token comparison is `==` (not constant-time); single shared token, no rotation/RBAC/audit log.
   - **Needed:** require `ADMIN_TOKEN` in auth-required mode (or add `ALLOW_INSECURE_OPS=true` for dev), constant-time compare (`subtle`), protect/disable `/demo` in production, restrict fake-provider admin CORS, add audit logging.

3. **Overage policy is undefined and reservation is heuristic.**
   - Reservation uses `payload_bytes / 3 + 64` prompt tokens plus requested max output tokens (`src/budget/pricing.rs`). Actual usage is authoritative and may exceed reservation; settlement charges full actual with no cap or user-visible signal (`src/api/chat.rs`, `src/api/stream.rs`).
   - Next request will be rejected because `spent_micro + ... <= limit_micro`, so overage is bounded to one request, but a single request can exceed the remaining cap.
   - Heuristic can under-estimate for non-English text, tool payloads, vision/image inputs, or unusual tokenizers. Also `requested_max_tokens` ignores non-integer `max_tokens` while `prepare_payload` sees `is_number()` true, causing reservation/upstream mismatch.
   - **Needed:** explicit decision + implementation (allow-and-flag with response header/metric vs pre-request buffer vs hard cap) and request validation/token caps.

4. **`gateway-admin resolve-unconfirmed --note` is discarded.**
   - The update uses `error = COALESCE(error, $3)`. Unconfirmed rows already have `error` set (`missing_usage`, `body_read_error`, etc.), so the reconciliation note is never stored.
   - **Needed:** add `reconciled_note` / audit table (operator, note, timestamp, previous/new actual), keep original unconfirmed reason.

5. **No total request/stream deadline or concurrency limits; weak input validation.**
   - Upstream client uses connect + per-read timeout only. A provider that drips bytes can hold a stream indefinitely; slow clients can hold connections. No max `n`, max `max_tokens`, max messages, or schema validation beyond `model`.
   - **Needed:** max stream duration/idle timeout, max output tokens cap, validation for numeric fields, in-flight request concurrency limit / load shedding.

6. **Half-open circuit probe can wedge for up to the probe lease on non-retryable 4xx.**
   - `allow()` sets `half_open_probe_in_flight`; only `record_success`/`record_failure` clear it. A non-retryable 400/404 response in `chat.rs` calls neither, so the breaker blocks the provider for `PROBE_LEASE` (30s).
   - **Needed:** record a neutral outcome / clear probe flag for client-side 4xx responses.

#### Medium

7. **Per-request `api_keys.last_used_at` write amplification.**
   - `authenticate()` spawns an `UPDATE` for every request (`src/auth/mod.rs`). Under load this adds a DB write per request. Throttle (e.g., only if older than N minutes) or batch.

8. **`readyz` returns 500 for dependency failures instead of 503.**
   - `AppError::Internal` maps to 500 (`src/error.rs`, `src/app.rs`). Load balancers/orchestrators expect 503 for not-ready. Also readiness does not verify migrations/schema version.

9. **Docker/CI production gaps.**
   - `Dockerfile`: runs as root, ships `fake_provider` in the same production image, no healthcheck, no `--locked`, builder image pinned to Rust 1.86 while local is 1.101, no dependency layer caching, no labels/toolchain pin, no read-only/non-root runtime.
   - `docker-compose.yml`: only Postgres + Redis (no gateway/fake provider), default credentials, DB/Redis ports exposed on host, Redis not persistent, no restart/resource limits/network isolation.
   - `.github/workflows/ci.yml`: fmt/clippy/test only. No image build/scan/publish, no `cargo audit`/`cargo deny`, no dependency cache, no coverage, no migration upgrade test, no SBOM/signing, no release or deploy workflow.

10. **Observability is JSON counters only.**
    - `/metrics` returns a JSON snapshot; no Prometheus format, no latency histograms, status/provider/model labels, retry/fallback counters (some counters exist without labels), no structured JSON logs, no trace export. Dashboard is a single polling page with raw `innerHTML` rendering.
    - `stats.rs` queries full ledger scans; no retention/partitioning/limits. `usage_ledger` grows indefinitely; add indexes/retention (e.g., partial index on `status='reserved'` + `created_at` for reaper).

11. **Cache and auth lifecycle limitations.**
    - Cache: no invalidation API, no cache headers (`X-Cache`), exact-match only, non-streaming only; cache key includes injected defaults; cache set only after settlement succeeds (good).
    - Auth: no key expiry, scopes, rotation, or auth cache; revocation is immediate (good) at cost of DB read/request. `store::connect` silently returns `None` if only one of `DATABASE_URL`/`REDIS_URL` is set, even when auth is off.

12. **Gateway CORS / demo deployment mismatch.**
    - Gateway router has no CORS layer; `/demo` fetches the fake provider at `http://127.0.0.1:9999` by default, which fails for remote visitors and is mixed-content unless fronted by HTTPS. Public demo needs a same-origin proxy path or configured HTTPS endpoint and admin protection.

#### Low / hygiene

13. `AppError::ModelNotSupported` returns 400; unknown models rejected before upstream (good). Public surface is chat-completions only; no `/v1/models`.
14. Pricing is hardcoded in `src/budget/pricing.rs`; budgets are lifetime-only (no reset/monthly periods).
15. Circuit breaker is in-memory per process; metrics are per process; `PROVIDERS_JSON` / keys live in env only (prefer secret files/managed secrets).
16. No `LICENSE` file (README says ownership/license line only), no `rust-toolchain.toml`, no `Cargo.toml` metadata or release profile tuning.
17. `Chat` accepts `x-request-id` from client without validation/size cap; logs `truncate_for_log` handles body truncation but request ID length is unbounded.
18. Tests gaps: stats/auth/readyz/402/429/client-disconnect/reaper/admin-CLI/cache-bypass/circuit half-open-on-4xx, multi-instance reaper, overage policy, migration upgrade.

---

## 2. Action Checklist

### P0 — Release blockers for production / multi-replica

- [ ] **Fix cross-instance reaper safety**
  - Add `heartbeat_at TIMESTAMPTZ` (migration 0004) to `usage_ledger`; touch it periodically while a request/stream is active (or use a lease/active-request table with instance id).
  - Reaper selects only `status='reserved' AND heartbeat_at < now() - max_age`; admin CLI uses same rule and cannot reap active rows.
  - Add failure-injection test: active stream > max_age is not reaped; crashed stream is reaped once.
  - Acceptance: two gateway instances streaming concurrently never finalize each other's rows.

- [ ] **Make ops endpoints fail closed**
  - When `AUTH_MODE=required`, require non-empty `ADMIN_TOKEN` at startup (config validation) or require explicit `ALLOW_INSECURE_OPS=true` for dev.
  - Constant-time token comparison (`subtle`), support token rotation (comma-separated/new+old), add access/audit log for admin actions.
  - Protect or disable `/demo` in production (`ENABLE_DEMO=false` default in prod); tighten fake-provider CORS and require `FAKE_ADMIN_TOKEN` in demo compose.
  - Acceptance: unauthenticated `/stats` and `/metrics` return 401; `/demo` returns 404 when disabled.

- [ ] **Define and enforce overage policy**
  - Choose: (a) allow + flag + response header/log/metric (document), (b) cap pre-request buffer, or (c) block next request until reconciled.
  - Validate `max_tokens`/`max_completion_tokens`/`n` integers and upper bounds; reject non-integer values instead of silently defaulting mismatch.
  - Improve prompt estimate (or document limits) for non-English/vision/tool payloads.
  - Add tests: actual > reserved records overage, overage over limit behavior, float/negative token fields.
  - Acceptance: documented policy matches tests and metric/header behavior.

- [ ] **Fix reconciliation note loss**
  - Add `reconciled_note TEXT`, `reconciled_by TEXT`, `reconciled_at TIMESTAMPTZ` (migration) and/or append-only `ledger_events` audit table.
  - Persist note + delta in `resolve-unconfirmed`; never overwrite original `error`.
  - Acceptance: `list-unconfirmed` / ledger shows original reason and reconciliation note/delta.

- [ ] **Harden request lifecycle**
  - Add total/max stream duration and idle timeout; cap `max_tokens`/`n`/body size; validate array/string lengths.
  - Add global concurrency limit/load shed (or document reverse-proxy requirement).
  - Clear half-open probe on non-retryable 4xx; add test.
  - Make `/readyz` return 503 on dependency failure.
  - Acceptance: stalled-stream and oversized-input tests fail cleanly; half-open probe recovers after 4xx.

### P1 — Correctness, reliability, security

- [ ] Throttle/remove per-request `last_used_at` update; keep revocation immediate; document auth fail-closed behavior.
- [ ] Add auth lifecycle: key expiry, scopes, rotation; optional short-TTL auth cache with explicit invalidation; tests for revoked/expired keys.
- [ ] Add per-provider retry policy: retryable status set, exponential backoff + jitter, `Retry-After`, retry budget; tests.
- [ ] Circuit breaker: windowed/error-rate option, neutral 4xx handling, per-provider config; document single-instance state (or move to Redis later).
- [ ] Observability: Prometheus `/metrics` (keep JSON behind admin or convert), latency histograms, status/provider/model labels, retry/fallback/overage counters; structured JSON logs with request id; add `tracing` spans.
- [ ] Cache: invalidation endpoint/CLI or version prefix, `X-Cache: HIT/MISS/BYPASS` headers, bypass tests, error-injection tests.
- [ ] Stats/dashboard: server-side time-range filters, pagination/ledger explorer, auto-refresh toggle, escape all interpolated data (no `innerHTML` with DB data), require admin auth UX, latency charts.
- [ ] DB scale: partial index for reaper (`status='reserved', created_at`), retention/partitioning plan for `usage_ledger`, index `api_keys(revoked_at)`/`usage_ledger(provider, created_at)`, query limits in stats.
- [ ] Config validation: reject partial storage config when `AUTH_MODE=off` unless intentional; validate URL schemes; reject zero/absurd timeouts; add `rust-toolchain.toml`.
- [ ] Ops: add `LICENSE`, `Cargo.toml` metadata, release profile (`lto`, `codegen-units`, `strip`), `cargo deny`/`cargo audit` policy.

### P2 — Delivery / production readiness

- [ ] **Dockerfile**: multi-stage with dependency cache (`cargo chef` or dummy main), `--locked`, non-root `USER`, healthcheck using `/healthz`, separate `Dockerfile` targets/images for gateway and fake provider/demo, read-only rootfs support, pinned base digests, OCI labels.
- [ ] **Compose**: full local stack (gateway + postgres + redis + fake provider + reverse proxy optional), healthchecks + `depends_on: condition: service_healthy`, internal network, do not expose DB/Redis publicly, secrets via `.env`/files, resource limits, named volumes, separate `docker-compose.demo.yml` (auth off, fake provider only, no real key).
- [ ] **CI**: add `cargo audit` + `cargo deny`, dependency/build cache, coverage upload, migration upgrade test (previous release schema -> current), `docker buildx` (no push on PR), Trivy/Grype scan, SBOM, image publish to GHCR on `main`/tags with `sha` + semver tags, cosign signing/provenance.
- [ ] **CD**: staging/prod environments, one-shot migration job (`gateway-admin` or migrate-only command), rolling deploy gated on `/readyz`, smoke tests against fake provider, automatic rollback on failed health/smoke, release changelog.
- [ ] **Tests**: add HTTP tests for 401/402/429/admin-auth/readyz/stats/auth-revocation, disconnect mid-stream, reaper (unit + multi-instance), admin CLI, cache bypass/invalidation, circuit half-open.
- [ ] **Docs/runbooks**: production deployment guide, secret management, backup/PITR restore drill, unconfirmed reconciliation runbook, incident/rollback checklist, SLOs/alerts, capacity notes (single-instance limitations until P0 fixed).

### P3 — Roadmap

- [ ] Monthly/rolling budgets with reset/rollover policy; budget periods table.
- [ ] DB/config-driven pricing table + tokenizer-based estimate; price versioning.
- [ ] Automated reconciliation (provider usage import, matching by request id).
- [ ] Broader OpenAI-compatible API (`/v1/models`, embeddings, responses) + CORS/header policy.
- [ ] Multi-tenancy (org/project scoping, RBAC), provider/team quotas.
- [ ] Distributed circuit breaker/metrics if multi-replica scaling requires shared state.

### Suggested order

1. P0 multi-instance reaper + ops fail-closed + overage policy + reconciliation note.
2. Request lifecycle hardening + half-open fix + readiness + tests.
3. Docker/compose production baseline + CI image/security/audit.
4. Observability (Prometheus/latency) + dashboard hardening.
5. Retry/circuit/cache/auth lifecycle improvements.
6. CD staging/prod + monitoring/runbooks, then roadmap.

---

## 3. End-to-End Pipeline Plan

### Stage 0 — Local development
1. `docker compose up -d postgres redis` (or full stack once added).
2. `cp .env.example .env`; set `AUTH_MODE=off`, `UPSTREAM_BASE_URL=http://127.0.0.1:9999`, use fake provider for no-cost demos.
3. `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, `make test-all` (with `TEST_DATABASE_URL` / `TEST_REDIS_URL`).
4. Run gateway + fake provider; exercise `/healthz`, `/readyz`, `/dashboard`, `/demo`.

### Stage 1 — Pull request CI (fast gates)
1. Checkout, Rust toolchain pinned via `rust-toolchain.toml`, cache cargo registry/target.
2. `cargo fmt --all -- --check`.
3. `cargo clippy --all-targets -- -D warnings`.
4. `cargo test --locked` with ephemeral Postgres + Redis services and `TEST_DATABASE_URL`/`TEST_REDIS_URL`.
5. `cargo audit` / `cargo deny check` (advisories, licenses, bans, sources).
6. Build release binaries and Docker image (no push); run container smoke test (`/healthz`, `/readyz`, fake-provider request).
7. Optional coverage (`cargo llvm-cov`) with threshold on `src/budget`, `src/auth`, `src/api`.

### Stage 2 — Security & supply chain
1. Trivy/Grype image and filesystem scan; fail on HIGH/CRITICAL with documented exceptions.
2. Generate SBOM (Syft); attach to image/artifact.
3. Sign image with cosign; generate SLSA provenance on main/releases.
4. Secret scanning (gitleaks) and dependency review on PRs.

### Stage 3 — Build & publish (main / tags)
1. Build multi-arch image (linux/amd64, linux/arm64) with `--locked`.
2. Tag immutable digest + `sha-<short>` + semver on tags; push to GHCR.
3. Publish gateway image and (separately or via target) demo/fake-provider image.
4. Publish binaries/checksums if self-hosted distribution is desired.

### Stage 4 — Staging deploy
1. Provision isolated Postgres + Redis (staging).
2. Run migration job once (not per replica) using the release image; verify schema version.
3. Deploy gateway replicas with staging secrets (real provider key or staging provider; no `AUTH_MODE=off` unless demo stack).
4. Smoke tests: `/healthz`, `/readyz`, authenticated chat (non-stream + stream), 402 budget reject, 429 RPM, admin auth 401/200, cache hit, fallback via fake provider, metrics endpoint.
5. Run short canary/load test (k6) for latency/error targets and reaper behavior (long stream > max age).

### Stage 5 — Production rollout
1. Expand/contract migrations: ship backward-compatible schema first, then code, then cleanup.
2. Deploy canary (1 replica/5% traffic) with health checks; observe error rate, p95/p99 latency, upstream failure/fallback, overage/unconfirmed counts, circuit state, DB/Redis health.
3. Promote rolling update; readiness gate `/readyz` (503 on dependency failure), graceful shutdown drains streams.
4. Post-deploy verification script + alert silence window; keep previous image digest for instant rollback.
5. Rollback: redeploy previous digest; migrations must remain backward compatible for at least one release.

### Stage 6 — Operate
1. Dashboards: requests/status, latency, tokens/cost, reserved vs actual, unconfirmed/reconciled, overage, cache hit rate, rate limits, upstream failures, circuit state per provider, reaper actions.
2. Alerts: readyz failing, 5xx rate, provider circuit open, unconfirmed spike, overage spike, DB/Redis unavailable, reaper reaping rows, budget rejection spike, queue/connection saturation.
3. Scheduled jobs: retention/partition maintenance, backup verification, reconciliation reports.
4. Weekly release cadence with changelog and dependency updates (Renovate/Dependabot + CI gates).

---

## 4. Deployment Plan

### Topology choices

| Environment | Topology | Notes |
|---|---|---|
| Local dev | Compose: gateway + Postgres + Redis (+ fake provider optional) | `AUTH_MODE=off` allowed; no real keys |
| Public demo | Single host Compose behind HTTPS reverse proxy: gateway + Postgres + Redis + fake provider | Must use demo env (`AUTH_MODE=off`, fake upstream only), admin/demo endpoints protected, no real provider key |
| Single-node production | One gateway replica + managed Postgres + managed Redis behind TLS LB | Reaper cross-instance issue avoided; still add backups, non-root container, secrets manager |
| HA production | 2+ gateway replicas + managed Postgres (PITR) + Redis | **Blocked on P0 heartbeat reaper fix**; circuit breaker/metrics remain per-replica unless moved to shared state; run migrations as a single job |

### Configuration & secrets
- Secrets (`UPSTREAM_API_KEY`, fallback keys, `DATABASE_URL`, `REDIS_URL`, `ADMIN_TOKEN`, `PROVIDERS_JSON`) from secret manager or mounted files—not committed `.env`.
- Production invariants: `AUTH_MODE=required`, non-empty strong `ADMIN_TOKEN`, `CACHE_ENABLED` explicit, TLS-terminated ingress, body size limits at proxy as well as gateway, non-root container, read-only root filesystem, healthcheck on `/healthz`, readiness on `/readyz`.
- `PROVIDERS_JSON` for multi-provider chains; keep provider API keys out of logs and process dumps where possible.
- Fake provider/demo deployment: separate image/compose, `FAKE_ADMIN_TOKEN` set, only fake upstream URL configured, never inject real provider keys.

### Data & migrations
- Postgres: managed/HA, automated backups + PITR, restore drill, monitoring connections/locks/slow queries. Migrations run once per release via dedicated job; app startup migration should be disabled or serialized in HA.
- Redis: rate limits and cache are ephemeral/reconstructible; use managed Redis with auth/TLS, no public exposure; document behavior on Redis loss (rate-limit windows reset, cache misses).
- Add retention policy for `usage_ledger` (e.g., archive/partition monthly) before volume grows; add heartbeat column/index for reaper fix.

### Reverse proxy / ingress
- Terminate TLS (Caddy/Traefik/ALB/nginx), forward `X-Request-Id`, enforce request body/timeouts, rate limit unauthenticated traffic, restrict `/stats`, `/metrics`, `/dashboard`, `/demo` at ingress as defense in depth.
- Do not expose Postgres/Redis ports publicly.
- Add gateway CORS policy only if browser clients need it; otherwise keep same-origin and proxy demo through gateway or configured HTTPS admin URL.

### Observability & runbooks
- Required before production: Prometheus scrape endpoint (or adapter), structured JSON logs, dashboards, alerts listed above, `gateway-admin` runbook for `list-unconfirmed`/`resolve-unconfirmed`/`reap-reserved`, restore/rollback runbooks, on-call escalation.
- Track backup restore and failover drills; document single-instance limitations until P0 multi-instance items are complete.

### Release/rollback strategy
- Immutable image digests; deploy by digest, not `latest`.
- Expand/contract DB migrations; keep N-1 compatibility.
- Canary -> smoke checks -> promote; rollback is previous digest redeploy (and schema-compatible).
- Post-release verification: health/readiness, one real/fake chat request per stream mode, admin auth check, metrics present, no spike in unconfirmed/overage.

---

## 5. Evidence Index

- Reaper scope/race: `src/main.rs`, `src/state.rs`, `src/budget/ledger.rs`, `src/bin/gateway-admin.rs`
- Admin auth/demo exposure: `src/stats.rs`, `src/metrics.rs`, `src/app.rs`, `src/demo.rs`, `src/fake/mod.rs`
- Budget/overage/settlement: `src/budget/pricing.rs`, `src/budget/ledger.rs`, `src/budget/mod.rs`, `src/api/chat.rs`, `src/api/stream.rs`
- Reconciliation CLI: `src/bin/gateway-admin.rs`
- Request limits/timeouts: `src/config.rs`, `src/provider/mod.rs`, `src/provider/openai.rs`, `src/app.rs`
- Circuit breaker: `src/circuit.rs`, `src/api/chat.rs`
- Auth/limits/cache: `src/auth/mod.rs`, `src/auth/keys.rs`, `src/limits/mod.rs`, `src/cache/mod.rs`
- Schema: `migrations/0001_init.sql`, `migrations/0002_cache.sql`, `migrations/0003_reconciliation.sql`
- Delivery: `Dockerfile`, `docker-compose.yml`, `.github/workflows/ci.yml`, `Makefile`, `.env.example`
- Tests: `tests/e2e_proxy.rs`, `tests/e2e_ledger.rs`, `tests/ledger_pg.rs`, `tests/fallback.rs`, `tests/cache.rs`, `tests/fake_provider.rs`
