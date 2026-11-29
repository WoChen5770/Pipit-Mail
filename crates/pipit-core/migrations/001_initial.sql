CREATE TABLE accounts (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    email TEXT NOT NULL,
    username TEXT NOT NULL,
    provider TEXT NOT NULL CHECK(provider IN ('qq','gmail','outlook','generic')),
    auth_type TEXT NOT NULL CHECK(auth_type IN ('password','oauth2')),
    imap_host TEXT NOT NULL,
    imap_port INTEGER NOT NULL CHECK(imap_port BETWEEN 1 AND 65535),
    imap_tls TEXT NOT NULL CHECK(imap_tls IN ('tls','starttls')),
    smtp_host TEXT NOT NULL,
    smtp_port INTEGER NOT NULL CHECK(smtp_port BETWEEN 1 AND 65535),
    smtp_tls TEXT NOT NULL CHECK(smtp_tls IN ('tls','starttls')),
    auto_saves_sent INTEGER NOT NULL DEFAULT 0,
    sync_window_days INTEGER NOT NULL DEFAULT 90,
    color TEXT NOT NULL DEFAULT '#286557',
    enabled INTEGER NOT NULL DEFAULT 1,
    muted INTEGER NOT NULL DEFAULT 0,
    auth_state TEXT NOT NULL DEFAULT 'ready',
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE TABLE folders (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    delimiter TEXT,
    role TEXT,
    uidvalidity INTEGER,
    highest_modseq INTEGER,
    last_uid INTEGER NOT NULL DEFAULT 0,
    unread_count INTEGER NOT NULL DEFAULT 0,
    UNIQUE(account_id, name)
);
CREATE TABLE eml_blobs (
    path TEXT PRIMARY KEY,
    ref_count INTEGER NOT NULL DEFAULT 0 CHECK(ref_count >= 0)
);
CREATE TABLE attachment_blobs (
    sha256 TEXT PRIMARY KEY,
    size INTEGER NOT NULL,
    ref_count INTEGER NOT NULL DEFAULT 0 CHECK(ref_count >= 0)
);
CREATE TABLE messages (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    provider_message_id TEXT,
    message_id_header TEXT,
    subject TEXT NOT NULL DEFAULT '',
    sender_name TEXT NOT NULL DEFAULT '',
    sender_address TEXT NOT NULL DEFAULT '',
    to_json TEXT NOT NULL DEFAULT '[]',
    cc_json TEXT NOT NULL DEFAULT '[]',
    bcc_json TEXT NOT NULL DEFAULT '[]',
    reply_to_json TEXT NOT NULL DEFAULT '[]',
    date INTEGER NOT NULL,
    preview TEXT NOT NULL DEFAULT '',
    body_text TEXT NOT NULL DEFAULT '',
    is_read INTEGER NOT NULL DEFAULT 0,
    is_starred INTEGER NOT NULL DEFAULT 0,
    is_deleted INTEGER NOT NULL DEFAULT 0,
    has_attachments INTEGER NOT NULL DEFAULT 0,
    eml_path TEXT REFERENCES eml_blobs(path),
    rule_evaluated INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(account_id, provider_message_id)
);
CREATE TABLE message_folders (
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    folder_id TEXT NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    uid INTEGER NOT NULL,
    uidvalidity INTEGER NOT NULL,
    flags_json TEXT NOT NULL DEFAULT '[]',
    labels_json TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY(message_id, folder_id),
    UNIQUE(folder_id, uidvalidity, uid)
);
CREATE TABLE attachments (
    id TEXT PRIMARY KEY,
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    part_id TEXT NOT NULL,
    filename TEXT NOT NULL,
    mime_type TEXT NOT NULL DEFAULT 'application/octet-stream',
    size INTEGER NOT NULL DEFAULT 0,
    content_id TEXT,
    sha256 TEXT REFERENCES attachment_blobs(sha256),
    UNIQUE(message_id, part_id)
);
CREATE TABLE pending_ops (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    message_id TEXT REFERENCES messages(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE TABLE signatures (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    html TEXT NOT NULL,
    is_default_new INTEGER NOT NULL DEFAULT 0,
    is_default_reply INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX one_default_new_signature ON signatures(account_id) WHERE is_default_new = 1;
CREATE UNIQUE INDEX one_default_reply_signature ON signatures(account_id) WHERE is_default_reply = 1;
CREATE TABLE drafts (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    subject TEXT NOT NULL DEFAULT '',
    to_json TEXT NOT NULL DEFAULT '[]',
    cc_json TEXT NOT NULL DEFAULT '[]',
    bcc_json TEXT NOT NULL DEFAULT '[]',
    html TEXT NOT NULL DEFAULT '',
    attachments_json TEXT NOT NULL DEFAULT '[]',
    in_reply_to TEXT,
    references_json TEXT NOT NULL DEFAULT '[]',
    signature_id TEXT REFERENCES signatures(id) ON DELETE SET NULL,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    remote_uid INTEGER,
    remote_folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    last_synced_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE outbox (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    draft_json TEXT NOT NULL,
    eml_path TEXT NOT NULL REFERENCES eml_blobs(path),
    state TEXT NOT NULL DEFAULT 'queued',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    smtp_accepted INTEGER NOT NULL DEFAULT 0,
    sent_appended INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE TABLE rules (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    priority INTEGER NOT NULL DEFAULT 0,
    match_mode TEXT NOT NULL CHECK(match_mode IN ('all','any')),
    conditions_json TEXT NOT NULL,
    actions_json TEXT NOT NULL
);
CREATE TABLE trusted_senders (address TEXT PRIMARY KEY);

CREATE INDEX messages_account_date ON messages(account_id, date DESC);
CREATE INDEX messages_message_id ON messages(account_id, message_id_header);
CREATE INDEX message_folders_folder ON message_folders(folder_id, uid);
CREATE INDEX attachments_filename ON attachments(filename COLLATE NOCASE);
CREATE INDEX pending_ops_ready ON pending_ops(account_id, next_attempt_at, created_at);
CREATE INDEX rules_priority ON rules(priority);

CREATE TRIGGER message_eml_insert AFTER INSERT ON messages WHEN NEW.eml_path IS NOT NULL BEGIN
    UPDATE eml_blobs SET ref_count=ref_count+1 WHERE path=NEW.eml_path;
END;
CREATE TRIGGER message_eml_update AFTER UPDATE OF eml_path ON messages WHEN OLD.eml_path IS NOT NEW.eml_path BEGIN
    UPDATE eml_blobs SET ref_count=ref_count-1 WHERE path=OLD.eml_path;
    UPDATE eml_blobs SET ref_count=ref_count+1 WHERE path=NEW.eml_path;
END;
CREATE TRIGGER message_eml_delete AFTER DELETE ON messages WHEN OLD.eml_path IS NOT NULL BEGIN
    UPDATE eml_blobs SET ref_count=ref_count-1 WHERE path=OLD.eml_path;
END;
CREATE TRIGGER outbox_eml_insert AFTER INSERT ON outbox BEGIN
    UPDATE eml_blobs SET ref_count=ref_count+1 WHERE path=NEW.eml_path;
END;
CREATE TRIGGER outbox_eml_update AFTER UPDATE OF eml_path ON outbox WHEN OLD.eml_path IS NOT NEW.eml_path BEGIN
    UPDATE eml_blobs SET ref_count=ref_count-1 WHERE path=OLD.eml_path;
    UPDATE eml_blobs SET ref_count=ref_count+1 WHERE path=NEW.eml_path;
END;
CREATE TRIGGER outbox_eml_delete AFTER DELETE ON outbox BEGIN
    UPDATE eml_blobs SET ref_count=ref_count-1 WHERE path=OLD.eml_path;
END;
CREATE TRIGGER attachment_blob_insert AFTER INSERT ON attachments WHEN NEW.sha256 IS NOT NULL BEGIN
    UPDATE attachment_blobs SET ref_count=ref_count+1 WHERE sha256=NEW.sha256;
END;
CREATE TRIGGER attachment_blob_update AFTER UPDATE OF sha256 ON attachments WHEN OLD.sha256 IS NOT NEW.sha256 BEGIN
    UPDATE attachment_blobs SET ref_count=ref_count-1 WHERE sha256=OLD.sha256;
    UPDATE attachment_blobs SET ref_count=ref_count+1 WHERE sha256=NEW.sha256;
END;
CREATE TRIGGER attachment_blob_delete AFTER DELETE ON attachments WHEN OLD.sha256 IS NOT NULL BEGIN
    UPDATE attachment_blobs SET ref_count=ref_count-1 WHERE sha256=OLD.sha256;
END;
