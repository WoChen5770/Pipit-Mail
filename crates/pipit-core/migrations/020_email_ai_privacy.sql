CREATE TABLE email_ai_privacy_tokens (
    token TEXT PRIMARY KEY,
    category TEXT NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE email_ai_privacy_token_refs (
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE
        REFERENCES email_ai_digests(message_id) ON DELETE CASCADE,
    token TEXT NOT NULL REFERENCES email_ai_privacy_tokens(token) ON DELETE CASCADE,
    value TEXT NOT NULL,
    PRIMARY KEY (message_id, token)
);
CREATE INDEX email_ai_privacy_refs_token ON email_ai_privacy_token_refs(token);

CREATE TABLE email_ai_privacy_secret (
    id INTEGER PRIMARY KEY CHECK(id=1),
    secret BLOB NOT NULL CHECK(length(secret)=32)
);

CREATE TRIGGER email_ai_privacy_collect AFTER DELETE ON email_ai_privacy_token_refs
BEGIN
    DELETE FROM email_ai_privacy_tokens WHERE token=OLD.token
        AND NOT EXISTS (SELECT 1 FROM email_ai_privacy_token_refs WHERE token=OLD.token);
END;
