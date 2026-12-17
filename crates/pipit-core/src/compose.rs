use crate::i18n;
mod delivery;
pub mod drafts_view;
mod edit_sessions;
#[cfg(test)]
mod snapshot_tests;
mod submission;

use crate::{
    accounts::Account, database::Database, mailbox::MailAddress, sync::MailSync, CoreError, Result,
};
use lettre::{
    message::{header::ContentType, Attachment, Mailbox, MultiPart},
    Address, Message,
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::{io::Read, sync::MutexGuard};
use uuid::Uuid;

pub(crate) use delivery::{deliver_in_background, sync_drafts_in_background};
pub use edit_sessions::{DraftEditSession, DraftEditor};

const SELECT_DRAFT: &str = "SELECT id,account_id,subject,to_json,cc_json,bcc_json,html,
    attachments_json,in_reply_to,references_json,signature_id,signature_html,compose_kind,updated_at,
    sender_json,signature_automatic,send_separately,recipient_input_json FROM drafts";

pub const MAX_COMPOSE_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;

// The editor leaves this placeholder at the saved position of the signature.
const SIGNATURE_SLOT: &str = r#"<div data-pipit-signature=""></div>"#;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct DraftSender {
    pub alias_id: Option<String>,
    pub email: String,
    pub display_name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct DraftRecipientInput {
    pub to: String,
    pub cc: String,
    pub bcc: String,
}

impl DraftRecipientInput {
    fn is_pending(&self) -> bool {
        [&self.to, &self.cc, &self.bcc]
            .iter()
            .any(|value| !value.trim().is_empty())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Draft {
    pub id: String,
    pub account_id: String,
    pub subject: String,
    pub to: Vec<MailAddress>,
    pub cc: Vec<MailAddress>,
    pub bcc: Vec<MailAddress>,
    #[serde(default)]
    pub recipient_input: DraftRecipientInput,
    pub html: String,
    pub asset_ids: Vec<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub signature_id: Option<String>,
    pub signature_html: String,
    pub kind: ComposeKind,
    #[serde(default)]
    pub sender: Option<DraftSender>,
    #[serde(default)]
    pub signature_automatic: Option<bool>,
    #[serde(default)]
    pub send_separately: bool,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Clone, Debug, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ComposeKind {
    New,
    Reply,
    ReplyAll,
    Forward,
}

impl ComposeKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Reply => "reply",
            Self::ReplyAll => "reply_all",
            Self::Forward => "forward",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ComposeAsset {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub size: u64,
    pub inline: bool,
    #[serde(skip)]
    hash: String,
}

#[derive(Clone, Copy)]
pub struct ComposeFile<'a> {
    pub filename: &'a str,
    pub mime_type: &'a str,
    pub inline: bool,
    pub bytes: &'a [u8],
}

#[derive(Debug, Serialize)]
pub struct Outgoing {
    pub id: String,
    pub account_id: String,
    pub draft: Draft,
    pub state: String,
    pub last_error: Option<String>,
    pub smtp_accepted: bool,
    pub hold_until: Option<i64>,
    pub batch_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct QueuedSend {
    pub id: String,
    pub account_id: String,
    pub subject: String,
    pub recipient_count: usize,
    pub send_separately: bool,
    pub hold_until: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct HeldAssetRecord {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub size: u64,
    pub inline: bool,
    pub hash: String,
}

impl From<&ComposeAsset> for HeldAssetRecord {
    fn from(asset: &ComposeAsset) -> Self {
        Self {
            id: asset.id.clone(),
            filename: asset.filename.clone(),
            mime_type: asset.mime_type.clone(),
            size: asset.size,
            inline: asset.inline,
            hash: asset.hash.clone(),
        }
    }
}

impl From<HeldAssetRecord> for ComposeAsset {
    fn from(record: HeldAssetRecord) -> Self {
        Self {
            id: record.id,
            filename: record.filename,
            mime_type: record.mime_type,
            size: record.size,
            inline: record.inline,
            hash: record.hash,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct HeldBatchSnapshot {
    pub draft: Draft,
    pub assets: Vec<HeldAssetRecord>,
}

impl MailSync {
    pub(crate) fn lock_compose_assets(&self) -> Result<MutexGuard<'_, ()>> {
        self.compose_assets_gate.lock().map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "草稿附件暂时不可用",
                    "Draft attachments are temporarily unavailable",
                )
                .into(),
            )
        })
    }

    pub fn drafts(&self, account_id: Option<&str>) -> Result<Vec<Draft>> {
        self.database.with_connection(|db| {
            let mut statement = db.prepare(&format!(
                "{SELECT_DRAFT} WHERE (?1 IS NULL OR account_id=?1) ORDER BY updated_at DESC"
            ))?;
            let rows = statement.query_map([account_id], read_draft)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn save_draft(&self, draft: &Draft, immediate: bool) -> Result<()> {
        self.save_draft_snapshot(draft, immediate, false)
    }

    pub fn save_open_draft(&self, draft: &Draft, immediate: bool) -> Result<()> {
        self.save_draft_snapshot(draft, immediate, true)
    }

    fn save_draft_snapshot(&self, draft: &Draft, immediate: bool, editing: bool) -> Result<()> {
        validate_draft(draft)?;
        let _assets = self.lock_compose_assets()?;
        let changed = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let changed = persist_draft(&transaction, draft, immediate)?;
            if editing {
                transaction.execute("UPDATE drafts SET editing=1 WHERE id=?1", [&draft.id])?;
            }
            transaction.commit()?;
            Ok(changed)
        })?;
        if changed {
            self.changed(&draft.account_id);
        }
        Ok(())
    }

    pub fn delete_draft(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        let _assets = self.lock_compose_assets()?;
        let account = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            ensure_draft_not_queued(&transaction, id)?;
            let account: Option<String> = transaction
                .query_row("SELECT account_id FROM drafts WHERE id=?1", [id], |row| {
                    row.get(0)
                })
                .optional()?;
            remove_draft(&transaction, id)?;
            transaction.execute("DELETE FROM compose_assets WHERE compose_id=?1", [id])?;
            transaction.commit()?;
            Ok(account)
        })?;
        if let Some(account) = account {
            self.changed(&account);
        }
        Ok(())
    }

    pub fn import_compose_asset(
        &self,
        compose_id: &str,
        account_id: &str,
        filename: &str,
        mime_type: &str,
        inline: bool,
        bytes: &[u8],
    ) -> Result<ComposeAsset> {
        let mut assets = self.import_compose_assets(
            compose_id,
            account_id,
            &[],
            &[ComposeFile {
                filename,
                mime_type,
                inline,
                bytes,
            }],
        )?;
        Ok(assets.remove(0))
    }

    pub fn import_compose_assets(
        &self,
        compose_id: &str,
        account_id: &str,
        selected_ids: &[String],
        files: &[ComposeFile<'_>],
    ) -> Result<Vec<ComposeAsset>> {
        validate_id(compose_id)?;
        let _assets = self.lock_compose_assets()?;
        let existing = self.compose_assets(compose_id)?;
        let mut total = existing
            .iter()
            .filter(|asset| selected_ids.contains(&asset.id))
            .map(|asset| asset.size)
            .sum::<u64>();
        if selected_ids.len() + files.len() > 100 {
            return Err(CoreError::InvalidInput(
                i18n::pick("附件数量上限为 100 个", "You can add up to 100 attachments").into(),
            ));
        }
        for file in files {
            total += file.bytes.len() as u64;
            if total > MAX_COMPOSE_ATTACHMENT_BYTES {
                return Err(attachment_size_error());
            }
            if file.inline
                && !matches!(
                    file.mime_type,
                    "image/png"
                        | "image/jpeg"
                        | "image/gif"
                        | "image/webp"
                        | "image/bmp"
                        | "image/avif"
                )
            {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "请选择 PNG、JPEG、GIF、WebP、BMP 或 AVIF 图片",
                        "Choose a PNG, JPEG, GIF, WebP, BMP or AVIF image",
                    )
                    .into(),
                ));
            }
        }
        let mut pending = Vec::with_capacity(files.len());
        for file in files {
            let blob = self.blobs.store_attachment(file.bytes)?;
            let asset = ComposeAsset {
                id: Uuid::new_v4().to_string(),
                filename: file.filename.into(),
                mime_type: file.mime_type.into(),
                size: blob.size,
                inline: file.inline,
                hash: blob.id.clone(),
            };
            pending.push((asset, blob));
        }
        self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            ensure_draft_not_queued(&transaction, compose_id)?;
            for (asset, _) in &pending {
                insert_compose_asset(&transaction, compose_id, account_id, asset)?;
            }
            transaction.commit()?;
            Ok(())
        })?;
        Ok(pending.into_iter().map(|(asset, _)| asset).collect())
    }

    pub fn compose_assets(&self, owner: &str) -> Result<Vec<ComposeAsset>> {
        self.database.with_connection(|db| {
            let mut statement = db.prepare("SELECT id,filename,mime_type,size,inline,sha256 FROM compose_assets WHERE compose_id=?1 ORDER BY rowid")?;
            let rows = statement.query_map([owner], asset_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn remove_compose_asset(&self, owner: &str, id: &str) -> Result<()> {
        let _assets = self.lock_compose_assets()?;
        self.database.with_connection(|db| {
            db.execute("DELETE FROM compose_assets WHERE id=?1 AND compose_id=?2
                AND NOT EXISTS (SELECT 1 FROM outbox WHERE id=?2)
                AND NOT EXISTS (SELECT 1 FROM draft_edit_assets WHERE asset_id=?1)
                AND NOT EXISTS (SELECT 1 FROM drafts d, json_each(d.attachments_json) a WHERE d.id=?2 AND a.value=?1)",
                params![id, owner])?;
            Ok(())
        })
    }

    pub fn finish_draft_edit(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        let _assets = self.lock_compose_assets()?;
        let account =
            self.database.with_connection(|db| {
                let transaction = db.transaction()?;
                let account = transaction.query_row(
                "UPDATE drafts SET editing=0 WHERE id=?1 AND editing=1 RETURNING account_id",
                [id], |row| row.get::<_, String>(0),
            ).optional()?;
                edit_sessions::release_session(&transaction, id)?;
                remove_staged_assets(&transaction, Some(id))?;
                transaction.commit()?;
                Ok(account)
            })?;
        if let Some(account) = account {
            self.changed(&account);
        }
        Ok(())
    }

    pub fn compose_inline(&self, id: &str) -> Result<(String, Vec<u8>)> {
        let _assets = self.lock_compose_assets()?;
        let asset = self.database.with_connection(|db| {
            db.query_row("SELECT id,filename,mime_type,size,inline,sha256 FROM compose_assets WHERE id=?1 AND inline=1", [id], asset_row)
                .optional()?.ok_or_else(|| CoreError::NotFound(i18n::pick("内嵌图片已不存在", "Inline image no longer exists").into()))
        })?;
        let bytes = self.asset_bytes(&asset)?;
        Ok((asset.mime_type, bytes))
    }

    pub fn outbox(&self) -> Result<Vec<Outgoing>> {
        self.database.with_connection(|db| {
            let mut statement = db.prepare(
                "SELECT id,account_id,draft_json,state,last_error,smtp_accepted,hold_until,batch_id FROM outbox ORDER BY created_at DESC",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(Outgoing {
                    id: row.get(0)?,
                    account_id: row.get(1)?,
                    draft: decode_json(row, 2)?,
                    state: row.get(3)?,
                    last_error: row.get(4)?,
                    smtp_accepted: row.get(5)?,
                    hold_until: row.get(6)?,
                    batch_id: row.get(7)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn retry_outgoing(&self, id: &str) -> Result<()> {
        let account = self.database.with_connection(|db| {
            let account = db
                .query_row(
                    "UPDATE outbox SET state='queued',hold_until=NULL,batch_draft_json=NULL,next_attempt_at=0,last_error=NULL
                WHERE id=?1 AND state NOT IN ('sending','preparing') RETURNING account_id",
                    [id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            account.ok_or_else(|| {
                CoreError::InvalidInput(
                    i18n::pick(
                        "邮件正在发送或已不存在",
                        "The message is being sent or no longer exists",
                    )
                    .into(),
                )
            })
        })?;
        self.changed(&account);
        Ok(())
    }

    pub fn edit_outgoing(&self, id: &str) -> Result<Draft> {
        let _assets = self.lock_compose_assets()?;
        let draft = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let held_batch: Option<String> = transaction
                .query_row(
                    "SELECT batch_id FROM outbox WHERE id=?1 AND state='holding' AND batch_id IS NOT NULL",
                    [id],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(batch_id) = held_batch {
                let draft = restore_held_batch_in_tx(&transaction, &batch_id, true)?;
                transaction.commit()?;
                return Ok(draft);
            }
            let draft = transaction
                .query_row(
                    "DELETE FROM outbox WHERE id=?1 AND smtp_accepted=0
                AND state NOT IN ('sending','preparing') RETURNING draft_json",
                    [id],
                    |row| decode_json::<Draft>(row, 0),
                )
                .optional()?
                .ok_or_else(|| {
                    CoreError::InvalidInput(
                        i18n::pick(
                            "邮件正在发送、已提交给 SMTP，或已不存在",
                            "The message is being sent, was submitted to SMTP or no longer exists",
                        )
                        .into(),
                    )
                })?;
            persist_draft(&transaction, &draft, false)?;
            edit_sessions::begin_session_in(&transaction, &draft, "outbox")?;
            transaction.commit()?;
            Ok(draft)
        })?;
        self.changed(&draft.account_id);
        Ok(draft)
    }

    pub fn undo_held_send(&self, id: &str) -> Result<Draft> {
        validate_id(id)?;
        let _assets = self.lock_compose_assets()?;
        let draft = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let has_batch: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM outbox WHERE batch_id=?1)",
                [id],
                |row| row.get(0),
            )?;
            let draft = if has_batch {
                restore_held_batch_in_tx(&transaction, id, true)?
            } else {
                let draft = transaction
                    .query_row(
                        "DELETE FROM outbox WHERE id=?1 AND state='holding' AND smtp_accepted=0 RETURNING draft_json",
                        [id],
                        |row| decode_json::<Draft>(row, 0),
                    )
                    .optional()?
                    .ok_or_else(undo_expired_error)?;
                persist_draft(&transaction, &draft, false)?;
                edit_sessions::begin_session_in(&transaction, &draft, "outbox")?;
                draft
            };
            transaction.commit()?;
            Ok(draft)
        })?;
        self.changed(&draft.account_id);
        Ok(draft)
    }

    pub fn send_held_now(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        let accounts = self.database.with_connection(|db| {
            let tx = db.transaction()?;
            let resolved_batch: Option<String> = tx
                .query_row(
                    "SELECT batch_id FROM outbox WHERE id=?1 AND state='holding' AND batch_id IS NOT NULL",
                    [id],
                    |row| row.get(0),
                )
                .optional()?;
            let key = resolved_batch.as_deref().unwrap_or(id);
            let mut statement = tx.prepare(
                "UPDATE outbox
                 SET state='queued',hold_until=NULL,batch_draft_json=NULL,next_attempt_at=0
                 WHERE (id=?1 OR batch_id=?1) AND state='holding'
                 RETURNING account_id",
            )?;
            let rows = statement.query_map([key], |row| row.get::<_, String>(0))?;
            let mut accounts = Vec::new();
            for account in rows {
                let account = account?;
                if !accounts.contains(&account) {
                    accounts.push(account);
                }
            }
            drop(statement);
            if accounts.is_empty() {
                return Err(CoreError::InvalidInput(
                    i18n::pick(
                        "邮件已开始发送或已不存在",
                        "The message is already sending or no longer exists",
                    )
                    .into(),
                ));
            }
            tx.commit()?;
            Ok(accounts)
        })?;
        for account in accounts {
            self.changed(&account);
        }
        Ok(())
    }

    pub fn send_all_held_now(&self) -> Result<usize> {
        let (count, accounts) = self.database.with_connection(|db| {
            let mut statement = db.prepare(
                "UPDATE outbox
                 SET state='queued',hold_until=NULL,batch_draft_json=NULL,next_attempt_at=0
                 WHERE state='holding'
                 RETURNING account_id",
            )?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            let mut count = 0usize;
            let mut accounts = Vec::new();
            for account in rows {
                let account = account?;
                count += 1;
                if !accounts.contains(&account) {
                    accounts.push(account);
                }
            }
            Ok((count, accounts))
        })?;
        for account in accounts {
            self.changed(&account);
        }
        Ok(count)
    }

    pub fn revert_all_held_to_drafts(&self) -> Result<usize> {
        let _assets = self.lock_compose_assets()?;
        let accounts = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let accounts = revert_holding_in_tx(&transaction, None)?;
            transaction.commit()?;
            Ok(accounts)
        })?;
        let count = accounts.len();
        let mut notified = Vec::new();
        for account in accounts {
            if !notified.contains(&account) {
                self.changed(&account);
                notified.push(account);
            }
        }
        Ok(count)
    }

    fn asset_bytes(&self, asset: &ComposeAsset) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.blobs
            .open_attachment(&asset.hash)?
            .take(MAX_COMPOSE_ATTACHMENT_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_COMPOSE_ATTACHMENT_BYTES {
            return Err(attachment_size_error());
        }
        Ok(bytes)
    }

    #[cfg(test)]
    fn build_message(
        &self,
        account: &Account,
        draft: &Draft,
        message_id: &str,
        keep_bcc: bool,
    ) -> Result<Message> {
        let _assets = self.lock_compose_assets()?;
        let assets = self.compose_assets(&draft.id)?;
        self.build_message_with_assets(account, draft, message_id, keep_bcc, &assets)
    }

    fn build_message_with_assets(
        &self,
        account: &Account,
        draft: &Draft,
        message_id: &str,
        keep_bcc: bool,
        assets: &[ComposeAsset],
    ) -> Result<Message> {
        let (email, display_name) = draft.sender.as_ref().map_or(
            (
                account.settings.email.as_str(),
                account.settings.display_name.as_str(),
            ),
            |sender| (sender.email.as_str(), sender.display_name.as_str()),
        );
        let mut builder = Message::builder()
            .from(Mailbox::new(
                (!display_name.is_empty()).then(|| display_name.to_owned()),
                parse_address(email)?,
            ))
            .subject(&draft.subject)
            .message_id(Some(format!("<{message_id}>")));
        if let Some(id) = draft
            .in_reply_to
            .as_deref()
            .filter(|id| safe_message_id(id))
        {
            builder = builder.in_reply_to(format!("<{id}>"));
        }
        let references = draft
            .references
            .iter()
            .filter(|id| safe_message_id(id))
            .map(|id| format!("<{id}>"))
            .collect::<Vec<_>>()
            .join(" ");
        if !references.is_empty() {
            builder = builder.references(references);
        }
        for value in &draft.to {
            builder = builder.to(mailbox(value)?);
        }
        for value in &draft.cc {
            builder = builder.cc(mailbox(value)?);
        }
        for value in &draft.bcc {
            builder = builder.bcc(mailbox(value)?);
        }
        if keep_bcc {
            builder = builder.keep_bcc();
            // Incomplete server drafts still need an envelope for Lettre's builder.
            if draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
                builder = builder.envelope(
                    lettre::address::Envelope::new(
                        Some(parse_address(&account.settings.email)?),
                        vec![parse_address(&account.settings.email)?],
                    )
                    .map_err(|_| {
                        CoreError::InvalidInput(
                            i18n::pick("发件账户地址无效", "Invalid sending account address")
                                .into(),
                        )
                    })?,
                );
            }
        }
        let mut attachments = Vec::new();
        let mut inline = Vec::new();
        let mut html = match draft.html.split_once(SIGNATURE_SLOT) {
            Some((before, after)) => [before, draft.signature_html.as_str(), after].concat(),
            None => format!("{}{}", draft.html, draft.signature_html),
        };
        let mut size = 0;
        for id in &draft.asset_ids {
            let asset = assets.iter().find(|asset| &asset.id == id).ok_or_else(|| {
                CoreError::NotFound(
                    i18n::pick("草稿附件已不存在", "Draft attachment no longer exists").into(),
                )
            })?;
            size += asset.size;
            if size > MAX_COMPOSE_ATTACHMENT_BYTES {
                return Err(attachment_size_error());
            }
            let content_type = ContentType::parse(&asset.mime_type).unwrap_or(
                ContentType::parse("application/octet-stream").expect("known MIME type"),
            );
            let bytes = self.asset_bytes(asset)?;
            if asset.inline {
                let cid = format!("{id}@pipit.local");
                rewrite_compose_asset_urls(&mut html, id, |_| format!("cid:{cid}"));
                inline.push(
                    Attachment::new_inline_with_name(cid, asset.filename.clone())
                        .body(bytes, content_type),
                );
            } else {
                attachments.push(Attachment::new(asset.filename.clone()).body(bytes, content_type));
            }
        }
        let plain = mail_parser::decoders::html::html_to_text(&html);
        let alternative = MultiPart::alternative_plain_html(plain, html);
        let content = if inline.is_empty() {
            alternative
        } else {
            let mut related = MultiPart::related().multipart(alternative);
            for image in inline {
                related = related.singlepart(image);
            }
            related
        };
        let content = if attachments.is_empty() {
            content
        } else {
            let mut mixed = MultiPart::mixed().multipart(content);
            for attachment in attachments {
                mixed = mixed.singlepart(attachment);
            }
            mixed
        };
        builder.multipart(content).map_err(|_| {
            CoreError::InvalidInput(
                i18n::pick(
                    "无法生成邮件，请检查收件人地址及邮件内容",
                    "Could not create the message. Check the recipients and message content.",
                )
                .into(),
            )
        })
    }
}

fn attachment_size_error() -> CoreError {
    CoreError::InvalidInput(
        i18n::pick(
            "附件合计大小上限为 25 MB",
            "Attachments can total up to 25 MiB",
        )
        .into(),
    )
}

fn validate_draft(draft: &Draft) -> Result<()> {
    validate_id(&draft.id)?;
    if draft.html.len() + draft.signature_html.len() > 2_000_000
        || draft.subject.chars().any(char::is_control)
        || draft.asset_ids.len() > 100
        || draft.to.len() + draft.cc.len() + draft.bcc.len() > 500
        || draft.recipient_input.to.len()
            + draft.recipient_input.cc.len()
            + draft.recipient_input.bcc.len()
            > 128_000
    {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "邮件正文、主题或收件人数量超出支持范围",
                "The message body, subject or recipient count exceeds the supported size",
            )
            .into(),
        ));
    }
    if draft.send_separately && (!draft.cc.is_empty() || !draft.bcc.is_empty()) {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "清空抄送和密送后才能分别发送",
                "Clear the Cc and Bcc fields to send separately",
            )
            .into(),
        ));
    }
    if let Some(sender) = &draft.sender {
        parse_address(&sender.email)?;
        if sender.display_name.chars().any(char::is_control) {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "发件人名称含有无效字符",
                    "The sender name contains invalid characters",
                )
                .into(),
            ));
        }
    }
    Ok(())
}

fn validate_sender(db: &Connection, account: &Account, draft: &Draft) -> Result<()> {
    if draft.account_id != account.id {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "发件地址不属于此邮箱账户",
                "The sender address does not belong to this account",
            )
            .into(),
        ));
    }
    let Some(sender) = &draft.sender else {
        return Ok(());
    };
    if let Some(alias_id) = &sender.alias_id {
        if !crate::aliases::can_send(db, &account.id, alias_id, &sender.email)? {
            return Err(CoreError::InvalidInput(i18n::format!(
                "发件别名 {} 已不可用。请编辑邮件并选择其他发件地址，或在邮箱账户设置中恢复此别名的发信权限。", "The sending alias {} is unavailable. Edit the message and choose another address, or restore sending permission for this alias in account settings.",
                sender.email
            )));
        }
    } else if sender.email != account.settings.email {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "发件地址已不可用，请重新选择发件地址",
                "The sender address is unavailable. Choose another address.",
            )
            .into(),
        ));
    }
    Ok(())
}

fn validate_id(id: &str) -> Result<()> {
    Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| CoreError::InvalidInput(i18n::pick("草稿 ID 无效", "Invalid draft ID").into()))
}

fn mailbox(value: &MailAddress) -> Result<Mailbox> {
    if value.name.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "收件人名称含有无效字符",
                "The recipient name contains invalid characters",
            )
            .into(),
        ));
    }
    Ok(Mailbox::new(
        (!value.name.is_empty()).then(|| value.name.clone()),
        parse_address(&value.address)?,
    ))
}

fn parse_address(value: &str) -> Result<Address> {
    crate::mailbox::parse_address(value)
}

fn safe_message_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() < 500
        && !id
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '<' || ch == '>')
}

fn outgoing_message_id(id: &str) -> String {
    format!("{id}@pipit.local")
}

fn ensure_draft_not_queued(db: &Connection, id: &str) -> Result<()> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM outbox WHERE id=?1
         UNION ALL SELECT 1 FROM separate_draft_submissions WHERE draft_id=?1)",
        [id],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(CoreError::InvalidInput(
            i18n::pick("邮件已进入发件箱", "This message is already in the Outbox").into(),
        ));
    }
    Ok(())
}

fn persist_draft(db: &Connection, draft: &Draft, immediate: bool) -> Result<bool> {
    ensure_draft_not_queued(db, &draft.id)?;
    let previous = db
        .query_row(
            &format!("{SELECT_DRAFT} WHERE id=?1"),
            [&draft.id],
            read_draft,
        )
        .optional()?;
    let mut draft = draft.clone();
    if let Some(signature_id) = &draft.signature_id {
        draft.signature_id = db
            .query_row(
                "SELECT id FROM signatures WHERE id=?1 AND account_id=?2",
                params![signature_id, draft.account_id],
                |row| row.get(0),
            )
            .optional()?;
    }
    if let Some(previous) = &previous {
        draft.updated_at = previous.updated_at;
        if previous == &draft {
            return Ok(false);
        }
    }
    let wire_changed = previous
        .as_ref()
        .is_none_or(|saved| !same_mirror_content(saved, &draft));
    if previous
        .as_ref()
        .is_some_and(|saved| saved.account_id != draft.account_id)
    {
        retire_remote_draft(db, &draft.id)?;
        db.execute(
            "UPDATE drafts SET remote_uid=NULL,remote_folder_id=NULL,remote_uidvalidity=NULL,
            remote_cache_id=NULL,remote_message_id=NULL,remote_provider_id=NULL,
            conflict_kind=NULL,conflict_message_id=NULL,synced_revision=0,last_synced_at=0
            WHERE id=?1",
            [&draft.id],
        )?;
    }
    let prior_assets = encode(
        previous
            .as_ref()
            .map_or(&[][..], |saved| saved.asset_ids.as_slice()),
    )?;
    let next_assets = encode(&draft.asset_ids)?;
    let missing_asset: bool = db.query_row(
        "SELECT EXISTS(
        SELECT 1 FROM json_each(?2) a
        WHERE NOT EXISTS (SELECT 1 FROM compose_assets WHERE compose_id=?1 AND id=a.value)
          AND a.value NOT IN (SELECT value FROM json_each(?3))
          AND NOT EXISTS (SELECT 1 FROM draft_edit_assets s JOIN draft_edit_sessions e USING(session_id)
              WHERE e.draft_id=?1 AND s.asset_id=a.value))",
        params![draft.id, next_assets, prior_assets],
        |row| row.get(0),
    )?;
    if missing_asset {
        return Err(CoreError::NotFound(
            i18n::pick("草稿附件已不存在", "Draft attachment no longer exists").into(),
        ));
    }
    db.execute(
        "DELETE FROM compose_assets WHERE compose_id=?1
        AND id IN (SELECT value FROM json_each(?2))
        AND id NOT IN (SELECT value FROM json_each(?3))
        AND NOT EXISTS (SELECT 1 FROM draft_edit_assets WHERE asset_id=compose_assets.id)",
        params![draft.id, prior_assets, next_assets],
    )?;
    db.execute(
        "UPDATE compose_assets SET account_id=?2 WHERE compose_id=?1 AND account_id<>?2
         AND NOT EXISTS (SELECT 1 FROM draft_edit_assets WHERE asset_id=compose_assets.id)",
        params![draft.id, draft.account_id],
    )?;
    let recipient_input = if draft.recipient_input == DraftRecipientInput::default() {
        "{}".to_owned()
    } else {
        encode(&draft.recipient_input)?
    };
    db.execute("INSERT INTO drafts(id,account_id,subject,to_json,cc_json,bcc_json,html,attachments_json,
            in_reply_to,references_json,signature_id,signature_html,compose_kind,sync_now,sender_json,
            signature_automatic,send_separately,recipient_input_json)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)
        ON CONFLICT(id) DO UPDATE SET account_id=excluded.account_id,subject=excluded.subject,
            to_json=excluded.to_json,cc_json=excluded.cc_json,bcc_json=excluded.bcc_json,html=excluded.html,
            attachments_json=excluded.attachments_json,in_reply_to=excluded.in_reply_to,references_json=excluded.references_json,
            signature_id=excluded.signature_id,signature_html=excluded.signature_html,compose_kind=excluded.compose_kind,
            sender_json=excluded.sender_json,signature_automatic=excluded.signature_automatic,send_separately=excluded.send_separately,
            recipient_input_json=excluded.recipient_input_json,revision=revision+?19,updated_at=unixepoch(),
            sync_now=MAX(sync_now,excluded.sync_now),sync_error=CASE WHEN ?19 THEN NULL ELSE sync_error END",
        params![draft.id,draft.account_id,draft.subject,encode(&draft.to)?,encode(&draft.cc)?,encode(&draft.bcc)?,
            draft.html,next_assets,draft.in_reply_to,encode(&draft.references)?,draft.signature_id,
            draft.signature_html,draft.kind.as_str(),immediate && wire_changed,encode(&draft.sender)?,
            draft.signature_automatic,draft.send_separately,recipient_input,wire_changed])?;
    Ok(true)
}

fn same_mirror_content(previous: &Draft, draft: &Draft) -> bool {
    previous.account_id == draft.account_id
        && previous.subject == draft.subject
        && previous.to == draft.to
        && previous.cc == draft.cc
        && previous.bcc == draft.bcc
        && previous.html == draft.html
        && previous.signature_html == draft.signature_html
        && previous.asset_ids == draft.asset_ids
        && previous.in_reply_to == draft.in_reply_to
        && previous.references == draft.references
        && previous.sender == draft.sender
}

pub fn recover_draft_editing(database: &Database) -> Result<()> {
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        transaction.execute("UPDATE drafts SET editing=0 WHERE editing=1", [])?;
        transaction.execute(
            "UPDATE compose_assets SET account_id=(SELECT account_id FROM drafts WHERE id=compose_assets.compose_id)
             WHERE EXISTS (SELECT 1 FROM draft_edit_sessions WHERE draft_id=compose_assets.compose_id)
               AND EXISTS (SELECT 1 FROM drafts d,json_each(d.attachments_json) a
                   WHERE d.id=compose_assets.compose_id AND a.value=compose_assets.id)",
            [],
        )?;
        transaction.execute("DELETE FROM draft_edit_sessions", [])?;
        remove_staged_assets(&transaction, None)?;
        transaction.commit()?;
        Ok(())
    })
}

fn remove_staged_assets(db: &Connection, id: Option<&str>) -> Result<()> {
    db.execute(
        "DELETE FROM compose_assets
        WHERE (?1 IS NULL OR compose_id=?1)
          AND NOT EXISTS (SELECT 1 FROM outbox WHERE id=compose_assets.compose_id)
          AND NOT EXISTS (SELECT 1 FROM draft_edit_assets WHERE asset_id=compose_assets.id)
          AND NOT EXISTS (
            SELECT 1 FROM drafts d, json_each(d.attachments_json) a
            WHERE d.id=compose_assets.compose_id AND a.value=compose_assets.id
          )",
        [id],
    )?;
    Ok(())
}

fn remove_draft(db: &Connection, id: &str) -> Result<()> {
    retire_remote_draft(db, id)?;
    edit_sessions::release_session(db, id)?;
    db.execute("DELETE FROM drafts WHERE id=?1", [id])?;
    Ok(())
}

fn retire_remote_draft(db: &Connection, id: &str) -> Result<()> {
    db.execute("INSERT OR IGNORE INTO draft_cleanup(account_id,folder_id,uidvalidity,uid)
        SELECT account_id,remote_folder_id,remote_uidvalidity,remote_uid FROM drafts
        WHERE id=?1 AND remote_folder_id IS NOT NULL AND remote_uidvalidity IS NOT NULL AND remote_uid IS NOT NULL", [id])?;
    delivery::retire_mirror_writes(db, id)
}

fn encode(value: &(impl Serialize + ?Sized)) -> Result<String> {
    serde_json::to_string(value).map_err(|_| {
        CoreError::Internal(i18n::pick("无法保存草稿", "Could not save the draft").into())
    })
}

fn decode_json<T: serde::de::DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    serde_json::from_str(&row.get::<_, String>(index)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn read_draft(row: &Row<'_>) -> rusqlite::Result<Draft> {
    Ok(Draft {
        id: row.get(0)?,
        account_id: row.get(1)?,
        subject: row.get(2)?,
        to: decode_json(row, 3)?,
        cc: decode_json(row, 4)?,
        bcc: decode_json(row, 5)?,
        html: row.get(6)?,
        asset_ids: decode_json(row, 7)?,
        in_reply_to: row.get(8)?,
        references: decode_json(row, 9)?,
        signature_id: row.get(10)?,
        signature_html: row.get(11)?,
        kind: match row.get::<_, String>(12)?.as_str() {
            "reply" => ComposeKind::Reply,
            "reply_all" => ComposeKind::ReplyAll,
            "forward" => ComposeKind::Forward,
            _ => ComposeKind::New,
        },
        updated_at: row.get(13)?,
        sender: decode_json(row, 14)?,
        signature_automatic: row.get(15)?,
        send_separately: row.get(16)?,
        recipient_input: decode_json(row, 17)?,
    })
}

fn insert_compose_asset(
    db: &Connection,
    compose_id: &str,
    account_id: &str,
    asset: &ComposeAsset,
) -> Result<()> {
    db.execute(
        "INSERT INTO compose_assets(id,compose_id,account_id,sha256,filename,mime_type,size,inline)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            asset.id,
            compose_id,
            account_id,
            asset.hash,
            asset.filename,
            asset.mime_type,
            asset.size,
            asset.inline
        ],
    )?;
    Ok(())
}

fn rewrite_compose_asset_urls(html: &mut String, id: &str, replacement: impl Fn(&str) -> String) {
    for origin in [
        "pipit-cid://localhost",
        "http://pipit-cid.localhost",
        "https://pipit-cid.localhost",
    ] {
        let source = format!("{origin}/compose/{id}");
        if html.contains(&source) {
            *html = html.replace(&source, &replacement(origin));
        }
    }
}

fn asset_row(row: &Row<'_>) -> rusqlite::Result<ComposeAsset> {
    Ok(ComposeAsset {
        id: row.get(0)?,
        filename: row.get(1)?,
        mime_type: row.get(2)?,
        size: row.get(3)?,
        inline: row.get(4)?,
        hash: row.get(5)?,
    })
}

fn undo_expired_error() -> CoreError {
    CoreError::InvalidInput(
        i18n::pick(
            "邮件已开始发送，无法撤销",
            "The message has already started sending and can no longer be undone",
        )
        .into(),
    )
}

fn restore_held_batch_in_tx(
    tx: &Connection,
    batch_id: &str,
    begin_session: bool,
) -> Result<Draft> {
    let mut statement = tx.prepare(
        "SELECT id,state,smtp_accepted,batch_draft_json FROM outbox WHERE batch_id=?1 ORDER BY rowid",
    )?;
    let rows = statement
        .query_map([batch_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    if rows.is_empty()
        || rows
            .iter()
            .any(|(_, state, accepted, _)| state != "holding" || *accepted)
    {
        return Err(undo_expired_error());
    }
    let snapshot_json = rows
        .iter()
        .find_map(|(_, _, _, snapshot)| snapshot.as_deref())
        .ok_or_else(undo_expired_error)?;
    let snapshot: HeldBatchSnapshot = serde_json::from_str(snapshot_json).map_err(|_| {
        CoreError::Internal(
            i18n::pick("无法还原待发草稿", "Could not restore the held draft").into(),
        )
    })?;
    // Re-insert original draft compose_assets BEFORE deleting copy assets so blob refcounts never drop to zero.
    for record in snapshot.assets {
        let asset: ComposeAsset = record.into();
        tx.execute(
            "INSERT OR IGNORE INTO compose_assets(id,compose_id,account_id,sha256,filename,mime_type,size,inline)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                asset.id,
                snapshot.draft.id,
                snapshot.draft.account_id,
                asset.hash,
                asset.filename,
                asset.mime_type,
                asset.size,
                asset.inline
            ],
        )?;
    }
    for (copy_id, _, _, _) in &rows {
        tx.execute("DELETE FROM compose_assets WHERE compose_id=?1", [copy_id])?;
    }
    tx.execute("DELETE FROM outbox WHERE batch_id=?1", [batch_id])?;
    tx.execute(
        "DELETE FROM separate_draft_submissions WHERE draft_id=?1",
        [batch_id],
    )?;
    persist_draft(tx, &snapshot.draft, false)?;
    if begin_session {
        edit_sessions::begin_session_in(tx, &snapshot.draft, "outbox")?;
    }
    Ok(snapshot.draft)
}

fn revert_holding_in_tx(tx: &Connection, account_id: Option<&str>) -> Result<Vec<String>> {
    let mut affected = Vec::new();
    let mut batch_stmt = tx.prepare(
        "SELECT DISTINCT batch_id FROM outbox
         WHERE batch_id IS NOT NULL AND state='holding' AND smtp_accepted=0
           AND (?1 IS NULL OR account_id=?1)",
    )?;
    let batch_ids = batch_stmt
        .query_map([account_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(batch_stmt);
    for batch_id in batch_ids {
        if let Ok(draft) = restore_held_batch_in_tx(tx, &batch_id, false) {
            affected.push(draft.account_id);
        }
    }
    let mut single_stmt = tx.prepare(
        "SELECT id FROM outbox
         WHERE state='holding' AND smtp_accepted=0 AND (?1 IS NULL OR account_id=?1)",
    )?;
    let single_ids = single_stmt
        .query_map([account_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(single_stmt);
    for id in single_ids {
        if let Some(draft) = tx
            .query_row(
                "DELETE FROM outbox WHERE id=?1 AND state='holding' AND smtp_accepted=0 RETURNING draft_json",
                [&id],
                |row| decode_json::<Draft>(row, 0),
            )
            .optional()?
        {
            persist_draft(tx, &draft, false)?;
            affected.push(draft.account_id);
        }
    }
    Ok(affected)
}

pub fn recover_outbox(database: &Database) -> Result<()> {
    recover_outbox_for(database, None)
}

pub(crate) fn recover_outbox_for(database: &Database, account_id: Option<&str>) -> Result<()> {
    database.with_connection(|db| {
        let tx = db.transaction()?;
        revert_holding_in_tx(&tx, account_id)?;
        tx.execute(
            "UPDATE outbox SET state='uncertain',last_error=?2
            WHERE state='sending' AND smtp_accepted=0 AND (?1 IS NULL OR account_id=?1)",
            params![account_id, i18n::pick(
                "应用在发送中断开，请确认是否已投递后再试",
                "The app closed while sending. Check whether the message was delivered before trying again.",
            )],
        )?;
        tx.execute("UPDATE outbox SET state='queued' WHERE (state='preparing' OR (state='sending' AND smtp_accepted=1)) AND (?1 IS NULL OR account_id=?1)", [account_id])?;
        tx.execute(
            "UPDATE outbox SET state='queued',next_attempt_at=0,last_error=NULL
            WHERE smtp_accepted=1 AND state IN ('retry','failed') AND (?1 IS NULL OR account_id=?1)
            AND account_id IN (SELECT id FROM accounts WHERE provider='qq')",
            [account_id],
        )?;
        tx.execute("DELETE FROM compose_assets WHERE created_at<unixepoch()-86400
            AND NOT EXISTS(SELECT 1 FROM draft_edit_sessions WHERE draft_id=compose_id)
            AND NOT EXISTS(SELECT 1 FROM drafts WHERE id=compose_id) AND NOT EXISTS(SELECT 1 FROM outbox WHERE id=compose_id)", [])?;
        tx.commit()?;
        Ok(())
    })
}
