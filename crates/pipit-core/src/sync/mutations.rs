use super::{envelope::Location, MailSync};
use crate::i18n;
use crate::{
    mailbox::update_unread,
    protocol::{imap_request, ImapConnection},
    CoreError, Result,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures_util::TryStreamExt;
use imap_proto::{rfc4315::UidSetMember, Response, ResponseCode, Status};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Mutation {
    Read { value: bool },
    Star { value: bool },
    Move { folder_id: String },
    Archive,
    Delete,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PendingAction {
    Read { value: bool },
    Star { value: bool },
    Move(MoveState),
    Delete,
}

#[derive(Clone, Deserialize, Serialize)]
struct MoveState {
    from_id: String,
    to_id: String,
    to_name: String,
    #[serde(default)]
    ensure_target: bool,
    target: Option<CopyTarget>,
}

#[derive(Clone, Deserialize, Serialize)]
struct CopyTarget {
    validity: u32,
    first_uid: u32,
    copied: bool,
    #[serde(default)]
    uid: Option<u32>,
    #[serde(default)]
    fingerprint: Option<String>,
}

struct Pending {
    id: String,
    message_id: String,
    action: PendingAction,
}

#[derive(Default)]
pub(super) struct DrainResult {
    pub(super) changed: bool,
    pub(super) needs_full_sync: bool,
}

enum OperationResult {
    Finished,
    NeedsFullSync,
}

impl MailSync {
    pub async fn mutate(
        &self,
        ids: &[String],
        action: &Mutation,
        folder_context: Option<&str>,
    ) -> Result<()> {
        self.mutate_in_view(ids, action, folder_context, false)
            .await
    }

    pub async fn mutate_correspondence(&self, ids: &[String], action: &Mutation) -> Result<()> {
        self.mutate_in_view(ids, action, None, true).await
    }

    async fn mutate_in_view(
        &self,
        ids: &[String],
        action: &Mutation,
        folder_context: Option<&str>,
        correspondence: bool,
    ) -> Result<()> {
        if ids.is_empty() {
            return Err(CoreError::InvalidInput(
                i18n::pick("请选择至少一封邮件", "Select at least one message").into(),
            ));
        }
        let accounts = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            // A queued selection can include mail that disappeared during a sync.
            let present;
            let ids = if ids.len() > 1 {
                let mut statement = transaction.prepare_cached(
                    "SELECT m.id FROM json_each(?1) picked JOIN messages m ON m.id=picked.value",
                )?;
                let rows =
                    statement.query_map([serde_json::json!(ids).to_string()], |row| row.get(0))?;
                present = rows.collect::<rusqlite::Result<Vec<String>>>()?;
                &present
            } else {
                ids
            };
            let mut accounts = BTreeSet::new();
            for id in ids {
                let effective = if correspondence
                    && matches!(
                        action,
                        Mutation::Move { .. } | Mutation::Archive | Mutation::Delete
                    ) {
                    let Some(folder) =
                        crate::contacts::correspondence::effective_folder(&transaction, id)?
                    else {
                        continue;
                    };
                    Some(folder)
                } else {
                    None
                };
                if let Some(account) = enqueue(
                    &transaction,
                    id,
                    action,
                    effective.as_deref().or(folder_context),
                )? {
                    accounts.insert(account);
                }
            }
            for account in &accounts {
                update_unread(&transaction, account)?;
            }
            transaction.commit()?;
            Ok(accounts)
        })?;
        for account in &accounts {
            self.changed(account);
            self.wake(Some(account)).await;
        }
        Ok(())
    }
}

pub(crate) fn enqueue(
    db: &Connection,
    id: &str,
    action: &Mutation,
    folder_context: Option<&str>,
) -> Result<Option<String>> {
    type MessageState = (String, bool, bool, bool, Option<String>, Option<String>);
    let record: Option<MessageState> = db.prepare_cached(
        "SELECT account_id,is_read,is_starred,is_deleted,move_from,move_to FROM messages WHERE id=?1",
    )?.query_row(
        [id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?)),
    ).optional()?;
    let (account_id, read, star, deleted, move_from, move_to) = record.ok_or_else(|| {
        CoreError::NotFound(i18n::pick("邮件已不存在", "Message no longer exists").into())
    })?;
    if deleted {
        return Ok(None);
    }
    let (kind, pending) = match action {
        Mutation::Read { value } => {
            if *value == read {
                return Ok(None);
            }
            db.prepare_cached("UPDATE messages SET is_read=?2 WHERE id=?1")?
                .execute(params![id, value])?;
            ("read", PendingAction::Read { value: *value })
        }
        Mutation::Star { value } => {
            if *value == star {
                return Ok(None);
            }
            db.prepare_cached("UPDATE messages SET is_starred=?2 WHERE id=?1")?
                .execute(params![id, value])?;
            ("star", PendingAction::Star { value: *value })
        }
        Mutation::Move { .. } | Mutation::Archive | Mutation::Delete => {
            let locations = super::envelope::locations(db, id)?;
            let source = move_to
                .as_deref()
                .or_else(|| {
                    locations
                        .iter()
                        .find(|location| Some(location.folder_id.as_str()) == folder_context)
                        .or_else(|| locations.first())
                        .map(|location| location.folder_id.as_str())
                })
                .ok_or_else(|| {
                    CoreError::NotFound(
                        i18n::pick(
                            "找不到邮件所在的文件夹",
                            "Could not find the message’s folder",
                        )
                        .into(),
                    )
                })?;
            let destination: Option<(String, String)> = match action {
                Mutation::Move { folder_id } => {
                    let target = db.query_row("SELECT id,name FROM folders WHERE id=?1 AND account_id=?2 AND selectable=1",
                        params![folder_id, account_id], |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
                    Some(target.ok_or_else(|| CoreError::InvalidInput(i18n::pick("请选择同一账户中的文件夹", "Choose a folder in the same account").into()))?)
                }
                Mutation::Archive => db.query_row(
                    "SELECT id,name FROM folders WHERE account_id=?1 AND selectable=1 AND
                     (role='archive' OR (role='all' AND EXISTS(SELECT 1 FROM accounts WHERE id=?1 AND provider='gmail')))
                     ORDER BY role!='archive',name LIMIT 1",
                    [&account_id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?,
                Mutation::Delete => db.query_row(
                    "SELECT id,name FROM folders WHERE account_id=?1 AND selectable=1 AND role='trash' ORDER BY name LIMIT 1",
                    [&account_id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?,
                _ => unreachable!("handled above"),
            };
            let (destination, ensure_target) = if matches!(action, Mutation::Archive)
                && destination.is_none()
            {
                if let Some(existing) = db.query_row(
                    "SELECT id,name FROM folders WHERE account_id=?1 AND name='Archive' COLLATE NOCASE LIMIT 1",
                    [&account_id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                ).optional()? {
                    db.execute("UPDATE folders SET role='archive',selectable=1 WHERE id=?1", [&existing.0])?;
                    (Some(existing), true)
                } else {
                    let id = Uuid::new_v4().to_string();
                    db.execute(
                        "INSERT INTO folders(id,account_id,name,display_name,role,selectable) VALUES (?1,?2,'Archive','Archive','archive',1)",
                        params![id, account_id],
                    )?;
                    (Some((id, "Archive".into())), true)
                }
            } else {
                (destination, false)
            };
            let source_or_target_is_being_deleted = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_folder_changes
                 WHERE account_id=?1 AND new_name IS NULL AND folder_id IN (?2,?3))",
                params![account_id, source, destination.as_ref().map(|(id, _)| id)],
                |row| row.get::<_, bool>(0),
            )?;
            if source_or_target_is_being_deleted {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "相关文件夹正在删除，请稍后重试",
                        "A related folder is being deleted. Try again later.",
                    )
                    .into(),
                ));
            }
            if let Some((to_id, to_name)) = destination.filter(|(target, _)| target != source) {
                crate::contacts::correspondence::record(db, id)?;
                let hide_from = move_from.as_deref().unwrap_or(source);
                db.execute(
                    "UPDATE messages SET move_from=?2,move_to=?3 WHERE id=?1",
                    params![id, hide_from, to_id],
                )?;
                (
                    "move",
                    PendingAction::Move(MoveState {
                        from_id: source.into(),
                        to_id,
                        to_name,
                        ensure_target,
                        target: None,
                    }),
                )
            } else if matches!(action, Mutation::Delete) {
                db.execute("UPDATE messages SET is_deleted=1 WHERE id=?1", [id])?;
                ("delete", PendingAction::Delete)
            } else {
                return Ok(None);
            }
        }
    };
    db.prepare_cached("INSERT INTO pending_ops(id,account_id,message_id,kind,payload_json) VALUES (?1,?2,?3,?4,?5)")?
        .execute(params![Uuid::new_v4().to_string(),account_id,id,kind,encode(&pending)?])?;
    if kind == "move" {
        let _ = crate::contacts::correspondence::record_with_contact_star(db, id)?;
    }
    Ok(Some(account_id))
}

fn encode(value: &PendingAction) -> Result<String> {
    serde_json::to_string(value).map_err(|_| {
        CoreError::Internal(
            i18n::pick("无法编码邮件操作", "Could not encode the mail action").into(),
        )
    })
}

pub(super) async fn drain(
    sync: &MailSync,
    account: &str,
    connection: &mut ImapConnection,
    full_sync: bool,
) -> Result<DrainResult> {
    let pending = sync.database.with_connection(|db| {
        let mut statement = db.prepare("SELECT p.id,p.message_id,p.payload_json FROM pending_ops p
            WHERE p.account_id=?1 AND p.next_attempt_at <= unixepoch() AND p.message_id IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM pending_ops earlier WHERE earlier.message_id=p.message_id AND earlier.rowid<p.rowid)
            ORDER BY p.rowid LIMIT 50")?;
        let rows = statement.query_map([account], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?)))?;
        rows.map(|row| {
            let (id, message_id, payload) = row?;
            let action = serde_json::from_str(&payload).map_err(|_| CoreError::Storage(i18n::pick("本地邮件操作无法读取", "Could not read a local mail action").into()))?;
            Ok(Pending { id, message_id, action })
        }).collect::<Result<Vec<_>>>()
    })?;
    let mut drained = DrainResult::default();
    for entry in pending {
        match apply_remote(sync, connection, &entry, full_sync).await {
            Ok(OperationResult::Finished) => {
                sync.database.with_connection(|db| {
                    let transaction = db.transaction()?;
                    transaction.execute("DELETE FROM pending_ops WHERE id=?1", [&entry.id])?;
                    if matches!(entry.action, PendingAction::Move(_)) {
                        let next_source: Option<String> = transaction.query_row(
                            "SELECT json_extract(payload_json,'$.from_id') FROM pending_ops WHERE message_id=?1 AND kind='move' ORDER BY rowid LIMIT 1",
                            [&entry.message_id], |row| row.get(0)).optional()?;
                        if let Some(next_source) = next_source {
                            transaction.execute("UPDATE messages SET move_from=?2 WHERE id=?1", params![entry.message_id,next_source])?;
                        } else {
                            transaction.execute("UPDATE messages SET move_from=NULL,move_to=NULL WHERE id=?1", [&entry.message_id])?;
                        }
                        crate::contacts::correspondence::record_with_contact_star(&transaction, &entry.message_id)?;
                        update_unread(&transaction, account)?;
                    }
                    transaction.commit()?;
                    Ok(())
                })?;
                drained.changed = true;
            }
            Ok(OperationResult::NeedsFullSync) => {
                drained.needs_full_sync = true;
            }
            Err(error) => {
                sync.database.with_connection(|db| {
                    db.execute(
                        "UPDATE pending_ops SET attempts=attempts+1,last_error=?2,
                        next_attempt_at=unixepoch()+min(300, 2 << min(attempts, 8)) WHERE id=?1",
                        params![entry.id, error.to_string()],
                    )?;
                    Ok(())
                })?;
                if matches!(error, CoreError::InvalidInput(_) | CoreError::NotFound(_)) {
                    continue;
                }
                return Err(error);
            }
        }
    }
    Ok(drained)
}

async fn apply_remote(
    sync: &MailSync,
    connection: &mut ImapConnection,
    entry: &Pending,
    full_sync: bool,
) -> Result<OperationResult> {
    let locations = sync.message_locations(&entry.message_id)?;
    match &entry.action {
        PendingAction::Read { value } | PendingAction::Star { value } => {
            let flag = if matches!(entry.action, PendingAction::Read { .. }) {
                "\\Seen"
            } else {
                "\\Flagged"
            };
            for location in &locations {
                select_location(connection, location).await?;
                set_flags(connection, location.uid, *value, flag).await?;
            }
        }
        PendingAction::Move(state) => {
            let source = locations
                .iter()
                .find(|location| location.folder_id == state.from_id);
            if source.is_none() {
                if locations
                    .iter()
                    .any(|location| location.folder_id == state.to_id)
                {
                    return Ok(OperationResult::Finished);
                }
                if !full_sync {
                    return Ok(OperationResult::NeedsFullSync);
                }
            }
            transfer(sync, connection, entry, state, source).await?;
        }
        PendingAction::Delete => {
            for location in &locations {
                select_location(connection, location).await?;
                expunge(connection, location.uid).await?;
            }
        }
    }
    Ok(OperationResult::Finished)
}

async fn select_location(connection: &mut ImapConnection, location: &Location) -> Result<()> {
    let folder = imap_request(connection.session.select(&location.name)).await?;
    if folder.uid_validity != Some(location.uidvalidity) {
        return Err(CoreError::Network(
            i18n::pick(
                "邮件文件夹已在服务器重建，正在重新同步",
                "The server recreated the folder. Syncing it again.",
            )
            .into(),
        ));
    }
    Ok(())
}

async fn set_flags(connection: &mut ImapConnection, uid: u32, add: bool, flag: &str) -> Result<()> {
    let operation = format!("{}FLAGS.SILENT ({flag})", if add { "+" } else { "-" });
    imap_request(async {
        connection
            .session
            .uid_store(uid.to_string(), operation)
            .await?
            .try_collect::<Vec<_>>()
            .await?;
        Ok(())
    })
    .await
}

pub(crate) async fn expunge(connection: &mut ImapConnection, uid: u32) -> Result<()> {
    if connection.capabilities.has_str("UIDPLUS") || connection.capabilities.has_str("IMAP4REV2") {
        set_flags(connection, uid, true, "\\Deleted").await?;
        imap_request(async {
            connection
                .session
                .uid_expunge(uid.to_string())
                .await?
                .try_collect::<Vec<_>>()
                .await?;
            Ok(())
        })
        .await
    } else {
        let flagged = imap_request(connection.search_uids("DELETED")).await?;
        if flagged.iter().any(|other| *other != uid) {
            return Err(CoreError::Network(
                i18n::pick(
                    "服务器有其他待删除邮件，暂缓执行此操作",
                    "Other messages are pending deletion on the server. This action will wait.",
                )
                .into(),
            ));
        }
        set_flags(connection, uid, true, "\\Deleted").await?;
        let flagged = imap_request(connection.search_uids("DELETED")).await?;
        if flagged.iter().any(|other| *other != uid) {
            set_flags(connection, uid, false, "\\Deleted").await?;
            return Err(CoreError::Network(
                i18n::pick(
                    "服务器有其他待删除邮件，暂缓执行此操作",
                    "Other messages are pending deletion on the server. This action will wait.",
                )
                .into(),
            ));
        }
        imap_request(async {
            connection
                .session
                .expunge()
                .await?
                .try_collect::<Vec<_>>()
                .await?;
            Ok(())
        })
        .await
    }
}

async fn transfer(
    sync: &MailSync,
    connection: &mut ImapConnection,
    entry: &Pending,
    state: &MoveState,
    source: Option<&Location>,
) -> Result<()> {
    let provider_id: Option<String> = sync.database.with_connection(|db| {
        Ok(db.query_row(
            "SELECT provider_message_id FROM messages WHERE id=?1",
            [&entry.message_id],
            |row| row.get(0),
        )?)
    })?;
    let mut state = state.clone();
    if source.is_none() {
        // Folder sync has already reconciled the source. Only try to recover
        // a destination we can verify using a copy checkpoint or provider ID.
        if state.target.is_none() && provider_id.is_none() {
            return Ok(());
        }
        let target_id = sync.database.with_connection(|db| {
            Ok(db
                .query_row(
                    "SELECT f.id FROM folders f JOIN messages m ON m.account_id=f.account_id
                     WHERE m.id=?1 AND f.name=?2 AND f.selectable=1 AND f.uidvalidity IS NOT NULL",
                    params![entry.message_id, state.to_name],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        })?;
        let Some(target_id) = target_id else {
            return Ok(());
        };
        state.to_id = target_id;
    } else if state.ensure_target {
        ensure_archive(sync, connection, entry, &mut state).await?;
    }
    let state = &state;
    let remote = imap_request(connection.session.select(&state.to_name)).await?;
    let validity = remote.uid_validity.ok_or_else(|| {
        CoreError::Network(
            i18n::pick(
                "目标文件夹缺少 UIDVALIDITY",
                "The destination folder did not provide UIDVALIDITY",
            )
            .into(),
        )
    })?;
    let previous = state
        .target
        .as_ref()
        .filter(|target| target.validity == validity);
    let mut destination_uid = if let Some(target) = previous {
        resolve_target(connection, target, provider_id.as_deref()).await?
    } else if let Some(provider_id) = provider_id.as_deref() {
        gmail_target(connection, provider_id).await?
    } else {
        None
    };
    let needs_copy = destination_uid.is_none() && !previous.is_some_and(|target| target.copied);
    if let Some(source) = source.filter(|_| needs_copy) {
        let first_uid = match previous.map(|target| target.first_uid).or(remote.uid_next) {
            Some(uid) => uid,
            // UIDs increase within one UIDVALIDITY. Exclude existing messages
            // from the recovery search even when the server omits UIDNEXT.
            None => imap_request(connection.search_uids("ALL"))
                .await?
                .into_iter()
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| {
                    CoreError::Network(
                        i18n::pick(
                            "目标文件夹邮件 UID 已达上限",
                            "The destination folder reached its message UID limit",
                        )
                        .into(),
                    )
                })?,
        };
        let mut fingerprint = previous.and_then(|target| target.fingerprint.clone());
        select_location(connection, source).await?;
        if fingerprint.is_none() && provider_id.is_none() {
            fingerprint = wire_hash(connection, source.uid).await?;
            if fingerprint.is_none() {
                return Err(CoreError::Network(
                    i18n::pick(
                        "无法确认待移动邮件仍在源文件夹",
                        "Could not confirm that the message is still in the source folder",
                    )
                    .into(),
                ));
            }
        }
        let mut target = CopyTarget {
            validity,
            first_uid,
            copied: false,
            uid: None,
            fingerprint,
        };
        store_move(sync, &entry.id, state, &target)?;
        let receipt = copy_or_move(connection, source.uid, &state.to_name).await?;
        target.copied = true;
        target.uid = receipt
            .filter(|(receipt_validity, _)| *receipt_validity == validity)
            .map(|(_, uid)| uid);
        store_move(sync, &entry.id, state, &target)?;
        let current = imap_request(connection.session.select(&state.to_name)).await?;
        if current.uid_validity != Some(validity) {
            return Err(CoreError::Network(
                i18n::pick(
                    "目标邮件文件夹已在服务器重建",
                    "The server recreated the destination folder",
                )
                .into(),
            ));
        }
        destination_uid = resolve_target(connection, &target, provider_id.as_deref()).await?;
    }
    let Some(target_uid) = destination_uid else {
        if source.is_none() {
            return Ok(());
        }
        return Err(CoreError::Network(
            i18n::pick("正在等待服务器确认目标邮件，源邮件将保留", "Waiting for the server to confirm the destination copy. The original will be kept.").into(),
        ));
    };
    if let Some(source) = source {
        select_location(connection, source).await?;
        if imap_request(connection.search_uids(format!("UID {}", source.uid)))
            .await?
            .contains(&source.uid)
        {
            expunge(connection, source.uid).await?;
        }
    }
    sync.database.with_connection(|db| {
        let transaction = db.transaction()?;
        if let Some(other) = transaction.query_row("SELECT message_id FROM message_folders WHERE folder_id=?1 AND uidvalidity=?2 AND uid=?3",
            params![state.to_id,validity,target_uid], |row| row.get::<_,String>(0)).optional()? {
            if other != entry.message_id {
                transaction.execute("DELETE FROM message_folders WHERE folder_id=?1 AND message_id=?2",
                    params![state.to_id,other])?;
            }
        }
        transaction.execute("INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity) VALUES (?1,?2,?3,?4)
            ON CONFLICT(message_id,folder_id) DO UPDATE SET uid=excluded.uid,uidvalidity=excluded.uidvalidity",
            params![entry.message_id,state.to_id,target_uid,validity])?;
        transaction.execute("DELETE FROM message_folders WHERE message_id=?1 AND folder_id=?2",
            params![entry.message_id,state.from_id])?;
        transaction.commit()?;
        Ok(())
    })
}

async fn ensure_archive(
    sync: &MailSync,
    connection: &mut ImapConnection,
    entry: &Pending,
    state: &mut MoveState,
) -> Result<()> {
    if imap_request(connection.session.select(&state.to_name))
        .await
        .is_ok()
    {
        state.ensure_target = false;
        update_archive_name(sync, entry, state, &state.to_name.clone())?;
        return Ok(());
    }
    let delimiter: String = sync.database.with_connection(|db| {
        let from_delim = db
            .query_row(
                "SELECT delimiter FROM folders WHERE id=?1 AND delimiter IS NOT NULL AND delimiter != ''",
                [&state.from_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if let Some(delim) = from_delim {
            return Ok(delim);
        }
        let account_delim = db
            .query_row(
                "SELECT delimiter FROM folders WHERE account_id=(SELECT account_id FROM folders WHERE id=?1) AND delimiter IS NOT NULL AND delimiter != '' LIMIT 1",
                [&state.from_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(account_delim.unwrap_or_else(|| "/".into()))
    })?;
    let candidates = archive_create_candidates(&state.to_name, &delimiter);
    let mut last_error = None;
    for name in candidates {
        match imap_request(connection.session.create(&name)).await {
            Ok(()) => {
                state.ensure_target = false;
                update_archive_name(sync, entry, state, &name)?;
                return Ok(());
            }
            Err(error) => {
                // CREATE may report NO when another client created it concurrently.
                if imap_request(connection.session.select(&name)).await.is_ok() {
                    state.ensure_target = false;
                    update_archive_name(sync, entry, state, &name)?;
                    return Ok(());
                }
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        CoreError::Network(
            i18n::pick("无法创建归档文件夹", "Could not create an Archive folder").into(),
        )
    }))
}

fn archive_create_candidates(target: &str, delimiter: &str) -> Vec<String> {
    let mut candidates = vec![target.to_owned()];
    let sep = if delimiter.is_empty() { "/" } else { delimiter };
    let nested = format!("INBOX{sep}Archive");
    if !candidates
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&nested))
    {
        candidates.push(nested);
    }
    candidates
}

fn update_archive_name(
    sync: &MailSync,
    entry: &Pending,
    state: &mut MoveState,
    name: &str,
) -> Result<()> {
    state.to_name = name.into();
    let payload = encode(&PendingAction::Move(state.clone()))?;
    sync.database.with_connection(|db| {
        db.execute("UPDATE pending_ops SET payload_json=?2 WHERE id=?1", params![entry.id, payload])?;
        db.execute("UPDATE folders SET name=?2,display_name=?2 WHERE id=?1 AND NOT EXISTS(SELECT 1 FROM folders WHERE account_id=(SELECT account_id FROM folders WHERE id=?1) AND name=?2 AND id!=?1)", params![state.to_id, name])?;
        Ok(())
    })
}

async fn resolve_target(
    connection: &mut ImapConnection,
    target: &CopyTarget,
    provider_id: Option<&str>,
) -> Result<Option<u32>> {
    if let Some(uid) = target.uid {
        if imap_request(connection.search_uids(format!("UID {uid}")))
            .await?
            .contains(&uid)
        {
            return Ok(Some(uid));
        }
    }
    if let Some(provider_id) = provider_id {
        return gmail_target(connection, provider_id).await;
    }
    let Some(expected) = target.fingerprint.as_deref() else {
        return Ok(None);
    };
    let mut candidates: Vec<_> =
        imap_request(connection.search_uids(format!("UID {}:*", target.first_uid)))
            .await?
            .into_iter()
            .filter(|uid| *uid >= target.first_uid)
            .collect();
    candidates.sort_unstable();
    for uid in candidates {
        if wire_hash(connection, uid).await?.as_deref() == Some(expected) {
            return Ok(Some(uid));
        }
    }
    Ok(None)
}

async fn gmail_target(connection: &mut ImapConnection, provider_id: &str) -> Result<Option<u32>> {
    if !connection.capabilities.has_str("X-GM-EXT-1")
        || provider_id.is_empty()
        || !provider_id.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Ok(None);
    }
    Ok(
        imap_request(connection.search_uids(format!("X-GM-MSGID {provider_id}")))
            .await?
            .into_iter()
            .min(),
    )
}

async fn wire_hash(connection: &mut ImapConnection, uid: u32) -> Result<Option<String>> {
    imap_request(async {
        let items = connection
            .session
            .uid_fetch(uid.to_string(), "(UID BODY.PEEK[])")
            .await?
            .try_collect::<Vec<_>>()
            .await?;
        Ok(items
            .iter()
            .find(|item| item.uid == Some(uid))
            .and_then(|item| item.body())
            .map(|raw| URL_SAFE_NO_PAD.encode(Sha256::digest(raw))))
    })
    .await
}

async fn copy_or_move(
    connection: &mut ImapConnection,
    uid: u32,
    mailbox: &str,
) -> Result<Option<(u32, u32)>> {
    if mailbox.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "IMAP 文件夹名称包含无效字符",
                "The IMAP folder name contains invalid characters",
            )
            .into(),
        ));
    }
    let operation = if connection.capabilities.has_str("MOVE") {
        "MOVE"
    } else {
        "COPY"
    };
    let command = format!(
        "UID {operation} {uid} \"{}\"",
        mailbox.replace('\\', "\\\\").replace('"', "\\\"")
    );
    imap_request(async {
        let tag = connection.session.run_command(command).await?;
        let mut receipt = None;
        while let Some(response) = connection.session.read_response().await? {
            let (status, outcome, finished) = match response.parsed() {
                Response::Data { status, outcome } => (status, outcome, false),
                Response::Done {
                    tag: current,
                    status,
                    outcome,
                } if *current == tag => (status, outcome, true),
                _ => continue,
            };
            if *status == Status::Ok {
                if let Some(ResponseCode::CopyUid(validity, source, destination)) = &outcome.code {
                    if source.as_slice() == [UidSetMember::Uid(uid)] {
                        if let [UidSetMember::Uid(destination_uid)] = destination.as_slice() {
                            receipt = Some((*validity, *destination_uid));
                        }
                    }
                }
            }
            if finished {
                return if *status == Status::Ok {
                    Ok(receipt)
                } else {
                    Err(async_imap::error::Error::No(String::new()))
                };
            }
        }
        Err(async_imap::error::Error::ConnectionLost)
    })
    .await
}

fn store_move(sync: &MailSync, id: &str, state: &MoveState, target: &CopyTarget) -> Result<()> {
    let mut updated = state.clone();
    updated.target = Some(target.clone());
    let payload = encode(&PendingAction::Move(updated))?;
    sync.database.with_connection(|db| {
        db.execute(
            "UPDATE pending_ops SET payload_json=?2 WHERE id=?1",
            params![id, payload],
        )?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        discovery::tests::tls_fixture,
        protocol::tests::{connect_fixture, serve_commands},
        workflow_tests::Fixture,
    };
    use std::{ops::AsyncFnOnce, time::Duration};
    use tokio::net::TcpListener;

    async fn with_imap_fixture(
        commands: &[(&str, &str, &str)],
        run: impl AsyncFnOnce(ImapConnection),
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tls, acceptor) = tls_fixture();
        let server = async {
            let (stream, _) = listener.accept().await.unwrap();
            serve_commands(acceptor.accept(stream).await.unwrap(), commands).await;
        };
        let client = async { run(connect_fixture(port, tls).await).await };
        tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(server, client);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn missing_move_sources_allow_other_operations_and_recover_after_folder_sync() {
        let fixture = Fixture::new();
        let (account, inbox) = fixture.account("generic");
        let moved = fixture.message(&account, &inbox, "Moved by another client", false);
        let copied = fixture.message(&account, &inbox, "Move already sent", false);
        let read = fixture.message(&account, &inbox, "Independent read", false);
        fixture
            .database
            .with_connection(|db| {
                db.execute(
                    "INSERT INTO folders(id,account_id,name) VALUES
                    ('other',?1,'Other'),('archive',?1,'Archive')",
                    [&account],
                )?;
                let action = Mutation::Move {
                    folder_id: "archive".into(),
                };
                enqueue(db, &moved, &action, Some(&inbox))?;
                enqueue(db, &copied, &action, Some(&inbox))?;
                enqueue(db, &read, &Mutation::Read { value: true }, None)?;

                // Simulate folder sync removing the stale source UIDs and assigning
                // a new local folder ID after the earlier move reached the server.
                db.execute(
                    "UPDATE message_folders SET folder_id='other' WHERE message_id=?1",
                    [&moved],
                )?;
                db.execute("DELETE FROM message_folders WHERE message_id=?1", [&copied])?;
                db.execute("DELETE FROM folders WHERE id='archive'", [])?;
                db.execute(
                    "INSERT INTO folders(id,account_id,name,uidvalidity)
                 VALUES ('refreshed-archive',?1,'Archive',30)",
                    [&account],
                )?;
                db.execute(
                    "UPDATE pending_ops SET payload_json=json_set(payload_json,'$.target',
                    json_object('validity',30,'first_uid',42,'copied',json('true'),'uid',42))
                 WHERE message_id=?1",
                    [&copied],
                )?;
                Ok(())
            })
            .unwrap();

        let commands = [
            ("CAPABILITY", "* CAPABILITY IMAP4rev1\r\n", "OK Capability"),
            (
                "SELECT \"INBOX\"",
                "* 1 EXISTS\r\n* OK [UIDVALIDITY 10] Valid\r\n",
                "OK Selected",
            ),
            ("UID STORE 3 +FLAGS.SILENT (\\Seen)", "", "OK Stored"),
            (
                "SELECT \"Archive\"",
                "* 1 EXISTS\r\n* OK [UIDVALIDITY 30] Valid\r\n",
                "OK Selected",
            ),
            ("UID SEARCH UID 42", "* SEARCH 42\r\n", "OK Search"),
        ];
        with_imap_fixture(&commands, async |mut connection| {
            let partial = drain(&fixture.sync, &account, &mut connection, false)
                .await
                .unwrap();
            assert!(partial.changed);
            assert!(partial.needs_full_sync);
            fixture
                .database
                .with_connection(|db| {
                    assert_eq!(
                        db.query_row("SELECT count(*) FROM pending_ops", [], |row| row
                            .get::<_, u32>(0))?,
                        2
                    );
                    Ok(())
                })
                .unwrap();
            let full = drain(&fixture.sync, &account, &mut connection, true)
                .await
                .unwrap();
            assert!(full.changed);
            assert!(!full.needs_full_sync);
        })
        .await;

        let moved_locations = fixture.sync.message_locations(&moved).unwrap();
        assert_eq!(moved_locations.len(), 1);
        assert_eq!(moved_locations[0].folder_id, "other");
        let copied_locations = fixture.sync.message_locations(&copied).unwrap();
        assert_eq!(copied_locations.len(), 1);
        assert_eq!(copied_locations[0].folder_id, "refreshed-archive");
        assert_eq!(copied_locations[0].uid, 42);
        fixture
            .database
            .with_connection(|db| {
                assert_eq!(
                    db.query_row("SELECT count(*) FROM pending_ops", [], |row| row
                        .get::<_, u32>(0))?,
                    0
                );
                let unresolved_moves: u32 = db.query_row(
                "SELECT count(*) FROM messages WHERE move_to IS NOT NULL OR move_from IS NOT NULL",
                [],
                |row| row.get(0),
            )?;
                assert_eq!(unresolved_moves, 0);
                Ok(())
            })
            .unwrap();
    }

    #[tokio::test]
    async fn moves_mail_when_the_destination_does_not_return_uidnext() {
        let fixture = Fixture::new();
        let (account, inbox) = fixture.account("generic");
        let message = fixture.message(&account, &inbox, "Queued move", false);
        fixture
            .database
            .with_connection(|db| {
                db.execute(
                    "INSERT INTO folders(id,account_id,name) VALUES ('archive',?1,'Archive')",
                    [&account],
                )?;
                let action = Mutation::Move {
                    folder_id: "archive".into(),
                };
                enqueue(db, &message, &action, Some(&inbox))?;
                Ok(())
            })
            .unwrap();

        let archived = "* 2 EXISTS\r\n* OK [UIDVALIDITY 30] Valid\r\n";
        let incoming = "* 1 EXISTS\r\n* OK [UIDVALIDITY 10] Valid\r\n";
        let commands = [
            (
                "CAPABILITY",
                "* CAPABILITY IMAP4rev1 MOVE\r\n",
                "OK Capability",
            ),
            ("SELECT \"Archive\"", archived, "OK Archive selected"),
            ("UID SEARCH ALL", "* SEARCH 41 3\r\n", "OK Search"),
            ("SELECT \"INBOX\"", incoming, "OK Inbox selected"),
            (
                "UID FETCH 1 (UID BODY.PEEK[])",
                "* 1 FETCH (UID 1 BODY[] {7}\r\nMessage)\r\n",
                "OK Fetched",
            ),
            ("UID MOVE 1 \"Archive\"", "", "OK Moved"),
            ("SELECT \"Archive\"", archived, "OK Archive selected"),
            ("UID SEARCH UID 42:*", "* SEARCH 42\r\n", "OK Search"),
            (
                "UID FETCH 42 (UID BODY.PEEK[])",
                "* 3 FETCH (UID 42 BODY[] {7}\r\nMessage)\r\n",
                "OK Fetched",
            ),
            (
                "SELECT \"INBOX\"",
                "* 0 EXISTS\r\n* OK [UIDVALIDITY 10] Valid\r\n",
                "OK Inbox selected",
            ),
            ("UID SEARCH UID 1", "* SEARCH\r\n", "OK Search"),
        ];
        with_imap_fixture(&commands, async |mut connection| {
            let result = drain(&fixture.sync, &account, &mut connection, true)
                .await
                .unwrap();
            assert!(result.changed);
            assert!(!result.needs_full_sync);
        })
        .await;

        let locations = fixture.sync.message_locations(&message).unwrap();
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].folder_id, "archive");
        assert_eq!(locations[0].uid, 42);
    }

    #[test]
    fn archive_candidates_include_namespace_delimiter_fallback() {
        assert_eq!(
            archive_create_candidates("Archive", "."),
            vec!["Archive".to_string(), "INBOX.Archive".to_string()]
        );
        assert_eq!(
            archive_create_candidates("Archive", ""),
            vec!["Archive".to_string(), "INBOX/Archive".to_string()]
        );
        assert_eq!(
            archive_create_candidates("INBOX.Archive", "."),
            vec!["INBOX.Archive".to_string()]
        );
    }

    #[test]
    fn move_state_deserializes_legacy_payload_without_ensure_target() {
        let json =
            r#"{"type":"move","from_id":"f1","to_id":"f2","to_name":"Archive","target":null}"#;
        let parsed: PendingAction = serde_json::from_str(json).unwrap();
        match parsed {
            PendingAction::Move(state) => {
                assert_eq!(state.from_id, "f1");
                assert_eq!(state.to_id, "f2");
                assert_eq!(state.to_name, "Archive");
                assert!(!state.ensure_target);
            }
            _ => panic!("expected move action"),
        }
    }
}
