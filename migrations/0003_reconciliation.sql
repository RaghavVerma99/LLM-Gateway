-- Allow manual reconciliation of unconfirmed ledger rows.

ALTER TABLE usage_ledger DROP CONSTRAINT IF EXISTS usage_ledger_status_check;
ALTER TABLE usage_ledger
    ADD CONSTRAINT usage_ledger_status_check
    CHECK (status IN ('reserved', 'settled', 'unconfirmed', 'released', 'cache_hit', 'reconciled'));
