use super::{find_key, HistoryProgress, MessageContact};
use crate::{
    mailbox::{normalize_address, MailAddress},
    CoreError, Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

struct Identities {
    accounts: HashMap<String, String>,
    addresses: HashSet<String>,
}

impl Identities {
    fn load(db: &Connection) -> Result<Self> {
        let mut statement = db.prepare("SELECT id,email FROM accounts")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut accounts = HashMap::new();
        for row in rows {
            let (id, email) = row?;
            if let Ok(key) = normalize_address(&email) {
                accounts.insert(id, key);
            }
        }
        let addresses = accounts.values().cloned().collect();
        Ok(Self {
            accounts,
            addresses,
        })
    }

    fn peer(&self, value: &str) -> Option<String> {
        normalize_address(value)
            .ok()
            .filter(|key| !self.addresses.contains(key))
    }
}

struct CachedEnvelope {
    account_id: String,
    sender: MailAddress,
    recipients: Vec<MailAddress>,
    roles: Vec<Option<String>>,
}

impl CachedEnvelope {
    fn load(db: &Connection, id: &str) -> Result<Self> {
        let mut envelope = db
            .query_row(
                "SELECT account_id,sender_name,sender_address,to_json,cc_json,bcc_json
            FROM messages WHERE id=?1",
                [id],
                |row| {
                    let mut recipients = Vec::new();
                    for column in 3..=5 {
                        let json: String = row.get(column)?;
                        recipients.extend(
                            serde_json::from_str::<Vec<MailAddress>>(&json).unwrap_or_default(),
                        );
                    }
                    Ok(Self {
                        account_id: row.get(0)?,
                        sender: MailAddress {
                            name: row.get(1)?,
                            address: row.get(2)?,
                        },
                        recipients,
                        roles: Vec::new(),
                    })
                },
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound("邮件已不存在".into()))?;
        let mut statement = db.prepare(
            "SELECT f.role,mf.flags_json FROM message_folders mf
            JOIN folders f ON f.id=mf.folder_id WHERE mf.message_id=?1 AND f.account_id=?2",
        )?;
        let rows = statement.query_map(params![id, envelope.account_id], |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (role, flags) = row?;
            let draft = serde_json::from_str::<Vec<String>>(&flags)
                .unwrap_or_default()
                .iter()
                .any(|flag| flag.eq_ignore_ascii_case("\\Draft"));
            if !draft {
                envelope.roles.push(role);
            }
        }
        Ok(envelope)
    }

    fn incoming(&self, identities: &Identities) -> bool {
        let Some(own) = identities.accounts.get(&self.account_id) else {
            return false;
        };
        if identities.peer(&self.sender.address).is_none() {
            return false;
        }
        self.roles
            .iter()
            .any(|role| role.as_deref() == Some("inbox"))
            || (self
                .roles
                .iter()
                .any(|role| matches!(role.as_deref(), None | Some("archive" | "all")))
                && self.recipients.iter().any(|recipient| {
                    normalize_address(&recipient.address).as_ref().ok() == Some(own)
                }))
    }

    fn record(&self, db: &Connection, identities: &Identities) -> Result<()> {
        let Some(own) = identities.accounts.get(&self.account_id) else {
            return Ok(());
        };
        if self.incoming(identities) {
            record_peer(db, &self.account_id, &self.sender, true, identities)?;
        }
        if self
            .roles
            .iter()
            .any(|role| role.as_deref() == Some("sent"))
            && normalize_address(&self.sender.address).as_ref().ok() == Some(own)
        {
            for recipient in &self.recipients {
                record_peer(db, &self.account_id, recipient, false, identities)?;
            }
        }
        Ok(())
    }
}

pub(crate) fn record_message(db: &Connection, id: &str) -> Result<()> {
    CachedEnvelope::load(db, id)?.record(db, &Identities::load(db)?)
}

pub(super) fn message_sender(db: &Connection, id: &str) -> Result<Option<MessageContact>> {
    let envelope = CachedEnvelope::load(db, id)?;
    let identities = Identities::load(db)?;
    if !envelope.incoming(&identities) {
        return Ok(None);
    }
    let key = normalize_address(&envelope.sender.address)?;
    Ok(Some(MessageContact {
        email: envelope.sender.address.trim().to_owned(),
        display_name: observed_name(&envelope.sender.name),
        contact: find_key(db, &key)?,
    }))
}

pub(crate) fn record_outgoing<'a>(
    db: &Connection,
    account_id: &str,
    recipients: impl IntoIterator<Item = &'a MailAddress>,
) -> Result<()> {
    let identities = Identities::load(db)?;
    if !identities.accounts.contains_key(account_id) {
        return Err(CoreError::NotFound("邮箱账户已不存在".into()));
    }
    for recipient in recipients {
        record_peer(db, account_id, recipient, false, &identities)?;
    }
    Ok(())
}

fn observed_name(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(200)
        .collect()
}

fn record_peer(
    db: &Connection,
    account_id: &str,
    peer: &MailAddress,
    incoming: bool,
    identities: &Identities,
) -> Result<()> {
    let Some(key) = identities.peer(&peer.address) else {
        return Ok(());
    };
    let name = if incoming {
        observed_name(&peer.name)
    } else {
        String::new()
    };
    db.execute(
        "INSERT INTO contact_correspondence(account_id,email_key,email,sender_name,received,sent)
        VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(account_id,email_key) DO UPDATE SET
        email=CASE WHEN excluded.received=1 AND contact_correspondence.received=0 THEN excluded.email ELSE contact_correspondence.email END,
        sender_name=CASE WHEN contact_correspondence.sender_name='' THEN excluded.sender_name ELSE contact_correspondence.sender_name END,
        received=max(contact_correspondence.received,excluded.received),
        sent=max(contact_correspondence.sent,excluded.sent)",
        params![account_id, key, peer.address.trim(), name, incoming, !incoming],
    )?;
    Ok(())
}

pub(crate) fn reconcile_in(db: &Connection, limit: usize) -> Result<usize> {
    let own = serde_json::to_string(&Identities::load(db)?.addresses)
        .map_err(|_| CoreError::Internal("邮箱身份读取失败".into()))?;
    let candidates = {
        let mut statement = db.prepare(
            "SELECT c.email_key,c.email,c.sender_name FROM contact_correspondence c
            WHERE c.received=1 AND c.sent=1
            AND NOT EXISTS (SELECT 1 FROM contacts WHERE email_key=c.email_key)
            AND NOT EXISTS (SELECT 1 FROM contact_removals WHERE email_key=c.email_key)
            AND c.email_key NOT IN (SELECT value FROM json_each(?1))
            ORDER BY c.email_key,c.sender_name='',c.account_id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![own, limit.clamp(1, 100) as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut created = 0;
    for (key, email, name) in candidates {
        created += db.execute(
            "INSERT INTO contacts(id,email_key,email,display_name,name_key) VALUES (?1,?2,?3,?4,?5)
            ON CONFLICT(email_key) DO NOTHING",
            params![
                Uuid::new_v4().to_string(),
                key,
                email,
                name,
                name.to_lowercase()
            ],
        )?;
    }
    Ok(created)
}

pub(super) fn history_batch(db: &Connection, limit: usize) -> Result<HistoryProgress> {
    let (mut message_cursor, message_through, mut outbox_cursor, outbox_through, complete): (
        i64,
        i64,
        i64,
        i64,
        bool,
    ) = db.query_row(
        "SELECT message_cursor,message_through,outbox_cursor,outbox_through,complete
            FROM contact_history WHERE id=1",
        [],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        },
    )?;
    let mut processed = 0;
    if !complete {
        let identities = Identities::load(db)?;
        let messages = {
            let mut statement = db.prepare(
                "SELECT rowid,id FROM messages WHERE rowid>?1 AND rowid<=?2 ORDER BY rowid LIMIT ?3",
            )?;
            let rows = statement.query_map(
                params![message_cursor, message_through, limit as i64],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (cursor, id) in &messages {
            CachedEnvelope::load(db, id)?.record(db, &identities)?;
            message_cursor = *cursor;
        }
        processed += messages.len();
        if messages.len() < limit {
            message_cursor = message_through;
        }
        let remaining = limit - processed;
        if remaining > 0 {
            let outbox = {
                let mut statement = db.prepare(
                    "SELECT rowid,account_id,draft_json,smtp_accepted FROM outbox
                    WHERE rowid>?1 AND rowid<=?2 ORDER BY rowid LIMIT ?3",
                )?;
                let rows = statement.query_map(
                    params![outbox_cursor, outbox_through, remaining as i64],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, bool>(3)?,
                        ))
                    },
                )?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for (cursor, account_id, json, accepted) in &outbox {
                if *accepted {
                    let draft: crate::compose::Draft = serde_json::from_str(json)
                        .map_err(|_| CoreError::Storage("已接受邮件的收件人记录无法读取".into()))?;
                    for recipient in draft.to.iter().chain(&draft.cc).chain(&draft.bcc) {
                        record_peer(db, account_id, recipient, false, &identities)?;
                    }
                }
                outbox_cursor = *cursor;
            }
            processed += outbox.len();
            if outbox.len() < remaining {
                outbox_cursor = outbox_through;
            }
        }
        db.execute(
            "UPDATE contact_history SET message_cursor=?1,outbox_cursor=?2,complete=?3 WHERE id=1",
            params![
                message_cursor,
                outbox_cursor,
                message_cursor >= message_through && outbox_cursor >= outbox_through
            ],
        )?;
    }
    Ok(HistoryProgress {
        processed,
        contacts_added: reconcile_in(db, limit)?,
        complete: complete
            || (message_cursor >= message_through && outbox_cursor >= outbox_through),
    })
}
