use super::{
    decode_json, outgoing_message_id, parse_address, read_draft, remove_draft, safe_message_id,
    validate_sender, Draft, SELECT_DRAFT,
};
use crate::i18n;
use crate::{
    accounts::{Account, AuthState},
    mailbox::update_unread,
    protocol::{
        imap_request, smtp_error, smtp_transport, uid_set, ImapConnection, NETWORK_TIMEOUT,
    },
    provider::AuthType,
    sync::{ensure_drafts_mailbox, expunge_uid, MailSync},
    CoreError, Result,
};
use async_imap::error::{Error as ImapError, ParseError};
use imap_proto::{AttributeValue, MessageSection, Response, SectionPath, Status};
use lettre::{address::Envelope, AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use mail_parser::MessageParser;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::time::Duration;
use uuid::Uuid;

#[cfg(test)]
mod tests;

pub(crate) fn retire_mirror_writes(db: &Connection, id: &str) -> Result<()> {
    db.execute(
        "UPDATE draft_mirrors SET retired=1,attempts=0,next_attempt_at=0
         WHERE draft_id=?1 AND retired=0",
        [id],
    )?;
    Ok(())
}

impl MailSync {
    /// The caller holds the compose asset lock and has revalidated the observed base.
    pub(crate) fn remove_observed_draft(db: &Connection, id: &str) -> Result<()> {
        remove_draft(db, id)?;
        db.execute("DELETE FROM compose_assets WHERE compose_id=?1", [id])?;
        Ok(())
    }
}

const WRITES_DUE: &str = "account_id=?1 AND revision<>synced_revision AND conflict_kind IS NULL
    AND (sync_now=1 OR last_synced_at<=unixepoch()-20)
    AND (sync_retry_revision IS NOT revision OR sync_retry_at<=unixepoch())
    AND EXISTS (SELECT 1 FROM draft_mailboxes b WHERE b.account_id=drafts.account_id)";

#[derive(Default)]
struct DraftEffects {
    changed: bool,
    refresh: bool,
}

enum DraftWrite {
    Unchanged,
    Linked,
    Refresh,
}

fn has_pending_draft_work(sync: &MailSync, account_id: &str) -> bool {
    sync.database
        .with_connection(|db| {
            Ok(db
                .prepare_cached(
                    "SELECT EXISTS(
                        SELECT 1 FROM drafts WHERE account_id=?1 AND revision<>synced_revision AND conflict_kind IS NULL
                            AND EXISTS (SELECT 1 FROM draft_mailboxes b WHERE b.account_id=drafts.account_id)
                    ) OR EXISTS(
                        SELECT 1 FROM draft_mirrors WHERE account_id=?1 AND retired=1 AND cleanup_done=0
                    ) OR EXISTS(
                        SELECT 1 FROM draft_cleanup WHERE account_id=?1
                    )",
                )?
                .query_row([account_id], |row| row.get::<_, bool>(0))?)
        })
        .unwrap_or(true)
}

pub(crate) async fn sync_drafts_in_background(sync: &MailSync, account: &Account) {
    let folder_lock = sync.folder_lock(&account.id).await;
    let mut delay = 3;
    loop {
        let notified = sync.compose_wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !has_pending_draft_work(sync, &account.id) {
            delay = 3;
            tokio::select! {
                _ = &mut notified => {}
                _ = tokio::time::sleep(Duration::from_secs(60)) => {}
            }
            continue;
        }
        let mut effects = DraftEffects::default();
        let mut connection = None;
        let result = {
            // Serialize catalog, envelope observations and writes within this account.
            let _guard = folder_lock.write().await;
            run_draft_work(sync, account, &mut connection, &mut effects).await
        };
        if effects.changed {
            sync.changed(&account.id);
        }
        if effects.refresh {
            sync.wake(Some(&account.id)).await;
        }
        if let Some(mut connection) = connection {
            let _ = imap_request(connection.session.logout()).await;
        }
        delay = if result.is_ok() {
            3
        } else {
            (delay * 2).min(60)
        };
        tokio::select! {
            _ = &mut notified => {}
            _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
        }
    }
}

async fn draft_connection<'a>(
    sync: &MailSync,
    account: &Account,
    connection: &'a mut Option<ImapConnection>,
) -> Result<&'a mut ImapConnection> {
    if connection.is_none() {
        *connection = Some(sync.accounts.imap(account).await?);
    }
    Ok(connection.as_mut().expect("IMAP session was opened"))
}

async fn run_draft_work(
    sync: &MailSync,
    account: &Account,
    connection: &mut Option<ImapConnection>,
    effects: &mut DraftEffects,
) -> Result<()> {
    let writes = sync.database.with_connection(|db| {
        // An autosave can supersede a write whose acknowledgement was lost. Keep the linked
        // base until a replacement commits, but retire abandoned attempts independently.
        db.execute(
            "UPDATE draft_mirrors AS dm SET retired=1,attempts=0,next_attempt_at=0
             WHERE account_id=?1 AND retired=0 AND NOT EXISTS (
                 SELECT 1 FROM drafts d WHERE d.id=dm.draft_id AND d.account_id=dm.account_id
                 AND ((d.remote_message_id=dm.message_id AND d.remote_folder_id=dm.folder_id)
                     OR (d.revision=dm.revision AND d.revision<>d.synced_revision AND EXISTS (
                         SELECT 1 FROM draft_mailboxes b
                         WHERE b.account_id=dm.account_id AND b.folder_id=dm.folder_id))))",
            [&account.id],
        )?;
        let mut statement = db.prepare_cached(&format!(
            "SELECT id,revision FROM drafts WHERE {WRITES_DUE} ORDER BY updated_at,id LIMIT 12"
        ))?;
        let rows = statement.query_map([&account.id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    if !writes.is_empty() {
        let session = draft_connection(sync, account, connection).await?;
        match ensure_drafts_mailbox(&sync.database, account, session).await {
            Ok(Some((folder_id, name))) => {
                for (id, revision) in &writes {
                    let session = draft_connection(sync, account, connection).await?;
                    match write_draft(sync, account, session, id, *revision, &folder_id, &name)
                        .await
                    {
                        Ok(DraftWrite::Unchanged) => {}
                        Ok(DraftWrite::Linked) => {
                            effects.changed = true;
                            effects.refresh = true;
                        }
                        Ok(DraftWrite::Refresh) => {
                            effects.refresh = true;
                            let error = CoreError::Network(
                                i18n::pick(
                                    "服务器草稿位置已变化，正在核对远端版本",
                                    "The server draft moved. Checking the remote version.",
                                )
                                .into(),
                            );
                            record_write_error(sync, account, id, *revision, &error, effects)?;
                        }
                        Err(error) => {
                            record_write_error(sync, account, id, *revision, &error, effects)?;
                            if matches!(error, CoreError::Network(_)) {
                                // A timeout can leave a command in progress on this stream.
                                *connection = None;
                            }
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(error) => {
                *connection = None;
                for (id, revision) in &writes {
                    record_write_error(sync, account, id, *revision, &error, effects)?;
                }
            }
        }
    }

    let retired = sync.database.with_connection(|db| {
        let mut statement = db.prepare_cached(
            "SELECT dm.message_id,dm.folder_id,f.name FROM draft_mirrors dm
             LEFT JOIN folders f ON f.id=dm.folder_id AND f.account_id=dm.account_id
             WHERE dm.account_id=?1 AND dm.retired=1 AND dm.cleanup_done=0 AND dm.next_attempt_at<=unixepoch()
             ORDER BY dm.next_attempt_at,dm.rowid LIMIT 12",
        )?;
        let rows = statement.query_map([&account.id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    for (message_id, folder_id, name) in retired {
        let result = if let Some(name) = name {
            let session = draft_connection(sync, account, connection).await?;
            clean_retired_mirror(sync, account, session, &message_id, &folder_id, &name).await
        } else {
            // A successful catalog removed the mailbox. Keep the suppression identity.
            Ok(())
        };
        sync.database.with_connection(|db| {
            if result.is_ok() {
                db.execute("UPDATE draft_mirrors SET cleanup_done=1 WHERE message_id=?1 AND retired=1", [&message_id])?;
            } else {
                db.execute(
                    "UPDATE draft_mirrors SET next_attempt_at=unixepoch()+min(600,20 << min(attempts,5)),
                        attempts=attempts+1 WHERE message_id=?1 AND retired=1",
                    [&message_id],
                )?;
            }
            Ok(())
        })?;
        effects.changed |= result.is_ok();
        if matches!(result, Err(CoreError::Network(_))) {
            *connection = None;
        }
    }

    let locations = sync.database.with_connection(|db| {
        let mut statement = db.prepare_cached(
            "SELECT c.folder_id,f.name,c.uidvalidity,c.uid FROM draft_cleanup c
             JOIN folders f ON f.id=c.folder_id AND f.account_id=c.account_id
             WHERE c.account_id=?1 AND c.next_attempt_at<=unixepoch()
             ORDER BY c.next_attempt_at,c.rowid LIMIT 20",
        )?;
        let rows = statement.query_map([&account.id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
                row.get::<_, u32>(3)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    for (folder_id, name, validity, uid) in locations {
        let session = draft_connection(sync, account, connection).await?;
        let result =
            clean_draft_location(sync, account, session, &folder_id, &name, validity, uid).await;
        if result.is_err() {
            sync.database.with_connection(|db| {
                db.execute(
                    "UPDATE draft_cleanup SET next_attempt_at=unixepoch()+min(600,20 << min(attempts,5)),
                        attempts=attempts+1 WHERE account_id=?1 AND folder_id=?2 AND uidvalidity=?3 AND uid=?4",
                    params![account.id, folder_id, validity, uid],
                )?;
                Ok(())
            })?;
        }
        effects.changed |= result.is_ok();
        if matches!(result, Err(CoreError::Network(_))) {
            *connection = None;
        }
    }
    Ok(())
}

fn record_write_error(
    sync: &MailSync,
    account: &Account,
    id: &str,
    revision: i64,
    error: &CoreError,
    effects: &mut DraftEffects,
) -> Result<()> {
    let delay = match error {
        CoreError::InvalidInput(_) | CoreError::NotFound(_) | CoreError::Io(_) => 60,
        _ => 15,
    };
    effects.changed |= sync.database.with_connection(|db| {
        Ok(db.execute(
            "UPDATE drafts SET sync_error=?4,
                sync_retry_at=unixepoch()+min(600,?5 << min(
                    CASE WHEN sync_retry_revision=?3 THEN sync_attempts ELSE 0 END,5)),
                sync_attempts=CASE WHEN sync_retry_revision=?3 THEN sync_attempts+1 ELSE 1 END,
                sync_retry_revision=?3
             WHERE id=?1 AND account_id=?2 AND revision=?3 AND revision<>synced_revision AND conflict_kind IS NULL",
            params![id, account.id, revision, error.to_string(), delay],
        )? != 0)
    })?;
    Ok(())
}

#[derive(PartialEq, Eq)]
struct DraftBase {
    folder_id: Option<String>,
    validity: Option<u32>,
    uid: Option<u32>,
}

impl DraftBase {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            folder_id: row.get(0)?,
            validity: row.get(1)?,
            uid: row.get(2)?,
        })
    }
}

struct MirrorWrite<'a> {
    message_id: String,
    base: DraftBase,
    id: &'a str,
    account_id: &'a str,
    folder_id: &'a str,
    revision: i64,
}

fn reserve_write<'a>(
    db: &Connection,
    id: &'a str,
    account_id: &'a str,
    folder_id: &'a str,
    revision: i64,
) -> Result<Option<MirrorWrite<'a>>> {
    let base = db.query_row(
        "SELECT remote_folder_id,remote_uidvalidity,remote_uid FROM drafts
         WHERE id=?1 AND account_id=?2 AND revision=?3 AND revision<>synced_revision AND conflict_kind IS NULL",
        params![id, account_id, revision],
        DraftBase::read,
    ).optional()?;
    let Some(base) = base else {
        return Ok(None);
    };
    let existing = db.query_row(
        "SELECT message_id FROM draft_mirrors WHERE draft_id=?1 AND account_id=?2 AND folder_id=?3
         AND revision=?4 AND retired=0 AND uid IS NULL ORDER BY rowid LIMIT 1",
        params![id, account_id, folder_id, revision],
        |row| row.get::<_, String>(0),
    ).optional()?;
    let message_id = if let Some(existing) = existing {
        existing
    } else {
        // A draft can return from the outbox with the same local revision.
        let message_id = format!("{}@draft.pipit.local", Uuid::new_v4());
        db.execute(
            "INSERT INTO draft_mirrors(message_id,draft_id,account_id,folder_id,revision) VALUES (?1,?2,?3,?4,?5)",
            params![message_id, id, account_id, folder_id, revision],
        )?;
        message_id
    };
    Ok(Some(MirrorWrite {
        message_id,
        base,
        id,
        account_id,
        folder_id,
        revision,
    }))
}

fn write_is_current(db: &Connection, write: &MirrorWrite<'_>) -> Result<bool> {
    let base = db.query_row(
        "SELECT d.remote_folder_id,d.remote_uidvalidity,d.remote_uid FROM draft_mirrors dm
         JOIN drafts d ON d.id=dm.draft_id AND d.account_id=dm.account_id AND d.revision=dm.revision
         WHERE dm.message_id=?1 AND dm.retired=0 AND d.revision<>d.synced_revision AND d.conflict_kind IS NULL",
        [&write.message_id],
        DraftBase::read,
    ).optional()?;
    Ok(base.as_ref() == Some(&write.base))
}

async fn write_draft(
    sync: &MailSync,
    account: &Account,
    connection: &mut ImapConnection,
    id: &str,
    revision: i64,
    folder_id: &str,
    name: &str,
) -> Result<DraftWrite> {
    let Some(write) = sync
        .database
        .with_connection(|db| reserve_write(db, id, &account.id, folder_id, revision))?
    else {
        return Ok(DraftWrite::Unchanged);
    };

    if let Some(uid) = write.base.uid {
        let base_name = sync.database.with_connection(|db| {
            Ok(db
                .query_row(
                    "SELECT name FROM folders WHERE account_id=?1 AND id=?2 AND selectable=1",
                    params![account.id, write.base.folder_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        })?;
        let confirmed = if let Some(base_name) = base_name {
            let validity = select_draft_folder(connection, &base_name).await?;
            Some(validity) == write.base.validity && uid_exists(connection, uid).await?
        } else {
            false
        };
        if !confirmed {
            // The envelope worker reads the full mailbox before classifying a change.
            return Ok(DraftWrite::Refresh);
        }
    }

    let mut validity = select_draft_folder(connection, name).await?;
    let mut matches = find_mirror(connection, &write.message_id).await?;
    if matches.is_empty() {
        let raw = {
            let _assets = sync.lock_compose_assets()?;
            let draft = sync.database.with_connection(|db| {
                if !write_is_current(db, &write)? {
                    return Ok(None);
                }
                Ok(db
                    .query_row(&format!("{SELECT_DRAFT} WHERE id=?1"), [id], read_draft)
                    .optional()?)
            })?;
            let Some(draft) = draft else {
                return Ok(DraftWrite::Unchanged);
            };
            let assets = sync.compose_assets(id)?;
            sync.build_message_with_assets(account, &draft, &write.message_id, true, &assets)?
                .formatted()
        };
        let content_sha256 = Sha256::digest(&raw);
        let current = sync.database.with_connection(|db| {
            if !write_is_current(db, &write)? {
                return Ok(false);
            }
            db.execute(
                "UPDATE draft_mirrors SET content_sha256=?2 WHERE message_id=?1",
                params![write.message_id, content_sha256.as_slice()],
            )?;
            Ok(true)
        })?;
        if !current {
            return Ok(DraftWrite::Unchanged);
        }
        imap_request(
            connection
                .session
                .append(name, Some("(\\Draft \\Seen)"), None, &raw),
        )
        .await?;
        validity = select_draft_folder(connection, name).await?;
        matches = find_mirror(connection, &write.message_id).await?;
    }
    if matches.is_empty() {
        return Err(CoreError::Network(
            i18n::pick(
                "服务器尚未确认草稿副本，稍后重试",
                "The server has not confirmed the draft copy. Retrying later.",
            )
            .into(),
        ));
    }
    sync.database.with_connection(|db| {
        let tx = db.transaction()?;
        let linked = commit_mirror(&tx, &write, validity, &matches)?;
        tx.commit()?;
        Ok(if linked {
            DraftWrite::Linked
        } else {
            DraftWrite::Unchanged
        })
    })
}

fn commit_mirror(
    db: &Connection,
    write: &MirrorWrite<'_>,
    validity: u32,
    matches: &[MirrorMatch],
) -> Result<bool> {
    let MirrorWrite {
        id,
        account_id,
        folder_id,
        revision,
        ..
    } = write;
    let newest = matches.last().expect("validated mirror matches");
    let current = write_is_current(db, write)?;
    db.execute(
        "UPDATE draft_mirrors SET uidvalidity=?2,uid=?3,
            retired=CASE WHEN ?4 THEN retired ELSE 1 END,cleanup_done=0,attempts=0,next_attempt_at=0
         WHERE message_id=?1",
        params![write.message_id, validity, newest.uid, current],
    )?;
    if !current {
        return Ok(false);
    }
    db.execute(
        "INSERT OR IGNORE INTO draft_cleanup(account_id,folder_id,uidvalidity,uid)
         SELECT d.account_id,d.remote_folder_id,d.remote_uidvalidity,d.remote_uid FROM drafts d
         JOIN folders f ON f.id=d.remote_folder_id AND f.account_id=d.account_id
         WHERE d.id=?1 AND d.remote_uidvalidity IS NOT NULL AND d.remote_uid IS NOT NULL
            AND (d.remote_folder_id IS NOT ?2 OR d.remote_uidvalidity IS NOT ?3 OR d.remote_uid IS NOT ?4)",
        params![id, folder_id, validity, newest.uid],
    )?;
    db.execute(
        "UPDATE draft_mirrors SET retired=1,attempts=0,next_attempt_at=0
         WHERE draft_id=?1 AND message_id<>?2 AND retired=0",
        params![id, write.message_id],
    )?;
    for duplicate in &matches[..matches.len() - 1] {
        db.execute(
            "INSERT OR IGNORE INTO draft_cleanup(account_id,folder_id,uidvalidity,uid) VALUES (?1,?2,?3,?4)",
            params![account_id, folder_id, validity, duplicate.uid],
        )?;
    }
    db.execute(
        "UPDATE drafts SET remote_folder_id=?2,remote_uidvalidity=?3,remote_uid=?4,
            remote_message_id=?5,remote_provider_id=?6,remote_cache_id=(
                SELECT m.id FROM messages m JOIN message_folders mf ON mf.message_id=m.id
                WHERE m.account_id=drafts.account_id AND mf.folder_id=?2 AND mf.uidvalidity=?3
                    AND mf.uid=?4 AND m.message_id_header=?5),
            synced_revision=?7,last_synced_at=unixepoch(),sync_now=0,sync_error=NULL,
            sync_retry_revision=NULL,sync_attempts=0,sync_retry_at=0,remote_folder_removed=0
         WHERE id=?1",
        params![
            id,
            folder_id,
            validity,
            newest.uid,
            write.message_id,
            newest.provider_id,
            revision
        ],
    )?;
    db.execute(
        "DELETE FROM draft_cleanup WHERE account_id=?1 AND folder_id=?2 AND uidvalidity=?3 AND uid=?4",
        params![account_id, folder_id, validity, newest.uid],
    )?;
    Ok(true)
}

async fn select_draft_folder(connection: &mut ImapConnection, name: &str) -> Result<u32> {
    imap_request(connection.session.select(name))
        .await?
        .uid_validity
        .filter(|value| *value != 0)
        .ok_or_else(|| {
            CoreError::Network(
                i18n::pick(
                    "服务器草稿箱没有 UIDVALIDITY",
                    "The server Drafts folder did not provide UIDVALIDITY",
                )
                .into(),
            )
        })
}

#[derive(Debug)]
struct MirrorMatch {
    uid: u32,
    provider_id: Option<String>,
}

async fn find_mirror(
    connection: &mut ImapConnection,
    message_id: &str,
) -> Result<Vec<MirrorMatch>> {
    // SEARCH HEADER is a substring query. Fetch the header to confirm the entire ID.
    if !safe_message_id(message_id) {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "无法验证服务器草稿的 Message-ID",
                "Could not verify the server draft’s Message-ID",
            )
            .into(),
        ));
    }
    let escaped = message_id.replace('\\', "\\\\").replace('"', "\\\"");
    let matches =
        imap_request(connection.search_uids(format!("HEADER Message-ID \"<{escaped}>\""))).await?;
    let mut uids: Vec<_> = matches.into_iter().collect();
    uids.sort_unstable();
    let mut verified = Vec::new();
    for batch in uids.chunks(80) {
        let found = imap_request(fetch_mirror_headers(connection, batch)).await?;
        for uid in batch {
            if let Some((header, provider_id)) = found.get(uid) {
                if header.as_deref() == Some(message_id) {
                    verified.push(MirrorMatch {
                        uid: *uid,
                        provider_id: provider_id.clone(),
                    });
                }
            } else if uid_exists(connection, *uid).await? {
                return Err(CoreError::Network(
                    i18n::pick(
                        "IMAP 未返回草稿的 Message-ID",
                        "The IMAP server did not return the draft’s Message-ID",
                    )
                    .into(),
                ));
            }
        }
    }
    Ok(verified)
}

async fn fetch_mirror_headers(
    connection: &mut ImapConnection,
    uids: &[u32],
) -> async_imap::error::Result<std::collections::HashMap<u32, (Option<String>, Option<String>)>> {
    let attributes = if connection.capabilities.has_str("X-GM-EXT-1") {
        "(UID BODY.PEEK[HEADER] X-GM-MSGID)"
    } else {
        "(UID BODY.PEEK[HEADER])"
    };
    let session = &mut connection.session;
    let tag = session
        .run_command(format!("UID FETCH {} {attributes}", uid_set(uids)))
        .await?;
    let mut found = std::collections::HashMap::new();
    while let Some(reply) = session.read_response().await? {
        match reply.parsed() {
            Response::Fetch(_, attributes) => {
                let mut uid = None;
                let mut header = None;
                let mut provider_id = None;
                for attribute in attributes {
                    match attribute {
                        AttributeValue::Uid(value) => uid = Some(*value),
                        AttributeValue::GmailMsgId(value) => provider_id = Some(value.to_string()),
                        AttributeValue::BodySection {
                            section: Some(SectionPath::Full(MessageSection::Header)),
                            data: Some(raw),
                            ..
                        } => header = Some(raw),
                        _ => {}
                    }
                }
                if let (Some(uid), Some(header)) = (uid, header) {
                    let message_id =
                        MessageParser::default()
                            .parse_headers(header)
                            .and_then(|parsed| {
                                parsed
                                    .message_id()
                                    .map(|id| id.trim().trim_matches(['<', '>']).to_owned())
                            });
                    found.insert(uid, (message_id, provider_id));
                }
            }
            Response::Done {
                tag: reply_tag,
                status,
                ..
            } if *reply_tag == tag => {
                return match status {
                    Status::Ok => Ok(found),
                    Status::No => Err(ImapError::No("UID FETCH".into())),
                    Status::Bad => Err(ImapError::Bad("UID FETCH".into())),
                    _ => Err(ImapError::ConnectionLost),
                };
            }
            Response::Data {
                status: Status::Bye,
                ..
            } => return Err(ImapError::ConnectionLost),
            _ => {}
        }
    }
    Err(ParseError::ExpectedResponseNotFound("FETCH".into()).into())
}

async fn uid_exists(connection: &mut ImapConnection, uid: u32) -> Result<bool> {
    Ok(imap_request(connection.search_uids(format!("UID {uid}")))
        .await?
        .contains(&uid))
}

async fn clean_retired_mirror(
    sync: &MailSync,
    account: &Account,
    connection: &mut ImapConnection,
    message_id: &str,
    folder_id: &str,
    name: &str,
) -> Result<()> {
    let validity = select_draft_folder(connection, name).await?;
    for matched in find_mirror(connection, message_id).await? {
        let linked = sync.database.with_connection(|db| {
            cleanup_is_linked(db, &account.id, folder_id, validity, matched.uid)
        })?;
        if linked {
            continue;
        }
        expunge_uid(connection, matched.uid).await?;
        if uid_exists(connection, matched.uid).await? {
            return Err(CoreError::Network(
                i18n::pick(
                    "服务器尚未移除草稿副本",
                    "The server has not removed the draft copy",
                )
                .into(),
            ));
        }
        finish_draft_cleanup(sync, account, folder_id, validity, matched.uid)?;
    }
    Ok(())
}

async fn clean_draft_location(
    sync: &MailSync,
    account: &Account,
    connection: &mut ImapConnection,
    folder_id: &str,
    name: &str,
    validity: u32,
    uid: u32,
) -> Result<()> {
    let linked = sync.database.with_connection(|db| {
        let linked = cleanup_is_linked(db, &account.id, folder_id, validity, uid)?;
        if linked {
            db.execute(
                "DELETE FROM draft_cleanup WHERE account_id=?1 AND folder_id=?2 AND uidvalidity=?3 AND uid=?4",
                params![account.id, folder_id, validity, uid],
            )?;
        }
        Ok(linked)
    })?;
    if linked {
        return Ok(());
    }
    if select_draft_folder(connection, name).await? == validity
        && uid_exists(connection, uid).await?
    {
        expunge_uid(connection, uid).await?;
        if uid_exists(connection, uid).await? {
            return Err(CoreError::Network(
                i18n::pick(
                    "服务器尚未移除草稿副本",
                    "The server has not removed the draft copy",
                )
                .into(),
            ));
        }
    }
    finish_draft_cleanup(sync, account, folder_id, validity, uid)
}

fn cleanup_is_linked(
    db: &Connection,
    account_id: &str,
    folder_id: &str,
    validity: u32,
    uid: u32,
) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM drafts d WHERE d.account_id=?1 AND (
            (d.remote_folder_id=?2 AND d.remote_uidvalidity=?3 AND d.remote_uid=?4)
            OR EXISTS (SELECT 1 FROM message_folders mf WHERE mf.message_id=d.conflict_message_id
                AND mf.folder_id=?2 AND mf.uidvalidity=?3 AND mf.uid=?4)))",
        params![account_id, folder_id, validity, uid],
        |row| row.get(0),
    )?)
}

fn finish_draft_cleanup(
    sync: &MailSync,
    account: &Account,
    folder_id: &str,
    validity: u32,
    uid: u32,
) -> Result<()> {
    sync.database.with_connection(|db| {
        let tx = db.transaction()?;
        tx.execute(
            "DELETE FROM message_folders WHERE folder_id=?2 AND uidvalidity=?3 AND uid=?4
             AND EXISTS (SELECT 1 FROM messages m WHERE m.id=message_folders.message_id AND m.account_id=?1)",
            params![account.id, folder_id, validity, uid],
        )?;
        tx.execute(
            "DELETE FROM draft_cleanup WHERE account_id=?1 AND folder_id=?2 AND uidvalidity=?3 AND uid=?4",
            params![account.id, folder_id, validity, uid],
        )?;
        update_unread(&tx, &account.id)?;
        tx.commit()?;
        Ok(())
    })
}

struct Work {
    id: String,
    draft: Draft,
    eml_path: String,
    accepted: bool,
    batch_id: Option<String>,
}

impl MailSync {
    pub(crate) fn record_smtp_acceptance(&self, id: &str) -> Result<()> {
        let account_id = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let (account_id, primary, draft): (String, String, Draft) = transaction
                .query_row(
                    "SELECT o.account_id,a.email,o.draft_json FROM outbox o
                     JOIN accounts a ON a.id=o.account_id WHERE o.id=?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?, decode_json(row, 2)?)),
                )
                .optional()?
                .ok_or_else(|| {
                    CoreError::NotFound(
                        i18n::pick(
                            "发件箱邮件已不存在",
                            "The message is no longer in the Outbox",
                        )
                        .into(),
                    )
                })?;
            transaction.execute(
                "UPDATE outbox SET smtp_accepted=1,state='preparing',last_error=NULL WHERE id=?1",
                [id],
            )?;
            crate::contacts::correspondence::remember_delivery(
                &transaction,
                &account_id,
                &outgoing_message_id(id),
                draft
                    .sender
                    .as_ref()
                    .map_or(&primary, |sender| &sender.email),
                draft.to.iter().chain(&draft.cc).chain(&draft.bcc),
            )?;
            transaction.commit()?;
            Ok(account_id)
        })?;
        self.changed(&account_id);
        Ok(())
    }
}

enum OutboxPoll {
    Ready(Box<Work>),
    Wait(Option<i64>),
}

pub(crate) async fn deliver_in_background(sync: &MailSync, account: &Account) {
    loop {
        let notified = sync.compose_wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let next = sync.database.with_connection(|db| {
            let has_due = db
                .prepare_cached(
                    "SELECT EXISTS(
                        SELECT 1 FROM outbox
                        WHERE account_id=?1
                          AND (
                            (state IN ('queued','retry') AND next_attempt_at<=unixepoch())
                            OR (state='holding' AND hold_until IS NOT NULL AND hold_until<=unixepoch())
                          )
                    )",
                )?
                .query_row([&account.id], |row| row.get::<_, bool>(0))?;
            if !has_due {
                let next_due: Option<i64> = db
                    .prepare_cached(
                        "SELECT MIN(due) FROM (
                            SELECT next_attempt_at AS due FROM outbox
                                WHERE account_id=?1 AND state IN ('queued','retry')
                            UNION ALL
                            SELECT hold_until AS due FROM outbox
                                WHERE account_id=?1 AND state='holding' AND hold_until IS NOT NULL
                        )",
                    )?
                    .query_row([&account.id], |row| row.get(0))?;
                return Ok(OutboxPoll::Wait(next_due));
            }
            let transaction = db.transaction()?;
            let work = transaction
                .query_row(
                    "SELECT id,draft_json,eml_path,smtp_accepted,batch_id FROM outbox
                WHERE account_id=?1
                  AND (
                    (state IN ('queued','retry') AND next_attempt_at<=unixepoch())
                    OR (state='holding' AND hold_until IS NOT NULL AND hold_until<=unixepoch())
                  )
                ORDER BY created_at,id LIMIT 1",
                    [&account.id],
                    |row| {
                        Ok(Work {
                            id: row.get(0)?,
                            draft: decode_json(row, 1)?,
                            eml_path: row.get(2)?,
                            accepted: row.get(3)?,
                            batch_id: row.get(4)?,
                        })
                    },
                )
                .optional()?;
            let Some(work) = work else {
                return Ok(OutboxPoll::Wait(None));
            };
            if let Some(batch_id) = &work.batch_id {
                transaction.execute(
                    "UPDATE outbox
                     SET state='queued',hold_until=NULL,batch_draft_json=NULL,next_attempt_at=0
                     WHERE batch_id=?1 AND state='holding'",
                    [batch_id],
                )?;
            }
            transaction.execute(
                "UPDATE outbox SET state='preparing',hold_until=NULL,batch_draft_json=NULL WHERE id=?1",
                [&work.id],
            )?;
            transaction.commit()?;
            Ok(OutboxPoll::Ready(Box::new(work)))
        });
        let work = match next {
            Ok(OutboxPoll::Ready(work)) => *work,
            Ok(OutboxPoll::Wait(next_due)) => {
                let wait = next_due
                    .map(|due| (due - chrono::Utc::now().timestamp()).clamp(1, 60) as u64)
                    .unwrap_or(60);
                tokio::select! {
                    _ = &mut notified => {}
                    _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                }
                continue;
            }
            Err(_) => {
                tokio::select! {
                    _ = &mut notified => {}
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
                continue;
            }
        };
        sync.changed(&account.id);
        if let Err((error, uncertain)) = deliver(sync, account, &work).await {
            if matches!(error, CoreError::ReauthorizationRequired(_)) {
                sync.emit(crate::events::CoreEvent::AccountsChanged);
            }
            let _ = record_delivery_failure(sync, &work.id, &error, uncertain);
        } else {
            sync.wake(Some(&account.id)).await;
        }
        sync.changed(&account.id);
    }
}

const MAX_DELIVERY_ATTEMPTS: i64 = 12;

fn record_delivery_failure(
    sync: &MailSync,
    id: &str,
    error: &CoreError,
    uncertain: bool,
) -> Result<()> {
    let retryable = !uncertain && matches!(error, CoreError::Network(_));
    let fallback_state = if uncertain { "uncertain" } else { "failed" };
    sync.database.with_connection(|db| {
        db.execute(
            "UPDATE outbox SET state=CASE WHEN ?2 AND attempts+1 < ?4 THEN 'retry' ELSE ?3 END,
             last_error=?5,attempts=attempts+1,
             next_attempt_at=unixepoch()+min(300, 3 << min(attempts, 8)) WHERE id=?1",
            params![
                id,
                retryable,
                fallback_state,
                MAX_DELIVERY_ATTEMPTS,
                error.to_string()
            ],
        )?;
        Ok(())
    })
}

async fn deliver(
    sync: &MailSync,
    account: &Account,
    work: &Work,
) -> std::result::Result<(), (CoreError, bool)> {
    let certain = |error| (error, false);
    let auto_saves_sent = account.settings.auto_saves_sent;
    if work.accepted {
        sync.record_smtp_acceptance(&work.id).map_err(certain)?;
    }
    if !work.accepted || !auto_saves_sent {
        let raw = sync.blobs.read_eml(&work.eml_path).map_err(certain)?;
        if !work.accepted {
            send_smtp(sync, account, work, &raw).await?;
            sync.record_smtp_acceptance(&work.id)
                .map_err(|error| (error, true))?;
        }
        if !auto_saves_sent {
            let mut connection = sync.accounts.imap(account).await.map_err(certain)?;
            let (_, folder) = ensure_folder(sync, &mut connection, account, "sent", "Sent")
                .await
                .map_err(certain)?;
            append_once(
                &mut connection,
                &folder,
                &outgoing_message_id(&work.id),
                "(\\Seen)",
                &raw,
            )
            .await
            .map_err(certain)?;
            let _ = imap_request(connection.session.logout()).await;
        }
    }
    sync.database
        .with_connection(|db| {
            let transaction = db.transaction()?;
            transaction.execute("DELETE FROM outbox WHERE id=?1", [&work.id])?;
            transaction.execute("DELETE FROM compose_assets WHERE compose_id=?1", [&work.id])?;
            transaction.commit()?;
            Ok(())
        })
        .map_err(certain)?;
    Ok(())
}

async fn send_smtp(
    sync: &MailSync,
    account: &Account,
    work: &Work,
    raw: &[u8],
) -> std::result::Result<(), (CoreError, bool)> {
    let certain = |error| (error, false);
    sync.database
        .with_connection(|db| validate_sender(db, account, &work.draft))
        .map_err(certain)?;
    let envelope = submission_envelope(account, &work.draft).map_err(certain)?;
    let settings = &account.settings;
    let mut secret = sync.accounts.auth_secret(account).await.map_err(certain)?;
    for refresh in [false, true] {
        let transport = smtp_transport(
            &settings.smtp,
            &settings.username,
            settings.auth_type,
            &secret,
        )
        .map_err(certain)?;
        match tokio::time::timeout(NETWORK_TIMEOUT, transport.test_connection()).await {
            Ok(Ok(true)) => {}
            Ok(Err(error)) => {
                let error = smtp_error(error);
                if matches!(error, CoreError::Authentication(_))
                    && settings.auth_type == AuthType::Oauth2
                    && !refresh
                {
                    secret = sync
                        .accounts
                        .refresh_after_rejection(account, &secret)
                        .await
                        .map_err(certain)?;
                    continue;
                }
                return Err(certain(error));
            }
            _ => {
                return Err(certain(CoreError::Network(
                    i18n::pick(
                        "当前无法连接 SMTP，邮件保存在发件箱",
                        "Could not connect to SMTP. The message is in the Outbox.",
                    )
                    .into(),
                )))
            }
        }
        match submit_smtp(sync, account, work, &transport, &envelope, raw).await {
            Ok(()) => return Ok(()),
            Err((error, false)) if matches!(error, CoreError::Authentication(_)) => {
                if settings.auth_type == AuthType::Oauth2 && !refresh {
                    secret = sync
                        .accounts
                        .refresh_after_rejection(account, &secret)
                        .await
                        .map_err(certain)?;
                    continue;
                }
                if settings.auth_type == AuthType::Password {
                    let _ = sync
                        .accounts
                        .set_auth_state(&account.id, AuthState::ReauthRequired);
                    sync.emit(crate::events::CoreEvent::AccountsChanged);
                }
                return Err(certain(error));
            }
            Err(error) => return Err(error),
        }
    }
    Err(certain(CoreError::Authentication(
        i18n::pick(
            "SMTP 登录被拒绝，请检查邮件服务商的发送设置",
            "SMTP rejected the sign-in. Check the provider’s sending settings.",
        )
        .into(),
    )))
}

fn submission_envelope(account: &Account, draft: &Draft) -> Result<Envelope> {
    let recipients = draft
        .to
        .iter()
        .chain(&draft.cc)
        .chain(&draft.bcc)
        .map(|entry| parse_address(&entry.address))
        .collect::<Result<Vec<_>>>()?;
    let sender = parse_address(&account.settings.email)?;
    Envelope::new(Some(sender), recipients).map_err(|_| {
        CoreError::InvalidInput(
            i18n::pick("请至少填写一位收件人", "Enter at least one recipient").into(),
        )
    })
}

async fn submit_smtp(
    sync: &MailSync,
    account: &Account,
    work: &Work,
    transport: &AsyncSmtpTransport<Tokio1Executor>,
    envelope: &Envelope,
    raw: &[u8],
) -> std::result::Result<(), (CoreError, bool)> {
    sync.database
        .with_connection(|db| {
            validate_sender(db, account, &work.draft)?;
            db.execute("UPDATE outbox SET state='sending' WHERE id=?1", [&work.id])?;
            Ok(())
        })
        .map_err(|error| (error, false))?;
    match tokio::time::timeout(NETWORK_TIMEOUT, transport.send_raw(envelope, raw)).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) if error.status().is_some() => {
            let error = smtp_error(error);
            if let (CoreError::InvalidInput(message), Some(sender)) = (&error, &work.draft.sender) {
                if sender.alias_id.is_some() {
                    return Err((CoreError::InvalidInput(i18n::format!(
                        "{message}。当前发件别名为 {}，请确认服务商已允许使用此地址发信，或编辑邮件并选择其他发件地址。", "{message}. You are sending as {}. Confirm that the provider allows sending from this alias, or edit the message and choose another sender address.",
                        sender.email
                    )), false));
                }
            }
            Err((error, false))
        }
        _ => Err((
            CoreError::Network(i18n::pick("SMTP 连接在发送时中断，请确认邮件是否已投递后再重试", "The SMTP connection was interrupted while sending. Check whether the message was delivered before trying again.").into()),
            true,
        )),
    }
}

async fn ensure_folder(
    sync: &MailSync,
    connection: &mut ImapConnection,
    account: &Account,
    role: &str,
    default: &str,
) -> Result<(String, String)> {
    let existing = sync.database.with_connection(|db| {
        Ok(db
            .query_row(
                "SELECT id,name FROM folders WHERE account_id=?1 AND role=?2 AND selectable=1
            ORDER BY name LIMIT 1",
                params![account.id, role],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    })?;
    if let Some(existing) = existing {
        return Ok(existing);
    }
    let delimiter: String = sync.database.with_connection(|db| {
        Ok(db
            .query_row(
                "SELECT delimiter FROM folders WHERE account_id=?1 AND delimiter IS NOT NULL AND delimiter != '' LIMIT 1",
                [&account.id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_else(|| "/".into()))
    })?;
    let mut candidates = vec![default.to_owned()];
    let nested = format!("INBOX{delimiter}{default}");
    if !candidates
        .iter()
        .any(|name| name.eq_ignore_ascii_case(&nested))
    {
        candidates.push(nested);
    }
    let mut created_name = None;
    let mut last_error = None;
    for candidate in candidates {
        match imap_request(connection.session.create(&candidate)).await {
            Ok(()) => {
                created_name = Some(candidate);
                break;
            }
            Err(error) => {
                if imap_request(connection.session.select(&candidate))
                    .await
                    .is_ok()
                {
                    created_name = Some(candidate);
                    break;
                }
                last_error = Some(error);
            }
        }
    }
    let name = created_name.ok_or_else(|| {
        last_error.unwrap_or_else(|| {
            CoreError::Network(
                i18n::pick(
                    "无法创建目标文件夹",
                    "Could not create the destination folder",
                )
                .into(),
            )
        })
    })?;
    sync.database.with_connection(|db| {
        db.execute(
            "INSERT INTO folders(id,account_id,name,display_name,role) VALUES (?1,?2,?3,?3,?4)
            ON CONFLICT(account_id,name) DO UPDATE SET role=excluded.role,selectable=1",
            params![Uuid::new_v4().to_string(), account.id, name, role],
        )?;
        Ok(db.query_row(
            "SELECT id,name FROM folders WHERE account_id=?1 AND name=?2",
            params![account.id, name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    })
}

async fn append_once(
    connection: &mut ImapConnection,
    folder: &str,
    message_id: &str,
    flags: &str,
    raw: &[u8],
) -> Result<(u32, u32)> {
    if !safe_message_id(message_id) {
        return Err(CoreError::InvalidInput(
            i18n::pick("邮件 Message-ID 无效", "Invalid message Message-ID").into(),
        ));
    }
    let selected = imap_request(connection.session.select(folder)).await?;
    let mut validity = selected.uid_validity.ok_or_else(|| {
        CoreError::Network(
            i18n::pick(
                "目标文件夹没有 UIDVALIDITY",
                "The destination folder did not provide UIDVALIDITY",
            )
            .into(),
        )
    })?;
    let present = find_mirror(connection, message_id).await?;
    if let Some(matched) = present.last() {
        return Ok((validity, matched.uid));
    }
    imap_request(connection.session.append(folder, Some(flags), None, raw)).await?;
    let refreshed = imap_request(connection.session.select(folder)).await?;
    if let Some(new_validity) = refreshed.uid_validity {
        validity = new_validity;
    }
    let present = find_mirror(connection, message_id).await?;
    let uid = present.last().map(|matched| matched.uid).ok_or_else(|| {
        CoreError::Network(
            i18n::pick(
                "正在等待服务器确认已保存的邮件副本",
                "Waiting for the server to confirm the saved copy",
            )
            .into(),
        )
    })?;
    Ok((validity, uid))
}
