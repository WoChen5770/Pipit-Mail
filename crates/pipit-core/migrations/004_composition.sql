ALTER TABLE drafts ADD COLUMN compose_kind TEXT NOT NULL DEFAULT 'new';
ALTER TABLE drafts ADD COLUMN signature_html TEXT NOT NULL DEFAULT '';
ALTER TABLE drafts ADD COLUMN revision INTEGER NOT NULL DEFAULT 1;
ALTER TABLE drafts ADD COLUMN synced_revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN remote_uidvalidity INTEGER;
ALTER TABLE drafts ADD COLUMN sync_now INTEGER NOT NULL DEFAULT 0;

CREATE TABLE compose_assets (
    id TEXT PRIMARY KEY,
    compose_id TEXT NOT NULL,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    sha256 TEXT NOT NULL REFERENCES attachment_blobs(sha256),
    filename TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    size INTEGER NOT NULL,
    inline INTEGER NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX compose_assets_owner ON compose_assets(compose_id);
CREATE TRIGGER compose_asset_insert AFTER INSERT ON compose_assets BEGIN
    UPDATE attachment_blobs SET ref_count=ref_count+1 WHERE sha256=NEW.sha256;
END;
CREATE TRIGGER compose_asset_delete AFTER DELETE ON compose_assets BEGIN
    UPDATE attachment_blobs SET ref_count=ref_count-1 WHERE sha256=OLD.sha256;
END;

CREATE TABLE draft_cleanup (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    folder_id TEXT NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    uidvalidity INTEGER NOT NULL,
    uid INTEGER NOT NULL,
    PRIMARY KEY (folder_id,uidvalidity,uid)
);
