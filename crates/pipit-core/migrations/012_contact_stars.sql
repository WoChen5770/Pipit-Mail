ALTER TABLE contacts ADD COLUMN is_starred INTEGER NOT NULL DEFAULT 0 CHECK(is_starred IN (0,1));
ALTER TABLE message_correspondence ADD COLUMN contact_star_applied INTEGER NOT NULL DEFAULT 0
    CHECK(contact_star_applied IN (0,1));
