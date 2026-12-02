CREATE TABLE message_correspondence (
    message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    sender_key TEXT NOT NULL,
    direction TEXT NOT NULL CHECK(direction IN ('received','sent'))
) WITHOUT ROWID;

CREATE INDEX message_correspondence_by_sender ON message_correspondence(sender_key)
    WHERE direction='received';

CREATE TABLE correspondence_deliveries (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    message_id_header TEXT NOT NULL,
    sender_key TEXT NOT NULL,
    recipients_json TEXT NOT NULL,
    PRIMARY KEY (account_id, message_id_header)
) WITHOUT ROWID;

CREATE TABLE correspondence_backfill (
    id INTEGER PRIMARY KEY CHECK(id=1),
    last_rowid INTEGER NOT NULL DEFAULT 0,
    through_rowid INTEGER NOT NULL
);

INSERT INTO correspondence_backfill (id,through_rowid)
SELECT 1,MAX(rowid) FROM messages HAVING MAX(rowid) IS NOT NULL;
