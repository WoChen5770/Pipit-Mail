CREATE TABLE contacts (
    id TEXT PRIMARY KEY,
    email_key TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    name_key TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE contact_correspondence (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    email_key TEXT NOT NULL,
    email TEXT NOT NULL,
    sender_name TEXT NOT NULL DEFAULT '',
    received INTEGER NOT NULL DEFAULT 0 CHECK(received IN (0,1)),
    sent INTEGER NOT NULL DEFAULT 0 CHECK(sent IN (0,1)),
    PRIMARY KEY(account_id,email_key)
);
CREATE INDEX contact_correspondence_matches ON contact_correspondence(email_key)
    WHERE received=1 AND sent=1;

CREATE TABLE contact_removals (
    email_key TEXT PRIMARY KEY,
    removed_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE contact_history (
    id INTEGER PRIMARY KEY CHECK(id=1),
    message_cursor INTEGER NOT NULL DEFAULT 0,
    message_through INTEGER NOT NULL,
    outbox_cursor INTEGER NOT NULL DEFAULT 0,
    outbox_through INTEGER NOT NULL,
    complete INTEGER NOT NULL DEFAULT 0 CHECK(complete IN (0,1))
);
INSERT INTO contact_history(id,message_through,outbox_through)
    VALUES (1,(SELECT COALESCE(MAX(rowid),0) FROM messages),
              (SELECT COALESCE(MAX(rowid),0) FROM outbox));
