-- Preserve operator reconciliation notes without overwriting original unconfirmed reason.
ALTER TABLE usage_ledger
    ADD COLUMN IF NOT EXISTS reconciled_note TEXT;

ALTER TABLE usage_ledger
    ADD COLUMN IF NOT EXISTS reconciled_at TIMESTAMPTZ;
