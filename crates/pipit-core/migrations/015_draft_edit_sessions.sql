CREATE TABLE draft_edit_sessions (
    session_id TEXT PRIMARY KEY,
    draft_id TEXT NOT NULL UNIQUE,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    origin TEXT NOT NULL,
    original_json TEXT,
    original_revision INTEGER NOT NULL DEFAULT 0,
    original_conflict_kind TEXT,
    original_conflict_message_id TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);

-- Keep asset rows (and therefore blob references) alive through every autosave.
-- No asset foreign key: upgraded drafts may already contain a missing attachment.
CREATE TABLE draft_edit_assets (
    session_id TEXT NOT NULL REFERENCES draft_edit_sessions(session_id) ON DELETE CASCADE,
    asset_id TEXT NOT NULL,
    PRIMARY KEY (session_id, asset_id)
);
CREATE INDEX draft_edit_assets_asset ON draft_edit_assets(asset_id);
