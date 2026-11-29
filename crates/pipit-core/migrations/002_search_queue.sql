-- Index work survives a crash between the SQLite commit and the Tantivy commit.
CREATE TABLE search_jobs (
    message_id TEXT PRIMARY KEY,
    revision INTEGER NOT NULL DEFAULT 1
);
INSERT INTO search_jobs(message_id) SELECT id FROM messages;

CREATE TRIGGER search_message_insert AFTER INSERT ON messages BEGIN
    INSERT INTO search_jobs(message_id) VALUES (NEW.id)
    ON CONFLICT(message_id) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER search_message_update AFTER UPDATE ON messages BEGIN
    INSERT INTO search_jobs(message_id) VALUES (NEW.id)
    ON CONFLICT(message_id) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER search_message_delete AFTER DELETE ON messages BEGIN
    INSERT INTO search_jobs(message_id) VALUES (OLD.id)
    ON CONFLICT(message_id) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER search_folder_insert AFTER INSERT ON message_folders BEGIN
    INSERT INTO search_jobs(message_id) VALUES (NEW.message_id)
    ON CONFLICT(message_id) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER search_folder_update AFTER UPDATE ON message_folders BEGIN
    INSERT INTO search_jobs(message_id) VALUES (NEW.message_id)
    ON CONFLICT(message_id) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER search_folder_delete AFTER DELETE ON message_folders BEGIN
    INSERT INTO search_jobs(message_id) VALUES (OLD.message_id)
    ON CONFLICT(message_id) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER search_attachment_insert AFTER INSERT ON attachments BEGIN
    INSERT INTO search_jobs(message_id) VALUES (NEW.message_id)
    ON CONFLICT(message_id) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER search_attachment_update AFTER UPDATE OF filename ON attachments BEGIN
    INSERT INTO search_jobs(message_id) VALUES (NEW.message_id)
    ON CONFLICT(message_id) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER search_attachment_delete AFTER DELETE ON attachments BEGIN
    INSERT INTO search_jobs(message_id) VALUES (OLD.message_id)
    ON CONFLICT(message_id) DO UPDATE SET revision=revision+1;
END;
