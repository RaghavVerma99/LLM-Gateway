# LLM Gateway

A descriptive design document for an **LLM Gateway** — an API gateway that sits between applications and model providers, handling keys, limits, failures, caching and cost.

---

## Table of Contents

1. [Project Overview](#1-project-overview)
2. [Problem & Goal](#2-problem--goal)
3. [Features Delivered](#3-features-delivered)
4. [What Makes It Different](#4-what-makes-it-different)
5. [Tech Stack](#5-tech-stack)
6. [Architecture & Key Decisions](#6-architecture--key-decisions)
7. [Build Order](#7-build-order)
8. [When Will It Be Considered Done](#8-when-will-it-be-considered-done)

---

## 1. Project Overview

An LLM Gateway sits between your apps and model providers.

Apps call **one API**, and the gateway handles keys, limits, failures and cost.

```
app ──▶ GATEWAY: auth → rate limit → budget → cache → route ──▶ provider A
                                                          └──▶ provider B (fallback)
```

**One API in, one API out.** Every application gets a single controlled entry
point instead of managing provider SDKs, keys, retry logic and spend tracking itself.

---

## 2. Problem & Goal

### Problem
- Apps must embed provider SDKs directly.
- Every app needs its own keys, rate limits and retry/fallback logic.
- Nobody knows how much a request costs until after the fact.
- Failures mid-stream are handled inconsistently.

### Goal
Build a gateway that apps call with one API, and which guarantees:

- **Auth** → per-user API keys
- **Limits** → rate limits
- **Budget** → hard spend caps
- **Cache** → exact-match response cache
- **Route** → provider fallback on failure

---

## 3. Features Delivered

### 3.1 Core Features

| # | Feature | Status |
|---|---|---|
| 1 | OpenAI-compatible chat API with streaming (SSE) | ✅ Planned |
| 2 | Per-user API keys, rate limits and budgets | ✅ Planned |
| 3 | Two providers with timeouts, retries and fallback | ✅ Planned |
| 4 | Exact-match response cache, per-user scoped | ✅ Planned |
| 5 | Token, cost and latency dashboard | ✅ Planned |

### 3.2 Resilience Features (Differentiators)

| # | Feature | Description |
|---|---|---|
| 6 | **Reserve → settle budgets** | Reserve money before each call, settle actual cost afterwards. Parallel requests cannot overspend. |
| 7 | **Unconfirmed cost handling** | Mark cost as *"unconfirmed"* when the provider doesn't report it (client disconnect, provider timeout, crash, double retry). |

---

## 4. What Makes It Different

> This space is crowded. Established gateways exist, and public Rust projects
> (llm-relay, rust-llm-gateway, AISIX) already describe failover, budgets and caching.
> **A feature list alone won't make yours special.**

### Differentiation Strategy

Make it **the gateway that proves its bill stays right when things fail.**

- Reserve money before each call, then settle the actual cost afterwards.
- Handle messy cases: client disconnects mid-stream, provider timeouts, server crashes, retries that run twice → mark cost *"unconfirmed"*.
- Add a live **"break it" panel**: a visitor kills a provider or fires 500 requests and watches fallback + budget ledger react.
- Publish tests showing the budget limit holds under each failure.

### Why This Is the Edge

- Budgets aren't new — the edge is **visible proof**, which also gives much to discuss in interviews.
- Public demo uses a **fake provider**, so visitors cost you nothing.

---

## 5. Tech Stack

### 5.1 Gateway (Rust)

| Layer | Tool |
|---|---|
| Async runtime | tokio |
| HTTP server | axum |
| HTTP client | reqwest |
| Streaming | tokio-stream / futures |
| Database | sqlx + Postgres |
| Cache | Redis |
| Observability | tracing + tracing-subscriber |
| API types | serde / serde_json |

### 5.2 Dashboard

React + Vite + TypeScript

### 5.3 Infrastructure & Tooling

- Docker + docker-compose (gateway, Postgres, Redis)
- `cargo test` + integration tests with fake provider

### 5.4 Why Rust

| Advantage | In practice |
|---|---|
| No garbage collector | Steadier latency with many open streams |
| Ownership and types | No data races in safe code, though logic races remain possible |
| Small single binary | Easier, cheaper deployment |
| Async with tokio | Many slow connections without a thread each |

> Speed isn't a strong pitch by itself. Model replies often take seconds, so users
> won't notice a few milliseconds saved.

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
- **Decision:** **Redis** (cache + rate-limit counters).

### D5 — Auth / API shape
- **Decision:** OpenAI-compatible surface (`/v1/chat/completions`), auth via `Authorization: Bearer <user-key>` (or `x-api-key`).

### D6 — Budget strategy: reserve → settle
- **Decision:** Reserve before call, settle after; mark unconfirmed on missing provider report.

### D7 — Fallback strategy
- **Decision:** Ordered provider chain (A → B) with per-provider timeout + retry + fallback; future circuit breaker.

### D8 — Dashboard & Deployment
- **Decision:** React dashboard; Docker + docker-compose.

---

## 7. Build Order

| Phase | Scope | Exit Criteria | Status |
|---|---|---|---|
| 1 | Proxy one provider with streaming | End-to-end chat completions + SSE pass-through works | **Implemented (baseline)** |
| 2 | Keys, limits and the budget ledger | Auth, rate limits, budgets functional | Next |
| 3 | Fake provider and failure tests | Deterministic failure injection + budget tests pass | Pending |
| 4 | Fallback and caching | Provider fallback + per-user exact-match cache work | Pending |
| 5 | Dashboard, break-it panel and deployment | Observability UI, break-it demo, Docker deploy | Pending |

### How to run (Phase 1)

```bash
# 1. Configure
cp .env.example .env
# set UPSTREAM_API_KEY in .env

# 2. Run (loads .env into the shell)
set -a; source .env; set +a
cargo run

# 3. Test (non-streaming)
curl http://localhost:8080/v1/chat/completions \
  -H "Content-Type: application/json" \
  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"Hello"}],"stream":false}'

# 4. Test (streaming)
curl http://localhost:8080/v1/chat/completions \
  -H "Content-Type: application/json" \
  -N \
  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"Hello"}],"stream":true}'
```

### Phase 1 notes / known limitations

- **Single upstream only.** Provider is configured via `UPSTREAM_BASE_URL` + `UPSTREAM_API_KEY` (no per-user keys yet).
- **Transparent proxy.** The request JSON is forwarded as-is; upstream response (including errors) is passed through with its status/content-type.
- **Streaming passthrough.** SSE bytes are streamed through; client disconnect drops the upstream stream. Cost/usage on disconnect is not tracked yet (Phase 2/3).
- **Timeouts.** Upstream connect timeout is 10s; total request timeout defaults to 120s (`UPSTREAM_TIMEOUT_SECS`).
- **Base URL normalization.** `UPSTREAM_BASE_URL` accepts `.../`, `.../v1`, or `.../v1/chat/completions` and normalizes to the provider root.
- **No auth/rate limits/budgets yet.** Planned for Phase 2.
- **No fallback/caching yet.** Planned for Phase 4.
- **Key naming (future ref):** `UPSTREAM_API_KEY` is the *provider* key used by the gateway. Phase 2 will introduce gateway-issued *client* API keys; keep these concepts separate.

---

## 8. When Will It Be Considered Done?

### MVP — Done when:
- [x] Gateway proxies one provider with streaming end-to-end (Phase 1 baseline implemented).
- [ ] Per-user API keys, rate limits, budgets functional.
- [ ] Budget ledger holds under failure scenarios (fake provider tests pass).
- [ ] Fallback + caching working.

### Public Demo / Interview Bar — Done when:
- [ ] "Break it" panel works (kill provider, fire traffic, watch fallback + ledger).
- [ ] Cost always stays right under failures (reserve/settle + unconfirmed handling).
- [ ] Failure-mode budget tests published.
- [ ] Fake provider used so demo costs nothing.

### Shippable Product — Done when:
- [ ] Multi-provider support beyond demo pair.
- [ ] Full token / cost / latency dashboard.
- [ ] Production deployment (Docker, Postgres, Redis, monitoring).

---

## 9. Open Questions / Risks

- Rate-limit algorithm: token bucket vs sliding window?
- Circuit breaker timing for fallback chains?
- Multi-tenant cache isolation details.
- Provider-specific streaming quirks.
# LLM-Gateway
