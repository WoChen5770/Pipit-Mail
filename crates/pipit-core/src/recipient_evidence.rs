use crate::{
    aliases::address_key,
    blobs::BlobStore,
    database::Database,
    mailbox::{decode_addresses, MailAddress},
    sync::MailSync,
    Result,
};
use mail_parser::MessageParser;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Debug, Serialize)]
pub struct MatchedAlias {
    pub id: String,
    pub email: String,
}

#[derive(Default)]
pub(crate) struct Evidence(BTreeMap<String, (bool, bool)>);

impl Evidence {
    pub(crate) fn visible<'a>(&mut self, recipients: impl IntoIterator<Item = &'a MailAddress>) {
        for recipient in recipients {
            if let Some(key) = address_key(&recipient.address) {
                self.0.entry(key).or_default().0 = true;
            }
        }
    }

    pub(crate) fn headers(&mut self, raw: &[u8]) {
        let parser = MessageParser::new()
            .with_address_headers()
            .header_address("Delivered-To")
            .header_address("X-Original-To");
        let Some(message) = parser.parse_headers(raw) else {
            return;
        };
        for header in message.headers() {
            let visible = ["To", "Cc", "Bcc"]
                .iter()
                .any(|name| header.name().eq_ignore_ascii_case(name));
            let delivery = ["Delivered-To", "X-Original-To"]
                .iter()
                .any(|name| header.name().eq_ignore_ascii_case(name));
            if !visible && !delivery {
                continue;
            }
            if let Some(addresses) = header.value().as_address() {
                for entry in addresses.iter() {
                    if let Some(key) = entry.address().and_then(address_key) {
                        let flags = self.0.entry(key).or_default();
                        flags.0 |= visible;
                        flags.1 |= delivery;
                    }
                }
            }
        }
    }

    pub(crate) fn store(&self, db: &Connection, message_id: &str) -> Result<bool> {
        let mut statement = db.prepare_cached(
            "INSERT INTO message_recipients (message_id,address_key,visible,delivery)
             SELECT ?1,?2,?3,?4 WHERE EXISTS (SELECT 1 FROM messages WHERE id=?1)
             ON CONFLICT (message_id,address_key) DO UPDATE SET
               visible=MAX(visible,excluded.visible),delivery=MAX(delivery,excluded.delivery)
             WHERE visible<excluded.visible OR delivery<excluded.delivery",
        )?;
        let mut changed = false;
        for (key, (visible, delivery)) in &self.0 {
            changed |= statement.execute(params![message_id, key, visible, delivery])? > 0;
        }
        Ok(changed)
    }
}

pub(crate) fn matches(
    db: &Connection,
    message_id: &str,
    account_id: &str,
) -> Result<(Vec<MatchedAlias>, bool)> {
    let mut statement = db.prepare_cached(
        "SELECT a.id,a.email FROM account_aliases a JOIN message_recipients r
         ON r.address_key=a.address_key WHERE a.account_id=?1 AND r.message_id=?2
         ORDER BY a.address_key",
    )?;
    let rows = statement.query_map([account_id, message_id], |row| {
        Ok(MatchedAlias {
            id: row.get(0)?,
            email: row.get(1)?,
        })
    })?;
    let aliases = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let primary: String = db.query_row(
        "SELECT email FROM accounts WHERE id=?1",
        [account_id],
        |row| row.get(0),
    )?;
    let visible_primary = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM message_recipients WHERE message_id=?1 AND address_key=?2 AND visible=1)",
        params![message_id, address_key(&primary)],
        |row| row.get(0),
    )?;
    Ok((aliases, visible_primary))
}

struct PendingMessage {
    rowid: i64,
    id: String,
    account_id: String,
    path: Option<String>,
    evidence: Evidence,
}

pub(crate) fn backfill(
    database: &Database,
    blobs: &BlobStore,
    limit: usize,
) -> Result<(bool, BTreeSet<String>)> {
    let mut pending = database.with_connection(|db| {
        let mut statement = db.prepare_cached(
            "SELECT m.rowid,m.id,m.account_id,m.eml_path,m.to_json,m.cc_json,m.bcc_json
             FROM recipient_backfill b JOIN messages m ON m.rowid>b.last_rowid AND m.rowid<=b.through_rowid
             WHERE b.id=1 ORDER BY m.rowid LIMIT ?1",
        )?;
        let rows = statement.query_map([limit], |row| {
            let mut evidence = Evidence::default();
            for column in 4..=6 {
                evidence.visible(&decode_addresses(&row.get::<_, String>(column)?));
            }
            Ok(PendingMessage {
                rowid: row.get(0)?, id: row.get(1)?, account_id: row.get(2)?,
                path: row.get(3)?, evidence,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    for item in &mut pending {
        if let Some(path) = &item.path {
            if let Ok(raw) = cached_headers(blobs, path) {
                item.evidence.headers(&raw);
            }
        }
    }
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let mut affected = BTreeSet::new();
        for item in &pending {
            if item.evidence.store(&transaction, &item.id)? {
                affected.insert(item.account_id.clone());
            }
        }
        let complete = pending.len() < limit;
        if complete {
            transaction.execute("DELETE FROM recipient_backfill WHERE id=1", [])?;
        } else if let Some(last) = pending.last() {
            transaction.execute(
                "UPDATE recipient_backfill SET last_rowid=?1 WHERE id=1 AND last_rowid<?1",
                [last.rowid],
            )?;
        }
        transaction.commit()?;
        Ok((complete, affected))
    })
}

const MAX_HEADER_BYTES: u64 = 512 * 1024;

fn cached_headers(blobs: &BlobStore, path: &str) -> Result<Vec<u8>> {
    let mut reader = BufReader::new(blobs.open_eml(path)?.take(MAX_HEADER_BYTES));
    let mut raw = Vec::new();
    loop {
        let start = raw.len();
        if reader.read_until(b'\n', &mut raw)? == 0 || matches!(&raw[start..], b"\r\n" | b"\n") {
            return Ok(raw);
        }
    }
}

pub(crate) async fn run_in_background(sync: Arc<MailSync>) {
    let mut affected = BTreeSet::new();
    loop {
        let database = sync.database.clone();
        let blobs = sync.blobs.clone();
        match tokio::task::spawn_blocking(move || backfill(&database, &blobs, 100)).await {
            Ok(Ok((complete, changed))) => {
                affected.extend(changed);
                if complete {
                    sync.wake_contacts();
                    for account_id in affected {
                        sync.emit(crate::events::CoreEvent::MailChanged { account_id });
                    }
                    return;
                }
            }
            Ok(Err(error)) => {
                eprintln!("Could not index recipient addresses: {error}");
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            Err(error) => {
                eprintln!("Recipient address indexing failed: {error}");
                return;
            }
        }
    }
}
