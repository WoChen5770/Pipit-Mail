use super::{effective_folder, matching_address};
use crate::i18n;
use crate::{
    database::Database,
    mailbox::{normalize_address, update_unread},
    sync::{enqueue_mutation, Mutation},
    CoreError, Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeSet;

pub fn mark_received_read(database: &Database, contact_id: &str) -> Result<BTreeSet<String>> {
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let key = normalize_address(contact_id)?;
        if super::super::resolve(&transaction, &key)?.is_none() {
            return Err(CoreError::NotFound(
                i18n::pick("联系人已不存在", "Contact no longer exists").into(),
            ));
        }
        let mut accounts = BTreeSet::new();
        for id in incoming_ids(&transaction, contact_id, true)? {
            accounts.extend(enqueue_mutation(
                &transaction,
                &id,
                &Mutation::Read { value: true },
                None,
            )?);
        }
        for account in &accounts {
            update_unread(&transaction, account)?;
        }
        transaction.commit()?;
        Ok(accounts)
    })
}

pub fn set_starred(
    database: &Database,
    contact_id: &str,
    starred: bool,
) -> Result<BTreeSet<String>> {
    let key = normalize_address(contact_id)?;
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let mut accounts = BTreeSet::new();
        if contact_starred(&transaction, &key)? != starred {
            transaction.execute(
                "UPDATE contacts SET is_starred=?2,updated_at=unixepoch() WHERE email_key=?1",
                params![key, starred],
            )?;
            if starred {
                for id in incoming_ids(&transaction, contact_id, false)? {
                    accounts.extend(queue_contact_star(&transaction, &id)?);
                }
            }
        }
        transaction.commit()?;
        Ok(accounts)
    })
}

fn contact_starred(db: &Connection, id: &str) -> Result<bool> {
    db.query_row(
        "SELECT is_starred FROM contacts WHERE email_key=?1",
        [id],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| {
        CoreError::NotFound(i18n::pick("联系人已不存在", "Contact no longer exists").into())
    })
}

fn incoming_ids(db: &Connection, contact_id: &str, unread_only: bool) -> Result<Vec<String>> {
    let matching = matching_address();
    // Apply flags to the eligible copies even when the directory counts them as one message.
    let mut statement = db.prepare_cached(&format!(
        "{matching} SELECT message_id FROM located
         WHERE direction='received' AND folder_id IS NOT NULL AND (NOT ?2 OR is_read=0)"
    ))?;
    let rows = statement.query_map(params![contact_id, unread_only], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn apply_contact_star(db: &Connection, id: &str) -> Result<Option<String>> {
    let should_star: bool = db
        .prepare_cached(
            "SELECT EXISTS(
                SELECT 1 FROM message_correspondence d JOIN contacts c ON c.email_key=d.sender_key
                WHERE d.message_id=?1 AND d.direction='received' AND d.contact_star_applied=0
                  AND c.is_starred=1)",
        )?
        .query_row([id], |row| row.get(0))?;
    if should_star && effective_folder(db, id)?.is_some() {
        return queue_contact_star(db, id);
    }
    Ok(None)
}

fn queue_contact_star(db: &Connection, id: &str) -> Result<Option<String>> {
    let account = enqueue_mutation(db, id, &Mutation::Star { value: true }, None)?;
    db.prepare_cached(
        "UPDATE message_correspondence SET contact_star_applied=1
         WHERE message_id=?1 AND contact_star_applied=0",
    )?
    .execute([id])?;
    Ok(account)
}
