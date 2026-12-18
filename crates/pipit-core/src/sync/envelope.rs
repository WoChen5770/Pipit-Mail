use super::{folder_management::RemoteFolder, MailSync};
use crate::i18n;
use crate::{
    accounts::{Account, Accounts},
    mailbox::{update_unread, MailAddress},
    protocol::{
        imap_command, imap_error, imap_request, incompatible_fetch, uid_set, ImapConnection,
        MetadataFetch, MetadataItem,
    },
    recipient_evidence::Evidence,
    CoreError, Result,
};
use async_imap::types::{Fetch, Flag, Mailbox};
use chrono::{Duration, Utc};
use futures_util::TryStreamExt;
use imap_proto::{BodyParams, BodyStructure};
use mail_parser::{DateTime, Message, MessageParser, MimeHeaders, PartType};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct Location {
    pub folder_id: String,
    pub name: String,
    pub uid: u32,
    pub uidvalidity: u32,
}

async fn sync_request<T>(
    operation: &str,
    command: impl Future<Output = async_imap::error::Result<T>>,
) -> Result<T> {
    imap_request(command)
        .await
        .map_err(|error| sync_error(operation, error))
}

fn sync_error(operation: &str, error: CoreError) -> CoreError {
    match error {
        CoreError::Network(message) => CoreError::Network(i18n::format!(
            "同步邮件时 {operation} 失败。{message}",
            "{operation} failed while syncing mail. {message}"
        )),
        error => error,
    }
}

pub(super) async fn synchronize_folder(
    sync: &MailSync,
    account: &Account,
    connection: &mut ImapConnection,
    folder: &RemoteFolder,
    mut batch_done: impl FnMut(bool),
) -> Result<Option<DraftMailboxObservation>> {
    let database = &sync.database;
    let mailbox = select_folder(connection, &folder.name).await?;
    let validity = mailbox
        .uid_validity
        .filter(|validity| *validity != 0)
        .ok_or_else(|| {
            CoreError::Network(
                i18n::pick(
                    "IMAP 文件夹未返回 UIDVALIDITY",
                    "The IMAP folder did not provide UIDVALIDITY",
                )
                .into(),
            )
        })?;
    let unchanged = folder.uidvalidity == Some(validity);
    let reset = folder.uidvalidity.is_some() && !unchanged;
    // A missing UID can remove a local draft, so even an empty draft cache needs
    // an authoritative search across the entire mailbox and its current epoch.
    let filter = if folder.drafts || account.settings.sync_window_days == 0 {
        "ALL".into()
    } else {
        let earliest = Utc::now() - Duration::days(i64::from(account.settings.sync_window_days));
        format!("SINCE {}", earliest.format("%d-%b-%Y"))
    };
    let known = database.with_connection(|db| {
        let mut statement = db.prepare(
            "SELECT uid,flags_json FROM message_folders WHERE folder_id=?1 AND uidvalidity=?2",
        )?;
        let rows = statement.query_map(params![folder.id, validity], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<HashMap<u32, String>>>()?)
    })?;
    let in_window = sync_request("UID SEARCH", connection.search_uids(&filter)).await?;
    let mut missing: Vec<_> = in_window
        .iter()
        .filter(|uid| !known.contains_key(uid))
        .copied()
        .collect();
    missing.sort_unstable_by(|a, b| b.cmp(a));
    for ids in missing.chunks(80) {
        let items = fetch_metadata(
            &sync.accounts,
            account,
            connection,
            &folder.name,
            validity,
            ids,
        )
        .await?;
        database.with_connection(|db| {
            let transaction = db.transaction()?;
            for item in &items {
                import(
                    &transaction,
                    account,
                    folder,
                    item,
                    validity,
                    reset,
                    unchanged,
                )?;
            }
            update_unread(&transaction, &account.id)?;
            transaction.commit()?;
            Ok(())
        })?;
        batch_done(!items.is_empty());
    }

    let all = if folder.drafts
        && (!missing.is_empty() || known.keys().any(|uid| !in_window.contains(uid)))
    {
        // Confirm disappearance after importing replacements discovered by the first search.
        sync_request("UID SEARCH ALL", connection.search_uids("ALL")).await?
    } else if known.is_empty() || filter == "ALL" {
        in_window
    } else {
        sync_request("UID SEARCH ALL", connection.search_uids("ALL")).await?
    };
    let flags_changed = !unchanged
        || folder.highest_modseq.is_none()
        || folder.highest_modseq != mailbox.highest_modseq;
    if flags_changed {
        let mut existing: Vec<_> = known
            .keys()
            .filter(|uid| all.contains(uid))
            .copied()
            .collect();
        existing.sort_unstable();
        let flag_query = connection.flags_query();
        for ids in existing.chunks(240) {
            let sequence = uid_set(ids);
            let items: Vec<Fetch> = sync_request(
                i18n::pick("UID FETCH（邮件标记）", "UID FETCH (message flags)"),
                async {
                    connection
                        .session
                        .uid_fetch(&sequence, flag_query)
                        .await?
                        .try_collect()
                        .await
                },
            )
            .await?;
            database.with_connection(|db| {
                let transaction = db.transaction()?;
                for item in &items {
                    let Some(uid) = item.uid else { continue; };
                    let flags = fetch_flags(item);
                    let labels = item.gmail_labels().map(|labels| serde_json::to_string(labels).unwrap_or_default());
                    if known.get(&uid) == Some(&flags.json) && labels.is_none() { continue; }
                    let message_id: Option<String> = transaction.query_row("SELECT message_id FROM message_folders
                        WHERE folder_id=?1 AND uidvalidity=?2 AND uid=?3", params![folder.id, validity, uid], |row| row.get(0)).optional()?;
                    if let Some(message_id) = message_id {
                        transaction.execute("UPDATE message_folders SET flags_json=?4,labels_json=COALESCE(?5,labels_json)
                            WHERE folder_id=?1 AND uidvalidity=?2 AND uid=?3 AND (flags_json IS NOT ?4 OR (?5 IS NOT NULL AND labels_json IS NOT ?5))",
                            params![folder.id, validity, uid, flags.json, labels])?;
                        update_flags(&transaction, &message_id, &flags)?;
                        crate::contacts::correspondence::record_with_contact_star(&transaction, &message_id)?;
                    }
                }
                transaction.commit()?;
                Ok(())
            })?;
        }
    }
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let mut removed_from_folder = HashSet::new();
        let mut remove = transaction.prepare_cached(
            "DELETE FROM message_folders WHERE folder_id=?1 AND uidvalidity=?2 AND uid=?3
             RETURNING message_id",
        )?;
        for uid in known
            .keys()
            .chain(&missing)
            .filter(|uid| !all.contains(uid))
        {
            let ids = remove.query_map(params![folder.id, validity, uid], |row| row.get::<_, String>(0))?;
            for id in ids {
                removed_from_folder.insert(id?);
            }
        }
        drop(remove);
        let mut reset = transaction.prepare_cached(
            "DELETE FROM message_folders WHERE folder_id=?1 AND uidvalidity<>?2 RETURNING message_id",
        )?;
        let ids = reset.query_map(params![folder.id, validity], |row| row.get::<_, String>(0))?;
        for id in ids {
            removed_from_folder.insert(id?);
        }
        drop(reset);
        for id in removed_from_folder {
            crate::contacts::correspondence::record_with_contact_star(&transaction, &id)?;
        }
        transaction.execute(
            "UPDATE folders SET uidvalidity=?2,highest_modseq=?3,last_uid=?4 WHERE id=?1",
            params![
                folder.id,
                validity,
                mailbox
                    .highest_modseq
                    .filter(|value| i64::try_from(*value).is_ok()),
                all.iter().max().copied().unwrap_or(0)
            ],
        )?;
        update_unread(&transaction, &account.id)?;
        transaction.commit()?;
        Ok(())
    })?;
    batch_done(false);
    Ok(folder.drafts.then(|| DraftMailboxObservation {
        folder_id: folder.id.clone(),
        validity,
        uids: all,
    }))
}

pub(super) struct DraftMailboxObservation {
    folder_id: String,
    validity: u32,
    uids: HashSet<u32>,
}

#[derive(Debug, PartialEq, Eq)]
struct DraftLink {
    validity: Option<u32>,
    uid: u32,
    cache_id: Option<String>,
    message_id: Option<String>,
    provider_id: Option<String>,
    folder_id: Option<String>,
}

impl DraftLink {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            validity: row.get(0)?,
            uid: row.get(1)?,
            cache_id: row.get(2)?,
            message_id: row.get(3)?,
            provider_id: row.get(4)?,
            folder_id: row.get(5)?,
        })
    }
}

struct ObservedDraft<'a> {
    id: String,
    uid: u32,
    message_id: Option<String>,
    provider_id: Option<String>,
    suppressed: bool,
    mailbox: &'a DraftMailboxObservation,
}

enum DraftChange<'a> {
    Relink(&'a ObservedDraft<'a>),
    Update(&'a ObservedDraft<'a>),
    Delete,
}

fn draft_observation<'a>(
    link: &DraftLink,
    original: Option<&DraftMailboxObservation>,
    observed: &'a [ObservedDraft<'a>],
    complete: bool,
) -> Option<DraftChange<'a>> {
    let same_epoch = original.is_some_and(|mailbox| link.validity == Some(mailbox.validity));
    if let Some(mailbox) = original.filter(|mailbox| same_epoch && mailbox.uids.contains(&link.uid))
    {
        if let Some(present) = observed
            .iter()
            .find(|entry| entry.mailbox.folder_id == mailbox.folder_id && entry.uid == link.uid)
        {
            if present.suppressed
                || link
                    .message_id
                    .as_ref()
                    .is_some_and(|id| present.message_id.as_ref() != Some(id))
                || link
                    .provider_id
                    .as_ref()
                    .is_some_and(|id| present.provider_id.as_ref() != Some(id))
            {
                return None;
            }
            return Some(DraftChange::Relink(present));
        }
        return None;
    }
    if !complete {
        return None;
    }
    let mut stable = observed.iter().filter(|entry| {
        !entry.suppressed && link.provider_id.is_some() && entry.provider_id == link.provider_id
    });
    if let Some(entry) = stable.next() {
        return stable
            .next()
            .is_none()
            .then_some(DraftChange::Relink(entry));
    }
    let mut matching = observed.iter().filter(|entry| {
        !entry.suppressed && link.message_id.is_some() && entry.message_id == link.message_id
    });
    if let Some(entry) = matching.next() {
        return matching
            .next()
            .is_none()
            .then_some(DraftChange::Update(entry));
    }
    // The old UID is meaningless after an epoch change without an independent identity.
    (same_epoch
        || link.folder_id.is_none()
        || link.message_id.is_some()
        || link.provider_id.is_some())
    .then_some(DraftChange::Delete)
}

pub(super) async fn reconcile_drafts(
    sync: &MailSync,
    account_id: &str,
    mailboxes: &[DraftMailboxObservation],
) -> Result<()> {
    let links = sync.database.with_connection(|db| {
        let mut statement = db.prepare_cached(
            "SELECT remote_uidvalidity,remote_uid,remote_cache_id,remote_message_id,remote_provider_id,remote_folder_id,id
             FROM drafts WHERE account_id=?1 AND remote_uid IS NOT NULL
                AND (remote_folder_id IS NOT NULL OR remote_folder_removed=1)",
        )?;
        let rows = statement.query_map([account_id], |row| {
            Ok((row.get::<_, String>(6)?, DraftLink::read(row)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    if links.is_empty() {
        return Ok(());
    }
    let observed = sync.database.with_connection(|db| {
        let mut statement = db.prepare_cached(
            "SELECT m.id,mf.uid,m.message_id_header,m.provider_message_id,
                EXISTS (SELECT 1 FROM draft_cleanup c WHERE c.account_id=m.account_id
                    AND c.folder_id=mf.folder_id AND c.uidvalidity=mf.uidvalidity AND c.uid=mf.uid)
                OR EXISTS (SELECT 1 FROM draft_mirrors dm WHERE dm.account_id=m.account_id
                    AND dm.message_id=lower(m.message_id_header) AND dm.retired=1)
             FROM message_folders mf JOIN messages m ON m.id=mf.message_id
             WHERE mf.folder_id=?1 AND mf.uidvalidity=?2 AND m.account_id=?3",
        )?;
        let mut observed = Vec::new();
        for mailbox in mailboxes {
            let rows = statement.query_map(
                params![mailbox.folder_id, mailbox.validity, account_id],
                |row| {
                    Ok(ObservedDraft {
                        id: row.get(0)?,
                        uid: row.get(1)?,
                        message_id: row.get(2)?,
                        provider_id: row.get(3)?,
                        suppressed: row.get(4)?,
                        mailbox,
                    })
                },
            )?;
            for row in rows {
                let entry = row?;
                if mailbox.uids.contains(&entry.uid) {
                    observed.push(entry);
                }
            }
        }
        Ok(observed)
    })?;
    let complete = observed.len()
        == mailboxes
            .iter()
            .map(|mailbox| mailbox.uids.len())
            .sum::<usize>();
    for (id, link) in links {
        let original = mailboxes
            .iter()
            .find(|mailbox| link.folder_id.as_ref() == Some(&mailbox.folder_id));
        if original.is_none() && link.folder_id.is_some() {
            // An unavailable or unselectable mailbox does not establish deletion.
            continue;
        }
        let Some(mut change) = draft_observation(&link, original, &observed, complete) else {
            continue;
        };
        let mut refreshed = false;
        let epoch_changed = original.is_none_or(|mailbox| link.validity != Some(mailbox.validity));
        if let DraftChange::Update(candidate) = change {
            match unchanged_draft_content(sync, account_id, &link, candidate).await {
                Ok(Some(true)) => change = DraftChange::Relink(candidate),
                // A unique exact header can relocate a draft whose old content was never
                // cached. Across a UID reset there is no evidence that its content changed.
                Ok(None) if epoch_changed => change = DraftChange::Relink(candidate),
                Ok(_) => {}
                // A verified new UID in the same epoch already establishes replacement.
                Err(_) if !epoch_changed => {}
                Err(error) => {
                    refreshed |=
                        record_draft_observation_error(sync, &id, account_id, &link, &error)?;
                    if refreshed {
                        sync.changed(account_id);
                    }
                    continue;
                }
            }
        }
        let (changed, adopt) = apply_draft_observation(sync, &id, account_id, &link, change)?;
        refreshed |= changed;
        if let Some(message_id) = adopt {
            if let Err(error) = sync.adopt_remote_draft(&id, &message_id).await {
                refreshed |= record_draft_observation_error(sync, &id, account_id, &link, &error)?;
            }
        }
        if refreshed {
            sync.changed(account_id);
        }
    }
    Ok(())
}

async fn unchanged_draft_content(
    sync: &MailSync,
    account_id: &str,
    link: &DraftLink,
    candidate: &ObservedDraft<'_>,
) -> Result<Option<bool>> {
    let (cached, digest) = sync.database.with_connection(|db| {
        let cached: Option<String> = db
            .query_row(
                "SELECT eml_path FROM messages WHERE id=?1 AND account_id=?2",
                params![link.cache_id, account_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let digest: Option<Vec<u8>> = db.query_row(
            "SELECT content_sha256 FROM draft_mirrors WHERE message_id=lower(?1) AND account_id=?2",
            params![link.message_id, account_id],
            |row| row.get::<_, Option<Vec<u8>>>(0),
        ).optional()?.flatten();
        Ok((cached, digest))
    })?;
    let digest = cached
        .and_then(|path| sync.blobs.read_eml(&path).ok())
        .map(|raw| Sha256::digest(raw).to_vec())
        .or(digest);
    let Some(digest) = digest else {
        return Ok(None);
    };
    let raw = sync.raw_message(&candidate.id).await?;
    Ok(Some(Sha256::digest(raw).as_slice() == digest))
}

fn apply_draft_observation(
    sync: &MailSync,
    id: &str,
    account_id: &str,
    expected: &DraftLink,
    change: DraftChange<'_>,
) -> Result<(bool, Option<String>)> {
    let _assets = sync.lock_compose_assets()?;
    sync.database.with_connection(|db| {
        let tx = db.transaction()?;
        let state = tx.query_row(
            "SELECT remote_uidvalidity,remote_uid,remote_cache_id,remote_message_id,remote_provider_id,remote_folder_id,
                    editing, (revision<>synced_revision OR recipient_input_json<>'{}'), conflict_kind IS NOT NULL
             FROM drafts WHERE id=?1 AND account_id=?2 AND remote_folder_id IS ?3 AND remote_uid IS NOT NULL",
            params![id, account_id, expected.folder_id],
            |row| Ok((DraftLink::read(row)?, row.get::<_, bool>(6)?, row.get::<_, bool>(7)?, row.get::<_, bool>(8)?)),
        ).optional()?;
        let Some((current, editing, dirty, conflicted)) = state else { return Ok((false, None)); };
        if &current != expected {
            return Ok((false, None));
        }
        if let DraftChange::Relink(entry) | DraftChange::Update(entry) = change {
            let owned_elsewhere: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM drafts d WHERE d.account_id=?1 AND d.id<>?2 AND (
                    d.remote_cache_id=?3 OR d.conflict_message_id=?3
                    OR (d.remote_folder_id=?4 AND d.remote_uidvalidity=?5 AND d.remote_uid=?6)))",
                params![account_id, id, entry.id, entry.mailbox.folder_id, entry.mailbox.validity, entry.uid],
                |row| row.get(0),
            )?;
            if owned_elsewhere {
                return Ok((false, None));
            }
        }
        let result = match change {
            DraftChange::Relink(entry) => {
                let changed = tx.execute(
                    "UPDATE drafts SET remote_cache_id=?2,remote_uidvalidity=?3,remote_uid=?4,
                        remote_message_id=?5,remote_provider_id=?6,
                        remote_folder_id=?7,remote_folder_removed=0,
                        sync_error=CASE WHEN conflict_kind IS NOT NULL THEN NULL ELSE sync_error END,
                        conflict_kind=NULL,conflict_message_id=NULL
                     WHERE id=?1 AND (remote_cache_id IS NOT ?2 OR remote_uidvalidity IS NOT ?3
                        OR remote_uid IS NOT ?4 OR remote_message_id IS NOT ?5 OR remote_provider_id IS NOT ?6
                        OR remote_folder_id IS NOT ?7 OR conflict_kind IS NOT NULL)",
                    params![id, entry.id, entry.mailbox.validity, entry.uid,
                        entry.message_id, entry.provider_id, entry.mailbox.folder_id],
                )?;
                (changed != 0, None)
            }
            DraftChange::Update(entry) if dirty || conflicted => {
                (record_draft_conflict(&tx, id, "update", Some(&entry.id))?, None)
            }
            DraftChange::Delete if dirty || conflicted => {
                (record_draft_conflict(&tx, id, "delete", None)?, None)
            }
            _ if editing => (false, None),
            DraftChange::Update(entry) => (false, Some(entry.id.clone())),
            DraftChange::Delete => {
                MailSync::remove_observed_draft(&tx, id)?;
                (true, None)
            }
        };
        tx.commit()?;
        Ok(result)
    })
}

fn record_draft_conflict(
    db: &Connection,
    id: &str,
    kind: &str,
    message_id: Option<&str>,
) -> Result<bool> {
    Ok(db.execute(
        "UPDATE drafts SET conflict_kind=?2,conflict_message_id=?3,sync_error=NULL
         WHERE id=?1 AND (conflict_kind IS NOT ?2 OR conflict_message_id IS NOT ?3)",
        params![id, kind, message_id],
    )? != 0)
}

fn record_draft_observation_error(
    sync: &MailSync,
    id: &str,
    account_id: &str,
    link: &DraftLink,
    error: &CoreError,
) -> Result<bool> {
    sync.database.with_connection(|db| {
        Ok(db.execute(
            "UPDATE drafts SET sync_error=?8
             WHERE id=?1 AND account_id=?2 AND remote_folder_id IS ?3 AND remote_uidvalidity IS ?4
                AND remote_uid=?5 AND remote_cache_id IS ?6 AND remote_message_id IS ?7
                AND conflict_kind IS NULL AND editing=0 AND sync_error IS NOT ?8",
            params![
                id,
                account_id,
                link.folder_id,
                link.validity,
                link.uid,
                link.cache_id,
                link.message_id,
                error.to_string()
            ],
        )? != 0)
    })
}

async fn select_folder(connection: &mut ImapConnection, folder: &str) -> Result<Mailbox> {
    if connection.capabilities.has_str("CONDSTORE") {
        sync_request(
            "SELECT (CONDSTORE)",
            connection.session.select_condstore(folder),
        )
        .await
    } else {
        sync_request("SELECT", connection.session.select(folder)).await
    }
}

async fn fetch_metadata(
    accounts: &Accounts,
    account: &Account,
    connection: &mut ImapConnection,
    folder: &str,
    validity: u32,
    ids: &[u32],
) -> Result<Vec<MetadataItem>> {
    loop {
        let result = imap_command(connection.fetch_metadata(ids)).await;
        match result {
            Ok(items) => return Ok(items),
            Err(error) => {
                let incompatible = incompatible_fetch(&error);
                let mode = connection.metadata_fetch;
                let (fallback, delivery_headers) = if connection.fetch_delivery_headers
                    && !matches!(mode, MetadataFetch::Headers)
                    && (incompatible
                        || matches!(
                            error,
                            async_imap::error::Error::Bad(_) | async_imap::error::Error::No(_)
                        )) {
                    (mode, false)
                } else if let Some(fallback) = mode.fallback().filter(|_| incompatible) {
                    (fallback, true)
                } else {
                    return Err(sync_error(
                        i18n::pick("UID FETCH（邮件元数据）", "UID FETCH (message metadata)"),
                        imap_error(error),
                    ));
                };
                // The decoder leaves the bad response buffered. Reconnect before issuing another command.
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    connection.session.get_mut().shutdown(),
                )
                .await;
                *connection = accounts.imap(account).await?;
                connection.metadata_fetch = fallback;
                connection.fetch_delivery_headers = delivery_headers;
                if select_folder(connection, folder).await?.uid_validity != Some(validity) {
                    return Err(CoreError::Network(
                        i18n::pick(
                            "IMAP 文件夹已变化，将重新同步",
                            "The IMAP folder changed and will be synced again",
                        )
                        .into(),
                    ));
                }
            }
        }
    }
}

struct Flags {
    read: bool,
    starred: bool,
    json: String,
}

fn fetch_flags(item: &Fetch) -> Flags {
    let flags: Vec<_> = item.flags().collect();
    let names: Vec<_> = flags
        .iter()
        .map(|flag| match flag {
            Flag::Seen => "\\Seen",
            Flag::Answered => "\\Answered",
            Flag::Flagged => "\\Flagged",
            Flag::Deleted => "\\Deleted",
            Flag::Draft => "\\Draft",
            Flag::Recent => "\\Recent",
            Flag::MayCreate => "\\*",
            Flag::Custom(name) => name.as_ref(),
        })
        .collect();
    Flags {
        read: flags.contains(&Flag::Seen),
        starred: flags.contains(&Flag::Flagged),
        json: serde_json::to_string(&names).unwrap_or_default(),
    }
}

fn update_flags(db: &Connection, message_id: &str, flags: &Flags) -> Result<()> {
    db.prepare_cached(
        "UPDATE messages SET
        is_read=CASE WHEN NOT EXISTS (SELECT 1 FROM pending_ops WHERE message_id=?1 AND kind='read') THEN ?2 ELSE is_read END,
        is_starred=CASE WHEN NOT EXISTS (SELECT 1 FROM pending_ops WHERE message_id=?1 AND kind='star') THEN ?3 ELSE is_starred END
        WHERE id=?1 AND (is_read IS NOT ?2 OR is_starred IS NOT ?3)",
    )?
    .execute(params![message_id, flags.read, flags.starred])?;
    Ok(())
}

fn import(
    db: &Connection,
    account: &Account,
    folder: &RemoteFolder,
    fetched: &MetadataItem,
    validity: u32,
    reset: bool,
    unchanged: bool,
) -> Result<()> {
    let item = &fetched.fetch;
    let Some(uid) = item.uid else {
        return Ok(());
    };
    let Some(metadata) = Metadata::from_fetch(item) else {
        return Ok(());
    };
    let (provider_id, labels) = ImapConnection::gmail_metadata(item);
    let date = item
        .internal_date()
        .map(|date| date.timestamp())
        .or(metadata.date)
        .unwrap_or_else(|| Utc::now().timestamp());
    let flags = fetch_flags(item);
    let arrival_at =
        (folder.inbox && unchanged && uid > folder.last_uid).then(|| Utc::now().timestamp_millis());
    let existing: Option<String> = db
        .prepare_cached(
            "SELECT id FROM messages m WHERE m.account_id=?1 AND (
        (?2 IS NOT NULL AND m.provider_message_id=?2) OR (?3 IS NOT NULL AND m.message_id_header=?3 AND
            (m.move_to=?4 OR (m.date=?5 AND ?6 AND EXISTS (SELECT 1 FROM message_folders mf
                WHERE mf.message_id=m.id AND mf.folder_id=?4 AND mf.uidvalidity<>?7)))))
        ORDER BY m.provider_message_id IS NULL LIMIT 1",
        )?
        .query_row(
            params![account.id, provider_id, metadata.message_id, folder.id, date, reset && !folder.drafts, validity],
            |row| row.get(0),
        )
        .optional()?;
    let id = if let Some(id) = existing {
        update_flags(db, &id, &flags)?;
        if let Some(arrived_at) = arrival_at {
            db.prepare_cached(
                "UPDATE messages SET is_arrival=1,ai_arrived_at=COALESCE(ai_arrived_at,?2)
                WHERE id=?1 AND rule_evaluated=0 AND move_to IS NULL",
            )?
            .execute(params![id, arrived_at])?;
        }
        id
    } else {
        let id = Uuid::new_v4().to_string();
        let recipients =
            |list: &[MailAddress]| serde_json::to_string(list).unwrap_or_else(|_| "[]".into());
        db.prepare_cached(
            "INSERT INTO messages(id,account_id,provider_message_id,message_id_header,subject,
            sender_name,sender_address,to_json,cc_json,bcc_json,reply_to_json,date,is_read,is_starred,is_arrival,ai_arrived_at)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
        )?
        .execute(params![id, account.id, provider_id, metadata.message_id, metadata.subject,
                metadata.sender.name, metadata.sender.address, recipients(&metadata.to),
                recipients(&metadata.cc), recipients(&metadata.bcc), recipients(&metadata.reply_to),
                date, flags.read, flags.starred, arrival_at.is_some(), arrival_at])?;
        id
    };
    let mut evidence = Evidence::default();
    evidence.visible(metadata.to.iter().chain(&metadata.cc).chain(&metadata.bcc));
    for headers in fetched.headers() {
        evidence.headers(headers);
    }
    evidence.store(db, &id)?;
    db.prepare_cached(
        "INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity,flags_json,labels_json)
        VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(message_id,folder_id) DO UPDATE SET
        uid=excluded.uid,uidvalidity=excluded.uidvalidity,flags_json=excluded.flags_json,labels_json=excluded.labels_json",
    )?
    .execute(params![id, folder.id, uid, validity, flags.json, serde_json::to_string(&labels).unwrap_or_else(|_| "[]".into())])?;
    if let Some(message_id) = &metadata.message_id {
        // A server can finish an APPEND after the session responsible for it is gone.
        db.prepare_cached(
            "UPDATE draft_mirrors SET cleanup_done=0,attempts=0,next_attempt_at=0
             WHERE message_id=lower(?1) AND account_id=?2 AND folder_id=?3 AND retired=1 AND cleanup_done=1",
        )?
        .execute(params![message_id, account.id, folder.id])?;
    }
    if let Some(structure) = item.bodystructure() {
        let mut attachments = Vec::new();
        attachment_parts(structure, "", &mut attachments);
        store_attachment_parts(db, &id, &attachments)?;
    }
    let _ = crate::contacts::correspondence::record_with_contact_star(db, &id)?;
    Ok(())
}

struct Metadata {
    message_id: Option<String>,
    date: Option<i64>,
    subject: String,
    sender: MailAddress,
    to: Vec<MailAddress>,
    cc: Vec<MailAddress>,
    bcc: Vec<MailAddress>,
    reply_to: Vec<MailAddress>,
}

impl Metadata {
    fn from_fetch(item: &Fetch) -> Option<Self> {
        if let Some(envelope) = item.envelope() {
            let message_id = envelope.message_id.as_deref().map(String::from_utf8_lossy);
            let date = envelope.date.as_deref().map(String::from_utf8_lossy);
            return Some(Self {
                message_id: normalized_message_id(message_id.as_deref()),
                date: date
                    .as_deref()
                    .and_then(DateTime::parse_rfc822)
                    .map(|date| date.to_timestamp()),
                subject: decode_header(envelope.subject.as_deref().unwrap_or_default()),
                sender: envelope_addresses(&envelope.from)
                    .into_iter()
                    .next()
                    .unwrap_or_default(),
                to: envelope_addresses(&envelope.to),
                cc: envelope_addresses(&envelope.cc),
                bcc: envelope_addresses(&envelope.bcc),
                reply_to: envelope_addresses(&envelope.reply_to),
            });
        }
        Self::from_headers(item.header()?)
    }

    fn from_headers(headers: &[u8]) -> Option<Self> {
        let message = MessageParser::default().parse_headers(headers)?;
        Some(Self {
            message_id: normalized_message_id(message.message_id()),
            date: message.date().map(DateTime::to_timestamp),
            subject: message.subject().unwrap_or_default().into(),
            sender: header_addresses(message.from())
                .into_iter()
                .next()
                .unwrap_or_default(),
            to: header_addresses(message.to()),
            cc: header_addresses(message.cc()),
            bcc: header_addresses(message.bcc()),
            reply_to: header_addresses(message.reply_to()),
        })
    }
}

fn normalized_message_id(value: Option<&str>) -> Option<String> {
    value
        .map(|id| id.trim().trim_matches(['<', '>']).to_owned())
        .filter(|id| !id.is_empty())
}

fn header_addresses(value: Option<&mail_parser::Address<'_>>) -> Vec<MailAddress> {
    value
        .into_iter()
        .flat_map(|value| value.iter())
        .filter_map(|address| {
            Some(MailAddress {
                name: address.name.as_deref().unwrap_or_default().into(),
                address: address.address.as_deref()?.into(),
            })
        })
        .collect()
}

fn envelope_addresses(values: &Option<Vec<imap_proto::Address<'_>>>) -> Vec<MailAddress> {
    values
        .iter()
        .flatten()
        .filter_map(|entry| {
            Some(MailAddress {
                name: decode_header(entry.name.as_deref().unwrap_or_default()),
                address: format!(
                    "{}@{}",
                    String::from_utf8_lossy(entry.mailbox.as_deref()?),
                    String::from_utf8_lossy(entry.host.as_deref()?)
                ),
            })
        })
        .collect()
}

fn decode_header(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    // Unfold RFC 5322 folding whitespace (CRLF/LF followed by SP or HTAB) before MIME decoding,
    // while still rejecting bare line breaks that could inject extra headers.
    let mut unfolded = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i] == b'\r' && data.get(i + 1) == Some(&b'\n') {
            if matches!(data.get(i + 2), Some(b' ' | b'\t')) {
                unfolded.push(b' ');
                i += 3;
                while matches!(data.get(i), Some(b' ' | b'\t')) {
                    i += 1;
                }
                continue;
            }
            return String::from_utf8_lossy(data).trim().into();
        }
        if data[i] == b'\n' {
            if matches!(data.get(i + 1), Some(b' ' | b'\t')) {
                unfolded.push(b' ');
                i += 2;
                while matches!(data.get(i), Some(b' ' | b'\t')) {
                    i += 1;
                }
                continue;
            }
            return String::from_utf8_lossy(data).trim().into();
        }
        if data[i] == b'\r' {
            return String::from_utf8_lossy(data).trim().into();
        }
        unfolded.push(data[i]);
        i += 1;
    }
    if !unfolded.windows(2).any(|window| window == b"=?") {
        let text = String::from_utf8(unfolded)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
        let trimmed = text.trim();
        return if trimmed.len() == text.len() {
            text
        } else {
            trimmed.to_owned()
        };
    }
    let raw = [b"Subject: ".as_slice(), &unfolded, b"\r\n\r\n"].concat();
    MessageParser::default()
        .parse(&raw)
        .and_then(|message| message.subject().map(str::to_owned))
        .unwrap_or_else(|| String::from_utf8_lossy(&unfolded).into_owned())
}

struct AttachmentPart {
    part_id: String,
    filename: String,
    mime_type: String,
    size: u64,
    content_id: Option<String>,
}

fn attachment_parts(structure: &BodyStructure<'_>, prefix: &str, output: &mut Vec<AttachmentPart>) {
    let (common, other) = match structure {
        BodyStructure::Multipart { common, bodies, .. } => {
            for (index, body) in bodies.iter().enumerate() {
                let part = if prefix.is_empty() {
                    (index + 1).to_string()
                } else {
                    format!("{prefix}.{}", index + 1)
                };
                attachment_parts(body, &part, output);
            }
            if let Some(disposition) = &common.disposition {
                if !prefix.is_empty() && disposition.ty.eq_ignore_ascii_case("attachment") {
                    let filename =
                        parameter(&disposition.params, "filename").unwrap_or_else(|| {
                            format!("{} {prefix}", i18n::pick("附件", "Attachment"))
                        });
                    output.push(AttachmentPart {
                        part_id: prefix.into(),
                        filename,
                        mime_type: format!("multipart/{}", common.ty.subtype.to_ascii_lowercase()),
                        size: 0,
                        content_id: None,
                    });
                }
            }
            return;
        }
        BodyStructure::Basic { common, other, .. }
        | BodyStructure::Text { common, other, .. }
        | BodyStructure::Message { common, other, .. } => (common, other),
    };
    let part_id = if prefix.is_empty() { "1" } else { prefix };
    let filename = common
        .disposition
        .as_ref()
        .and_then(|disposition| parameter(&disposition.params, "filename"))
        .or_else(|| parameter(&common.ty.params, "name"));
    let attachment = common
        .disposition
        .as_ref()
        .is_some_and(|item| item.ty.eq_ignore_ascii_case("attachment"));
    if filename.is_none() && !attachment && common.ty.ty.eq_ignore_ascii_case("text") {
        return;
    }
    output.push(AttachmentPart {
        part_id: part_id.into(),
        filename: filename.unwrap_or_else(|| {
            let label = i18n::pick("附件", "Attachment");
            if common.ty.ty.eq_ignore_ascii_case("message") {
                format!("{label} {part_id}.eml")
            } else {
                format!("{label} {part_id}")
            }
        }),
        mime_type: format!(
            "{}/{}",
            common.ty.ty.to_ascii_lowercase(),
            common.ty.subtype.to_ascii_lowercase()
        ),
        size: u64::from(other.octets),
        content_id: other
            .id
            .as_deref()
            .map(|id| id.trim_matches(['<', '>']).into()),
    });
}

fn store_attachment_parts(db: &Connection, id: &str, attachments: &[AttachmentPart]) -> Result<()> {
    if attachments.is_empty() {
        return Ok(());
    }
    let mut insert = db.prepare_cached(
        "INSERT INTO attachments(id,message_id,part_id,filename,mime_type,size,content_id)
            VALUES (?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(message_id,part_id) DO NOTHING",
    )?;
    for attachment in attachments {
        insert.execute(params![
            Uuid::new_v4().to_string(),
            id,
            attachment.part_id,
            attachment.filename,
            attachment.mime_type,
            attachment.size,
            attachment.content_id
        ])?;
    }
    db.prepare_cached("UPDATE messages SET has_attachments=1 WHERE id=?1 AND has_attachments=0")?
        .execute([id])?;
    Ok(())
}

pub(super) fn index_cached_attachments(
    db: &Connection,
    id: &str,
    message: &Message<'_>,
) -> Result<()> {
    let mut attachments = Vec::new();
    cached_attachment_parts(message, 0, "", &mut attachments);
    store_attachment_parts(db, id, &attachments)
}

fn cached_attachment_parts(
    message: &Message<'_>,
    index: u32,
    prefix: &str,
    output: &mut Vec<AttachmentPart>,
) {
    let Some(part) = message.part(index) else {
        return;
    };
    let explicit = part
        .content_disposition()
        .is_some_and(|value| value.is_attachment());
    if let PartType::Multipart(children) = &part.body {
        for (index, child) in children.iter().enumerate() {
            let id = if prefix.is_empty() {
                (index + 1).to_string()
            } else {
                format!("{prefix}.{}", index + 1)
            };
            cached_attachment_parts(message, *child, &id, output);
        }
        if prefix.is_empty() || !explicit {
            return;
        }
    }
    let filename = part.attachment_name();
    if filename.is_none() && !explicit && matches!(part.body, PartType::Text(_) | PartType::Html(_))
    {
        return;
    }
    let part_id = if prefix.is_empty() { "1" } else { prefix };
    let mime_type = part
        .content_type()
        .map(|ty| {
            format!(
                "{}/{}",
                ty.ctype().to_ascii_lowercase(),
                ty.subtype().unwrap_or("octet-stream").to_ascii_lowercase()
            )
        })
        .unwrap_or_else(|| "application/octet-stream".into());
    let filename = filename.map(str::to_owned).unwrap_or_else(|| {
        let label = i18n::pick("附件", "Attachment");
        if matches!(part.body, PartType::Message(_)) {
            format!("{label} {part_id}.eml")
        } else {
            format!("{label} {part_id}")
        }
    });
    let size = match &part.body {
        PartType::Multipart(_) => u64::from(part.offset_end.saturating_sub(part.offset_body)),
        PartType::Message(message) => message.raw_message().len() as u64,
        _ => part.contents().len() as u64,
    };
    output.push(AttachmentPart {
        part_id: part_id.into(),
        filename,
        mime_type,
        size,
        content_id: part
            .content_id()
            .map(|id| id.trim_matches(['<', '>']).into()),
    });
}

fn parameter(parameters: &BodyParams<'_>, key: &str) -> Option<String> {
    let parameters = parameters.as_ref()?;
    // Use the MIME parser for RFC 2231 extended values and continuation segments.
    let header = parameters
        .iter()
        .filter(|(name, _)| {
            name.eq_ignore_ascii_case(key)
                || name.to_ascii_lowercase().starts_with(&format!("{key}*"))
        })
        .filter(|(name, _)| {
            name.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'*')
        })
        .map(|(name, value)| {
            format!(
                "; {}=\"{}\"",
                name,
                value
                    .replace(['\r', '\n'], "")
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
            )
        })
        .collect::<String>();
    if header.is_empty() {
        return None;
    }
    let raw = format!("Content-Type: application/octet-stream{header}\r\n\r\n");
    use mail_parser::MimeHeaders;
    MessageParser::default()
        .parse(raw.as_bytes())
        .and_then(|message| {
            message
                .content_type()?
                .attribute(key)
                .map(|value| decode_header(value.as_bytes()))
        })
}

pub(crate) fn locations(db: &Connection, id: &str) -> Result<Vec<Location>> {
    let mut statement = db.prepare(
        "SELECT f.id,f.name,mf.uid,mf.uidvalidity FROM message_folders mf
        JOIN folders f ON f.id=mf.folder_id WHERE mf.message_id=?1
        ORDER BY f.role IS NOT 'inbox',f.name",
    )?;
    let rows = statement.query_map([id], |row| {
        Ok(Location {
            folder_id: row.get(0)?,
            name: row.get(1)?,
            uid: row.get(2)?,
            uidvalidity: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        aliases::{self, AccountAlias},
        mailbox::{self, MailFilter, MailListRequest, MailListScope, MailView},
        protocol::{metadata_items, tests::serve_commands},
        workflow_tests::Fixture,
    };
    use async_imap::Client;
    use tokio::io::duplex;

    #[tokio::test]
    async fn draft_reconciliation_searches_entire_mailbox_with_empty_cache() {
        use crate::{discovery::tests::tls_fixture, protocol::tests::connect_fixture};
        use tokio::net::TcpListener;

        let fixture = Fixture::new();
        let (account_id, _) = fixture.account("generic");
        let account = fixture.sync.accounts.get(&account_id).unwrap();
        assert_ne!(account.settings.sync_window_days, 0);
        let id = Uuid::new_v4().to_string();
        fixture.database.with_connection(|db| {
            db.execute("INSERT INTO folders(id,account_id,name,role,uidvalidity)
                VALUES ('draft-test',?1,'Drafts','drafts',10)", [&account_id])?;
            db.execute("INSERT INTO drafts(id,account_id,synced_revision,remote_folder_id,remote_uidvalidity,remote_uid,remote_message_id)
                VALUES (?1,?2,1,'draft-test',10,7,'old@example.test')",
                params![id, account_id])?;
            Ok(())
        }).unwrap();
        let folder = RemoteFolder {
            id: "draft-test".into(),
            name: "Drafts".into(),
            uidvalidity: Some(10),
            highest_modseq: None,
            last_uid: 7,
            inbox: false,
            drafts: true,
        };
        const SELECT: (&str, &str, &str) = (
            r#"SELECT "Drafts""#,
            "* 1 EXISTS\r\n* OK [UIDVALIDITY 10] valid\r\n",
            "OK selected",
        );
        const FOUND: (&str, &str, &str) = ("UID SEARCH ALL", "* SEARCH 7\r\n", "OK found");
        const EMPTY: (&str, &str, &str) = ("UID SEARCH ALL", "* SEARCH\r\n", "OK found");
        let observe = async |commands: &[(&str, &str, &str)]| -> Result<()> {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (tls, acceptor) = tls_fixture();
            let mut script = vec![
                (
                    "CAPABILITY",
                    "* CAPABILITY IMAP4rev1\r\n",
                    "OK capabilities",
                ),
                SELECT,
            ];
            script.extend_from_slice(commands);
            let server = async {
                let (stream, _) = listener.accept().await.unwrap();
                serve_commands(acceptor.accept(stream).await.unwrap(), &script).await;
            };
            let client = async {
                let mut connection = connect_fixture(port, tls).await;
                connection.metadata_fetch = MetadataFetch::Envelope;
                connection.fetch_delivery_headers = false;
                let mailbox =
                    synchronize_folder(&fixture.sync, &account, &mut connection, &folder, |_| {})
                        .await?
                        .unwrap();
                reconcile_drafts(&fixture.sync, &account_id, &[mailbox]).await
            };
            tokio::time::timeout(std::time::Duration::from_secs(8), async {
                tokio::join!(server, client).1
            })
            .await
            .unwrap()
        };
        let local = || {
            fixture.database.with_connection(|db| {
                Ok(db
                    .query_row(
                        "SELECT remote_cache_id FROM drafts WHERE id=?1",
                        [&id],
                        |row| row.get::<_, Option<String>>(0),
                    )?
                    .is_some())
            })
        };
        let fetch = (
            "UID FETCH 7 (UID FLAGS INTERNALDATE ENVELOPE)",
            concat!("* 1 FETCH (UID 7 FLAGS (\\Draft) INTERNALDATE \"01-Jan-2000 00:00:00 +0000\" ",
                    "ENVELOPE (NIL \"Old draft\" NIL NIL NIL NIL NIL NIL NIL \"<old@example.test>\"))\r\n"),
            "OK fetched",
        );
        observe(&[FOUND, fetch, FOUND]).await.unwrap();
        assert!(local().unwrap());
        assert!(matches!(
            observe(&[("UID SEARCH ALL", "* SEARCH\r\n", "NO search failed")]).await,
            Err(CoreError::Network(_))
        ));
        assert!(local().unwrap());
        observe(&[EMPTY, EMPTY]).await.unwrap();
        assert!(local().is_err());
    }

    #[tokio::test]
    async fn draft_observation_defers_active_editor_and_protects_unfinished_addresses() {
        let fixture = Fixture::new();
        let (account_id, folder_id) = fixture.account("generic");
        fixture
            .database
            .with_connection(|db| {
                db.execute(
                    "INSERT INTO drafts(id,account_id,synced_revision,editing,recipient_input_json,
                    remote_folder_id,remote_uidvalidity,remote_uid)
                VALUES ('editing',?1,1,1,'{}',?2,10,1),
                       ('unfinished',?1,1,0,?3,?2,10,2)",
                    params![account_id, folder_id, r#"{"to":"somebody@"}"#],
                )?;
                Ok(())
            })
            .unwrap();
        let empty = DraftMailboxObservation {
            folder_id,
            validity: 11,
            uids: HashSet::new(),
        };
        reconcile_drafts(&fixture.sync, &account_id, std::slice::from_ref(&empty))
            .await
            .unwrap();
        fixture
            .database
            .with_connection(|db| {
                let preserved: i64 = db.query_row(
                    "SELECT count(*) FROM drafts WHERE conflict_kind IS NULL",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(preserved, 2);
                Ok(())
            })
            .unwrap();
        let empty = DraftMailboxObservation {
            validity: 10,
            ..empty
        };
        reconcile_drafts(&fixture.sync, &account_id, std::slice::from_ref(&empty))
            .await
            .unwrap();
        fixture
            .database
            .with_connection(|db| {
                let editing: Option<String> = db.query_row(
                    "SELECT conflict_kind FROM drafts WHERE id='editing'",
                    [],
                    |row| row.get(0),
                )?;
                let unfinished: String = db.query_row(
                    "SELECT conflict_kind FROM drafts WHERE id='unfinished'",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(editing, None);
                assert_eq!(unfinished, "delete");
                db.execute("UPDATE drafts SET editing=0 WHERE id='editing'", [])?;
                Ok(())
            })
            .unwrap();
        reconcile_drafts(&fixture.sync, &account_id, &[empty])
            .await
            .unwrap();
        fixture
            .database
            .with_connection(|db| {
                let remaining: String =
                    db.query_row("SELECT id FROM drafts", [], |row| row.get(0))?;
                assert_eq!(remaining, "unfinished");
                Ok(())
            })
            .unwrap();
    }

    #[tokio::test]
    async fn metadata_fetch_matches_delivery_aliases_without_reading_the_body() {
        let fixture = Fixture::new();
        let (account_id, folder_id) = fixture.account("generic");
        let account = fixture.sync.accounts.get(&account_id).unwrap();
        let folder = RemoteFolder {
            id: folder_id,
            name: "INBOX".into(),
            uidvalidity: Some(10),
            highest_modseq: None,
            last_uid: 0,
            inbox: true,
            drafts: false,
        };
        let alias = aliases::save(
            &fixture.database,
            AccountAlias {
                id: String::new(),
                account_id,
                email: "support@example.test".into(),
                display_name: String::new(),
                send_enabled: false,
            },
        )
        .unwrap();

        let delivered = "Delivered-To: support@example.test\r\n\r\n";
        let original = "X-Original-To: support@example.test\r\n\r\n";
        let responses = format!(concat!(
            "* 1 FETCH (UID 7 ENVELOPE (NIL \"Combined\" ((\"Finance Sender\" NIL \"finance\" \"example.test\")) NIL NIL NIL NIL NIL NIL NIL) ",
            "BODY[HEADER.FIELDS (DELIVERED-TO X-ORIGINAL-TO)] {{{}}}\r\n{})\r\n",
            "* 2 FETCH (UID 8 BODY[HEADER.FIELDS (x-original-to delivered-to)] {{{}}}\r\n{})\r\n",
            "* 3 FETCH (UID 9 ENVELOPE (NIL \"No delivery header\" NIL NIL NIL NIL NIL NIL NIL NIL))\r\n",
            "* 2 FETCH (UID 8 ENVELOPE (NIL \"Split\" NIL NIL NIL NIL NIL NIL NIL NIL))\r\n",
        ), delivered.len(), delivered, original.len(), original);
        let query = "(UID FLAGS INTERNALDATE ENVELOPE BODY.PEEK[HEADER.FIELDS (DELIVERED-TO X-ORIGINAL-TO)])";
        let command = format!("UID FETCH 7,8,9 {query}");
        let commands = [(
            command.as_str(),
            responses.as_str(),
            "OK UID FETCH complete",
        )];
        let (client, stream) = duplex(1024);
        let server = serve_commands(stream, &commands);
        let client = async {
            let mut session = Client::new(client).login("fixture", "fake").await.unwrap();
            metadata_items(&mut session, &[7, 8, 9], query, MetadataFetch::Envelope)
                .await
                .unwrap()
        };
        let (_, items) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        fixture
            .database
            .with_connection(|db| {
                for item in &items {
                    import(db, &account, &folder, item, 10, false, true)?;
                }
                Ok(())
            })
            .unwrap();

        let directory = crate::contacts::correspondence::directory(
            &fixture.database,
            &crate::contacts::correspondence::DirectoryQuery {
                query: "finance sender".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(directory.total, 1);
        assert_eq!(directory.contacts[0].contact.id, "finance@example.test");
        assert_eq!(
            directory.contacts[0].contact.source,
            crate::contacts::ContactSource::Mail
        );

        assert_eq!(
            mailbox::inbox_counts(&fixture.database, None).unwrap().all,
            3
        );
        let messages = mailbox::messages(
            &fixture.database,
            &MailListRequest {
                scope: MailListScope {
                    view: MailView::Inbox,
                    folder_id: None,
                    filter: MailFilter::All,
                    retained_read_ids: Vec::new(),
                    group: None,
                },
                offset: 0,
                limit: 10,
            },
        )
        .unwrap();
        assert_eq!(messages.len(), 3);
        for message in messages {
            let matches = mailbox::recipient_matches(&fixture.database, &message.id).unwrap();
            match message.subject.as_str() {
                "Combined" | "Split" => {
                    assert_eq!(matches.matched_aliases.len(), 1);
                    assert_eq!(matches.matched_aliases[0].id, alias.id);
                }
                "No delivery header" => assert!(matches.matched_aliases.is_empty()),
                subject => panic!("Unexpected message subject {subject}"),
            }
        }
    }

    #[test]
    fn header_fetch_fallback_decodes_addresses_ids_and_cjk() {
        let wire = b"Message-ID: <sample@example.test>\r\n\
            Date: Fri, 27 Nov 2026 12:00:00 +0800\r\n\
            Subject: =?GB18030?B?t6LGsQ==?=\r\n\
            From: Finance <finance@example.test>\r\n\
            Reply-To: Billing <billing@example.test>\r\n\
            To: Test User <user@example.test>\r\n\
            Cc: accounting@example.test\r\n\r\n";
        let headers = Metadata::from_headers(wire).unwrap();
        assert_eq!(headers.subject, "发票");
        assert_eq!(headers.message_id.as_deref(), Some("sample@example.test"));
        assert_eq!(headers.sender.name, "Finance");
        assert_eq!(headers.cc[0].address, "accounting@example.test");
        assert_eq!(headers.reply_to[0].address, "billing@example.test");
        assert!(headers.date.is_some());
    }

    #[test]
    fn cached_mime_indexes_nested_attachment_by_imap_part() {
        let raw = b"Subject: demo\r\nContent-Type: multipart/mixed; boundary=outer\r\n\r\n\
            --outer\r\nContent-Type: text/plain\r\n\r\nhello\r\n\
            --outer\r\nContent-Type: multipart/mixed; boundary=inner\r\n\r\n\
            --inner\r\nContent-Type: application/pdf\r\n\
            Content-Disposition: attachment; filename=invoice.pdf\r\n\
            Content-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n\
            --inner--\r\n--outer--\r\n";
        let message = MessageParser::default().parse(raw).unwrap();
        let mut parts = Vec::new();
        cached_attachment_parts(&message, 0, "", &mut parts);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].part_id, "2.1");
        assert_eq!(parts[0].filename, "invoice.pdf");
        assert_eq!(parts[0].mime_type, "application/pdf");
        assert_eq!(parts[0].size, 5);
    }
}
