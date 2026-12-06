use super::{
    flags::apply_contact_star, visible_folder, Direction, EFFECTIVE_MEMBERSHIPS, NO_DRAFT_FLAG,
};
use crate::{
    database::Database,
    mailbox::{decode_addresses, normalize_address, MailAddress, NOT_MIRRORED_DRAFT},
    recipient_evidence::Evidence,
    Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeSet;

pub(crate) fn remember_delivery<'a>(
    db: &Connection,
    account_id: &str,
    stamp: &str,
    sender: &str,
    recipients: impl Iterator<Item = &'a MailAddress>,
) -> Result<()> {
    let Ok(sender_key) = normalize_address(sender) else {
        return Ok(());
    };
    let recipients: Vec<_> = recipients.collect();
    let recipients = serde_json::json!(recipients).to_string();
    db.execute(
        "INSERT INTO correspondence_deliveries (account_id,message_id_header,sender_key,recipients_json)
         VALUES (?1,?2,?3,?4) ON CONFLICT DO NOTHING",
        params![account_id, stamp, sender_key, recipients],
    )?;
    let synchronized = db
        .prepare_cached("SELECT id FROM messages WHERE account_id=?1 AND message_id_header=?2")?
        .query_map(params![account_id, stamp], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in synchronized {
        record(db, &id)?;
    }
    Ok(())
}

pub(crate) fn record(db: &Connection, id: &str) -> Result<()> {
    classify(db, id, true)?;
    Ok(())
}

pub(crate) fn incoming(db: &Connection, id: &str) -> Result<bool> {
    Ok(matches!(
        classify(db, id, false)?,
        Some(Direction::Received)
    ))
}

fn classify(db: &Connection, id: &str, store: bool) -> Result<Option<Direction>> {
    let Some((sender, owner, delivery_sender, delivery_recipients, previous)) = db
        .prepare_cached(
            "SELECT m.sender_address,a.email,d.sender_key,d.recipients_json,c.direction
             FROM messages m JOIN accounts a ON a.id=m.account_id
             LEFT JOIN correspondence_deliveries d USING (account_id,message_id_header)
             LEFT JOIN message_correspondence c ON c.message_id=m.id
             WHERE m.id=?1 AND m.is_deleted=0",
        )?
        .query_row([id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })
        .optional()?
    else {
        return Ok(None);
    };
    let Ok(sender) = normalize_address(&sender) else {
        return Ok(None);
    };
    let accepted =
        delivery_recipients.filter(|_| delivery_sender.as_deref() == Some(sender.as_str()));
    if let Some(recipients) = accepted.as_ref().filter(|_| store) {
        let mut evidence = Evidence::default();
        evidence.visible(&decode_addresses(recipients));
        evidence.store(db, id)?;
    }
    let owner = normalize_address(&owner).ok();
    let folder = visible_folder();
    let sql = format!(
        "WITH identities AS (
            SELECT ?2 AS address_key WHERE ?2 IS NOT NULL
            UNION ALL
            SELECT address_key FROM account_aliases WHERE account_id=(SELECT account_id FROM messages WHERE id=?1)
         ), roles AS (
            SELECT f.role FROM messages m JOIN folders f ON f.account_id=m.account_id
            WHERE m.id=?1 AND f.selectable=1 AND f.id IN ({EFFECTIVE_MEMBERSHIPS})
         )
         SELECT EXISTS(SELECT 1 FROM identities WHERE address_key=?3),
                EXISTS(SELECT 1 FROM roles WHERE role='inbox'),
                EXISTS(SELECT 1 FROM roles WHERE role='sent'),
                EXISTS(SELECT 1 FROM message_recipients r JOIN identities i USING(address_key) WHERE r.message_id=m.id)
                OR EXISTS(SELECT 1 FROM json_each(m.to_json) a JOIN identities i ON
                     i.address_key=contact_address_key(json_extract(a.value,'$.address')))
                OR EXISTS(SELECT 1 FROM json_each(m.cc_json) a JOIN identities i ON
                     i.address_key=contact_address_key(json_extract(a.value,'$.address')))
                OR EXISTS(SELECT 1 FROM json_each(m.bcc_json) a JOIN identities i ON
                     i.address_key=contact_address_key(json_extract(a.value,'$.address'))),
                EXISTS(SELECT 1 FROM message_recipients r WHERE r.message_id=m.id AND r.visible=1
                       AND r.address_key NOT IN (SELECT address_key FROM identities))
         FROM messages m WHERE m.id=?1 AND {NOT_MIRRORED_DRAFT} AND {NO_DRAFT_FLAG} AND ({folder}) IS NOT NULL"
    );
    let Some((own_sender, inbox, sent, received_by_owner, addressed_to_peer)) = db
        .prepare_cached(&sql)?
        .query_row(params![id, owner, sender], |row| {
            Ok((
                row.get::<_, bool>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, bool>(3)?,
                row.get::<_, bool>(4)?,
            ))
        })
        .optional()?
    else {
        return Ok(None);
    };
    let direction = match (accepted.is_some(), own_sender) {
        (true, _) => Direction::Sent,
        (_, true) if sent || (!inbox && addressed_to_peer) => Direction::Sent,
        _ if previous.as_deref() == Some("sent") => Direction::Sent,
        (_, false) if inbox || (!sent && received_by_owner) => Direction::Received,
        // Retain proven incoming direction after an ordinary move, including Bcc mail.
        (_, false) if previous.as_deref() == Some("received") => Direction::Received,
        _ => return Ok(None),
    };
    if store {
        db.prepare_cached(
            "INSERT INTO message_correspondence(message_id,sender_key,direction) VALUES(?1,?2,?3)
             ON CONFLICT(message_id) DO UPDATE SET sender_key=excluded.sender_key,direction=excluded.direction
             WHERE message_correspondence.direction<>excluded.direction
                OR message_correspondence.sender_key<>excluded.sender_key",
        )?
        .execute(params![id, sender, direction.as_str()])?;
    }
    Ok(Some(direction))
}

pub(crate) fn schedule_backfill(db: &Connection) -> Result<()> {
    db.execute(
        "INSERT INTO correspondence_backfill(id,through_rowid)
         SELECT 1,MAX(rowid) FROM messages HAVING MAX(rowid) IS NOT NULL
         ON CONFLICT(id) DO UPDATE SET last_rowid=0,through_rowid=excluded.through_rowid",
        [],
    )?;
    Ok(())
}

pub(crate) fn record_with_contact_star(db: &Connection, id: &str) -> Result<Option<String>> {
    record(db, id)?;
    apply_contact_star(db, id)
}

pub(crate) enum Backfill {
    Idle,
    More(BTreeSet<String>),
    Completed(BTreeSet<String>),
}

impl Backfill {
    pub(crate) fn advanced(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    pub(crate) fn has_more(&self) -> bool {
        matches!(self, Self::More(_))
    }

    pub(crate) fn starred_accounts(&self) -> impl Iterator<Item = &String> {
        match self {
            Self::Idle => None,
            Self::More(accounts) | Self::Completed(accounts) => Some(accounts),
        }
        .into_iter()
        .flatten()
    }
}

pub(crate) fn backfill(database: &Database, limit: usize) -> Result<Backfill> {
    let limit = limit.clamp(1, 100);
    database.with_connection(|db| {
        // The upgrade may still be indexing the recipients of older cached mail.
        let progress = db
            .query_row(
                "SELECT last_rowid,through_rowid FROM correspondence_backfill
                 WHERE id=1 AND NOT EXISTS (SELECT 1 FROM recipient_backfill)",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;
        let Some((after, through)) = progress else {
            return Ok(Backfill::Idle);
        };
        let transaction = db.transaction()?;
        let pending = transaction
            .prepare_cached(
                "SELECT rowid,id,to_json,cc_json,bcc_json FROM messages
                 WHERE rowid>?1 AND rowid<=?2 ORDER BY rowid LIMIT ?3",
            )?
            .query_map(params![after, through, limit], |row| {
                let mut evidence = Evidence::default();
                for column in 2..=4 {
                    evidence.visible(&decode_addresses(&row.get::<_, String>(column)?));
                }
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, evidence))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut starred_accounts = BTreeSet::new();
        for (_, id, evidence) in &pending {
            evidence.store(&transaction, id)?;
            starred_accounts.extend(record_with_contact_star(&transaction, id)?);
        }
        let state = match pending.last() {
            Some((last, _, _)) if pending.len() == limit && *last < through => {
                transaction.execute(
                    "UPDATE correspondence_backfill SET last_rowid=?1 WHERE id=1",
                    [last],
                )?;
                Backfill::More(starred_accounts)
            }
            _ => {
                transaction.execute("DELETE FROM correspondence_backfill WHERE id=1", [])?;
                Backfill::Completed(starred_accounts)
            }
        };
        transaction.commit()?;
        Ok(state)
    })
}
