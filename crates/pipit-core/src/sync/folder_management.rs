use super::MailSync;
use crate::i18n;
use crate::{
    accounts::Account,
    database::Database,
    protocol::{imap_command, imap_error, imap_request, ImapConnection},
    provider::FolderRole,
    CoreError, Result,
};
use async_imap::{
    error::Error as ImapError,
    types::{Capabilities, Capability},
    Session,
};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use imap_proto::{MailboxDatum, NameAttribute, Response, Status};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use std::{collections::HashSet, fmt::Debug};
use tokio::io::{AsyncRead, AsyncWrite};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FolderAction {
    Create {
        name: String,
        parent_id: Option<String>,
    },
    Rename {
        folder_id: String,
        name: String,
    },
    Delete {
        folder_id: String,
    },
}

#[derive(Clone, Copy, Default)]
struct FolderProtocol {
    special_use: bool,
    utf8: bool,
}

impl From<&Capabilities> for FolderProtocol {
    fn from(capabilities: &Capabilities) -> Self {
        Self {
            special_use: capabilities.has_str("SPECIAL-USE"),
            utf8: !capabilities.has_str("IMAP4REV1")
                && capabilities.iter().any(|cap| {
                    matches!(cap, Capability::Atom(name) if name.eq_ignore_ascii_case("IMAP4REV2"))
                }),
        }
    }
}

struct PendingChange {
    folder_id: String,
    old_name: String,
    new_name: Option<String>,
    delimiter: Option<String>,
}

impl MailSync {
    pub async fn change_folder(&self, account_id: &str, action: FolderAction) -> Result<()> {
        self.accounts.get(account_id)?;
        let lock = self.folder_lock(account_id).await;
        let result = {
            let _guard = lock.write().await;
            let account = self.accounts.get(account_id)?;
            if !account.settings.enabled {
                return Err(CoreError::InvalidInput(
                    i18n::pick("请先启用这个邮箱账户", "Enable this mail account first").into(),
                ));
            }
            let mut connection = self.accounts.imap(&account).await?;
            let protocol = FolderProtocol::from(&connection.capabilities);
            execute(
                &self.database,
                &account,
                &mut connection.session,
                protocol,
                action,
            )
            .await
        };
        self.changed(account_id);
        if result.is_ok() || matches!(&result, Err(CoreError::Network(_) | CoreError::Storage(_))) {
            self.wake(Some(account_id)).await;
        }
        result
    }
}

pub(super) async fn refresh(
    database: &Database,
    account: &Account,
    connection: &mut ImapConnection,
) -> Result<Vec<RemoteFolder>> {
    let protocol = FolderProtocol::from(&connection.capabilities);
    let list = list_catalog(&mut connection.session, protocol).await?;
    store_folders(database, account, &list, protocol.utf8)
}

pub(crate) async fn ensure_drafts_mailbox(
    database: &Database,
    account: &Account,
    connection: &mut ImapConnection,
) -> Result<Option<(String, String)>> {
    fn binding(database: &Database, account_id: &str) -> Result<Option<Option<(String, String)>>> {
        database.with_connection(|db| {
            Ok(db
                .query_row(
                    "SELECT f.id,f.name FROM draft_mailboxes b
                 LEFT JOIN folders f ON f.id=b.folder_id AND f.account_id=b.account_id
                    AND f.selectable=1 AND f.role='drafts'
                 WHERE b.account_id=?1",
                    [account_id],
                    |row| Ok(row.get::<_, Option<String>>(0)?.zip(row.get(1)?)),
                )
                .optional()?)
        })
    }

    match binding(database, &account.id)? {
        None => return Ok(None),
        Some(Some(folder)) => return Ok(Some(folder)),
        Some(None) => {}
    }
    // Refresh again before CREATE. A previous CREATE may have succeeded before disconnecting.
    refresh(database, account, connection).await?;
    if let Some(folder) = binding(database, &account.id)?.flatten() {
        return Ok(Some(folder));
    }
    match imap_command(connection.session.create("Drafts")).await {
        Ok(()) | Err(ImapError::No(_) | ImapError::Bad(_)) => {}
        Err(error) => return Err(imap_error(error)),
    }
    refresh(database, account, connection).await?;
    binding(database, &account.id)?
        .flatten()
        .map(Some)
        .ok_or_else(|| CoreError::Network(i18n::pick("无法创建或选择服务器草稿箱，请检查邮箱设置", "Could not create or select a server Drafts folder. Check the account settings.").into()))
}

struct ListedFolder {
    name: String,
    delimiter: Option<String>,
    attributes: Vec<NameAttribute<'static>>,
}

#[derive(Clone)]
pub(super) struct RemoteFolder {
    pub id: String,
    pub name: String,
    pub uidvalidity: Option<u32>,
    pub highest_modseq: Option<u64>,
    pub last_uid: u32,
    pub inbox: bool,
    pub drafts: bool,
}

fn store_folders(
    database: &Database,
    account: &Account,
    list: &[ListedFolder],
    utf8: bool,
) -> Result<Vec<RemoteFolder>> {
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        reconcile_pending(&transaction, &account.id, list, utf8)?;
        let current: HashSet<_> = list.iter().map(|name| name.name.as_str()).collect();
        let mut reindex = false;
        for name in list {
            let display_name = display_name(&name.name, utf8);
            let selectable = selectable(name);
            let advertised_drafts = name.attributes.iter().any(|attribute| {
                matches!(attribute, NameAttribute::Drafts)
                    || matches!(attribute, NameAttribute::Extension(flag) if flag.eq_ignore_ascii_case("\\Drafts"))
            });
            let role = if advertised_drafts && !name.name.eq_ignore_ascii_case("INBOX") {
                Some(FolderRole::Drafts)
            } else {
                account.settings.provider.folder_role(&display_name, &name.attributes)
            };
            let draft_priority = match (selectable, role, advertised_drafts) {
                (true, Some(FolderRole::Drafts), true) => 2,
                (true, Some(FolderRole::Drafts), false) => 1,
                _ => 0,
            };
            if !reindex {
                reindex = transaction.prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM folders f JOIN message_folders mf ON mf.folder_id=f.id
                     WHERE f.account_id=?1 AND f.name=?2 AND (f.role IS NOT ?3 OR f.selectable IS NOT ?4))",
                )?.query_row(
                    params![account.id, name.name, role.map(FolderRole::as_str), selectable],
                    |row| row.get(0),
                )?;
            }
            transaction.execute(
                "INSERT INTO folders(id,account_id,name,delimiter,role,display_name,selectable,draft_priority)
                VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                ON CONFLICT(account_id,name) DO UPDATE SET delimiter=excluded.delimiter,role=excluded.role,
                    display_name=excluded.display_name,selectable=excluded.selectable,draft_priority=excluded.draft_priority",
                params![Uuid::new_v4().to_string(), account.id, &name.name, &name.delimiter,
                    role.map(FolderRole::as_str), display_name, selectable, draft_priority],
            )?;
        }
        let existing: Vec<(String, String)> = {
            let mut statement = transaction.prepare(
                "SELECT f.id,f.name FROM folders f WHERE f.account_id=?1 AND NOT EXISTS (
                    SELECT 1 FROM pending_ops p WHERE p.account_id=f.account_id AND p.kind='move'
                    AND json_extract(p.payload_json,'$.to_id')=f.id
                    AND json_extract(p.payload_json,'$.ensure_target')=1)",
            )?;
            let rows = statement.query_map([&account.id], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (id, _) in existing.iter().filter(|(_, name)| !current.contains(name.as_str())) {
            remove_catalog_folder(&transaction, &account.id, id)?;
        }
        if reindex {
            crate::contacts::correspondence::schedule_backfill(&transaction)?;
        }
        transaction.execute(
            "INSERT INTO draft_mailboxes(account_id,folder_id) VALUES (?1,(
                SELECT id FROM folders WHERE account_id=?1 AND draft_priority>0
                ORDER BY draft_priority DESC,
                    id IS NOT (SELECT folder_id FROM draft_mailboxes WHERE account_id=?1),name,id LIMIT 1
             )) ON CONFLICT(account_id) DO UPDATE SET folder_id=excluded.folder_id",
            [&account.id],
        )?;
        transaction.commit()?;
        let folders = stored_folders(db, &account.id, false)?;
        Ok(folders
            .into_iter()
            .filter(|folder| current.contains(folder.name.as_str()))
            .collect())
    })
}

pub(super) fn stored_folders(
    db: &Connection,
    account_id: &str,
    frequent_only: bool,
) -> Result<Vec<RemoteFolder>> {
    let mut statement = db.prepare(
        "WITH catalog AS (
            SELECT f.*,role='drafts' OR EXISTS (SELECT 1 FROM drafts d
                WHERE d.account_id=f.account_id AND d.remote_folder_id=f.id) AS tracks_drafts
            FROM folders f WHERE f.account_id=?1 AND f.selectable=1
        ) SELECT id,name,uidvalidity,highest_modseq,last_uid,COALESCE(role='inbox',0),COALESCE(tracks_drafts,0)
        FROM catalog WHERE NOT ?2 OR role='inbox' OR tracks_drafts
        ORDER BY role IS NOT 'inbox',name",
    )?;
    let rows = statement.query_map(params![account_id, frequent_only], |row| {
        Ok(RemoteFolder {
            id: row.get(0)?,
            name: row.get(1)?,
            uidvalidity: row.get(2)?,
            highest_modseq: row.get(3)?,
            last_uid: row.get(4)?,
            inbox: row.get(5)?,
            drafts: row.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

async fn list_catalog<T>(
    session: &mut Session<T>,
    protocol: FolderProtocol,
) -> Result<Vec<ListedFolder>>
where
    T: AsyncRead + AsyncWrite + Unpin + Debug + Send,
{
    if protocol.special_use {
        let result = imap_command(read_list(session, r#"LIST "" "*" RETURN (SPECIAL-USE)"#)).await;
        match result {
            Err(ImapError::No(_) | ImapError::Bad(_)) => {}
            result => return result.map_err(imap_error),
        }
    }
    imap_request(read_list(session, r#"LIST "" "*""#)).await
}

async fn read_list<T>(
    session: &mut Session<T>,
    command: &str,
) -> async_imap::error::Result<Vec<ListedFolder>>
where
    T: AsyncRead + AsyncWrite + Unpin + Debug + Send,
{
    let tag = session.run_command(command).await?;
    let mut list = Vec::new();
    // Only a complete LIST may remove entries from the local folder catalog.
    while let Some(reply) = session.read_response().await? {
        match reply.parsed() {
            Response::MailboxData(MailboxDatum::List(entry)) => list.push(ListedFolder {
                name: entry.name.to_string(),
                delimiter: entry.delimiter.as_deref().map(str::to_owned),
                attributes: entry
                    .name_attributes
                    .iter()
                    .cloned()
                    .map(NameAttribute::into_owned)
                    .collect(),
            }),
            Response::Done {
                tag: reply_tag,
                status,
                ..
            } if *reply_tag == tag => {
                return match status {
                    Status::Ok => Ok(list),
                    Status::No => Err(ImapError::No("LIST".into())),
                    Status::Bad => Err(ImapError::Bad("LIST".into())),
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
    Err(ImapError::ConnectionLost)
}

async fn execute<T>(
    database: &Database,
    account: &Account,
    session: &mut Session<T>,
    protocol: FolderProtocol,
    action: FolderAction,
) -> Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin + Debug + Send,
{
    let list = list_catalog(session, protocol).await?;
    store_folders(database, account, &list, protocol.utf8)?;
    match action {
        FolderAction::Create { name, parent_id } => {
            let (prefix, delimiter) = if let Some(id) = parent_id {
                let parent = find_folder(database, &account.id, &id, &list)?;
                let delimiter = parent
                    .delimiter
                    .as_deref()
                    .filter(|_| !parent.attributes.contains(&NameAttribute::NoInferiors))
                    .ok_or_else(|| {
                        CoreError::InvalidInput(
                            i18n::pick(
                                "服务器不允许在该位置创建子文件夹",
                                "The server does not allow subfolders at this location",
                            )
                            .into(),
                        )
                    })?;
                (
                    join_prefix(&parent.name, delimiter),
                    Some(delimiter.to_owned()),
                )
            } else {
                let roots = imap_request(read_list(session, r#"LIST "" """#)).await?;
                match roots.first() {
                    Some(root) => (
                        root.delimiter
                            .as_deref()
                            .map_or_else(String::new, |delimiter| {
                                join_prefix(&root.name, delimiter)
                            }),
                        root.delimiter.as_deref().map(str::to_owned),
                    ),
                    None => (
                        String::new(),
                        list.iter().find_map(|entry| entry.delimiter.clone()),
                    ),
                }
            };
            let path = prefix + &wire_leaf(&name, delimiter.as_deref(), protocol.utf8)?;
            ensure_available(&list, &path, delimiter.as_deref(), false)?;
            let display = display_name(&path, protocol.utf8);
            let role = account
                .settings
                .provider
                .folder_role(&display, &[])
                .map(FolderRole::as_str);
            check_response(
                i18n::pick("新建文件夹", "folder creation"),
                &imap_command(session.create(&path)).await,
            )?;
            database.with_connection(|db| {
                db.execute(
                    "INSERT INTO folders(id,account_id,name,display_name,delimiter,role)
                     VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(account_id,name) DO NOTHING",
                    params![
                        Uuid::new_v4().to_string(),
                        account.id,
                        path,
                        display,
                        delimiter,
                        role
                    ],
                )?;
                Ok(())
            })
        }
        FolderAction::Rename { folder_id, name } => {
            let folder = find_folder(database, &account.id, &folder_id, &list)?;
            let old_name = folder.name.as_str();
            let delimiter = folder.delimiter.as_deref();
            let protected = list.iter().any(|entry| {
                within(&entry.name, old_name, delimiter)
                    && system_folder(account, entry, protocol.utf8)
            });
            if !selectable(folder) || protected {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "系统文件夹及其上级目录受保护，无法重命名",
                        "System folders and their parent folders cannot be renamed",
                    )
                    .into(),
                ));
            }
            let leaf = wire_leaf(&name, delimiter, protocol.utf8)?;
            let parent = delimiter
                .and_then(|sep| old_name.rsplit_once(sep).map(|(parent, _)| (parent, sep)));
            let new_name = match parent {
                Some((parent, sep)) => format!("{parent}{sep}{leaf}"),
                None => leaf,
            };
            if new_name == old_name {
                return Ok(());
            }
            ensure_available(&list, &new_name, delimiter, true)?;
            let change = PendingChange {
                folder_id,
                old_name: old_name.to_owned(),
                new_name: Some(new_name.clone()),
                delimiter: delimiter.map(str::to_owned),
            };
            record_change(database, &account.id, &change)?;
            let result = imap_command(session.rename(old_name, &new_name)).await;
            finish_edit(
                database,
                &account.id,
                &change,
                protocol.utf8,
                i18n::pick("重命名文件夹", "folder renaming"),
                result,
            )
        }
        FolderAction::Delete { folder_id } => {
            let folder = find_folder(database, &account.id, &folder_id, &list)?;
            if !selectable(folder) || system_folder(account, folder, protocol.utf8) {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "该文件夹由服务器管理，无法删除",
                        "This server-managed folder cannot be deleted",
                    )
                    .into(),
                ));
            }
            let change = PendingChange {
                folder_id,
                old_name: folder.name.clone(),
                new_name: None,
                delimiter: folder.delimiter.as_deref().map(str::to_owned),
            };
            record_change(database, &account.id, &change)?;
            let result = imap_command(session.delete(&folder.name)).await;
            finish_edit(
                database,
                &account.id,
                &change,
                protocol.utf8,
                i18n::pick("删除文件夹", "folder deletion"),
                result,
            )
        }
    }
}

fn find_folder<'a>(
    database: &Database,
    account_id: &str,
    folder_id: &str,
    list: &'a [ListedFolder],
) -> Result<&'a ListedFolder> {
    let wire_name: Option<String> = database.with_connection(|db| {
        Ok(db
            .query_row(
                "SELECT name FROM folders WHERE id=?1 AND account_id=?2",
                params![folder_id, account_id],
                |row| row.get(0),
            )
            .optional()?)
    })?;
    wire_name
        .and_then(|wire| list.iter().find(|entry| entry.name == wire))
        .ok_or_else(|| {
            CoreError::NotFound(
                i18n::pick(
                    "该文件夹已从服务器移除，请更新列表后重试",
                    "The server removed this folder. Refresh the list and try again.",
                )
                .into(),
            )
        })
}

fn selectable(name: &ListedFolder) -> bool {
    !name.attributes.iter().any(|attribute| {
        matches!(attribute, NameAttribute::NoSelect)
            || matches!(attribute, NameAttribute::Extension(flag) if flag.eq_ignore_ascii_case("\\NonExistent"))
    })
}

fn system_folder(account: &Account, folder: &ListedFolder, utf8: bool) -> bool {
    account
        .settings
        .provider
        .folder_role(&display_name(&folder.name, utf8), &folder.attributes)
        .is_some()
}

fn join_prefix(root: &str, delimiter: &str) -> String {
    if root.is_empty() || root.ends_with(delimiter) {
        return root.to_owned();
    }
    format!("{root}{delimiter}")
}

fn within(candidate: &str, root: &str, delimiter: Option<&str>) -> bool {
    candidate.strip_prefix(root).is_some_and(|suffix| {
        suffix.is_empty() || delimiter.is_some_and(|delimiter| suffix.starts_with(delimiter))
    })
}

fn ensure_available(
    list: &[ListedFolder],
    path: &str,
    delimiter: Option<&str>,
    include_children: bool,
) -> Result<()> {
    if path.eq_ignore_ascii_case("INBOX")
        || list.iter().any(|entry| {
            entry.name == path || (include_children && within(&entry.name, path, delimiter))
        })
    {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "该位置已有同名文件夹",
                "A folder with this name already exists here",
            )
            .into(),
        ));
    }
    Ok(())
}

fn wire_leaf(name: &str, delimiter: Option<&str>, utf8: bool) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput(
            i18n::pick("请输入有效的文件夹名称", "Enter a valid folder name").into(),
        ));
    }
    let wire = if utf8 {
        name.to_owned()
    } else {
        encode_mailbox_name(name)
    };
    if delimiter.is_some_and(|sep| name.contains(sep) || wire.contains(sep)) {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "文件夹名称不能包含服务器的层级分隔符",
                "Folder names cannot contain the server’s hierarchy delimiter",
            )
            .into(),
        ));
    }
    Ok(wire)
}

fn check_response(label: &str, result: &async_imap::error::Result<()>) -> Result<()> {
    match result {
        Ok(()) => Ok(()),
        Err(ImapError::No(_) | ImapError::Bad(_)) => Err(CoreError::InvalidInput(i18n::format!(
            "服务器拒绝{label}。请检查同名文件夹和操作权限。",
            "The server rejected {label}. Check for duplicate folder names and verify permissions."
        ))),
        Err(ImapError::Validate(_)) => Err(CoreError::InvalidInput(
            i18n::pick(
                "文件夹名称含有无效字符",
                "The folder name contains invalid characters",
            )
            .into(),
        )),
        Err(_) => Err(CoreError::Network(i18n::format!(
            "未能确认{label}的结果，Pipit Mail 会重新同步服务器文件夹。",
            "Could not confirm {label}. Pipit Mail will sync the server folder list again."
        ))),
    }
}

fn record_change(database: &Database, account_id: &str, change: &PendingChange) -> Result<()> {
    database.with_connection(|db| {
        let tx = db.transaction()?;
        if change.new_name.is_none() {
            let moving = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_ops WHERE account_id=?1 AND kind='move' AND
                  (json_extract(payload_json,'$.from_id')=?2 OR json_extract(payload_json,'$.to_id')=?2))",
                params![account_id, change.folder_id],
                |row| row.get::<_, bool>(0),
            )?;
            if moving {
                return Err(CoreError::InvalidInput(i18n::pick("该文件夹还有待同步的邮件移动，请同步后再删除", "This folder has pending message moves. Sync it before deleting.").into()));
            }
        }
        tx.execute(
            "INSERT INTO pending_folder_changes(account_id,folder_id,old_name,new_name,delimiter)
             VALUES (?1,?2,?3,?4,?5)",
            params![account_id, change.folder_id, change.old_name, change.new_name, change.delimiter],
        )?;
        tx.commit()?;
        Ok(())
    })
}

fn finish_edit(
    database: &Database,
    account_id: &str,
    change: &PendingChange,
    utf8: bool,
    label: &str,
    result: async_imap::error::Result<()>,
) -> Result<()> {
    let status = check_response(label, &result);
    if !matches!(status, Err(CoreError::Network(_))) {
        database.with_connection(|db| {
            let tx = db.transaction()?;
            if status.is_ok() {
                apply_change(&tx, account_id, change, utf8)?;
            }
            clear_change(&tx, account_id)?;
            tx.commit()?;
            Ok(())
        })?;
    }
    status
}

fn clear_change(db: &Connection, account_id: &str) -> Result<()> {
    db.execute(
        "DELETE FROM pending_folder_changes WHERE account_id=?1",
        [account_id],
    )?;
    Ok(())
}

fn reconcile_pending(
    db: &Connection,
    account_id: &str,
    list: &[ListedFolder],
    utf8: bool,
) -> Result<()> {
    let pending = db.query_row(
        "SELECT folder_id,old_name,new_name,delimiter FROM pending_folder_changes WHERE account_id=?1",
        [account_id],
        |row| Ok(PendingChange { folder_id: row.get(0)?, old_name: row.get(1)?, new_name: row.get(2)?, delimiter: row.get(3)? }),
    ).optional()?;
    let Some(change) = pending else {
        return Ok(());
    };
    let old = list.iter().find(|entry| entry.name == change.old_name);
    let applied = match &change.new_name {
        Some(new) => old.is_none() && list.iter().any(|entry| entry.name == *new),
        None => old.is_none_or(|entry| !selectable(entry)),
    };
    if applied {
        apply_change(db, account_id, &change, utf8)?;
    }
    clear_change(db, account_id)
}

fn apply_change(
    db: &Connection,
    account_id: &str,
    change: &PendingChange,
    utf8: bool,
) -> Result<()> {
    if let Some(next) = &change.new_name {
        let mut rows = db.prepare("SELECT id,name FROM folders WHERE account_id=?1")?;
        let entries = rows
            .query_map([account_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, wire) in entries {
            if !within(&wire, &change.old_name, change.delimiter.as_deref()) {
                continue;
            }
            let target = format!("{next}{}", &wire[change.old_name.len()..]);
            let display = display_name(&target, utf8);
            db.execute(
                "UPDATE folders SET name=?2,display_name=?3 WHERE id=?1",
                params![id, target, display],
            )?;
            db.execute(
                "UPDATE pending_ops SET payload_json=json_set(payload_json,'$.to_name',?3)
                 WHERE account_id=?1 AND kind='move' AND json_extract(payload_json,'$.to_id')=?2",
                params![account_id, id, target],
            )?;
        }
    } else {
        db.execute(
            "DELETE FROM messages WHERE account_id=?1 AND move_to IS NULL
             AND EXISTS (SELECT 1 FROM message_folders mf WHERE mf.message_id=messages.id AND mf.folder_id=?2)
             AND NOT EXISTS (SELECT 1 FROM message_folders mf WHERE mf.message_id=messages.id AND mf.folder_id<>?2)
             AND NOT EXISTS (SELECT 1 FROM drafts d WHERE d.account_id=messages.account_id
                 AND (d.remote_cache_id=messages.id OR d.conflict_message_id=messages.id))",
            params![account_id, change.folder_id],
        )?;
        remove_catalog_folder(db, account_id, &change.folder_id)?;
    }
    Ok(())
}

fn remove_catalog_folder(db: &Connection, account_id: &str, folder_id: &str) -> Result<()> {
    let affected = db
        .prepare_cached(
            "SELECT message_id FROM message_folders WHERE folder_id=?1
         UNION SELECT id FROM messages WHERE account_id=?2 AND (move_to=?1 OR move_from=?1)",
        )?
        .query_map(params![folder_id, account_id], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // Record successful catalog evidence before the foreign key clears the old folder link.
    db.execute(
        "UPDATE drafts SET remote_folder_removed=1 WHERE account_id=?1 AND remote_folder_id=?2",
        params![account_id, folder_id],
    )?;
    db.execute(
        "DELETE FROM folders WHERE account_id=?1 AND id=?2",
        params![account_id, folder_id],
    )?;
    for id in affected {
        crate::contacts::correspondence::record_with_contact_star(db, &id)?;
    }
    Ok(())
}

fn display_name(wire: &str, utf8: bool) -> String {
    if utf8 {
        wire.to_owned()
    } else {
        decode_mailbox_name(wire)
    }
}

fn encode_mailbox_name(name: &str) -> String {
    fn flush_shifted(wire: &mut String, shifted: &mut Vec<u8>) {
        if !shifted.is_empty() {
            wire.push('&');
            wire.push_str(&STANDARD_NO_PAD.encode(&*shifted).replace('/', ","));
            wire.push('-');
            shifted.clear();
        }
    }

    let mut wire = String::new();
    let mut shifted = Vec::new();
    for character in name.chars() {
        if character.is_ascii() {
            flush_shifted(&mut wire, &mut shifted);
            wire.push(character);
            if character == '&' {
                wire.push('-');
            }
        } else {
            for unit in character.encode_utf16(&mut [0; 2]) {
                shifted.extend(unit.to_be_bytes());
            }
        }
    }
    flush_shifted(&mut wire, &mut shifted);
    wire
}

fn decode_mailbox_name(wire: &str) -> String {
    let mut decoded = String::new();
    let mut rest = wire;
    while let Some((head, tail)) = rest.split_once('&') {
        decoded.push_str(head);
        let Some((encoded, remaining)) = tail.split_once('-') else {
            decoded.push('&');
            decoded.push_str(tail);
            return decoded;
        };
        if encoded.is_empty() {
            decoded.push('&');
        } else if let Some(text) = STANDARD_NO_PAD
            .decode(encoded.replace(',', "/"))
            .ok()
            .filter(|bytes| bytes.len() % 2 == 0)
            .and_then(|bytes| {
                let utf16: Vec<_> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_be_bytes)
                    .collect();
                String::from_utf16(&utf16).ok()
            })
        {
            decoded.push_str(&text);
        } else {
            decoded.push('&');
            decoded.push_str(encoded);
            decoded.push('-');
        }
        rest = remaining;
    }
    decoded.push_str(rest);
    decoded
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{accounts::AuthState, protocol::tests::serve_commands};
    use async_imap::Client;
    use serde_json::json;
    use std::time::Duration;
    use tokio::io::duplex;

    const LIST: &str = "LIST \"\" \"*\"";
    const INITIAL: &str = "* LIST () \"/\" \"INBOX\"\r\n\
* LIST () \"/\" \"Projects\"\r\n\
* LIST () \"/\" \"Projects/Notes\"\r\n";
    const RENAMED: &str = "* LIST () \"/\" \"INBOX\"\r\n\
* LIST () \"/\" \"Work\"\r\n\
* LIST () \"/\" \"Work/Notes\"\r\n";

    fn setup() -> (Database, Account) {
        let db = Database::open(":memory:").unwrap();
        db.with_connection(|db| {
            db.execute_batch(
                "INSERT INTO accounts(id,display_name,email,username,provider,auth_type,
                     imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls)
                 VALUES ('account','Fixture','fixture@example.test','fixture','generic','password',
                     'imap.example.test',993,'tls','smtp.example.test',465,'tls');
                 INSERT INTO folders(id,account_id,name,delimiter,display_name,role)
                 VALUES ('inbox','account','INBOX','/','INBOX','inbox'),
                     ('project','account','Projects','/','Projects',NULL),
                     ('notes','account','Projects/Notes','/','Projects/Notes',NULL);
                 INSERT INTO messages(id,account_id,subject,date) VALUES
                     ('shared','account','In two folders',unixepoch()),
                     ('only','account','In Projects only',unixepoch());
                 INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity)
                 VALUES ('shared','inbox',1,10),('shared','project',1,10),('only','project',2,10);",
            )?;
            Ok(())
        })
        .unwrap();
        let settings = serde_json::from_value(json!({
            "display_name": "Fixture",
            "email": "fixture@example.test",
            "username": "fixture",
            "provider": "generic",
            "auth_type": "password",
            "imap": {"host": "imap.example.test", "port": 993, "tls": "tls"},
            "smtp": {"host": "smtp.example.test", "port": 465, "tls": "tls"},
            "auto_saves_sent": false, "sync_window_days": 90,
            "color": "#286557", "enabled": true, "muted": true
        }))
        .unwrap();
        (
            db,
            Account {
                id: "account".into(),
                settings,
                auth_state: AuthState::Ready,
            },
        )
    }

    #[test]
    fn folder_refresh_preserves_the_local_destination_for_a_queued_archive() {
        use super::super::mutations::{enqueue, Mutation};

        let (db, account) = setup();
        db.with_connection(|db| {
            enqueue(db, "shared", &Mutation::Archive, Some("inbox"))?;
            Ok(())
        })
        .unwrap();

        let listed = [ListedFolder {
            name: "INBOX".into(),
            delimiter: Some("/".into()),
            attributes: vec![],
        }];
        let folders = store_folders(&db, &account, &listed, false).unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].id, "inbox");
        db.with_connection(|db| {
            let destination: String = db.query_row(
                "SELECT f.name FROM messages m JOIN folders f ON f.id=m.move_to WHERE m.id='shared'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(destination, "Archive");
            Ok(())
        }).unwrap();
    }

    #[test]
    fn draft_catalog_prefers_selectable_special_use_and_keeps_a_tied_binding() {
        let (db, account) = setup();
        let listed = |name: &str, attributes| ListedFolder {
            name: name.into(),
            delimiter: Some("/".into()),
            attributes,
        };
        let primary = || {
            db.with_connection(|db| {
                Ok(db.query_row(
                    "SELECT f.name FROM draft_mailboxes b JOIN folders f ON f.id=b.folder_id",
                    [],
                    |row| row.get::<_, String>(0),
                )?)
            })
            .unwrap()
        };

        assert!(db
            .with_connection(|db| {
                Ok(
                    db.query_row("SELECT count(*)=0 FROM draft_mailboxes", [], |row| {
                        row.get::<_, bool>(0)
                    })?,
                )
            })
            .unwrap());
        store_folders(&db, &account, &[listed("Drafts", vec![])], false).unwrap();
        assert_eq!(primary(), "Drafts");

        for names in [
            vec!["Z preferred"],
            vec!["A preferred", "Z preferred"],
            vec!["A preferred"],
        ] {
            let mut catalog = vec![
                listed("Drafts", vec![]),
                listed(
                    "0 hidden",
                    vec![NameAttribute::Drafts, NameAttribute::NoSelect],
                ),
            ];
            catalog.extend(
                names
                    .iter()
                    .map(|name| listed(name, vec![NameAttribute::Drafts])),
            );
            store_folders(&db, &account, &catalog, false).unwrap();
            assert_eq!(primary(), *names.last().unwrap());
        }
    }

    async fn perform(
        db: &Database,
        account: &Account,
        action: FolderAction,
        commands: &[(&str, &str, &str)],
    ) -> Result<()> {
        let (client, server) = duplex(2048);
        let client = async {
            let mut session = Client::new(client).login("fixture", "fake").await.unwrap();
            execute(db, account, &mut session, FolderProtocol::default(), action).await
        };
        let ((), result) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(serve_commands(server, commands), client)
        })
        .await
        .unwrap();
        result
    }

    fn folder_path(database: &Database, id: &str) -> Option<String> {
        database
            .with_connection(|db| {
                Ok(db
                    .query_row("SELECT name FROM folders WHERE id=?1", [id], |row| {
                        row.get(0)
                    })
                    .optional()?)
            })
            .unwrap()
    }

    #[tokio::test]
    async fn creates_a_chinese_folder_in_the_server_namespace() {
        let (db, account) = setup();
        perform(
            &db,
            &account,
            FolderAction::Create {
                name: "测试&QA".into(),
                parent_id: None,
            },
            &[
                (LIST, INITIAL, "OK listed"),
                (
                    "LIST \"\" \"\"",
                    "* LIST (\\Noselect) \".\" \"Personal.\"\r\n",
                    "OK root",
                ),
                ("CREATE \"Personal.&bUuL1Q-&-QA\"", "", "OK created"),
            ],
        )
        .await
        .unwrap();
        db.with_connection(|db| {
            let created: (String, String) = db.query_row(
                "SELECT display_name,delimiter FROM folders WHERE name='Personal.&bUuL1Q-&-QA'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(created, ("Personal.测试&QA".into(), ".".into()));
            Ok(())
        })
        .unwrap();
        assert!(wire_leaf("a.b", Some("."), false).is_err());
        assert!(wire_leaf("x\r\ny", Some("/"), false).is_err());
    }

    #[tokio::test]
    async fn reconciles_a_rename_after_disconnect_and_retries_moves_with_the_new_path() {
        let (db, account) = setup();
        db.with_connection(|db| {
            db.execute(
                "INSERT INTO pending_ops(id,account_id,message_id,kind,payload_json)
                 VALUES ('move','account','shared','move',?1)",
                [json!({"type":"move","from_id":"inbox","to_id":"notes","to_name":"Projects/Notes"}).to_string()],
            )?;
            Ok(())
        }).unwrap();
        let result = perform(
            &db,
            &account,
            FolderAction::Rename {
                folder_id: "project".into(),
                name: "Work".into(),
            },
            &[
                (LIST, INITIAL, "OK listed"),
                ("RENAME \"Projects\" \"Work\"", "", ""),
            ],
        )
        .await;
        assert!(matches!(result, Err(CoreError::Network(_))));
        assert_eq!(folder_path(&db, "project").as_deref(), Some("Projects"));

        // The next complete LIST reports that the server applied the edit.
        perform(
            &db,
            &account,
            FolderAction::Create {
                name: "2026".into(),
                parent_id: Some("notes".into()),
            },
            &[
                (LIST, RENAMED, "OK listed"),
                ("CREATE \"Work/Notes/2026\"", "", "OK created"),
            ],
        )
        .await
        .unwrap();
        assert_eq!(folder_path(&db, "project").as_deref(), Some("Work"));
        assert_eq!(folder_path(&db, "notes").as_deref(), Some("Work/Notes"));
        db.with_connection(|db| {
            let move_name: String = db.query_row(
                "SELECT json_extract(payload_json,'$.to_name') FROM pending_ops WHERE id='move'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(move_name, "Work/Notes");
            let links: u64 = db.query_row(
                "SELECT count(*) FROM message_folders WHERE folder_id='project'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(links, 2);
            Ok(())
        })
        .unwrap();
    }

    #[tokio::test]
    async fn catalog_or_delete_rejection_keeps_cached_messages_and_delete_ack_removes_only_that_folder(
    ) {
        let (db, account) = setup();
        for (commands, expected_network) in [
            (
                vec![(
                    LIST,
                    "* LIST () \"/\" \"INBOX\"\r\n",
                    "NO permission denied",
                )],
                true,
            ),
            (
                vec![
                    (LIST, INITIAL, "OK listed"),
                    ("DELETE \"Projects\"", "", "NO permission denied"),
                ],
                false,
            ),
        ] {
            let result = perform(
                &db,
                &account,
                FolderAction::Delete {
                    folder_id: "project".into(),
                },
                &commands,
            )
            .await;
            assert_eq!(
                matches!(result, Err(CoreError::Network(_))),
                expected_network
            );
            assert!(result.is_err());
            assert_eq!(folder_path(&db, "project").as_deref(), Some("Projects"));
        }
        let inbox = perform(
            &db,
            &account,
            FolderAction::Delete {
                folder_id: "inbox".into(),
            },
            &[(LIST, INITIAL, "OK listed")],
        )
        .await;
        assert!(matches!(inbox, Err(CoreError::InvalidInput(_))));
        perform(
            &db,
            &account,
            FolderAction::Delete {
                folder_id: "project".into(),
            },
            &[
                (LIST, INITIAL, "OK listed"),
                ("DELETE \"Projects\"", "", "OK deleted"),
            ],
        )
        .await
        .unwrap();
        assert_eq!(folder_path(&db, "project"), None);
        assert_eq!(folder_path(&db, "notes").as_deref(), Some("Projects/Notes"));
        db.with_connection(|db| {
            let left: String =
                db.query_row("SELECT group_concat(id) FROM messages", [], |row| {
                    row.get(0)
                })?;
            assert_eq!(left, "shared");
            Ok(())
        })
        .unwrap();
    }
}
