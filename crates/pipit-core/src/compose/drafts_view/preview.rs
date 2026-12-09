use super::{
    draft_changed, draft_not_found, item_from_row, local_draft, mime_addresses, remote_draft,
    scoped_items, DraftItem, COMPOSE_CID_ORIGIN, ITEM_FIELDS,
};
use crate::i18n;
use crate::{
    compose::{rewrite_compose_asset_urls, DraftRecipientInput, SIGNATURE_SLOT},
    mailbox::MailAddress,
    reader::{safe_image_type, sanitize_with_styles},
    sync::MailSync,
    CoreError, Result,
};
use mail_parser::{MessageParser, MimeHeaders};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Serialize)]
pub struct DraftPreviewAsset {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub size: u64,
    pub inline: bool,
    pub missing: bool,
}

#[derive(Debug, Serialize)]
pub struct DraftPreview {
    pub item: DraftItem,
    pub sender: MailAddress,
    pub to: Vec<MailAddress>,
    pub cc: Vec<MailAddress>,
    pub bcc: Vec<MailAddress>,
    pub recipient_input: DraftRecipientInput,
    pub html: String,
    pub stylesheet: String,
    pub assets: Vec<DraftPreviewAsset>,
    pub remote_images_blocked: bool,
    pub remote_images_allowed: bool,
    pub cached: bool,
}

fn preview_item(
    db: &Connection,
    id: &str,
    account: &str,
    folder: Option<&str>,
    remote: bool,
) -> Result<DraftItem> {
    db.query_row(
        &format!(
            "{} SELECT {ITEM_FIELDS} FROM items WHERE id=?3 AND remote=?4",
            scoped_items()
        ),
        params![account, folder, id, remote],
        item_from_row,
    )
    .optional()?
    .ok_or_else(draft_not_found)
}

impl MailSync {
    pub async fn get_draft_preview(
        &self,
        id: &str,
        account: &str,
        folder: Option<&str>,
        remote: bool,
        load_images: bool,
        cid_origin: &str,
    ) -> Result<DraftPreview> {
        if !remote {
            let _assets = self.lock_compose_assets()?;
            let (draft, item, assets) = self.database.with_connection(|db| {
                let draft = local_draft(db, id, Some(account), folder)?.draft;
                let item = preview_item(db, id, account, folder, false)?;
                let mut statement = db.prepare("SELECT id,filename,mime_type,size,inline,sha256 FROM compose_assets WHERE compose_id=?1")?;
                let assets = statement.query_map([id], crate::compose::asset_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
                Ok((draft, item, assets))
            })?;
            let mut markup = match draft.html.split_once(SIGNATURE_SLOT) {
                Some((before, after)) => [before, draft.signature_html.as_str(), after].concat(),
                None => format!("{}{}", draft.html, draft.signature_html),
            };
            let selected = draft
                .asset_ids
                .iter()
                .enumerate()
                .map(|(index, id)| {
                    let asset = assets.iter().find(|asset| &asset.id == id);
                    (
                        index,
                        DraftPreviewAsset {
                            id: id.clone(),
                            filename: asset.map_or_else(
                                || i18n::pick("缺失附件", "Missing attachment").into(),
                                |asset| asset.filename.clone(),
                            ),
                            mime_type: asset.map_or_else(
                                || "application/octet-stream".into(),
                                |asset| asset.mime_type.clone(),
                            ),
                            size: asset.map_or(0, |asset| asset.size),
                            inline: asset.is_some_and(|asset| asset.inline),
                            missing: asset.is_none(),
                        },
                    )
                })
                .collect::<Vec<_>>();
            let mut parts = HashMap::new();
            for (index, asset) in &selected {
                if asset.inline {
                    rewrite_compose_asset_urls(&mut markup, &asset.id, |_| {
                        format!("cid:{}", asset.id)
                    });
                    parts.insert(asset.id.clone(), *index);
                }
            }
            let (mut html, mut stylesheet, remote_images_blocked) =
                sanitize_with_styles(&markup, load_images, parts, COMPOSE_CID_ORIGIN.into());
            for (index, asset) in selected.iter().rev() {
                if asset.inline {
                    html = html.replace(
                        &format!("{COMPOSE_CID_ORIGIN}/{index}"),
                        &format!("{COMPOSE_CID_ORIGIN}/{}", asset.id),
                    );
                    stylesheet = stylesheet.replace(
                        &format!("{COMPOSE_CID_ORIGIN}/{index}"),
                        &format!("{COMPOSE_CID_ORIGIN}/{}", asset.id),
                    );
                }
            }
            let sender = draft
                .sender
                .map(|sender| MailAddress {
                    name: sender.display_name,
                    address: sender.email,
                })
                .unwrap_or(self.database.with_connection(|db| {
                    Ok(db.query_row(
                        "SELECT display_name,email FROM accounts WHERE id=?1",
                        [account],
                        |row| {
                            Ok(MailAddress {
                                name: row.get(0)?,
                                address: row.get(1)?,
                            })
                        },
                    )?)
                })?);
            return Ok(DraftPreview {
                item,
                sender,
                to: draft.to,
                cc: draft.cc,
                bcc: draft.bcc,
                recipient_input: draft.recipient_input,
                html,
                stylesheet,
                assets: selected.into_iter().map(|(_, asset)| asset).collect(),
                remote_images_blocked,
                remote_images_allowed: load_images,
                cached: true,
            });
        }
        let source = self
            .database
            .with_connection(|db| remote_draft(db, id, account, folder, false))?;
        let cached = self.cached_path(id).is_ok();
        // Downloads and MIME cache updates are allowed; editing/importing a draft is not.
        let message = self.read_message(id, load_images, cid_origin).await?;
        let raw = self.blobs.read_eml(&self.cached_path(id)?)?;
        let parsed = MessageParser::default().parse(&raw).ok_or_else(|| {
            CoreError::Storage(
                i18n::pick(
                    "无法读取草稿原文，请重试",
                    "Could not read the original draft. Try again.",
                )
                .into(),
            )
        })?;
        if let (Some(raw), Some(cached)) = (parsed.message_id(), source.message_id.as_deref()) {
            if raw.trim().trim_matches(['<', '>']) != cached.trim().trim_matches(['<', '>']) {
                return Err(draft_changed());
            }
        }
        let item = self.database.with_connection(|db| {
            if remote_draft(db, id, account, folder, false)? != source {
                return Err(draft_changed());
            }
            preview_item(db, id, account, folder, true)
        })?;
        let assets = parsed
            .parts
            .iter()
            .enumerate()
            .filter_map(|(index, part)| {
                let inline = part.content_id().is_some() && safe_image_type(part).is_some();
                (inline || parsed.attachments.contains(&(index as u32))).then(|| {
                    DraftPreviewAsset {
                        id: format!("{id}/{index}"),
                        filename: part.attachment_name().map_or_else(
                            || i18n::format!("附件 {index}", "Attachment {index}"),
                            str::to_owned,
                        ),
                        mime_type: part.content_type().map_or_else(
                            || "application/octet-stream".into(),
                            |mime| {
                                format!(
                                    "{}/{}",
                                    mime.ctype(),
                                    mime.subtype().unwrap_or("octet-stream")
                                )
                            },
                        ),
                        size: part.contents().len() as u64,
                        inline,
                        missing: part.is_encoding_problem,
                    }
                })
            })
            .collect();
        let mut bcc = mime_addresses(parsed.bcc());
        if bcc.is_empty() {
            bcc = crate::mailbox::decode_addresses(&source.bcc_json);
        }
        Ok(DraftPreview {
            item,
            sender: mime_addresses(parsed.from().or_else(|| parsed.sender()))
                .into_iter()
                .next()
                .unwrap_or(MailAddress {
                    name: source.sender_name,
                    address: source.sender_address,
                }),
            to: parsed.to().map_or_else(
                || crate::mailbox::decode_addresses(&source.to_json),
                |address| mime_addresses(Some(address)),
            ),
            cc: parsed.cc().map_or_else(
                || crate::mailbox::decode_addresses(&source.cc_json),
                |address| mime_addresses(Some(address)),
            ),
            bcc,
            recipient_input: DraftRecipientInput::default(),
            html: message.html,
            stylesheet: message.stylesheet,
            assets,
            remote_images_blocked: message.remote_images_blocked,
            remote_images_allowed: message.remote_images_allowed,
            cached,
        })
    }
}
