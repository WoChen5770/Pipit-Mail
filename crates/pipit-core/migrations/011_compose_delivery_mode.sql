ALTER TABLE drafts ADD COLUMN send_separately INTEGER NOT NULL DEFAULT 0
    CHECK (send_separately IN (0, 1));

CREATE TABLE separate_draft_submissions (
    draft_id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE
);
