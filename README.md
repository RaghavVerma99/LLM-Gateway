# LLM Gateway

A Rust gateway that sits between your app and LLM providers. It exposes one OpenAI-compatible API and handles auth, rate limits, budget reservation/settlement, retries/fallback, and exact-match caching.

**Status:** Phase 1–3 complete, Phase 4–5 core implemented (hardening in progress). See [`docs/AUDIT_AND_PLAN_2026-12-26.md`](docs/AUDIT_AND_PLAN_2026-12-26.md) for the latest audit, action checklist, and deployment plan.

## What it does

- **OpenAI-compatible proxy** — `POST /v1/chat/completions` (streaming + non-streaming), with gateway-injected `stream_options.include_usage` and default max-token bound.
- **Budget safety** — reserves worst-case cost before upstream work, settles actual provider usage, marks missing-usage/disconnect/timeout as `unconfirmed` (charged, never silently freed), releases pre-body failures.
- **Control plane** — per-user API keys (`sk-gw-...`, SHA-256 hashed), per-key RPM limits (Redis fixed window), lifetime budget caps (Postgres).
- **Reliability** — ordered provider chain, bounded pre-body retries/fallback, in-memory circuit breaker/cooldown, stale-reservation reaper (skips active in-process streams).
- **Ops surface** — `/healthz`, `/readyz`, `/metrics`, `/stats`, `/dashboard`, `/demo` (fake-provider failure panel), `gateway-admin` CLI.

## Quick start

```bash
# 1) Start dependencies
docker compose up -d

# 2) Configure
cp .env.example .env
# set UPSTREAM_API_KEY (and DB/Redis URLs if using auth mode)
set -a; source .env; set +a

# 3) Create a user/key/budget (auth mode)
cargo run --bin gateway-admin -- create-user --email demo@example.com
cargo run --bin gateway-admin -- set-budget --user-id <USER_UUID> --micro 5000000   # $5.00
cargo run --bin gateway-admin -- create-key  --user-id <USER_UUID> --name demo

# 4) Run
cargo run

# 5) Call
curl http://localhost:8080/v1/chat/completions \
  -H "Authorization: Bearer <sk-gw-...>" \
  -H "Content-Type: application/json" \
  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"Hello"}]}'
```

Local proxy-only mode (no DB/Redis/auth/budgets): set `AUTH_MODE=off` and provide `UPSTREAM_API_KEY`.

## Core behavior

### Request path

`auth -> rate limit -> cache lookup (non-streaming) -> budget reserve -> provider attempt/retry/fallback -> stream/pass response -> settle/release/unconfirmed`

- Cache hits are user+model+payload scoped, non-streaming only, and recorded as `cache_hit` (no reserve/upstream call).
- Pre-body 5xx/408/429/transport failures may retry/fallback. Client 4xx responses are passed through and do not open the circuit breaker.
- After response bytes are committed, the gateway does not retry/fallback; stream/read/usage failures settle as `unconfirmed`.

### Budget lifecycle

| State | Meaning |
|---|---|
| `reserved` | Worst-case cost held before upstream call |
| `settled` | Actual provider usage charged, reservation released |
| `released` | Upstream failed before consuming request; reservation returned |
| `unconfirmed` | Usage unknown (missing usage/disconnect/timeout/drop/crash reaper); reserved amount charged |
| `cache_hit` | Served from cache; no budget movement |
| `reconciled` | Manual admin resolution of an unconfirmed row |

Notes:
- Money is integer micro-USD (`1_000_000 = $1.00`).
- Prompt reserve estimate is conservative (`payload_bytes/3 + 64` tokens) plus requested max output tokens.
- Actual settled cost can exceed the estimate (provider usage is authoritative); overage is metered/logged.

## Configuration

| Variable | Default | Purpose |
|---|---:|---|
| `UPSTREAM_API_KEY` | required | Primary provider API key |
| `UPSTREAM_BASE_URL` | `https://api.openai.com` | Primary provider base URL (normalized) |
| `UPSTREAM_NAME` | `primary` | Primary provider name in ledger/metrics |
| `FALLBACK_UPSTREAM_*` | unset | Optional single fallback provider (`BASE_URL`, `API_KEY`, `NAME`, timeout overrides) |
| `PROVIDERS_JSON` | unset | JSON provider chain (overrides legacy provider env vars) |
| `AUTH_MODE` | `required` | `required` or `off` (local/dev only) |
| `DATABASE_URL` / `REDIS_URL` | required in auth mode | Postgres ledger/auth store, Redis limits/cache |
| `LISTEN_ADDR` | `0.0.0.0:8080` | Bind address |
| `MAX_BODY_BYTES` | `10485760` | Max request body size |
| `DEFAULT_MAX_TOKENS` | `1024` | Used when client omits max tokens |
| `UPSTREAM_CONNECT_TIMEOUT_SECS` / `UPSTREAM_READ_TIMEOUT_SECS` | `10` / `60` | Provider connect/read timeouts (read is per-chunk for SSE) |
| `RETRY_MAX_ATTEMPTS` | `2` | Max attempts per provider for safe pre-body failures |
| `CIRCUIT_BREAKER_FAILURE_THRESHOLD` / `CIRCUIT_BREAKER_COOLDOWN_SECS` | `3` / `15` | In-memory breaker (`0` disables) |
| `CACHE_ENABLED` / `CACHE_TTL_SECS` | `false` / `300` | Non-streaming exact-match cache |
| `STALE_RESERVATION_REAPER_INTERVAL_SECS` / `STALE_RESERVATION_MAX_AGE_SECS` | `60` / `300` | Reaps stale `reserved` rows as `unconfirmed` (skips active in-process requests) |
| `MAX_TOKENS_CAP` / `MAX_N` / `MAX_MESSAGES` | `8192` / `10` / `256` | Request-shape safety caps |
| `ADMIN_TOKEN` | required in auth mode | Protects `/stats` and `/metrics` (`x-admin-token` or bearer); required unless `ALLOW_INSECURE_ADMIN=true` |
| `ALLOW_INSECURE_ADMIN` | `false` | Local-dev escape hatch only; do not use in production |
| `DEMO_ENABLED` | auth-mode dependent | Enables `/demo` UI (defaults off in auth mode, on in `AUTH_MODE=off`) |
| `FAKE_PORT` / `FAKE_HOST` / `FAKE_ADMIN_TOKEN` | `9999` / `0.0.0.0` / unset | Fake provider bind/admin settings |

See [`.env.example`](.env.example) for the full template.

## Operations

```bash
# checks
curl http://localhost:8080/healthz
curl http://localhost:8080/readyz

# admin
cargo run --bin gateway-admin -- list-unconfirmed --limit 50
cargo run --bin gateway-admin -- resolve-unconfirmed <LEDGER_ID> --note "provider confirmed no charge"
cargo run --bin gateway-admin -- list-reserved --limit 50
cargo run --bin gateway-admin -- reap-reserved --older-than-secs 300
```

Useful endpoints: `/dashboard` (stats UI), `/metrics` (JSON counters + circuit state), `/demo` (fake-provider failure controls).

## Fake provider demo

```bash
FAKE_PORT=9999 cargo run --bin fake_provider
# point gateway upstream at http://127.0.0.1:9999 and open /demo
```

Failure modes: `ok`, `error` (pre-body failure), `midstream` (stream ends without usage).

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test          # DB/Redis suites skip without TEST_DATABASE_URL / TEST_REDIS_URL
make test-all       # runs full suite with local test DB/Redis env vars
```

## Known limitations

- OpenAI-compatible surface is chat-completions focused (`/v1/chat/completions`).
- Budget caps are lifetime (no monthly periods); pricing table is hardcoded; prompt estimate is heuristic.
- Actual spend can exceed reserved estimate; overage is logged/metered but not blocked after settlement.
- Retry/circuit policy is global and in-memory (no distributed breaker state).
- Cache is exact-match, non-streaming, Redis TTL only (no invalidation API).
- Ops auth is a single optional shared admin token; dashboard/demo pages are public.
- Reaper safety for active streams is process-local; admin CLI reaping is age-based.

## Layout

```text
src/            gateway, API, auth, budget, cache, limits, provider, fake provider, admin CLI
tests/          e2e proxy/ledger, fallback, cache, fake provider, ledger invariants
migrations/     Postgres schema
docs/           plan and audit checklists
```

License/ownership: Raghav — LLM Gateway project.
