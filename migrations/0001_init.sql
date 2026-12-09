-- Phase 2: users, API keys, budgets, usage ledger.

CREATE TABLE users (
    id UUID PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE api_keys (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    key_prefix TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    name TEXT,
    rpm_limit BIGINT NOT NULL DEFAULT 60 CHECK (rpm_limit > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at TIMESTAMPTZ,
    last_used_at TIMESTAMPTZ
);

CREATE INDEX api_keys_user_idx ON api_keys (user_id);

CREATE TABLE budgets (
    user_id UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    limit_micro BIGINT NOT NULL CHECK (limit_micro >= 0),
    reserved_micro BIGINT NOT NULL DEFAULT 0 CHECK (reserved_micro >= 0),
    spent_micro BIGINT NOT NULL DEFAULT 0 CHECK (spent_micro >= 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE usage_ledger (
    id UUID PRIMARY KEY,
    request_id TEXT NOT NULL,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    api_key_id UUID REFERENCES api_keys(id) ON DELETE SET NULL,
    model TEXT NOT NULL,
    provider TEXT NOT NULL,
    prompt_tokens BIGINT,
    completion_tokens BIGINT,
    reserved_micro BIGINT NOT NULL,
    actual_micro BIGINT,
    status TEXT NOT NULL CHECK (status IN ('reserved', 'settled', 'unconfirmed', 'released')),
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    settled_at TIMESTAMPTZ
);

CREATE INDEX usage_ledger_user_created_idx ON usage_ledger (user_id, created_at DESC);
CREATE INDEX usage_ledger_status_idx ON usage_ledger (status);
