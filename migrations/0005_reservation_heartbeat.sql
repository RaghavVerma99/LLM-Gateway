-- Cross-instance reaper safety: active requests refresh heartbeat so other replicas do not reap them.
ALTER TABLE usage_ledger
    ADD COLUMN IF NOT EXISTS last_heartbeat_at TIMESTAMPTZ NOT NULL DEFAULT now();

CREATE INDEX IF NOT EXISTS usage_ledger_reserved_heartbeat_idx
    ON usage_ledger (status, last_heartbeat_at)
    WHERE status = 'reserved';
