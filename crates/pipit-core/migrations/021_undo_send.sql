ALTER TABLE outbox ADD COLUMN hold_until INTEGER;
ALTER TABLE outbox ADD COLUMN batch_id TEXT;
ALTER TABLE outbox ADD COLUMN batch_draft_json TEXT;

CREATE INDEX outbox_holding_due ON outbox(state, hold_until) WHERE state = 'holding';
CREATE INDEX outbox_batch ON outbox(batch_id) WHERE batch_id IS NOT NULL;
