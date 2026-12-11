-- Phase 4: allow cache-hit ledger rows.

ALTER TABLE usage_ledger DROP CONSTRAINT IF EXISTS usage_ledger_status_check;
ALTER TABLE usage_ledger
    ADD CONSTRAINT usage_ledger_status_check
    CHECK (status IN ('reserved', 'settled', 'unconfirmed', 'released', 'cache_hit'));

CREATE INDEX IF NOT EXISTS usage_ledger_cache_hit_idx
    ON usage_ledger (user_id, created_at DESC)
    WHERE status = 'cache_hit';
