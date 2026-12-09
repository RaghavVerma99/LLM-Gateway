# LLM Gateway

**An API gateway between applications and model providers** — one API in, one API out, with keys, limits, failures, caching and cost handled by the gateway.

**Implementation status:** Phases 1–2 implemented (provider proxy + auth / rate limits / budget ledger); Phase 3 implemented (fake provider & failure injection).

---

## Table of Contents

1. [Project Overview](#1-project-overview)
2. [Problem & Goals](#2-problem--goals)
3. [Features](#3-features)
4. [What Makes It Different](#4-what-makes-it-different)
5. [Tech Stack](#5-tech-stack)
6. [Architecture & Key Decisions](#6-architecture--key-decisions)
7. [Build Order & Operations](#7-build-order--operations)
8. [Completion Criteria](#8-completion-criteria)
9. [Open Questions & Risks](#9-open-questions--risks)
10. [Repository Layout](#10-repository-layout)

---

## 1. Project Overview

An LLM Gateway sits between applications and model providers.

Applications call **one API**, and the gateway handles API keys, rate limits, budgets, caching and failures.

```
app ──▶ GATEWAY: auth → rate limit → budget → cache → route ──▶ provider A
                                                          └──▶ provider B (fallback)
```

**One API in, one API out.** Every application gets a single controlled entry point instead of managing provider SDKs, keys, retry logic and spend tracking itself.

### Goals

- **Auth** → per-user API keys
- **Limits** → rate limits
- **Budget** → hard spend caps
- **Cache** → exact-match response cache
- **Route** → provider fallback on failure

---

## 2. Problem & Goals

### Problem

- Applications must embed provider SDKs directly.
- Every application needs its own keys, rate limits and retry/fallback logic.
- Nobody knows how much a request costs until after the fact.
- Failures mid-stream are handled inconsistently.

### Goals

Build a gateway that applications call through a single API, which guarantees:

- Controlled API-key authentication.
- Rate limiting.
- Hard budget caps.
- Provider failover.
- Failure-safe spend accounting.

---

## 3. Features

### 3.1 Implemented

| # | Feature | Status |
|---|---|---|
| 1 | OpenAI-compatible chat completions with streaming (SSE) | ✅ Implemented |
| 2 | Per-user API keys, rate limits and budgets | ✅ Implemented |
| 3 | Reserve → settle budgets | ✅ Implemented |
| 4 | Unconfirmed cost handling | ✅ Implemented |
| 5 | Liveness/readiness endpoints | ✅ Implemented |

### 3.2 Planned

| # | Feature | Target phase |
|---|---|---|
| 3 | Two providers with timeouts, retries and fallback | Phase 4 |
| 4 | Exact-match response cache, per-user scoped | Phase 4 |
| 5 | Token, cost and latency dashboard | Phase 5 |

### 3.3 Differentiator: cost accuracy under failure

The edge of this project is being **the gateway that proves its bill stays right when things fail**:

- Reserve money before each call, then settle the actual cost afterwards — parallel requests cannot overspend.
- Handle messy cases: client disconnects mid-stream, provider timeouts, server crashes, retries that run twice → mark cost *"unconfirmed"*.
- Publish tests showing the budget limit holds under each failure.
- Use a fake provider for the public demo so visitors cost nothing.

---

## 4. What Makes It Different

> This space is crowded. Established gateways exist, and public Rust projects (llm-relay, rust-llm-gateway, AISIX) already describe failover, budgets and caching.
> **A feature list alone will not make yours special.**

### Differentiation Strategy

Make it **the gateway that proves its bill stays right when things fail**.

- Reserve money before each call, then settle the actual cost afterwards.
- Handle messy cases: client disconnects mid-stream, provider timeouts, server crashes, retries that run twice → mark cost *"unconfirmed"*.
- Add a live **"break it" panel**: a visitor kills a provider or fires 500 requests and watches fallback + budget ledger react.
- Publish tests showing the budget limit holds under each failure.

### Why This Is the Edge

- Budgets aren't new — the edge is **visible proof**, which also gives much to discuss in interviews.
- The public demo uses a **fake provider**, so visitors cost you nothing.

---

## 5. Tech Stack

### 5.1 Gateway (Rust)

| Layer | Tool |
|---|---|
| Async runtime | tokio |
| HTTP server | axum |
| HTTP client | reqwest (connect + per-read timeout) |
| Streaming | futures (SSE usage scanner) |
| Database | sqlx + Postgres (migrations in `migrations/`) |
| Cache / rate limit | Redis |
| Observability | tracing + tracing-subscriber + tower-http `TraceLayer` |
| API types | serde / serde_json |
| IDs / crypto | uuid, sha2, rand |

### 5.2 Dashboard

React + Vite + TypeScript

### 5.3 Infrastructure & Tooling

- Docker + docker-compose (PostgreSQL, Redis)
- `cargo test` + integration tests with a fake upstream

### 5.4 Why Rust

| Advantage | In practice |
|---|---|
| No garbage collector | Steadier latency with many open streams |
| Ownership and types | No data races in safe code, though logic races remain possible |
| Small single binary | Easier, cheaper deployment |
| Async with tokio | Many slow connections without a thread each |

> Speed isn't a strong pitch by itself. Model replies often take seconds, so users won't notice a few milliseconds saved.

---

## 6. Architecture & Key Decisions

### D1 — Language: Rust

- **Context:** Latency, safety, single-binary deployment.
- **Options considered:** Go, Node.js, Rust.
- **Decision:** **Rust**.
- **Rationale:** Steadier latency under concurrent streaming, no GC pauses, cheap deployment.

### D2 — Web framework: axum

- **Decision:** **axum** (tokio-native, tower ecosystem, good SSE story).

### D3 — Database: Postgres via sqlx

- **Decision:** **Postgres + sqlx** with migrations.

### D4 — Cache: Redis

- **Decision:** **Redis** (rate-limit counters; cache planned for Phase 4).

### D5 — Auth / API shape

- **Decision:** OpenAI-compatible surface (`/v1/chat/completions`), auth via `Authorization: Bearer <user-key>` (or `x-api-key`).

### D6 — Budget strategy: reserve → settle

- **Decision:** Reserve before call, settle after; mark unconfirmed on missing provider report.

### D7 — Fallback strategy

- **Decision:** Ordered provider chain (A → B) with per-provider timeout + retry + fallback; future circuit breaker.

### D8 — Dashboard & Deployment

- **Decision:** React dashboard; Docker + docker-compose.

### D9 — Money unit: micro-USD (i64)

- **Context:** Per-token costs are far below one cent (e.g. gpt-4o-mini input is ~$0.15 per 1M tokens).
- **Decision:** Store all money as **integer micro-USD** (`1 USD = 1,000,000 µ$`), and prices as **µ$ per 1M tokens**.
- **Rationale:** Exact integer arithmetic, no float drift, cheap to index and aggregate.

### D10 — Rate limit: fixed window per key (RPM)

- **Decision:** Fixed-window counter in Redis per `api_key_id` (`INCR` + `EXPIRE` in one Lua script).
- **Rationale:** Atomic, one round-trip, easy to reason about.

### D11 — Client key storage

- **Decision:** Client keys look like `sk-gw-<40 alphanumeric chars>`. Store only the **SHA-256 hash** plus a display prefix.

### D12 — Health endpoints

- **Decision:** Public `/healthz` (liveness) and `/readyz` (checks Postgres + Redis). Neither requires an API key.

### D13 — Budget window

- **Decision:** Phase 2 budgets are **hard lifetime caps**; monthly reset/periods deferred to Phase 5.

---

## 7. Build Order & Operations

### Phase status

| Phase | Scope | Status |
|---|---|---|
| 1 | Proxy one provider with streaming | ✅ Implemented |
| 2 | Keys, limits and the budget ledger | ✅ Implemented |
| 3 | Fake provider and failure tests | ✅ Implemented |
| 4 | Fallback and caching | Pending |
| 5 | Dashboard, break-it panel and deployment | Pending |

### How to run (Phase 2)

```bash
# 1. Start Postgres + Redis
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

**Phase 1 mode (no auth, no DB):** set `AUTH_MODE=off` with only `UPSTREAM_API_KEY`, then run `cargo run`. For local demos/tests only — never expose publicly.

**Phase 3 fake provider flow:**

```bash
# Terminal 1 — fake provider (failure injection)
FAKE_PORT=9999 cargo run --bin fake_provider

# Terminal 2 — gateway pointed at the fake provider
set -a; source .env; set +a
UPSTREAM_BASE_URL=http://127.0.0.1:9999 LISTEN_ADDR=127.0.0.1:18090 cargo run

# Control failures
curl -X POST http://127.0.0.1:9999/__admin/failure -H 'content-type: application/json' -d '{"mode":"error"}'
curl -X POST http://127.0.0.1:9999/__admin/reset -H 'content-type: application/json' -d '{"mode":"ok"}'
```

### Fake provider & failure injection (Phase 3)

A built-in fake provider (`src/fake/`, binary `fake_provider`) provides an
OpenAI-compatible `/v1/chat/completions` plus admin control:

- `GET /healthz`
- `POST /v1/chat/completions` — streaming (SSE) or non-streaming responses, with usage.
- `POST /__admin/failure` — set failure mode: `{"mode":"ok"}`, `{"mode":"error"}`, or `{"mode":"midstream"}`.
- `POST /__admin/reset` — reset to `ok`.

Modes:

| Mode | Behaviour |
|---|---|
| `ok` | Normal SSE/JSON responses with final usage chunk. |
| `error` | Respond with HTTP 500 before the response body is produced. |
| `midstream` | Emit a partial SSE chunk, then end the stream without usage (unconfirmed-cost scenario). |

### Budget lifecycle (the differentiator)

1. **Reserve** — atomic `UPDATE budgets ... WHERE reserved + spent + estimate <= limit` reserves worst-case cost (prompt tokens + `max_tokens`). Concurrent requests serialize on the budget row, so they cannot overspend.
2. **Settle** — after the call, actual `usage` from the provider replaces the reservation and moves into `spent_micro`.
3. **Unconfirmed** — if usage never arrives (client disconnect mid-stream, timeout, crash, retry), the reservation is charged and the ledger row is marked `unconfirmed`. Money is never silently freed.
4. **Release** — if the upstream errors before consuming the request, the reservation is returned and the row is marked `released`.

Prices: `micro-USD per 1M tokens` in `src/budget/pricing.rs`; unknown models are rejected before any reservation.

### HTTP responses

| Status | Meaning |
|---|---|
| 401 | Missing/invalid gateway API key |
| 402 | Insufficient remaining budget (`budget_exceeded`) |
| 429 | Per-minute rate limit exceeded (with `Retry-After`) |
| 400 | Invalid request or unpriced/unknown model |
| 502 | Upstream provider unreachable/errored |

### Testing

```bash
cargo test
# Postgres-backed ledger tests (skipped without TEST_DATABASE_URL):
TEST_DATABASE_URL=postgres://gateway:gateway@localhost:5432/gateway \
  cargo test --test ledger_pg
# Fake provider failure injection tests (Phase 3):
cargo test --test fake_provider
```

- `tests/e2e_proxy.rs` — gateway vs fake upstream: SSE passthrough, `include_usage` injection, unknown-model rejection.
- `tests/ledger_pg.rs` — Postgres ledger: parallel reservations cannot overspend; settle/unconfirmed/release behave correctly.
- `tests/fake_provider.rs` — fake provider to gateway: `ok` stream passthrough, `error` upstream failure propagation, `midstream` stream termination without usage.

### Phase 2 notes / known limitations

- Single upstream only; provider selection/fallback is Phase 4.
- Rate limits are RPM only (fixed window); token-per-minute limits deferred; spend is bounded by the budget ledger.
- Budgets are lifetime caps (monthly periods deferred).
- Prompt tokens are estimated from payload bytes; settlement uses provider-reported usage.
- Price table is hardcoded; add models there or reject the request.
- Streamed settlement runs when the stream ends; dropped streams mark the row `unconfirmed`.
- `AUTH_MODE=off` is insecure and intended for local demo/tests.
- No caching, no fallback, no dashboard yet — Phases 4–5.

---

## Phase 3 notes / fake provider

- Fake provider serves `fake-model` with deterministic failure modes (`ok` / `error` / `midstream`).
- Failure modes are driven through the fake provider's admin endpoints; the gateway relays upstream status/body.
- Mid-stream failure exercises the no-usage → unconfirmed path; `error` before response exercises release/502 handling.
- The `ok` mode is used for the public demo so visitors cost nothing.
- The fake provider runs with `FAKE_PORT` (default `9999`) and is wired into the gateway via `UPSTREAM_BASE_URL`.

## 8. Completion Criteria

### MVP — done when

- [x] Gateway proxies one provider with streaming end-to-end (Phase 1).
- [x] Per-user API keys, rate limits, budgets functional (Phase 2).
- [x] Budget ledger holds under failure scenarios (fake provider failure tests pass; Postgres ledger tests). — Phase 3.

### Public demo / interview bar — done when

- [ ] "Break it" panel works.
- [ ] Cost always stays right under failures (reserve/settle + unconfirmed handling).
- [ ] Failure-mode budget tests published.
- [ ] Fake provider used so demo costs nothing.

### Shippable product — done when

- [ ] Multi-provider support beyond demo pair.
- [ ] Full token / cost / latency dashboard.
- [ ] Production deployment (Docker, Postgres, Redis, monitoring).

---

## 9. Open Questions & Risks

- Token-bucket vs sliding-window rate limits?
- Circuit breaker timing for fallback chains?
- Monthly budget periods.
- Multi-tenant cache isolation.
- Provider-specific streaming quirks.

---

## 10. Repository Layout

```
.
├── migrations/               # SQL migrations (PostgreSQL)
├── src/
│   ├── api/                   # Chat completions endpoint + SSE stream
│   ├── auth/                  # API key authentication
│   ├── budget/                # Pricing, ledger, settlement guard
│   ├── limits/                # Redis rate limits
│   ├── provider/              # OpenAI-compatible upstream client
│   ├── fake/                  # Fake provider with failure injection
│   ├── bin/gateway-admin.rs  # Admin CLI
│   ├── config.rs, error.rs, lib.rs, main.rs, app.rs, state.rs, store/
├── tests/                     # E2E proxy + Postgres ledger tests
├── docker-compose.yml         # PostgreSQL + Redis
├── Cargo.toml / .env.example / .gitignore
└── README.md
```

---

**License / ownership:** Raghav — LLM Gateway project.
