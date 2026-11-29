mod delivery;

use crate::{
    accounts::Account, database::Database, mailbox::MailAddress, sync::MailSync, CoreError, Result,
};
use chrono::Utc;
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
    attachments_json,in_reply_to,references_json,signature_id,signature_html,compose_kind,updated_at FROM drafts";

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
        let account = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let account: String = transaction
                .query_row("SELECT account_id FROM drafts WHERE id=?1", [id], |row| {
                    row.get(0)
                })
                .optional()?
                .ok_or_else(|| CoreError::NotFound("草稿已不存在".into()))?;
            retire_remote_draft(&transaction, id)?;
            transaction.execute("DELETE FROM drafts WHERE id=?1", [id])?;
            transaction.execute("DELETE FROM compose_assets WHERE compose_id=?1", [id])?;
            transaction.commit()?;
            Ok(account)
        })?;
        self.changed(&account);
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
        let id = Uuid::new_v4().to_string();
        self.database.with_connection(|db| {
            db.execute("INSERT INTO compose_assets(id,compose_id,account_id,sha256,filename,mime_type,size,inline)
                VALUES (?1,?2,?3,?4,?5,?6,?7,?8)", params![id,compose_id,account_id,blob.id,filename,mime_type,blob.size,inline])?;
            Ok(())
        })?;
        Ok(ComposeAsset {
            id,
            filename: filename.into(),
            mime_type: mime_type.into(),
            size: blob.size,
            inline,
            hash: blob.id.clone(),
        })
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

    pub fn queue_send(&self, draft: &Draft) -> Result<()> {
        validate_draft(draft)?;
        let account = self.accounts.get(&draft.account_id)?;
        if !account.settings.enabled {
            return Err(CoreError::InvalidInput("请先启用发件账户".into()));
        }
        let raw = self
            .build_message(&account, draft, &outgoing_message_id(&draft.id), false)?
            .formatted();
        let file_id = Uuid::new_v4().to_string();
        let blob = self.blobs.store_eml(
            &account.id,
            &file_id,
            &Utc::now().format("%Y-%m").to_string(),
            &raw,
        )?;
        self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            transaction.execute(
                "INSERT INTO outbox(id,account_id,draft_json,eml_path) VALUES (?1,?2,?3,?4)",
                params![draft.id, draft.account_id, encode(draft)?, blob.id],
            )?;
            transaction.execute(
                "UPDATE compose_assets SET account_id=?2 WHERE compose_id=?1",
                params![draft.id, draft.account_id],
            )?;
            retire_remote_draft(&transaction, &draft.id)?;
            transaction.execute("DELETE FROM drafts WHERE id=?1", [&draft.id])?;
            transaction.commit()?;
            Ok(())
        })?;
        self.changed(&account.id);
        Ok(())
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
        let mut builder = Message::builder()
            .from(Mailbox::new(
                Some(account.settings.display_name.clone()),
                parse_address(&account.settings.email)?,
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
        let assets = self.compose_assets(&draft.id)?;
        let mut attachments = Vec::new();
        let mut inline = Vec::new();
        let mut html = format!("{}{}", draft.html, draft.signature_html);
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
                for origin in [
                    "pipit-cid://localhost",
                    "http://pipit-cid.localhost",
                    "https://pipit-cid.localhost",
                ] {
                    html = html.replace(&format!("{origin}/compose/{id}"), &format!("cid:{cid}"));
                }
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
    value
        .parse()
        .map_err(|_| CoreError::InvalidInput(format!("邮箱地址无效（{value}）")))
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

fn persist_draft(db: &Connection, draft: &Draft, immediate: bool) -> Result<()> {
    let previous: Option<String> = db
        .query_row(
            "SELECT account_id FROM drafts WHERE id=?1",
            [&draft.id],
            |row| row.get(0),
        )
        .optional()?;
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM outbox WHERE id=?1)",
        [&draft.id],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(CoreError::InvalidInput("邮件已进入发件箱".into()));
    }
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
            in_reply_to,references_json,signature_id,signature_html,compose_kind,sync_now)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,
            (SELECT id FROM signatures WHERE id=?11 AND account_id=?2),?12,?13,?14)
        ON CONFLICT(id) DO UPDATE SET account_id=excluded.account_id,subject=excluded.subject,
            to_json=excluded.to_json,cc_json=excluded.cc_json,bcc_json=excluded.bcc_json,html=excluded.html,
            attachments_json=excluded.attachments_json,in_reply_to=excluded.in_reply_to,references_json=excluded.references_json,
            signature_id=excluded.signature_id,signature_html=excluded.signature_html,compose_kind=excluded.compose_kind,
            revision=revision+1,updated_at=unixepoch(),sync_now=MAX(sync_now,excluded.sync_now)",
        params![draft.id,draft.account_id,draft.subject,encode(&draft.to)?,encode(&draft.cc)?,encode(&draft.bcc)?,
            draft.html,encode(&draft.asset_ids)?,draft.in_reply_to,encode(&draft.references)?,draft.signature_id,
            draft.signature_html,draft.kind.as_str(),immediate])?;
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
    })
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
