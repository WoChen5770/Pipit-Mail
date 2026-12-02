use super::{
    decode_json, outgoing_message_id, parse_address, read_draft, retire_remote_draft,
    validate_sender, Draft, SELECT_DRAFT,
};
use crate::{
    accounts::{Account, AuthState},
    protocol::{imap_request, smtp_error, smtp_transport, ImapConnection, NETWORK_TIMEOUT},
    provider::AuthType,
    sync::{expunge_uid, MailSync},
    CoreError, Result,
};
use lettre::{address::Envelope, AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use rusqlite::{params, OptionalExtension};
use std::time::Duration;
use uuid::Uuid;

#[cfg(test)]
mod tests;

pub(crate) async fn sync_drafts_in_background(sync: &MailSync, account: &Account) {
    let mut delay = 3;
    loop {
        tokio::time::sleep(Duration::from_secs(delay)).await;
        let pending = sync
            .database
            .with_connection(|db| {
                Ok(db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM drafts WHERE account_id=?1
                AND revision<>synced_revision AND (sync_now=1 OR last_synced_at<=unixepoch()-20))
                OR EXISTS(SELECT 1 FROM draft_cleanup WHERE account_id=?1)",
                    [&account.id],
                    |row| row.get::<_, bool>(0),
                )?)
            })
            .unwrap_or(false);
        if !pending {
            delay = 3;
            continue;
        }
        let result = async {
            let mut connection = sync.accounts.imap(account).await?;
            sync_drafts(sync, account, &mut connection).await?;
            let _ = imap_request(connection.session.logout()).await;
            Ok::<(), CoreError>(())
        }
        .await;
        delay = if result.is_ok() {
            3
        } else {
            (delay * 2).min(60)
        };
    }
}

async fn sync_drafts(
    sync: &MailSync,
    account: &Account,
    connection: &mut ImapConnection,
) -> Result<()> {
    let pending = sync.database.with_connection(|db| {
        let mut statement = db.prepare(
            "SELECT id,revision FROM drafts WHERE account_id=?1 AND revision<>synced_revision
            AND (sync_now=1 OR last_synced_at<=unixepoch()-20)
            ORDER BY updated_at LIMIT 12",
        )?;
        let rows = statement.query_map([&account.id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut drafts = Vec::new();
        for row in rows {
            let (id, revision) = row?;
            let draft = db.query_row(&format!("{SELECT_DRAFT} WHERE id=?1"), [&id], read_draft)?;
            drafts.push((draft, revision));
        }
        Ok(drafts)
    })?;
    if !pending.is_empty() {
        let (folder_id, name) =
            ensure_folder(sync, connection, account, "drafts", "Drafts").await?;
        for (draft, revision) in pending {
            let message_id = format!("{}-{revision}@draft.pipit.local", draft.id);
            let raw = match sync.build_message(account, &draft, &message_id, true) {
                Ok(message) => message.formatted(),
                Err(_) => continue,
            };
            let (validity, uid) =
                append_once(connection, &name, &message_id, "(\\Draft \\Seen)", &raw).await?;
            sync.database.with_connection(|db| {
                let transaction = db.transaction()?;
                let current: Option<(String, i64)> = transaction.query_row("SELECT account_id,revision FROM drafts WHERE id=?1", [&draft.id],
                    |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
                if let Some((_, current_revision)) = current.filter(|(id,_)| id == &account.id) {
                    retire_remote_draft(&transaction, &draft.id)?;
                    transaction.execute("UPDATE drafts SET remote_uid=?2,remote_folder_id=?3,remote_uidvalidity=?4,
                        synced_revision=?5,last_synced_at=unixepoch(),sync_now=CASE WHEN revision=?5 THEN 0 ELSE sync_now END
                        WHERE id=?1", params![draft.id,uid,folder_id,validity,revision])?;
                    if current_revision == revision {
                        transaction.execute("DELETE FROM draft_cleanup WHERE folder_id=?1 AND uidvalidity=?2 AND uid=?3", params![folder_id,validity,uid])?;
                    }
                } else {
                    transaction.execute("INSERT OR IGNORE INTO draft_cleanup(account_id,folder_id,uidvalidity,uid) VALUES (?1,?2,?3,?4)", params![account.id,folder_id,validity,uid])?;
                }
                transaction.commit()?;
                Ok(())
            })?;
        }
    }
    let cleanup = sync.database.with_connection(|db| {
        let mut statement = db.prepare(
            "SELECT c.folder_id,f.name,c.uidvalidity,c.uid FROM draft_cleanup c
            JOIN folders f ON f.id=c.folder_id WHERE c.account_id=?1 ORDER BY c.rowid LIMIT 20",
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
    for (id, name, validity, uid) in cleanup {
        let folder = imap_request(connection.session.select(&name)).await?;
        if folder.uid_validity == Some(validity) {
            expunge_uid(connection, uid).await?;
        }
        sync.database.with_connection(|db| {
            db.execute(
                "DELETE FROM draft_cleanup WHERE folder_id=?1 AND uidvalidity=?2 AND uid=?3",
                params![id, validity, uid],
            )?;
            Ok(())
        })?;
    }
    Ok(())
}

struct Work {
    id: String,
    draft: Draft,
    eml_path: String,
    accepted: bool,
}

impl MailSync {
    pub(crate) fn record_smtp_acceptance(&self, id: &str) -> Result<()> {
        let (contacts_changed, account_id) = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let (account_id, primary, draft): (String, String, Draft) = transaction
                .query_row(
                    "SELECT o.account_id,a.email,o.draft_json FROM outbox o
                     JOIN accounts a ON a.id=o.account_id WHERE o.id=?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?, decode_json(row, 2)?)),
                )
                .optional()?
                .ok_or_else(|| CoreError::NotFound("发件箱邮件已不存在".into()))?;
            transaction.execute(
                "UPDATE outbox SET smtp_accepted=1,state='preparing',last_error=NULL WHERE id=?1",
                [id],
            )?;
            crate::contacts::record_outgoing(
                &transaction,
                &account_id,
                draft.to.iter().chain(&draft.cc).chain(&draft.bcc),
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
            let contacts_changed = crate::contacts::reconcile_in(&transaction, 100)? > 0;
            transaction.commit()?;
            Ok((contacts_changed, account_id))
        })?;
        if contacts_changed {
            self.emit(crate::events::CoreEvent::ContactsChanged);
        }
        self.changed(&account_id);
        Ok(())
    }
}

pub(crate) async fn deliver_in_background(sync: &MailSync, account: &Account) {
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let next = sync.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let work = transaction
                .query_row(
                    "SELECT id,draft_json,eml_path,smtp_accepted FROM outbox
                WHERE account_id=?1 AND state IN ('queued','retry') AND next_attempt_at<=unixepoch()
                ORDER BY created_at,id LIMIT 1",
                    [&account.id],
                    |row| {
                        Ok(Work {
                            id: row.get(0)?,
                            draft: decode_json(row, 1)?,
                            eml_path: row.get(2)?,
                            accepted: row.get(3)?,
                        })
                    },
                )
                .optional()?;
            if let Some(work) = &work {
                transaction.execute(
                    "UPDATE outbox SET state='preparing' WHERE id=?1",
                    [&work.id],
                )?;
            }
            transaction.commit()?;
            Ok(work)
        });
        let Ok(Some(work)) = next else {
            continue;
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

fn record_delivery_failure(
    sync: &MailSync,
    id: &str,
    error: &CoreError,
    uncertain: bool,
) -> Result<()> {
    let state = if uncertain {
        "uncertain"
    } else if matches!(error, CoreError::Network(_)) {
        "retry"
    } else {
        "failed"
    };
    sync.database.with_connection(|db| {
        db.execute(
            "UPDATE outbox SET state=?2,last_error=?3,attempts=attempts+1,
             next_attempt_at=unixepoch()+min(300, 3 << min(attempts, 8)) WHERE id=?1",
            params![id, state, error.to_string()],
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
                    "当前无法连接 SMTP，邮件保存在发件箱".into(),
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
        "SMTP 登录被拒绝，请检查邮件服务商的发送设置".into(),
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
    Envelope::new(Some(sender), recipients)
        .map_err(|_| CoreError::InvalidInput("请至少填写一位收件人".into()))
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
                    return Err((CoreError::InvalidInput(format!(
                        "{message}。当前发件别名为 {}，请确认服务商已允许使用此地址发信，或编辑邮件并选择其他发件地址。",
                        sender.email
                    )), false));
                }
            }
            Err((error, false))
        }
        _ => Err((
            CoreError::Network("SMTP 连接在发送时中断，请确认邮件是否已投递后再重试".into()),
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
    if imap_request(connection.session.create(default))
        .await
        .is_err()
    {
        imap_request(connection.session.select(default)).await?;
    }
    sync.database.with_connection(|db| {
        db.execute(
            "INSERT INTO folders(id,account_id,name,display_name,role) VALUES (?1,?2,?3,?3,?4)
            ON CONFLICT(account_id,name) DO UPDATE SET role=excluded.role,selectable=1",
            params![Uuid::new_v4().to_string(), account.id, default, role],
        )?;
        Ok(db.query_row(
            "SELECT id,name FROM folders WHERE account_id=?1 AND name=?2",
            params![account.id, default],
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
    let selected = imap_request(connection.session.select(folder)).await?;
    let validity = selected
        .uid_validity
        .ok_or_else(|| CoreError::Network("目标文件夹没有 UIDVALIDITY".into()))?;
    let search = format!("HEADER Message-ID \"<{message_id}>\"");
    let present = imap_request(connection.search_uids(&search)).await?;
    if let Some(uid) = present.into_iter().max() {
        return Ok((validity, uid));
    }
    imap_request(connection.session.append(folder, Some(flags), None, raw)).await?;
    let present = imap_request(connection.search_uids(&search)).await?;
    let uid = present
        .into_iter()
        .max()
        .ok_or_else(|| CoreError::Network("正在等待服务器确认已保存的邮件副本".into()))?;
    Ok((validity, uid))
}
