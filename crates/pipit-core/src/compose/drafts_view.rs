use super::{
    attachment_size_error, edit_sessions::begin_session_in, ensure_draft_not_queued,
    insert_compose_asset, persist_draft, read_draft, remove_draft, safe_message_id, ComposeAsset,
    ComposeKind, Draft, DraftRecipientInput, DraftSender, MAX_COMPOSE_ATTACHMENT_BYTES,
    SELECT_DRAFT,
};
use crate::i18n;
use crate::{
    aliases::address_key,
    blobs::StoredBlob,
    mailbox::{decode_addresses, MailAddress, NOT_MIRRORED_DRAFT},
    reader::safe_image_type,
    sync::MailSync,
    CoreError, Result,
};
use mail_parser::{decoders::html::html_to_text, Address, MessageParser, MimeHeaders, PartType};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

mod preview;
pub use preview::{DraftPreview, DraftPreviewAsset};

#[derive(Debug, Default, Deserialize)]
pub struct DraftListRequest {
    pub account_id: Option<String>,
    pub folder_id: Option<String>,
    pub query: Option<String>,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct DraftItem {
    pub id: String,
    pub account_id: String,
    pub folder_id: Option<String>,
    pub subject: String,
    pub updated_at: i64,
    pub remote: bool,
    pub sync_error: Option<String>,
    pub conflict_kind: Option<String>,
    pub recipient_summary: String,
    pub snippet: Option<String>,
    pub attachment_count: Option<u64>,
    pub preview_version: String,
    pub logical_id: String,
}

#[derive(Debug, Serialize)]
pub struct DraftListPage {
    pub items: Vec<DraftItem>,
    pub total: u64,
    pub matching: u64,
}

#[derive(Debug, Serialize)]
pub struct DraftMailbox {
    pub account_id: String,
    pub folder_id: Option<String>,
    pub total: u64,
}

// A single previously discovered Drafts folder is usable on upgraded databases
// while IMAP is still confirming the primary binding.
const PRIMARY_MAILBOXES: &str = "
    primary_mailboxes AS (
        SELECT a.id AS account_id,
            CASE WHEN b.account_id IS NOT NULL THEN b.folder_id ELSE (
                SELECT CASE WHEN count(*)=1 THEN min(f.id) END FROM folders f
                WHERE f.account_id=a.id AND f.role='drafts' AND f.selectable=1
            ) END AS folder_id
        FROM accounts a LEFT JOIN draft_mailboxes b ON b.account_id=a.id
    )";

const REMOTE_DRAFT_PLACEMENTS: &str = "
    FROM folders f
    JOIN primary_mailboxes b ON b.account_id=f.account_id
    JOIN message_folders mf ON mf.folder_id=f.id
    JOIN messages m ON m.id=mf.message_id AND m.account_id=f.account_id
    WHERE f.role='drafts' AND f.selectable=1 AND m.is_deleted=0
        AND f.id IS NOT m.move_from
        AND (f.uidvalidity IS NULL OR mf.uidvalidity=f.uidvalidity)
        AND NOT EXISTS (
            SELECT 1 FROM draft_cleanup dc WHERE dc.account_id=f.account_id
                AND dc.folder_id=f.id AND dc.uidvalidity=mf.uidvalidity AND dc.uid=mf.uid
        )";

pub(crate) fn draft_mailboxes_in(
    db: &Connection,
    include_additional_folders: bool,
) -> Result<Vec<DraftMailbox>> {
    let mut statement = db.prepare_cached(&format!(
        "WITH {PRIMARY_MAILBOXES},
        draft_folders AS (
            SELECT account_id,folder_id,1 AS is_primary FROM primary_mailboxes
            UNION ALL
            SELECT f.account_id,f.id,0 FROM folders f JOIN primary_mailboxes b USING(account_id)
            WHERE ?1 AND f.role='drafts' AND f.selectable=1 AND f.id IS NOT b.folder_id
        ), local_counts AS (
            SELECT account_id,count(*) AS total FROM drafts GROUP BY account_id
        ), remote_counts AS (
            SELECT f.id AS folder_id,count(*) AS total
            {REMOTE_DRAFT_PLACEMENTS} AND {NOT_MIRRORED_DRAFT} GROUP BY f.id
        )
        SELECT f.account_id,f.folder_id,COALESCE(l.total,0)+COALESCE(r.total,0)
        FROM draft_folders f
        LEFT JOIN local_counts l ON f.is_primary=1 AND l.account_id=f.account_id
        LEFT JOIN remote_counts r ON r.folder_id=f.folder_id
        ORDER BY f.account_id,f.is_primary DESC,f.folder_id"
    ))?;
    let rows = statement.query_map([include_additional_folders], |row| {
        Ok(DraftMailbox {
            account_id: row.get(0)?,
            folder_id: row.get(1)?,
            total: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

const ITEM_FIELDS: &str =
    "id,account_id,folder_id,subject,updated_at,remote,sync_error,conflict_kind,
     to_json,cc_json,bcc_json,body,attachment_count,body_known,version";

fn scoped_items() -> String {
    format!(
        "WITH {PRIMARY_MAILBOXES},
        remote_items AS (
            SELECT m.id,m.account_id,f.id AS folder_id,m.subject,m.date AS updated_at,
                m.to_json,m.cc_json,m.bcc_json,m.body_text,
                CASE WHEN m.eml_path IS NOT NULL THEN (SELECT count(*) FROM attachments a WHERE a.message_id=m.id) END AS attachment_count,
                (m.eml_path IS NOT NULL OR m.body_text<>'') AS body_known,
                json_array(m.subject,m.sender_name,m.sender_address,m.to_json,m.cc_json,m.bcc_json,
                    m.body_text,m.eml_path,mf.uidvalidity,mf.uid) AS version,
                row_number() OVER (PARTITION BY m.id ORDER BY f.id IS NOT b.folder_id,f.id) AS placement
            {REMOTE_DRAFT_PLACEMENTS}
                AND {NOT_MIRRORED_DRAFT}
                AND (?1 IS NULL OR f.account_id=?1)
                AND (?2 IS NULL OR f.id=?2)
                AND (?2 IS NOT NULL OR ?1 IS NULL OR f.id=b.folder_id)
        ), items AS (
            SELECT d.id,d.account_id,b.folder_id,d.subject,d.updated_at,0 AS remote,d.sync_error,
                d.conflict_kind,d.to_json,d.cc_json,d.bcc_json,d.html || d.signature_html AS body,
                json_array_length(d.attachments_json) AS attachment_count,1 AS body_known,
                json_array(d.subject,d.sender_json,d.to_json,d.cc_json,d.bcc_json,d.html,d.signature_html,
                    d.attachments_json,d.recipient_input_json,d.revision,d.updated_at) AS version
            FROM drafts d JOIN primary_mailboxes b USING(account_id)
            WHERE (?1 IS NULL OR d.account_id=?1) AND (?2 IS NULL OR b.folder_id=?2)
            UNION ALL
            SELECT id,account_id,folder_id,subject,updated_at,1,NULL,NULL,to_json,cc_json,bcc_json,body_text,
                attachment_count,body_known,version
            FROM remote_items WHERE placement=1
        )"
    )
}

fn item_from_row(row: &Row<'_>) -> rusqlite::Result<DraftItem> {
    let remote: bool = row.get(5)?;
    let recipients = (8..=10)
        .map(|index| row.get::<_, String>(index))
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .flat_map(|json| decode_addresses(json))
        .collect::<Vec<_>>();
    let summary = recipients.first().map_or_else(String::new, |first| {
        let first = if first.name.is_empty() {
            &first.address
        } else {
            &first.name
        };
        if recipients.len() > 1 {
            i18n::format!(
                "{first} 等 {} 人",
                "{first} ({} recipients)",
                recipients.len()
            )
        } else {
            first.clone()
        }
    });
    let body: String = row.get(11)?;
    let snippet = row.get::<_, bool>(13)?.then(|| {
        let text = if remote { body } else { html_to_text(&body) };
        crate::reader::build_preview(&text, 220)
    });
    let version: String = row.get(14)?;
    Ok(DraftItem {
        id: row.get(0)?,
        account_id: row.get(1)?,
        folder_id: row.get(2)?,
        subject: row.get(3)?,
        updated_at: row.get(4)?,
        remote,
        sync_error: row.get(6)?,
        conflict_kind: row.get(7)?,
        recipient_summary: summary,
        snippet,
        attachment_count: row.get(12)?,
        preview_version: Sha256::digest(version.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        logical_id: row.get(0)?,
    })
}

fn matches_query(row: &Row<'_>, query: &str) -> rusqlite::Result<bool> {
    let subject: String = row.get(3)?;
    if subject.to_lowercase().contains(query) {
        return Ok(true);
    }
    for index in 8..=10 {
        if decode_addresses(&row.get::<_, String>(index)?)
            .iter()
            .any(|address| {
                address.name.to_lowercase().contains(query)
                    || address.address.to_lowercase().contains(query)
            })
        {
            return Ok(true);
        }
    }
    let remote: bool = row.get(5)?;
    let body: String = row.get(11)?;
    let text = if remote { body } else { html_to_text(&body) };
    Ok(text.to_lowercase().contains(query))
}

fn list_items(db: &Connection, request: &DraftListRequest) -> Result<DraftListPage> {
    let scope = scoped_items();
    let account = request.account_id.as_deref();
    let folder = request.folder_id.as_deref();
    let offset = request.offset.unwrap_or_default();
    let limit = request.limit.unwrap_or(100).clamp(1, 250);
    let query = request
        .query
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if query.is_empty() {
        let mut statement = db.prepare_cached(&format!(
            "{scope} SELECT {ITEM_FIELDS}, count(*) OVER () FROM items ORDER BY updated_at DESC,id LIMIT ?3 OFFSET ?4"
        ))?;
        let mut rows = statement.query(params![
            account,
            folder,
            limit,
            i64::try_from(offset).unwrap_or(i64::MAX)
        ])?;
        let mut total = 0u64;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            total = row.get(15)?;
            items.push(item_from_row(row)?);
        }
        if items.is_empty() && offset > 0 {
            total = db
                .prepare_cached(&format!("{scope} SELECT count(*) FROM items"))?
                .query_row(params![account, folder], |row| row.get(0))?;
        }
        return Ok(DraftListPage {
            items,
            total,
            matching: total,
        });
    }
    let mut statement = db.prepare_cached(&format!(
        "{scope} SELECT {ITEM_FIELDS}
         FROM items ORDER BY updated_at DESC,id"
    ))?;
    let mut rows = statement.query(params![account, folder])?;
    let mut page = DraftListPage {
        items: Vec::new(),
        total: 0,
        matching: 0,
    };
    while let Some(row) = rows.next()? {
        page.total += 1;
        if matches_query(row, &query)? {
            if page.matching >= offset as u64 && page.items.len() < limit {
                page.items.push(item_from_row(row)?);
            }
            page.matching += 1;
        }
    }
    Ok(page)
}

#[derive(Debug, PartialEq, Eq)]
struct RemoteDraft {
    id: String,
    account_id: String,
    folder_id: String,
    uidvalidity: u32,
    uid: u32,
    message_id: Option<String>,
    provider_id: Option<String>,
    date: i64,
    subject: String,
    sender_name: String,
    sender_address: String,
    to_json: String,
    cc_json: String,
    bcc_json: String,
}

fn remote_draft(
    db: &Connection,
    id: &str,
    account_id: &str,
    folder_id: Option<&str>,
    linked: bool,
) -> Result<RemoteDraft> {
    let mut statement = db.prepare_cached(&format!(
        "WITH {PRIMARY_MAILBOXES}
         SELECT m.id,m.account_id,f.id,mf.uidvalidity,mf.uid,m.message_id_header,
            m.provider_message_id,m.date,m.subject,m.sender_name,m.sender_address,
            m.to_json,m.cc_json,m.bcc_json
         {REMOTE_DRAFT_PLACEMENTS}
            AND m.id=?1 AND m.account_id=?2 AND (?3 IS NULL OR f.id=?3)
            AND (?4 OR ({NOT_MIRRORED_DRAFT}))
         ORDER BY f.id IS NOT b.folder_id,f.id LIMIT 1"
    ))?;
    statement
        .query_row(params![id, account_id, folder_id, linked], |row| {
            Ok(RemoteDraft {
                id: row.get(0)?,
                account_id: row.get(1)?,
                folder_id: row.get(2)?,
                uidvalidity: row.get(3)?,
                uid: row.get(4)?,
                message_id: row.get(5)?,
                provider_id: row.get(6)?,
                date: row.get(7)?,
                subject: row.get(8)?,
                sender_name: row.get(9)?,
                sender_address: row.get(10)?,
                to_json: row.get(11)?,
                cc_json: row.get(12)?,
                bcc_json: row.get(13)?,
            })
        })
        .optional()?
        .ok_or_else(draft_not_found)
}

#[derive(Debug, PartialEq, Eq)]
struct LocalDraft {
    draft: Draft,
    editing: bool,
    revision: i64,
    synced_revision: i64,
    remote_cache_id: Option<String>,
    remote_folder_id: Option<String>,
    remote_uidvalidity: Option<u32>,
    remote_uid: Option<u32>,
    remote_message_id: Option<String>,
    remote_provider_id: Option<String>,
    conflict_kind: Option<String>,
    conflict_message_id: Option<String>,
}

fn local_draft(
    db: &Connection,
    id: &str,
    account_id: Option<&str>,
    folder_id: Option<&str>,
) -> Result<LocalDraft> {
    let mut statement = db.prepare_cached(&format!(
        "WITH {PRIMARY_MAILBOXES} {SELECT_DRAFT}
         JOIN primary_mailboxes b USING(account_id)
         WHERE drafts.id=?1 AND (?2 IS NULL OR drafts.account_id=?2)
            AND (?3 IS NULL OR b.folder_id=?3)"
    ))?;
    let draft = statement
        .query_row(params![id, account_id, folder_id], read_draft)
        .optional()?
        .ok_or_else(draft_not_found)?;
    Ok(db.query_row(
        "SELECT editing,revision,synced_revision,remote_cache_id,remote_folder_id,remote_uidvalidity,
            remote_uid,remote_message_id,remote_provider_id,conflict_kind,conflict_message_id
         FROM drafts WHERE id=?1",
        [id],
        |row| {
            Ok(LocalDraft {
                draft,
                editing: row.get(0)?,
                revision: row.get(1)?,
                synced_revision: row.get(2)?,
                remote_cache_id: row.get(3)?,
                remote_folder_id: row.get(4)?,
                remote_uidvalidity: row.get(5)?,
                remote_uid: row.get(6)?,
                remote_message_id: row.get(7)?,
                remote_provider_id: row.get(8)?,
                conflict_kind: row.get(9)?,
                conflict_message_id: row.get(10)?,
            })
        },
    )?)
}

fn draft_not_found() -> CoreError {
    CoreError::NotFound(
        i18n::pick(
            "草稿已不存在，请刷新后重试",
            "The draft no longer exists. Refresh and try again.",
        )
        .into(),
    )
}

fn draft_changed() -> CoreError {
    CoreError::InvalidInput(
        i18n::pick(
            "草稿已变化，请刷新后重试",
            "The draft changed. Refresh and try again.",
        )
        .into(),
    )
}

fn ensure_closed(local: &LocalDraft) -> Result<()> {
    if local.editing {
        return Err(CoreError::InvalidInput(
            i18n::pick("请先关闭正在编辑的草稿", "Close the draft editor first").into(),
        ));
    }
    Ok(())
}

impl MailSync {
    pub fn list_draft_items(&self, request: &DraftListRequest) -> Result<DraftListPage> {
        self.database.with_connection(|db| list_items(db, request))
    }

    pub fn get_draft_mailboxes(&self) -> Result<Vec<DraftMailbox>> {
        self.database
            .with_connection(|db| draft_mailboxes_in(db, false))
    }

    pub async fn open_draft_item(
        &self,
        id: &str,
        account_id: &str,
        folder_id: Option<&str>,
        remote: bool,
    ) -> Result<Draft> {
        if !remote {
            let _assets = self.lock_compose_assets()?;
            return self.database.with_connection(|db| {
                let tx = db.transaction()?;
                let local = local_draft(&tx, id, Some(account_id), folder_id)?;
                ensure_closed(&local)?;
                ensure_draft_not_queued(&tx, id)?;
                begin_session_in(&tx, &local.draft, "local")?;
                tx.commit()?;
                Ok(local.draft)
            });
        }

        let source = self
            .database
            .with_connection(|db| remote_draft(db, id, account_id, folder_id, false))?;
        let prepared = self.prepare_remote_draft(&source).await?;
        let draft = {
            let _assets = self.lock_compose_assets()?;
            self.database.with_connection(|db| {
                let tx = db.transaction()?;
                let current = remote_draft(&tx, id, account_id, folder_id, false)?;
                if current != source {
                    return Err(draft_changed());
                }
                let draft = store_remote_draft(&tx, &source, &prepared, None)?;
                begin_session_in(&tx, &draft, "remote")?;
                tx.commit()?;
                Ok(draft)
            })?
        };
        self.changed(account_id);
        Ok(draft)
    }

    pub fn delete_draft_item(
        &self,
        id: &str,
        account_id: &str,
        folder_id: Option<&str>,
        remote: bool,
    ) -> Result<()> {
        {
            let _assets = self.lock_compose_assets()?;
            self.database.with_connection(|db| {
                let tx = db.transaction()?;
                if remote {
                    let source = remote_draft(&tx, id, account_id, folder_id, false)?;
                    retire_cached_draft(&tx, &source.id, account_id)?;
                } else {
                    let local = local_draft(&tx, id, Some(account_id), folder_id)?;
                    delete_local_draft(&tx, &local)?;
                }
                tx.commit()?;
                Ok(())
            })?;
        }
        self.changed(account_id);
        Ok(())
    }

    pub(crate) async fn adopt_remote_draft(&self, id: &str, message_id: &str) -> Result<()> {
        let local = self
            .database
            .with_connection(|db| local_draft(db, id, None, None))?;
        ensure_closed(&local)?;
        if local.revision != local.synced_revision
            || local.draft.recipient_input.is_pending()
            || local.conflict_kind.is_some()
        {
            return Err(draft_changed());
        }
        self.replace_with_remote(local, message_id).await
    }

    pub async fn resolve_draft_conflict(
        &self,
        id: &str,
        account_id: &str,
        use_server: bool,
    ) -> Result<()> {
        let local = self
            .database
            .with_connection(|db| local_draft(db, id, Some(account_id), None))?;
        ensure_closed(&local)?;
        match (local.conflict_kind.as_deref(), use_server) {
            (Some("update"), true) => {
                let message_id = local
                    .conflict_message_id
                    .clone()
                    .ok_or_else(draft_changed)?;
                return self.replace_with_remote(local, &message_id).await;
            }
            (Some("update" | "delete"), _) => {}
            _ => return Err(draft_changed()),
        }
        {
            let _assets = self.lock_compose_assets()?;
            self.database.with_connection(|db| {
                let tx = db.transaction()?;
                let current = local_draft(&tx, id, Some(account_id), None)?;
                if local != current {
                    return Err(draft_changed());
                }
                if use_server {
                    delete_local_draft(&tx, &local)?;
                } else {
                    let source = if local.conflict_kind.as_deref() == Some("update") {
                        let message_id = local
                            .conflict_message_id
                            .as_deref()
                            .ok_or_else(draft_changed)?;
                        Some(conflict_source(&tx, &local, message_id)?)
                    } else {
                        None
                    };
                    replace_remote_link(&tx, id, source.as_ref(), false)?;
                }
                tx.commit()?;
                Ok(())
            })?;
        }
        self.changed(account_id);
        Ok(())
    }

    async fn replace_with_remote(&self, local: LocalDraft, message_id: &str) -> Result<()> {
        let source = self
            .database
            .with_connection(|db| conflict_source(db, &local, message_id))?;
        let prepared = self.prepare_remote_draft(&source).await?;
        {
            let _assets = self.lock_compose_assets()?;
            self.database.with_connection(|db| {
                let tx = db.transaction()?;
                adopt_prepared_draft(&tx, &local, &source, &prepared)?;
                tx.commit()?;
                Ok(())
            })?;
        }
        self.changed(&local.draft.account_id);
        Ok(())
    }
}

fn adopt_prepared_draft(
    db: &Connection,
    local: &LocalDraft,
    source: &RemoteDraft,
    prepared: &PreparedRemoteDraft,
) -> Result<()> {
    let current = local_draft(db, &local.draft.id, Some(&local.draft.account_id), None)?;
    if current != *local || conflict_source(db, &current, &source.id)? != *source {
        return Err(draft_changed());
    }
    store_remote_draft(db, source, prepared, Some(&local.draft))?;
    Ok(())
}

fn conflict_source(db: &Connection, local: &LocalDraft, message_id: &str) -> Result<RemoteDraft> {
    remote_draft(
        db,
        message_id,
        &local.draft.account_id,
        local.remote_folder_id.as_deref(),
        true,
    )
    .or_else(|error| match error {
        CoreError::NotFound(_) => remote_draft(db, message_id, &local.draft.account_id, None, true),
        _ => Err(error),
    })
}

fn retire_cached_draft(db: &Connection, message_id: &str, account_id: &str) -> Result<()> {
    db.execute(
        &format!(
            "WITH {PRIMARY_MAILBOXES}
            INSERT OR IGNORE INTO draft_cleanup(account_id,folder_id,uidvalidity,uid)
            SELECT f.account_id,f.id,mf.uidvalidity,mf.uid {REMOTE_DRAFT_PLACEMENTS}
            AND m.id=?1 AND f.account_id=?2"
        ),
        params![message_id, account_id],
    )?;
    Ok(())
}

fn delete_local_draft(db: &Connection, local: &LocalDraft) -> Result<()> {
    ensure_closed(local)?;
    let id = &local.draft.id;
    ensure_draft_not_queued(db, id)?;
    for message_id in [&local.remote_cache_id, &local.conflict_message_id]
        .into_iter()
        .flatten()
    {
        retire_cached_draft(db, message_id, &local.draft.account_id)?;
    }
    remove_draft(db, id)?;
    db.execute("DELETE FROM compose_assets WHERE compose_id=?1", [id])?;
    Ok(())
}

fn replace_remote_link(
    db: &Connection,
    id: &str,
    source: Option<&RemoteDraft>,
    adopted: bool,
) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO draft_cleanup(account_id,folder_id,uidvalidity,uid)
         SELECT d.account_id,d.remote_folder_id,d.remote_uidvalidity,d.remote_uid FROM drafts d
         WHERE d.id=?1 AND d.remote_folder_id IS NOT NULL
            AND d.remote_uidvalidity IS NOT NULL AND d.remote_uid IS NOT NULL
            AND (d.remote_folder_id IS NOT ?2 OR d.remote_uidvalidity IS NOT ?3 OR d.remote_uid IS NOT ?4)",
        params![id, source.map(|r| &r.folder_id), source.map(|r| r.uidvalidity), source.map(|r| r.uid)],
    )?;
    db.execute(
        "UPDATE drafts SET remote_cache_id=?2,remote_folder_id=?3,remote_uidvalidity=?4,
            remote_uid=?5,remote_message_id=?6,remote_provider_id=?7,
            conflict_kind=NULL,conflict_message_id=NULL,sync_error=NULL,
            sync_retry_revision=NULL,sync_attempts=0,sync_retry_at=0,
            synced_revision=CASE WHEN ?8 THEN revision ELSE synced_revision END,
            revision=CASE WHEN ?8 THEN revision ELSE max(revision,synced_revision)+1 END,
            sync_now=NOT ?8,last_synced_at=CASE WHEN ?8 THEN unixepoch() ELSE 0 END
         WHERE id=?1",
        params![
            id,
            source.map(|r| &r.id),
            source.map(|r| &r.folder_id),
            source.map(|r| r.uidvalidity),
            source.map(|r| r.uid),
            source.and_then(|r| r.message_id.as_deref()),
            source.and_then(|r| r.provider_id.as_deref()),
            adopted,
        ],
    )?;
    Ok(())
}

const READER_CID_ORIGIN: &str = "pipit-cid://localhost/draft-import";
const COMPOSE_CID_ORIGIN: &str = if cfg!(target_os = "windows") {
    "http://pipit-cid.localhost/compose"
} else {
    "pipit-cid://localhost/compose"
};

struct PreparedRemoteDraft {
    draft: Draft,
    raw_sender: MailAddress,
    assets: Vec<(ComposeAsset, StoredBlob)>,
    eml_path: String,
}

impl MailSync {
    async fn prepare_remote_draft(&self, source: &RemoteDraft) -> Result<PreparedRemoteDraft> {
        // read_message uses raw_message for on-demand download and applies the reader's sanitizer.
        let message = self
            .read_message(&source.id, false, READER_CID_ORIGIN)
            .await?;
        let eml_path = self.cached_path(&source.id)?;
        let raw = self.blobs.read_eml(&eml_path)?;
        let parsed = MessageParser::default().parse(&raw).ok_or_else(|| {
            CoreError::Storage(
                i18n::pick(
                    "无法读取草稿原文，请重新同步后重试",
                    "Could not read the original draft. Sync again and retry.",
                )
                .into(),
            )
        })?;
        let normalize_id = |id: &str| id.trim().trim_matches(['<', '>']).to_owned();
        if let (Some(raw_id), Some(cached_id)) = (parsed.message_id(), source.message_id.as_deref())
        {
            if normalize_id(raw_id) != normalize_id(cached_id) {
                return Err(draft_changed());
            }
        }
        let raw_sender = mime_addresses(parsed.from().or_else(|| parsed.sender()))
            .into_iter()
            .next()
            .unwrap_or_else(|| MailAddress {
                name: sanitize_header_text(&source.sender_name),
                address: source.sender_address.clone(),
            });
        let mut bcc = mime_addresses(parsed.bcc());
        if bcc.is_empty() {
            bcc = sanitize_addresses(decode_addresses(&source.bcc_json));
        }
        let mut html = message.html;
        let mut assets = Vec::new();
        let mut total_attachment_bytes: u64 = 0;
        // Longer numeric CID paths must be consumed before their prefixes.
        for (index, part) in parsed.parts.iter().enumerate().rev() {
            let url = format!("{READER_CID_ORIGIN}/{}/{index}", source.id);
            let inline_type = (part.content_id().is_some() && html.contains(&url))
                .then(|| safe_image_type(part))
                .flatten();
            if inline_type.is_none() && !parsed.attachments.contains(&(index as u32)) {
                continue;
            }
            if assets.len() >= 100 {
                return Err(CoreError::InvalidInput(
                    i18n::pick("附件数量上限为 100 个", "You can add up to 100 attachments").into(),
                ));
            }
            if part.is_encoding_problem {
                return Err(CoreError::Storage(
                    i18n::pick(
                        "无法读取草稿附件，请重新同步后重试",
                        "Could not read draft attachments. Sync again and retry.",
                    )
                    .into(),
                ));
            }
            let mime_type = inline_type.clone().unwrap_or_else(|| {
                part.content_type().map_or_else(
                    || "application/octet-stream".into(),
                    |mime| {
                        format!(
                            "{}/{}",
                            mime.ctype(),
                            mime.subtype().unwrap_or("octet-stream")
                        )
                    },
                )
            });
            let filename = part
                .attachment_name()
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if matches!(part.body, PartType::Message(_)) {
                        i18n::format!("附件 {index}.eml", "Attachment {index}.eml")
                    } else {
                        i18n::format!("附件 {index}", "Attachment {index}")
                    }
                });
            let bytes = match &part.body {
                PartType::Multipart(_) => parsed
                    .raw_message()
                    .get(part.offset_body as usize..part.offset_end as usize)
                    .ok_or_else(|| {
                        CoreError::Storage(
                            i18n::pick(
                                "无法读取草稿附件，请重新同步后重试",
                                "Could not read draft attachments. Sync again and retry.",
                            )
                            .into(),
                        )
                    })?,
                _ => part.contents(),
            };
            total_attachment_bytes = total_attachment_bytes.saturating_add(bytes.len() as u64);
            if total_attachment_bytes > MAX_COMPOSE_ATTACHMENT_BYTES {
                return Err(attachment_size_error());
            }
            let blob = self.blobs.store_attachment(bytes)?;
            let asset = ComposeAsset {
                id: Uuid::new_v4().to_string(),
                filename,
                mime_type,
                size: blob.size,
                inline: inline_type.is_some(),
                hash: blob.id.clone(),
            };
            if asset.inline {
                html = html.replace(&url, &format!("{COMPOSE_CID_ORIGIN}/{}", asset.id));
            }
            assets.push((asset, blob));
        }
        assets.reverse();
        let in_reply_to = parsed
            .in_reply_to()
            .as_text()
            .map(normalize_id)
            .filter(|id| safe_message_id(id));
        let kind = if in_reply_to.is_some() {
            ComposeKind::Reply
        } else {
            ComposeKind::New
        };
        let draft = Draft {
            id: source.id.clone(),
            account_id: source.account_id.clone(),
            subject: sanitize_header_text(parsed.subject().unwrap_or(&source.subject)),
            to: parsed.to().map_or_else(
                || sanitize_addresses(decode_addresses(&source.to_json)),
                |addr| mime_addresses(Some(addr)),
            ),
            cc: parsed.cc().map_or_else(
                || sanitize_addresses(decode_addresses(&source.cc_json)),
                |addr| mime_addresses(Some(addr)),
            ),
            bcc,
            html,
            asset_ids: assets.iter().map(|(asset, _)| asset.id.clone()).collect(),
            in_reply_to,
            references: message
                .references
                .into_iter()
                .map(|id| normalize_id(&id))
                .filter(|id| safe_message_id(id))
                .collect(),
            signature_id: None,
            signature_html: String::new(),
            kind,
            sender: None,
            signature_automatic: None,
            send_separately: false,
            recipient_input: DraftRecipientInput::default(),
            updated_at: source.date,
        };
        Ok(PreparedRemoteDraft {
            draft,
            raw_sender,
            assets,
            eml_path,
        })
    }
}

fn sanitize_header_text(value: &str) -> String {
    value
        .chars()
        .filter_map(|ch| {
            if ch.is_control() {
                matches!(ch, '\r' | '\n' | '\t').then_some(' ')
            } else {
                Some(ch)
            }
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn sanitize_addresses(addresses: Vec<MailAddress>) -> Vec<MailAddress> {
    addresses
        .into_iter()
        .map(|mut item| {
            item.name = sanitize_header_text(&item.name);
            item
        })
        .collect()
}

fn mime_addresses(value: Option<&Address<'_>>) -> Vec<MailAddress> {
    value
        .into_iter()
        .flat_map(|value| value.iter())
        .filter_map(|address| {
            Some(MailAddress {
                name: sanitize_header_text(address.name.as_deref().unwrap_or_default()),
                address: address.address.as_deref()?.into(),
            })
        })
        .collect()
}

fn draft_sender(db: &Connection, account_id: &str, raw: MailAddress) -> Result<DraftSender> {
    let (email, display_name) = db.query_row(
        "SELECT email,display_name FROM accounts WHERE id=?1",
        [account_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    if raw.address.is_empty() {
        return Ok(DraftSender {
            alias_id: None,
            email,
            display_name,
        });
    }
    let key = address_key(&raw.address);
    if key.is_some() && key == address_key(&email) {
        return Ok(DraftSender {
            alias_id: None,
            email,
            display_name: raw.name,
        });
    }
    let alias = db
        .query_row(
            "SELECT id,email FROM account_aliases WHERE account_id=?1 AND address_key=?2",
            params![account_id, key],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    let (alias_id, email) = alias.map_or((None, raw.address), |(id, email)| (Some(id), email));
    Ok(DraftSender {
        alias_id,
        email,
        display_name: raw.name,
    })
}

fn store_remote_draft(
    db: &Connection,
    source: &RemoteDraft,
    prepared: &PreparedRemoteDraft,
    previous: Option<&Draft>,
) -> Result<Draft> {
    let current_path: Option<String> = db.query_row(
        "SELECT eml_path FROM messages WHERE id=?1",
        [&source.id],
        |row| row.get(0),
    )?;
    if current_path.as_deref() != Some(prepared.eml_path.as_str()) {
        return Err(draft_changed());
    }
    let mut draft = prepared.draft.clone();
    if let Some(previous) = previous {
        draft.id.clone_from(&previous.id);
        draft.kind = previous.kind;
        draft.send_separately =
            previous.send_separately && draft.cc.is_empty() && draft.bcc.is_empty();
        if !previous.recipient_input.is_pending() {
            draft.recipient_input.clone_from(&previous.recipient_input);
        }
    } else if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM drafts WHERE id=?1)",
        [&draft.id],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(draft_changed());
    }
    draft.sender = Some(draft_sender(
        db,
        &draft.account_id,
        prepared.raw_sender.clone(),
    )?);
    for (asset, _) in &prepared.assets {
        insert_compose_asset(db, &draft.id, &draft.account_id, asset)?;
    }
    persist_draft(db, &draft, false)?;
    replace_remote_link(db, &draft.id, Some(source), true)?;
    db.execute(
        "UPDATE drafts SET editing=?2,updated_at=?3 WHERE id=?1",
        params![draft.id, previous.is_none(), draft.updated_at],
    )?;
    Ok(draft)
}

#[cfg(test)]
mod tests;
