use crate::i18n;
use crate::{
    blobs::BlobReader,
    events::CoreEvent,
    mailbox::{NOT_MIRRORED_DRAFT, VISIBLE},
    protocol::{imap_request, ImapConnection},
    sync::MailSync,
    CoreError, Result,
};
use futures_util::TryStreamExt;
use imap_proto::{MessageSection, SectionPath};
use mail_parser::{HeaderName, Message, MessageParser, MessagePart, PartType};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read},
    path::Path,
};

const MAX_PREVIEW_BYTES: u64 = 25 * 1024 * 1024;
const MAX_DOWNLOAD_ATTACHMENT_BYTES: usize = 128 * 1024 * 1024;
const FIELDS: &str =
    "a.id,a.message_id,m.account_id,a.filename,a.mime_type,a.size,m.sender_name,m.sender_address,
    m.date,m.subject,a.sha256,a.part_id";
const JOIN: &str = "FROM attachments a JOIN messages m ON m.id=a.message_id";

#[derive(Debug, Default, Copy, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentCategory {
    #[default]
    All,
    Documents,
    Images,
    Archives,
    Other,
}

#[derive(Debug, Default, Copy, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentSort {
    #[default]
    Newest,
    Oldest,
    Name,
    Size,
}

#[derive(Default, Debug, Deserialize)]
#[serde(default)]
pub struct AttachmentQuery {
    pub query: String,
    pub account_id: Option<String>,
    pub message_id: Option<String>,
    pub category: AttachmentCategory,
    pub sort: AttachmentSort,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Debug, Serialize)]
pub struct AttachmentEntry {
    pub id: String,
    pub message_id: String,
    pub account_id: String,
    pub filename: String,
    pub mime_type: String,
    pub size: u64,
    pub sender_name: String,
    pub sender_address: String,
    pub date: i64,
    pub subject: String,
    pub downloaded: bool,
    #[serde(skip)]
    hash: Option<String>,
    #[serde(skip)]
    part_id: String,
}

impl AttachmentEntry {
    pub fn preview_type(&self) -> Option<&str> {
        match self.mime_type.as_str() {
            "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "image/bmp"
            | "image/avif" | "application/pdf" => Some(&self.mime_type),
            _ => None,
        }
    }
}

impl MailSync {
    pub fn attachments(&self, query: &AttachmentQuery) -> Result<Vec<AttachmentEntry>> {
        let category = match query.category {
            AttachmentCategory::All => None,
            AttachmentCategory::Documents => Some("documents"),
            AttachmentCategory::Images => Some("images"),
            AttachmentCategory::Archives => Some("archives"),
            AttachmentCategory::Other => Some("other"),
        };
        let ordering = match query.sort {
            AttachmentSort::Newest => "m.date DESC,a.id",
            AttachmentSort::Oldest => "m.date,a.id",
            AttachmentSort::Name => "a.filename COLLATE NOCASE,m.date DESC,a.id",
            AttachmentSort::Size => "a.size DESC,m.date DESC,a.id",
        };
        self.database.with_connection(|db| {
            let mut statement = db.prepare_cached(&format!(
                "SELECT {FIELDS} {JOIN} WHERE m.is_deleted=0 AND (?2 IS NOT NULL OR ({VISIBLE} AND {NOT_MIRRORED_DRAFT})) AND (?1 IS NULL OR m.account_id=?1)
                AND (?2 IS NULL OR m.id=?2) AND (?3='' OR instr(lower(a.filename),lower(?3))>0
                    OR instr(lower(m.sender_name),lower(?3))>0 OR instr(lower(m.sender_address),lower(?3))>0)
                AND (?4 IS NULL OR ?4=CASE
                    WHEN a.mime_type LIKE 'image/%' THEN 'images'
                    WHEN a.mime_type IN ('application/zip','application/x-zip-compressed','application/x-rar-compressed',
                        'application/vnd.rar','application/gzip','application/x-gzip','application/x-7z-compressed',
                        'application/x-tar','application/x-bzip2') OR lower(a.filename) GLOB '*.zip'
                        OR lower(a.filename) GLOB '*.7z' OR lower(a.filename) GLOB '*.rar' THEN 'archives'
                    WHEN a.mime_type LIKE 'text/%' OR a.mime_type LIKE '%officedocument%' OR a.mime_type LIKE '%msword%'
                        OR a.mime_type LIKE '%spreadsheet%' OR a.mime_type LIKE '%ms-excel%'
                        OR a.mime_type LIKE '%opendocument%' OR a.mime_type LIKE '%ms-powerpoint%'
                        OR a.mime_type IN ('application/pdf','application/rtf') THEN 'documents'
                    ELSE 'other' END)
                ORDER BY {ordering} LIMIT ?5 OFFSET ?6"
            ))?;
            let rows = statement.query_map(params![query.account_id,query.message_id,query.query.trim(),category,query.limit.clamp(1,250),query.offset], attachment_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn attachment(&self, id: &str) -> Result<AttachmentEntry> {
        self.database.with_connection(|db| {
            db.query_row(
                &format!("SELECT {FIELDS} {JOIN} WHERE a.id=?1 AND m.is_deleted=0"),
                [id],
                attachment_row,
            )
            .optional()?
            .ok_or_else(|| {
                CoreError::NotFound(
                    i18n::pick("附件已不存在", "Attachment no longer exists").into(),
                )
            })
        })
    }

    pub async fn download_attachment(&self, id: &str) -> Result<AttachmentEntry> {
        let attachment = self.attachment(id)?;
        if let Some(hash) = &attachment.hash {
            if self.blobs.open_attachment(hash).is_ok() {
                return Ok(attachment);
            }
        }
        let parts: Vec<u32> = attachment
            .part_id
            .split('.')
            .map(|part| part.parse::<u32>())
            .collect::<std::result::Result<_, _>>()
            .ok()
            .filter(|parts: &Vec<_>| !parts.is_empty() && parts.iter().all(|part| *part > 0))
            .ok_or_else(|| {
                CoreError::Storage(
                    i18n::pick(
                        "附件的 MIME 部分编号无效",
                        "Invalid MIME part number for the attachment",
                    )
                    .into(),
                )
            })?;
        self.progress(id, 0, attachment.size);
        let cached = self
            .cached_path(&attachment.message_id)
            .ok()
            .and_then(|path| self.blobs.read_eml(&path).ok())
            .and_then(|raw| extract(&raw, &parts));
        let bytes = match cached {
            Some(bytes) => bytes,
            None => self.fetch_part(&attachment, &parts).await?,
        };
        let blob = self.blobs.store_attachment(&bytes)?;
        self.blobs.link_attachment(id, &blob)?;
        self.progress(id, blob.size, blob.size);
        self.attachment(id)
    }

    fn progress(&self, id: &str, downloaded: u64, total: u64) {
        self.emit(CoreEvent::AttachmentProgress {
            attachment_id: id.into(),
            downloaded,
            total,
        });
    }

    async fn fetch_part(&self, entry: &AttachmentEntry, parts: &[u32]) -> Result<Vec<u8>> {
        let account = self.accounts.get(&entry.account_id)?;
        let mut connection = self.accounts.imap(&account).await?;
        let mime_section = SectionPath::Part(parts.to_vec(), Some(MessageSection::Mime));
        let body_section = SectionPath::Part(parts.to_vec(), None);
        for location in self.message_locations(&entry.message_id)? {
            let mailbox = imap_request(connection.session.examine(&location.name)).await?;
            if mailbox.uid_validity != Some(location.uidvalidity) {
                continue;
            }
            let Some(mut raw) = fetch(
                &mut connection,
                location.uid,
                &format!("(UID BODY.PEEK[{}.MIME])", entry.part_id),
                &mime_section,
            )
            .await?
            else {
                continue;
            };
            if !raw.ends_with(b"\r\n\r\n") && !raw.ends_with(b"\n\n") {
                if !raw.ends_with(b"\n") {
                    raw.extend_from_slice(b"\r\n");
                }
                raw.extend_from_slice(b"\r\n");
            }
            let header_len = raw.len();
            const CHUNK: usize = 512 * 1024;
            loop {
                let offset = raw.len() - header_len;
                let query = format!("(UID BODY.PEEK[{}]<{offset}.{CHUNK}>)", entry.part_id);
                let data = fetch(&mut connection, location.uid, &query, &body_section).await?;
                let Some(data) = data else {
                    if offset as u64 >= entry.size {
                        break;
                    }
                    return Err(CoreError::Network(
                        i18n::pick(
                            "IMAP 附件下载中断，请重试",
                            "The IMAP attachment download was interrupted. Try again.",
                        )
                        .into(),
                    ));
                };
                let bytes = data.len();
                if raw.len() - header_len + bytes > MAX_DOWNLOAD_ATTACHMENT_BYTES {
                    let _ = imap_request(connection.session.logout()).await;
                    return Err(CoreError::InvalidInput(
                        i18n::pick(
                            "附件体积超过支持上限（128 MB）",
                            "Attachment exceeds the 128 MiB limit",
                        )
                        .into(),
                    ));
                }
                raw.extend(data);
                let downloaded = (raw.len() - header_len) as u64;
                self.progress(&entry.id, downloaded, entry.size.max(downloaded));
                if bytes < CHUNK {
                    break;
                }
            }
            let _ = imap_request(connection.session.logout()).await;
            let parsed = MessageParser::default().parse(&raw).ok_or_else(|| {
                CoreError::Storage(
                    i18n::pick(
                        "无法解析附件的 MIME 数据",
                        "Could not read the attachment’s MIME data",
                    )
                    .into(),
                )
            })?;
            let part = parsed.root_part();
            return Ok(part_bytes(&parsed, part));
        }
        Err(CoreError::NotFound(
            i18n::pick(
                "服务器上的附件已移动或不存在",
                "The attachment moved on the server or no longer exists",
            )
            .into(),
        ))
    }

    pub fn open_cached_attachment(&self, entry: &AttachmentEntry) -> Result<BlobReader> {
        self.blobs
            .open_attachment(entry.hash.as_deref().ok_or_else(|| {
                CoreError::NotFound(
                    i18n::pick("附件尚未下载", "Attachment has not been downloaded").into(),
                )
            })?)
    }

    pub fn save_cached_attachment(&self, entry: &AttachmentEntry, path: &Path) -> Result<()> {
        let mut input = self.open_cached_attachment(entry)?;
        let mut output = std::fs::File::options()
            .create_new(true)
            .write(true)
            .open(path)?;
        if let Err(error) = io::copy(&mut input, &mut output).and_then(|_| output.sync_all()) {
            drop(output);
            let _ = std::fs::remove_file(path);
            return Err(error.into());
        }
        Ok(())
    }

    pub fn preview_cached_attachment(&self, id: &str) -> Result<(String, Vec<u8>)> {
        let entry = self.attachment(id)?;
        let mime = entry
            .preview_type()
            .ok_or_else(|| {
                CoreError::InvalidInput(
                    i18n::pick(
                        "此附件类型不支持内嵌预览",
                        "This attachment type cannot be previewed in the app",
                    )
                    .into(),
                )
            })?
            .to_owned();
        if entry.size > MAX_PREVIEW_BYTES {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请选择用系统应用打开此大附件",
                    "Open this large attachment with a system app",
                )
                .into(),
            ));
        }
        let mut bytes = Vec::new();
        self.open_cached_attachment(&entry)?
            .take(MAX_PREVIEW_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_PREVIEW_BYTES {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请选择用系统应用打开此大附件",
                    "Open this large attachment with a system app",
                )
                .into(),
            ));
        }
        Ok((mime, bytes))
    }
}

async fn fetch(
    connection: &mut ImapConnection,
    uid: u32,
    query: &str,
    path: &SectionPath,
) -> Result<Option<Vec<u8>>> {
    imap_request(async {
        let rows = connection
            .session
            .uid_fetch(uid.to_string(), query)
            .await?
            .try_collect::<Vec<_>>()
            .await?;
        Ok(rows
            .iter()
            .find(|row| row.uid == Some(uid))
            .and_then(|row| row.section(path))
            .map(|bytes| bytes.to_vec()))
    })
    .await
}

fn extract(raw: &[u8], path: &[u32]) -> Option<Vec<u8>> {
    let parsed = MessageParser::default().parse(raw)?;
    let mut part = parsed.root_part();
    for (depth, segment) in path.iter().enumerate() {
        if let PartType::Multipart(children) = &part.body {
            part = parsed.part(*children.get((*segment - 1) as usize)?)?;
        } else if depth != 0 || *segment != 1 || path.len() != 1 {
            return None;
        }
    }
    Some(part_bytes(&parsed, part))
}

fn part_bytes(message: &Message<'_>, part: &MessagePart<'_>) -> Vec<u8> {
    match &part.body {
        PartType::Multipart(_) => message
            .raw_message
            .get(part.offset_body as usize..part.offset_end as usize)
            .unwrap_or_default()
            .to_vec(),
        PartType::Message(message) => message.raw_message().to_vec(),
        PartType::Text(_) | PartType::Html(_) => {
            let raw = message
                .raw_message
                .get(part.offset_body as usize..part.offset_end as usize)
                .unwrap_or_default();
            let encoding = part
                .headers
                .iter()
                .find(|header| header.name == HeaderName::ContentTransferEncoding)
                .and_then(|header| header.value.as_text())
                .unwrap_or_default();
            if encoding.eq_ignore_ascii_case("base64") {
                mail_parser::decoders::base64::base64_decode(raw).unwrap_or_else(|| raw.to_vec())
            } else if encoding.eq_ignore_ascii_case("quoted-printable") {
                mail_parser::decoders::quoted_printable::quoted_printable_decode(raw)
                    .unwrap_or_else(|| raw.to_vec())
            } else {
                raw.to_vec()
            }
        }
        _ => part.contents().to_vec(),
    }
}

fn attachment_row(row: &Row<'_>) -> rusqlite::Result<AttachmentEntry> {
    let hash: Option<String> = row.get(10)?;
    Ok(AttachmentEntry {
        id: row.get(0)?,
        message_id: row.get(1)?,
        account_id: row.get(2)?,
        filename: row.get(3)?,
        mime_type: row.get(4)?,
        size: row.get(5)?,
        sender_name: row.get(6)?,
        sender_address: row.get(7)?,
        date: row.get(8)?,
        subject: row.get(9)?,
        downloaded: hash.is_some(),
        hash,
        part_id: row.get(11)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_mime_part_by_imap_path_and_decodes_bytes() {
        let raw = b"Subject: Demo\r\nContent-Type: multipart/mixed; boundary=a\r\n\r\n--a\r\nContent-Type: text/plain\r\n\r\nhi\r\n--a\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=hello.txt\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n--a--\r\n";
        assert_eq!(extract(raw, &[2]).as_deref(), Some(b"hello".as_slice()));
        assert!(extract(raw, &[3]).is_none());
    }
}
