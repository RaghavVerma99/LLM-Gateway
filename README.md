# LLM Gateway

**One API in, one API out.** A Rust gateway that sits between applications and model providers and handles API keys, rate limits, budgets, failures and (soon) caching — so every application talks to a single controlled entry point.

**Status:** Phases 1–3 implemented · Phases 4–5 planned.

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
| 2 | Per-user API keys | ✅ Implemented |
| 3 | Redis rate limits (per-key RPM) | ✅ Implemented |
| 4 | Reserve → settle budget ledger with failure-safe accounting | ✅ Implemented |
| 5 | Public liveness (`/healthz`) and readiness (`/readyz`) endpoints | ✅ Implemented |
| 6 | Fake provider with `ok` / `error` / `midstream` failure injection | ✅ Implemented |
| 7 | Two providers with timeouts, retries and fallback | Planned — Phase 4 |
| 8 | Exact-match, per-user scoped response cache | Planned — Phase 4 |
| 9 | Token, cost and latency dashboard | Planned — Phase 5 |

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
| Dashboard (Phase 5) | React + Vite + TypeScript |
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
| D7 | **Ordered provider chain** (A → B) | Per-provider timeout, retry and fallback; circuit breaker later. |
| D8 | **React dashboard**; Docker deployment | Phase 5 scope. |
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
| `FAKE_PORT` | Fake provider port | `9999` |

---

## 7. Budget Lifecycle

The ledger is the core of the project:

1. **Reserve** — an atomic `UPDATE budgets ... WHERE reserved + spent + estimate <= limit` holds the worst-case cost (prompt tokens + `max_tokens`). Concurrent requests serialize on the budget row, so they cannot overspend.
2. **Settle** — after the call, provider-reported `usage` replaces the reservation and moves into `spent_micro`.
3. **Unconfirmed** — if usage never arrives (client disconnect mid-stream, timeout, crash, retry), the reservation is charged and the row is marked `unconfirmed`. Money is never silently freed.
4. **Release** — if the upstream fails before consuming the request, the reservation is returned and the row is marked `released`.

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
| `502` | Upstream provider unreachable or errored |

---

## 10. Testing

```bash
cargo test

# Postgres-backed ledger tests (skipped without TEST_DATABASE_URL)
TEST_DATABASE_URL=postgres://gateway:gateway@localhost:5432/gateway \
  cargo test --test ledger_pg

# Fake provider failure-injection tests
cargo test --test fake_provider
```

| Suite | Covers |
|---|---|
| `tests/e2e_proxy.rs` | SSE passthrough, `include_usage` injection, unknown-model rejection. |
| `tests/ledger_pg.rs` | Parallel reservations cannot overspend; settle / unconfirmed / release correctness. |
| `tests/fake_provider.rs` | `ok` stream passthrough, `error` failure propagation, `midstream` termination without usage. |

---

## 11. Known Limitations

- Single upstream; provider selection and fallback arrive in Phase 4.
- Rate limits are RPM only (fixed window); spend is bounded by the budget ledger.
- Budgets are lifetime caps; monthly periods are deferred.
- Prompt tokens are estimated from payload bytes; settlement uses provider-reported usage.
- The price table is hardcoded — add models there or the request is rejected.
- Streamed settlement runs when the stream ends; dropped streams mark the row `unconfirmed`.
- `AUTH_MODE=off` is insecure and intended for local demos and tests.
- No caching, fallback or dashboard yet — Phases 4–5.

---

## 12. Completion Criteria

**MVP**

- [x] Gateway proxies one provider with streaming end-to-end (Phase 1).
- [x] Per-user API keys, rate limits and budgets functional (Phase 2).
- [x] Budget ledger holds under failure scenarios (Phase 3).

**Public demo / interview bar**

- [ ] "Break it" panel works.
- [ ] Cost stays correct under every failure mode.
- [ ] Failure-mode budget tests published.
- [ ] Fake provider keeps demo costs at zero.

**Shippable product**

- [ ] Multi-provider support beyond the demo pair.
- [ ] Full token / cost / latency dashboard.
- [ ] Production deployment (Docker, PostgreSQL, Redis, monitoring).

### Roadmap notes

Open questions tracked for later phases: sliding-window vs token-bucket rate limits, circuit-breaker timing for fallback chains, monthly budget periods, multi-tenant cache isolation, and provider-specific streaming quirks.

---

## 13. Repository Layout

```
.
├── migrations/               # SQL migrations (PostgreSQL)
├── src/
│   ├── api/                  # Chat completions endpoint + SSE stream
│   ├── auth/                 # API key authentication
│   ├── budget/               # Pricing, ledger, settlement guard
│   ├── limits/               # Redis rate limits
│   ├── provider/             # OpenAI-compatible upstream client
│   ├── fake/                 # Fake provider with failure injection
│   ├── bin/                  # gateway-admin CLI, fake_provider binary
│   ├── config.rs             # Environment configuration
│   ├── error.rs              # Error types and HTTP mapping
│   ├── lib.rs, main.rs       # Library surface and entry point
│   ├── app.rs                # Router and layer assembly
│   ├── state.rs              # Shared application state
│   └── store/                # Database access
├── tests/                    # E2E proxy, ledger and fake provider tests
├── docker-compose.yml        # PostgreSQL + Redis
├── Cargo.toml / .env.example / .gitignore
└── README.md
```

---

**License / ownership:** Raghav — LLM Gateway project.
