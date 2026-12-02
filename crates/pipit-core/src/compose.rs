mod delivery;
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
use std::io::Read;
use uuid::Uuid;

pub(crate) use delivery::{deliver_in_background, sync_drafts_in_background};

const SELECT_DRAFT: &str = "SELECT id,account_id,subject,to_json,cc_json,bcc_json,html,
    attachments_json,in_reply_to,references_json,signature_id,signature_html,compose_kind,updated_at,
    sender_json,signature_automatic,send_separately FROM drafts";

// The editor leaves this placeholder at the saved position of the signature.
const SIGNATURE_SLOT: &str = r#"<div data-pipit-signature=""></div>"#;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DraftSender {
    pub alias_id: Option<String>,
    pub email: String,
    pub display_name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Draft {
    pub id: String,
    pub account_id: String,
    pub subject: String,
    pub to: Vec<MailAddress>,
    pub cc: Vec<MailAddress>,
    pub bcc: Vec<MailAddress>,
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

#[derive(Clone, Debug, Copy, Deserialize, Serialize)]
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

#[derive(Debug, Serialize)]
pub struct Outgoing {
    pub id: String,
    pub account_id: String,
    pub draft: Draft,
    pub state: String,
    pub last_error: Option<String>,
    pub smtp_accepted: bool,
}

impl MailSync {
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
        validate_draft(draft)?;
        self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            persist_draft(&transaction, draft, immediate)?;
            transaction.commit()?;
            Ok(())
        })?;
        self.changed(&draft.account_id);
        Ok(())
    }

    pub fn delete_draft(&self, id: &str) -> Result<()> {
        validate_id(id)?;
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
        validate_id(compose_id)?;
        if bytes.len() > 25 * 1024 * 1024 {
            return Err(CoreError::InvalidInput("单个附件的大小上限为 25 MB".into()));
        }
        if inline
            && !matches!(
                mime_type,
                "image/png"
                    | "image/jpeg"
                    | "image/gif"
                    | "image/webp"
                    | "image/bmp"
                    | "image/avif"
            )
        {
            return Err(CoreError::InvalidInput(
                "请选择 PNG、JPEG、GIF、WebP、BMP 或 AVIF 图片".into(),
            ));
        }
        let blob = self.blobs.store_attachment(bytes)?;
        let asset = ComposeAsset {
            id: Uuid::new_v4().to_string(),
            filename: filename.into(),
            mime_type: mime_type.into(),
            size: blob.size,
            inline,
            hash: blob.id.clone(),
        };
        self.database
            .with_connection(|db| insert_compose_asset(db, compose_id, account_id, &asset))?;
        Ok(asset)
    }

    pub fn compose_assets(&self, owner: &str) -> Result<Vec<ComposeAsset>> {
        self.database.with_connection(|db| {
            let mut statement = db.prepare("SELECT id,filename,mime_type,size,inline,sha256 FROM compose_assets WHERE compose_id=?1 ORDER BY rowid")?;
            let rows = statement.query_map([owner], asset_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn remove_compose_asset(&self, owner: &str, id: &str) -> Result<()> {
        self.database.with_connection(|db| {
            db.execute("DELETE FROM compose_assets WHERE id=?1 AND compose_id=?2 AND NOT EXISTS (SELECT 1 FROM outbox WHERE id=?2)", params![id,owner])?;
            Ok(())
        })
    }

    pub fn compose_inline(&self, id: &str) -> Result<(String, Vec<u8>)> {
        let asset = self.database.with_connection(|db| {
            db.query_row("SELECT id,filename,mime_type,size,inline,sha256 FROM compose_assets WHERE id=?1 AND inline=1", [id], asset_row)
                .optional()?.ok_or_else(|| CoreError::NotFound("内嵌图片已不存在".into()))
        })?;
        let bytes = self.asset_bytes(&asset)?;
        Ok((asset.mime_type, bytes))
    }

    pub fn outbox(&self) -> Result<Vec<Outgoing>> {
        self.database.with_connection(|db| {
            let mut statement = db.prepare("SELECT id,account_id,draft_json,state,last_error,smtp_accepted FROM outbox ORDER BY created_at DESC")?;
            let rows = statement.query_map([], |row| Ok(Outgoing {
                id: row.get(0)?, account_id: row.get(1)?, draft: decode_json(row,2)?, state: row.get(3)?,
                last_error: row.get(4)?, smtp_accepted: row.get(5)?,
            }))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn retry_outgoing(&self, id: &str) -> Result<()> {
        let account = self.database.with_connection(|db| {
            let account = db
                .query_row(
                    "UPDATE outbox SET state='queued',next_attempt_at=0,last_error=NULL
                WHERE id=?1 AND state NOT IN ('sending','preparing') RETURNING account_id",
                    [id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            account.ok_or_else(|| CoreError::InvalidInput("邮件正在发送或已不存在".into()))
        })?;
        self.changed(&account);
        Ok(())
    }

    pub fn edit_outgoing(&self, id: &str) -> Result<Draft> {
        let draft = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let draft = transaction
                .query_row(
                    "DELETE FROM outbox WHERE id=?1 AND smtp_accepted=0
                AND state NOT IN ('sending','preparing') RETURNING draft_json",
                    [id],
                    |row| decode_json::<Draft>(row, 0),
                )
                .optional()?
                .ok_or_else(|| {
                    CoreError::InvalidInput("邮件正在发送、已提交给 SMTP，或已不存在".into())
                })?;
            persist_draft(&transaction, &draft, false)?;
            transaction.commit()?;
            Ok(draft)
        })?;
        self.changed(&draft.account_id);
        Ok(draft)
    }

    fn asset_bytes(&self, asset: &ComposeAsset) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.blobs
            .open_attachment(&asset.hash)?
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn build_message(
        &self,
        account: &Account,
        draft: &Draft,
        message_id: &str,
        keep_bcc: bool,
    ) -> Result<Message> {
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
                    .map_err(|_| CoreError::InvalidInput("发件账户地址无效".into()))?,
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
            let asset = assets
                .iter()
                .find(|asset| &asset.id == id)
                .ok_or_else(|| CoreError::NotFound("草稿附件已不存在".into()))?;
            size += asset.size;
            if size > 25 * 1024 * 1024 {
                return Err(CoreError::InvalidInput("附件合计大小上限为 25 MB".into()));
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
        builder
            .multipart(content)
            .map_err(|_| CoreError::InvalidInput("无法生成邮件，请检查收件人地址及邮件内容".into()))
    }
}

fn validate_draft(draft: &Draft) -> Result<()> {
    validate_id(&draft.id)?;
    if draft.html.len() + draft.signature_html.len() > 2_000_000
        || draft.subject.chars().any(char::is_control)
        || draft.asset_ids.len() > 100
        || draft.to.len() + draft.cc.len() + draft.bcc.len() > 500
    {
        return Err(CoreError::InvalidInput(
            "邮件正文、主题或收件人数量超出支持范围".into(),
        ));
    }
    if draft.send_separately && (!draft.cc.is_empty() || !draft.bcc.is_empty()) {
        return Err(CoreError::InvalidInput(
            "清空抄送和密送后才能分别发送".into(),
        ));
    }
    if let Some(sender) = &draft.sender {
        parse_address(&sender.email)?;
        if sender.display_name.chars().any(char::is_control) {
            return Err(CoreError::InvalidInput("发件人名称含有无效字符".into()));
        }
    }
    Ok(())
}

fn validate_sender(db: &Connection, account: &Account, draft: &Draft) -> Result<()> {
    if draft.account_id != account.id {
        return Err(CoreError::InvalidInput("发件地址不属于此邮箱账户".into()));
    }
    let Some(sender) = &draft.sender else {
        return Ok(());
    };
    if let Some(alias_id) = &sender.alias_id {
        if !crate::aliases::can_send(db, &account.id, alias_id, &sender.email)? {
            return Err(CoreError::InvalidInput(format!(
                "发件别名 {} 已不可用。请编辑邮件并选择其他发件地址，或在邮箱账户设置中恢复此别名的发信权限。",
                sender.email
            )));
        }
    } else if sender.email != account.settings.email {
        return Err(CoreError::InvalidInput(
            "发件地址已不可用，请重新选择发件地址".into(),
        ));
    }
    Ok(())
}

fn validate_id(id: &str) -> Result<()> {
    Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| CoreError::InvalidInput("草稿 ID 无效".into()))
}

fn mailbox(value: &MailAddress) -> Result<Mailbox> {
    if value.name.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput("收件人名称含有无效字符".into()));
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
        return Err(CoreError::InvalidInput("邮件已进入发件箱".into()));
    }
    Ok(())
}

fn persist_draft(db: &Connection, draft: &Draft, immediate: bool) -> Result<()> {
    ensure_draft_not_queued(db, &draft.id)?;
    let previous: Option<String> = db
        .query_row(
            "SELECT account_id FROM drafts WHERE id=?1",
            [&draft.id],
            |row| row.get(0),
        )
        .optional()?;
    if previous
        .as_deref()
        .is_some_and(|account| account != draft.account_id)
    {
        retire_remote_draft(db, &draft.id)?;
        db.execute("UPDATE drafts SET remote_uid=NULL,remote_folder_id=NULL,remote_uidvalidity=NULL,synced_revision=0,last_synced_at=0 WHERE id=?1", [&draft.id])?;
    }
    db.execute(
        "UPDATE compose_assets SET account_id=?2 WHERE compose_id=?1 AND account_id<>?2",
        params![draft.id, draft.account_id],
    )?;
    db.execute("INSERT INTO drafts(id,account_id,subject,to_json,cc_json,bcc_json,html,attachments_json,
            in_reply_to,references_json,signature_id,signature_html,compose_kind,sync_now,sender_json,signature_automatic,send_separately)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,
            (SELECT id FROM signatures WHERE id=?11 AND account_id=?2),?12,?13,?14,?15,?16,?17)
        ON CONFLICT(id) DO UPDATE SET account_id=excluded.account_id,subject=excluded.subject,
            to_json=excluded.to_json,cc_json=excluded.cc_json,bcc_json=excluded.bcc_json,html=excluded.html,
            attachments_json=excluded.attachments_json,in_reply_to=excluded.in_reply_to,references_json=excluded.references_json,
            signature_id=excluded.signature_id,signature_html=excluded.signature_html,compose_kind=excluded.compose_kind,
            sender_json=excluded.sender_json,signature_automatic=excluded.signature_automatic,send_separately=excluded.send_separately,
            revision=revision+1,updated_at=unixepoch(),sync_now=MAX(sync_now,excluded.sync_now)",
        params![draft.id,draft.account_id,draft.subject,encode(&draft.to)?,encode(&draft.cc)?,encode(&draft.bcc)?,
            draft.html,encode(&draft.asset_ids)?,draft.in_reply_to,encode(&draft.references)?,draft.signature_id,
            draft.signature_html,draft.kind.as_str(),immediate,encode(&draft.sender)?,draft.signature_automatic,draft.send_separately])?;
    Ok(())
}

fn remove_draft(db: &Connection, id: &str) -> Result<()> {
    retire_remote_draft(db, id)?;
    db.execute("DELETE FROM drafts WHERE id=?1", [id])?;
    Ok(())
}

fn retire_remote_draft(db: &Connection, id: &str) -> Result<()> {
    db.execute("INSERT OR IGNORE INTO draft_cleanup(account_id,folder_id,uidvalidity,uid)
        SELECT account_id,remote_folder_id,remote_uidvalidity,remote_uid FROM drafts
        WHERE id=?1 AND remote_folder_id IS NOT NULL AND remote_uidvalidity IS NOT NULL AND remote_uid IS NOT NULL", [id])?;
    Ok(())
}

fn encode(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| CoreError::Internal("无法保存草稿".into()))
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

pub fn recover_outbox(database: &Database) -> Result<()> {
    recover_outbox_for(database, None)
}

pub(crate) fn recover_outbox_for(database: &Database, account_id: Option<&str>) -> Result<()> {
    database.with_connection(|db| {
        db.execute("UPDATE outbox SET state='uncertain',last_error='应用在发送中断开，请确认是否已投递后再试'
            WHERE state='sending' AND smtp_accepted=0 AND (?1 IS NULL OR account_id=?1)", [account_id])?;
        db.execute("UPDATE outbox SET state='queued' WHERE (state='preparing' OR (state='sending' AND smtp_accepted=1)) AND (?1 IS NULL OR account_id=?1)", [account_id])?;
        db.execute(
            "UPDATE outbox SET state='queued',next_attempt_at=0,last_error=NULL
            WHERE smtp_accepted=1 AND state IN ('retry','failed') AND (?1 IS NULL OR account_id=?1)
            AND account_id IN (SELECT id FROM accounts WHERE provider='qq')",
            [account_id],
        )?;
        db.execute("DELETE FROM compose_assets WHERE created_at<unixepoch()-86400
            AND NOT EXISTS(SELECT 1 FROM drafts WHERE id=compose_id) AND NOT EXISTS(SELECT 1 FROM outbox WHERE id=compose_id)", [])?;
        Ok(())
    })
}
