ALTER TABLE folders ADD COLUMN draft_priority INTEGER NOT NULL DEFAULT 0;
UPDATE folders SET draft_priority=1 WHERE role='drafts' AND selectable=1;

CREATE TABLE draft_mailboxes (
    account_id TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL
);

ALTER TABLE drafts ADD COLUMN sync_retry_revision INTEGER;
ALTER TABLE drafts ADD COLUMN sync_attempts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN sync_retry_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN remote_folder_removed INTEGER NOT NULL DEFAULT 0;

CREATE TABLE draft_mirrors (
    message_id TEXT PRIMARY KEY,
    draft_id TEXT NOT NULL,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    folder_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    uidvalidity INTEGER,
    uid INTEGER,
    content_sha256 BLOB,
    retired INTEGER NOT NULL DEFAULT 0,
    cleanup_done INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX draft_mirrors_owner ON draft_mirrors(draft_id, account_id, retired);
CREATE INDEX draft_mirrors_cleanup ON draft_mirrors(account_id, next_attempt_at)
    WHERE retired=1 AND cleanup_done=0;

ALTER TABLE draft_cleanup ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE draft_cleanup ADD COLUMN next_attempt_at INTEGER NOT NULL DEFAULT 0;
CREATE INDEX draft_cleanup_ready ON draft_cleanup(account_id, next_attempt_at);

-- The previous worker generated this exact Message-ID for each synchronized revision.
-- A different cached header at the recorded placement is kept as a location-only link.
INSERT OR IGNORE INTO draft_mirrors(message_id,draft_id,account_id,folder_id,revision,uidvalidity,uid)
SELECT d.id || '-' || d.synced_revision || '@draft.pipit.local',d.id,d.account_id,d.remote_folder_id,
       d.synced_revision,d.remote_uidvalidity,d.remote_uid
FROM drafts d JOIN folders f ON f.id=d.remote_folder_id AND f.account_id=d.account_id
WHERE d.remote_uidvalidity IS NOT NULL AND d.remote_uid IS NOT NULL AND d.synced_revision>0
  AND (d.remote_cache_id IS NULL
       OR d.remote_message_id=d.id || '-' || d.synced_revision || '@draft.pipit.local');

UPDATE drafts SET remote_message_id=(
    SELECT dm.message_id FROM draft_mirrors dm WHERE dm.draft_id=drafts.id AND dm.retired=0
)
WHERE remote_message_id IS NULL;

-- Keep an exact, durable suppression identity for old queued removals when it can be recovered.
INSERT OR IGNORE INTO draft_mirrors(message_id,draft_id,account_id,folder_id,revision,uidvalidity,uid,retired)
SELECT m.message_id_header,substr(m.message_id_header,1,36),c.account_id,c.folder_id,
       CAST(substr(m.message_id_header,38) AS INTEGER),c.uidvalidity,c.uid,1
FROM draft_cleanup c
JOIN folders f ON f.id=c.folder_id AND f.account_id=c.account_id
JOIN message_folders mf ON mf.folder_id=c.folder_id AND mf.uidvalidity=c.uidvalidity AND mf.uid=c.uid
JOIN messages m ON m.id=mf.message_id AND m.account_id=c.account_id
WHERE substr(m.message_id_header,1,36) GLOB '????????-????-????-????-????????????'
  AND substr(m.message_id_header,37,1)='-'
  AND m.message_id_header=substr(m.message_id_header,1,37)
      || CAST(substr(m.message_id_header,38) AS INTEGER) || '@draft.pipit.local';
