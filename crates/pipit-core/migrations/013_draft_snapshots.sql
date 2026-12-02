ALTER TABLE drafts ADD COLUMN recipient_input_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE drafts ADD COLUMN editing INTEGER NOT NULL DEFAULT 0;
ALTER TABLE drafts ADD COLUMN remote_cache_id TEXT;
ALTER TABLE drafts ADD COLUMN remote_message_id TEXT;
ALTER TABLE drafts ADD COLUMN remote_provider_id TEXT;
ALTER TABLE drafts ADD COLUMN sync_error TEXT;
ALTER TABLE drafts ADD COLUMN conflict_kind TEXT;
ALTER TABLE drafts ADD COLUMN conflict_message_id TEXT;

UPDATE drafts
SET (remote_cache_id, remote_message_id, remote_provider_id) = (
    SELECT m.id, m.message_id_header, m.provider_message_id
    FROM message_folders mf JOIN messages m ON m.id=mf.message_id
    WHERE mf.folder_id=drafts.remote_folder_id AND mf.uidvalidity=drafts.remote_uidvalidity
      AND mf.uid=drafts.remote_uid AND m.account_id=drafts.account_id
)
WHERE remote_uid IS NOT NULL AND remote_uidvalidity IS NOT NULL;

CREATE INDEX drafts_remote_message ON drafts(account_id, remote_cache_id);
CREATE INDEX drafts_remote_location ON drafts(account_id, remote_folder_id, remote_uidvalidity, remote_uid);
