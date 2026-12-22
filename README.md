# LLM Gateway

**One API in, one API out.** A Rust gateway that sits between applications and model providers and handles API keys, rate limits, budgets, failures and caching — so every application talks to a single controlled entry point.

**Status:** Phases 1–5 core implemented (Phase 4/5 hardening pass 2026-12-12) · ops/product polish ongoing. See [`docs/PLAN.md`](docs/PLAN.md) for the audited status, vision, and remaining scope.

---

## Contents

1. [Overview](#1-overview)
2. [Features](#2-features)
3. [What Makes It Different](#3-what-makes-it-different)
4. [Tech Stack](#4-tech-stack)
5. [Architecture & Decisions](#5-architecture--decisions)
6. [Running the Gateway](#6-running-the-gateway)
7. [Budget Lifecycle](#7-budget-lifecycle)
8. [Failure Injection](#8-failure-injection)
9. [HTTP Responses](#9-http-responses)
10. [Testing](#10-testing)
11. [Known Limitations](#11-known-limitations)
12. [Completion Criteria](#12-completion-criteria)
13. [Repository Layout](#13-repository-layout)

---

## 1. Overview

Applications call **one OpenAI-compatible API**. The gateway handles the rest:

```
app ──▶ GATEWAY: auth → rate limit → budget → cache → route ──▶ provider A
                                                          └──▶ provider B (fallback)
```

Without a gateway, every application re-implements provider SDKs, keys, retries, fallback and spend tracking. With one, those concerns live in a single place and apply consistently.

---

## 2. Features

| # | Feature | Status |
|---|---|---|
| 1 | OpenAI-compatible chat completions with streaming (SSE) | ✅ Implemented |
| 2 | Per-user API keys (SHA-256 hashed, revocable) | ✅ Implemented |
| 3 | Redis rate limits (per-key fixed-window RPM) | ✅ Implemented |
| 4 | Reserve → settle budget ledger with failure-safe accounting | ✅ Implemented |
| 5 | Public liveness (`/healthz`) and readiness (`/readyz`) endpoints | ✅ Implemented |
| 6 | Fake provider with `ok` / `error` / `midstream` failure injection | ✅ Implemented |
| 7 | Provider chain with bounded retries and fallback (pre-body only) | ✅ Implemented (Phase 4 core) |
| 8 | Exact-match, user-scoped non-streaming response cache (Redis TTL) | ✅ Implemented (Phase 4 core) |
| 9 | Basic metrics endpoint + decision logs | ✅ Implemented (Phase 4 core) |
| 10 | Dashboard (`/dashboard`) + stats API (`/stats`) from DB | ✅ Implemented (Phase 5 core) |
| 11 | Minimal "Break it" demo page (`/demo`) | ✅ Implemented (Phase 5 core) |
| 12 | Simple circuit breaker / cooldown per provider | ✅ Implemented (Phase 5 core) |

---

## 3. What Makes It Different

Provider gateways are a crowded space, and failover, budgets and caching are table stakes. The edge here is **being the gateway that proves its bill stays right when things fail**:

- Reserve money before each call and settle the actual cost afterwards, so parallel requests cannot overspend.
- Handle the messy cases — client disconnects mid-stream, provider timeouts, crashes, retries that run twice — by marking cost **unconfirmed** instead of silently losing it.
- Prove it with tests that hold the budget limit under each failure mode.
- Demo it against a fake provider, so experimentation costs nothing.

---

## 4. Tech Stack

| Layer | Tool |
|---|---|
| Async runtime | tokio |
| HTTP server | axum |
| HTTP client | reqwest (connect + per-read timeout) |
| Streaming | futures (SSE usage scanner) |
| Database | sqlx + PostgreSQL (migrations in `migrations/`) |
| Cache / rate limit | Redis |
| Observability | tracing, tracing-subscriber, tower-http `TraceLayer` |
| API types | serde / serde_json |
| IDs / crypto | uuid, sha2, rand |
| Dashboard (Phase 5) | Minimal HTML/JS served by the gateway |
| Local infrastructure | Docker + docker-compose (PostgreSQL, Redis) |

**Why Rust:** no garbage collector means steadier latency with many open streams, ownership and types prevent data races in safe code, and the result is a small single binary that is cheap to deploy. Raw speed is not the pitch — model replies take seconds anyway.

---

## 5. Architecture & Decisions

| ID | Decision | Rationale |
|---|---|---|
| D1 | **Rust** as the language | Steady latency under concurrent streaming, no GC pauses, single-binary deployment. |
| D2 | **axum** as the web framework | tokio-native, tower ecosystem, strong SSE support. |
| D3 | **PostgreSQL via sqlx** for persistence | Relational integrity for budgets and ledger rows; migrations checked in. |
| D4 | **Redis** for rate limiting and cache | Atomic counters with a single round-trip; cache arrives in Phase 4. |
| D5 | **OpenAI-compatible API surface** | Clients point existing SDKs at the gateway; auth via `Authorization: Bearer` or `x-api-key`. |
| D6 | **Reserve → settle** budget strategy | Worst-case cost is held before the call and reconciled with actual usage, with an `unconfirmed` state when usage never arrives. |
| D7 | **Ordered provider chain** (A → B) | Per-provider timeout/retry/fallback; no retry after partial output; simple in-memory circuit breaker cooldown. |
| D8 | **Minimal dashboard/demo**; Docker deployment | Phase 5 core implemented. |
| D9 | **Money as integer micro-USD** (`i64`) | Per-token costs are far below a cent; integers avoid float drift. Prices are µ$/1M tokens. |
| D10 | **Fixed-window per-key RPM** in Redis | `INCR` + `EXPIRE` in one Lua script: atomic, one round-trip, easy to reason about. |
| D11 | **Hashed client keys** | Keys look like `sk-gw-<40 alphanumeric>`; only the SHA-256 hash plus a display prefix are stored. |
| D12 | **Public health endpoints** | `/healthz` (liveness) and `/readyz` (checks PostgreSQL and Redis), neither requiring a key. |
| D13 | **Lifetime budget caps** | Monthly periods deferred to a later phase. |

---

## 6. Running the Gateway

### Prerequisites

Rust toolchain and Docker (for PostgreSQL and Redis).

```bash
# 1. Start PostgreSQL + Redis
docker compose up -d

# 2. Configure
cp .env.example .env        # set UPSTREAM_API_KEY
set -a; source .env; set +a

# 3. Create a user, set a budget, issue an API key
#    (money is micro-USD: 5_000_000 = $5.00)
cargo run --bin gateway-admin -- create-user --email demo@example.com
cargo run --bin gateway-admin -- set-budget --user-id <USER_UUID> --micro 5000000
cargo run --bin gateway-admin -- create-key  --user-id <USER_UUID> --name demo
#    copy the printed api_key (sk-gw-...); it is shown only once

# 4. Run the gateway (migrations run automatically on startup)
cargo run

# 5. Call it with the gateway-issued key
curl http://localhost:8080/v1/chat/completions \
  -H "Authorization: Bearer sk-gw-..." \
  -H "Content-Type: application/json" \
  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"Hello"}],"stream":true}'
```

**Phase 1 mode (no auth, no database):** set `AUTH_MODE=off` with only `UPSTREAM_API_KEY` and run `cargo run`. Local demos and tests only — never expose publicly.

### Configuration

| Variable | Purpose | Default |
|---|---|---|
| `UPSTREAM_API_KEY` | Provider key sent upstream | required |
| `UPSTREAM_BASE_URL` | OpenAI-compatible provider base URL | `https://api.openai.com` |
| `AUTH_MODE` | `required` or `off` | `required` |
| `DATABASE_URL` | PostgreSQL connection string | required when auth is on |
| `REDIS_URL` | Redis connection string | required when auth is on |
| `LISTEN_ADDR` | Bind address | `0.0.0.0:8080` |
| `UPSTREAM_CONNECT_TIMEOUT_SECS` | Upstream connect timeout | `10` |
| `UPSTREAM_READ_TIMEOUT_SECS` | Upstream per-read timeout | `60` |
| `MAX_BODY_BYTES` | Maximum request body size | `10485760` (10 MiB) |
| `DEFAULT_MAX_TOKENS` | Fallback `max_tokens` when omitted | `1024` |
| `CACHE_ENABLED` | Enable non-streaming response cache (`true`/`false`) | `false` |
| `CACHE_TTL_SECS` | Cache TTL in seconds | `300` |
| `UPSTREAM_NAME` | Primary provider name recorded in ledger | `primary` |
| `FALLBACK_UPSTREAM_BASE_URL` | Optional fallback provider base URL | unset |
| `FALLBACK_UPSTREAM_API_KEY` | Fallback provider API key (required if fallback URL set) | unset |
| `PROVIDERS_JSON` | JSON provider chain (overrides legacy upstream env vars) | unset |
| `RETRY_MAX_ATTEMPTS` | Max attempts per provider for safe pre-body failures | `2` |
| `CIRCUIT_BREAKER_FAILURE_THRESHOLD` | Consecutive failures before opening circuit (`0` disables) | `3` |
| `CIRCUIT_BREAKER_COOLDOWN_SECS` | Circuit open duration in seconds | `15` |
| `ADMIN_TOKEN` | Token protecting `/stats` and `/metrics` (also accepted as bearer) | unset (open in local/dev) |
| `STALE_RESERVATION_REAPER_INTERVAL_SECS` | Interval for stale reserved-row reaper | `60` |
| `STALE_RESERVATION_MAX_AGE_SECS` | Minimum age before a reserved row is reaped as unconfirmed | `300` |
| `FAKE_PORT` | Fake provider port | `9999` |
| `FAKE_ADMIN_TOKEN` | Token protecting fake provider `/__admin/*` endpoints | unset |

---

## 7. Budget Lifecycle

The ledger is the core of the project:

1. **Reserve** — an atomic `UPDATE budgets ... WHERE reserved + spent + estimate <= limit` holds the worst-case cost (prompt tokens + `max_tokens`). Concurrent requests serialize on the budget row, so they cannot overspend.
2. **Settle** — after the call, provider-reported `usage` replaces the reservation and moves into `spent_micro`.
3. **Unconfirmed** — if usage never arrives (client disconnect mid-stream, timeout, upstream body read failure, or missing usage), the reservation is charged and the row is marked `unconfirmed`. Money is never silently freed.
4. **Release** — if the upstream fails before consuming the request (no successful response body committed), the reservation is returned and the row is marked `released`.
5. **Reap stale reserved** — if the process crashes mid-request, startup/admin reaper can mark stale `reserved` rows as `unconfirmed` (charged) so budget is not permanently locked.

Prices live in `src/budget/pricing.rs` as **micro-USD per 1M tokens**. Unknown models are rejected before any reservation is made.

---

## 8. Failure Injection

A built-in fake provider (`src/fake/`, binary `fake_provider`) exposes an OpenAI-compatible endpoint plus admin controls so failure paths can be exercised without touching a real provider.

```bash
# Terminal 1 — fake provider
FAKE_PORT=9999 cargo run --bin fake_provider

# Terminal 2 — gateway pointed at the fake provider
set -a; source .env; set +a
UPSTREAM_BASE_URL=http://127.0.0.1:9999 LISTEN_ADDR=127.0.0.1:18090 cargo run

# Control failure modes
curl -X POST http://127.0.0.1:9999/__admin/failure -H 'content-type: application/json' -d '{"mode":"error"}'
curl -X POST http://127.0.0.1:9999/__admin/reset   -H 'content-type: application/json' -d '{"mode":"ok"}'
```

| Endpoint | Purpose |
|---|---|
| `GET /healthz` | Fake provider liveness. |
| `POST /v1/chat/completions` | Streaming (SSE) or JSON response with usage. |
| `POST /__admin/failure` | Set mode: `{"mode":"ok" \| "error" \| "midstream"}`. |
| `POST /__admin/reset` | Reset to `ok`. |

| Mode | Behaviour |
|---|---|
| `ok` | Normal streaming/JSON responses with a final usage chunk. Used for the public demo so visitors cost nothing. |
| `error` | Returns HTTP 500 before producing a body — exercises release and `502` handling. |
| `midstream` | Emits a partial SSE chunk, then ends the stream without usage — exercises the unconfirmed-cost path. |

---

## 9. HTTP Responses

| Status | Meaning |
|---|---|
| `401` | Missing or invalid gateway API key |
| `402` | Insufficient remaining budget (`budget_exceeded`) |
| `429` | Per-minute rate limit exceeded (includes `Retry-After`) |
| `400` | Invalid request or unpriced/unknown model |
| `502` | Upstream provider unreachable (no usable response) |

---

## 10. Testing

```bash
cargo test

# Postgres-backed ledger tests (skipped without TEST_DATABASE_URL)
TEST_DATABASE_URL=postgres://gateway:gateway@localhost:5432/gateway \
  cargo test --test ledger_pg

# Auth+DB end-to-end ledger tests (skipped without TEST_DATABASE_URL/TEST_REDIS_URL)
TEST_DATABASE_URL=postgres://gateway:gateway@localhost:5432/gateway \
TEST_REDIS_URL=redis://127.0.0.1:6379/ \
  cargo test --test e2e_ledger

# Provider fallback tests
cargo test --test fallback

# Fake provider failure-injection tests
cargo test --test fake_provider

# Cache tests (skipped without TEST_DATABASE_URL/TEST_REDIS_URL)
TEST_DATABASE_URL=postgres://gateway:gateway@localhost:5432/gateway \
TEST_REDIS_URL=redis://127.0.0.1:6379/ \
  cargo test --test cache
```

| Suite | Covers |
|---|---|
| `tests/e2e_proxy.rs` | SSE passthrough, `include_usage` injection, unknown-model rejection, metrics endpoint. |
| `tests/ledger_pg.rs` | Parallel reservations cannot overspend; settle / unconfirmed / release correctness. |
| `tests/e2e_ledger.rs` | Auth+DB HTTP path: midstream missing usage -> unconfirmed, read timeout -> unconfirmed, upstream error before body -> released, successful stream -> settled. |
| `tests/fallback.rs` | 5xx fallback, transport-error fallback, non-retryable 4xx does not fallback. |
| `tests/cache.rs` | Cache hit returns same response without upstream call or extra budget reservation. |
| `tests/fake_provider.rs` | `ok` stream passthrough, `error` failure propagation, `midstream` termination without usage. |

---

## 11. Known Limitations

- Provider fallback/retry is implemented for safe pre-body failures (transport errors / retryable 5xx/408/429). Final upstream 4xx/5xx responses may be passed through with their original status; circuit breaker is a simple in-memory half-open cooldown (no distributed state).
- Cache is non-streaming only, exact-match, user-scoped, Redis TTL-based; no invalidation API.
- Rate limits are fixed-window RPM per key only; spend is bounded by the budget ledger.
- Budgets are lifetime caps; monthly periods are deferred. Actual settled cost can exceed the reserved estimate (charged as actual, overage is logged/metered).
- Prompt tokens are estimated from payload bytes (`bytes/3 + 64`, conservative floor); settlement uses provider-reported usage.
- The price table is hardcoded in `src/budget/pricing.rs` — unknown models are rejected before reservation.
- Streamed settlement runs when the stream ends; dropped/missing-usage streams mark the row `unconfirmed` (cost is charged, not silently freed). Process crashes can leave rows `reserved` until the stale-reservation reaper/admin command reconciles them.
- `AUTH_MODE=off` disables auth/rate-limit/budget enforcement and is intended for local demos and tests only.
- `/stats` and `/metrics` require `ADMIN_TOKEN` when it is configured (when unset, they are open for local/dev use). `/dashboard` and `/demo` are public pages.
- Dashboard is minimal (DB aggregates + metrics endpoint), not a full observability stack.

---

## 12. Completion Criteria

**MVP (complete)**

- [x] Gateway proxies one provider with streaming end-to-end (Phase 1).
- [x] Per-user API keys, rate limits and budgets functional (Phase 2).
- [x] Budget ledger holds under core failure scenarios (Phase 3): parallel reserve, settle, unconfirmed, release.

**Phase 4 core (implemented)**

- [x] Provider chain config (primary + fallback / JSON providers).
- [x] Bounded retry + fallback for safe pre-body failures.
- [x] No retry/fallback after output commit; midstream failures settle as unconfirmed.
- [x] Exact-match non-streaming cache (user+model+payload scoped, Redis TTL, no budget reservation on hit).
- [x] Cache hits recorded as `cache_hit` ledger rows.
- [x] Basic decision logs and `/metrics` snapshot endpoint.
- [x] Admin commands to list/resolve unconfirmed rows.

**Phase 5 core (implemented)**

- [x] `/stats` DB-backed snapshot (tokens/spend/reserved/unconfirmed/provider mix) and `/dashboard` UI.
- [x] Minimal `/demo` "Break it" page wired to fake-provider failure modes.
- [x] Simple in-memory circuit breaker/cooldown per provider.
- [x] Configurable retry attempts and admin-token protection for stats.
- [x] Dockerfile + Makefile + env docs.

**Public demo / interview bar (remaining)**

- [x] Fake provider supports `ok` / `error` / `midstream` failure injection.
- [x] Failure-mode tests exist in repo (`tests/ledger_pg.rs`, `tests/fake_provider.rs`, `tests/e2e_proxy.rs`, `tests/e2e_ledger.rs`, `tests/fallback.rs`, `tests/cache.rs`).
- [x] End-to-end auth+DB test proves ledger state for midstream missing-usage, read-timeout, and pre-body upstream error.
- [x] "Break it" panel / demo UI exists (`/demo`).
- [ ] Public demo deployment (gateway + fake provider + Postgres/Redis) with zero real-provider cost.

**Remaining polish**

- [ ] Richer dashboard charts/latency histograms.
- [ ] Stronger admin auth / RBAC for ops endpoints.
- [ ] Production deployment artifacts (image publish, monitoring, runbooks).
- [ ] Distributed circuit breaker / health scoring.

---

## 13. Repository Layout

```
.
├── docs/
│   └── PLAN.md               # Audited status, vision, and next-phase plan
├── migrations/               # SQL migrations (PostgreSQL)
├── src/
│   ├── api/                  # Chat completions endpoint + SSE stream
│   ├── auth/                 # API key authentication
│   ├── budget/               # Pricing, ledger, settlement guard
│   ├── cache/                # Redis exact-match response cache
│   ├── limits/               # Redis rate limits
│   ├── metrics.rs            # In-memory counters + /metrics handler
│   ├── provider/             # OpenAI-compatible upstream client
│   ├── fake/                 # Fake provider with failure injection
│   ├── bin/                  # gateway-admin CLI, fake_provider binary
│   ├── config.rs             # Environment configuration
│   ├── error.rs              # Error types and HTTP mapping
│   ├── lib.rs, main.rs       # Library surface and entry point
│   ├── app.rs                # Router and layer assembly
│   ├── state.rs              # Shared application state
│   └── store/                # Database access
├── tests/                    # Proxy, DB ledger, auth+DB E2E, fallback, cache, fake provider tests
├── docker-compose.yml        # PostgreSQL + Redis
├── Cargo.toml / .env.example / .gitignore
└── README.md
```

---

**License / ownership:** Raghav — LLM Gateway project.
