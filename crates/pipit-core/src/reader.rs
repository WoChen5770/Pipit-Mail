use crate::i18n;
use crate::{
    mailbox::{headers, MessageHeaders},
    sync::MailSync,
    CoreError, Result,
};
use ammonia::{Builder, UrlRelative};
use base64::{engine::general_purpose::STANDARD, Engine};
use mail_parser::{
    decoders::{charsets::map::charset_decoder, html::html_to_text, html::text_to_html},
    HeaderName, Message, MessageParser, MessagePart, MimeHeaders, PartType,
};
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    mem::size_of,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use url::Url;

mod styles;

const RASTER_IMAGE_SUBTYPES: &[&str] = &["jpeg", "png", "gif", "webp", "bmp", "avif"];
const MAX_DATA_IMAGE_LENGTH: usize = 16 * 1024 * 1024;
const READER_CACHE_MESSAGES: usize = 8;
const READER_CACHE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Serialize)]
pub struct ReadingMessage {
    pub headers: MessageHeaders,
    pub html: String,
    pub stylesheet: String,
    pub text: String,
    pub references: Vec<String>,
    pub remote_images_blocked: bool,
    pub remote_images_allowed: bool,
}

// Archive paths identify immutable originals. Keep derived body and inline
// image data here so attachments never count toward the reader's cache budget.
#[derive(Default)]
pub(crate) struct ReaderCache(Mutex<VecDeque<ReaderCacheEntry>>);

struct ReaderCacheEntry {
    message_id: String,
    path: String,
    content: Arc<ReaderContent>,
    sanitized: Option<Arc<SanitizedBody>>,
}

impl ReaderCacheEntry {
    fn bytes(&self) -> usize {
        self.content.cache_bytes + self.sanitized.as_ref().map_or(0, |body| body.bytes())
    }
}

impl ReaderCache {
    fn get(&self, id: &str, path: &str) -> Option<Arc<ReaderContent>> {
        let mut entries = self.0.lock().ok()?;
        let index = entries
            .iter()
            .position(|entry| entry.message_id == id && entry.path == path)?;
        let entry = entries.remove(index)?;
        let content = entry.content.clone();
        entries.push_back(entry);
        Some(content)
    }

    fn insert(&self, id: &str, path: String, content: Arc<ReaderContent>) {
        if content.cache_bytes > READER_CACHE_BYTES {
            return;
        }
        let Ok(mut entries) = self.0.lock() else {
            return;
        };
        entries.retain(|entry| entry.message_id != id);
        entries.push_back(ReaderCacheEntry {
            message_id: id.to_owned(),
            path,
            content,
            sanitized: None,
        });
        Self::trim(&mut entries);
    }

    fn trim(entries: &mut VecDeque<ReaderCacheEntry>) {
        let mut bytes = entries.iter().map(ReaderCacheEntry::bytes).sum::<usize>();
        while entries.len() > READER_CACHE_MESSAGES || bytes > READER_CACHE_BYTES {
            bytes -= entries.pop_front().unwrap().bytes();
        }
    }
}

type InlineImage = (String, Vec<u8>);

struct SanitizedBody {
    allow_remote: bool,
    cid_base: String,
    html: String,
    stylesheet: String,
    remote_images_blocked: bool,
}

impl SanitizedBody {
    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.html.capacity()
            + self.stylesheet.capacity()
            + self.cid_base.capacity()
    }
}

struct ReaderContent {
    text: String,
    markup: String,
    references: Vec<String>,
    cids: HashMap<String, usize>,
    inline_images: HashMap<usize, InlineImage>,
    cache_bytes: usize,
}

impl ReaderContent {
    fn parse(raw: &[u8]) -> Result<Self> {
        let parsed = MessageParser::default().parse(raw).ok_or_else(|| {
            CoreError::Storage(
                i18n::pick(
                    "无法读取这封邮件的 MIME 正文，仍可导出原文",
                    "Could not read the message’s MIME body. You can still export the original.",
                )
                .into(),
            )
        })?;
        let text = extract_body_text(&parsed);
        let markup = extract_body_html(&parsed);
        let references = parsed.references().as_text_list().map_or_else(
            || {
                parsed
                    .references()
                    .as_text()
                    .map(|id| vec![id.to_owned()])
                    .unwrap_or_default()
            },
            |ids| ids.iter().map(|id| id.to_string()).collect(),
        );
        let mut cache_bytes = size_of::<Self>()
            + text.capacity()
            + markup.capacity()
            + references.capacity() * size_of::<String>()
            + references.iter().map(String::capacity).sum::<usize>();
        let mut cids = HashMap::new();
        let mut inline_images = HashMap::new();
        for (index, part) in parsed.parts.iter().enumerate() {
            let Some(cid) = part.content_id() else {
                continue;
            };
            let Some(mime) = safe_image_type(part) else {
                continue;
            };
            let cid = cid.trim_matches(['<', '>']).to_ascii_lowercase();
            cache_bytes += cid.capacity() + size_of::<(String, usize)>();
            cids.insert(cid, index);
            let bytes = part.contents();
            let image_bytes = bytes.len() + mime.capacity() + size_of::<(usize, InlineImage)>();
            if image_bytes <= READER_CACHE_BYTES.saturating_sub(cache_bytes) {
                inline_images.insert(index, (mime, bytes.to_vec()));
                cache_bytes += image_bytes;
            }
        }
        Ok(Self {
            text,
            markup,
            references,
            cids,
            inline_images,
            cache_bytes,
        })
    }
}

impl ReaderCache {
    fn sanitized(
        &self,
        content: &Arc<ReaderContent>,
        allow_remote: bool,
        cid_base: &str,
    ) -> (String, String, bool) {
        let cached = self.0.lock().ok().and_then(|entries| {
            entries
                .iter()
                .find(|entry| Arc::ptr_eq(&entry.content, content))?
                .sanitized
                .as_ref()
                .filter(|body| body.allow_remote == allow_remote && body.cid_base == cid_base)
                .cloned()
        });
        if let Some(body) = cached {
            return (
                body.html.clone(),
                body.stylesheet.clone(),
                body.remote_images_blocked,
            );
        }
        let (html, stylesheet, remote_images_blocked) = sanitize_with_styles(
            &content.markup,
            allow_remote,
            content.cids.clone(),
            cid_base.to_owned(),
        );
        let bytes = size_of::<SanitizedBody>() + cid_base.len() + html.len() + stylesheet.len();
        if content.cache_bytes + bytes <= READER_CACHE_BYTES {
            let body = Arc::new(SanitizedBody {
                allow_remote,
                cid_base: cid_base.to_owned(),
                html: html.clone(),
                stylesheet: stylesheet.clone(),
                remote_images_blocked,
            });
            if let Ok(mut entries) = self.0.lock() {
                if let Some(entry) = entries
                    .iter_mut()
                    .find(|entry| Arc::ptr_eq(&entry.content, content))
                {
                    entry.sanitized = Some(body);
                    Self::trim(&mut entries);
                }
            }
        }
        (html, stylesheet, remote_images_blocked)
    }
}

impl MailSync {
    pub async fn read_message(
        &self,
        id: &str,
        load_images: bool,
        cid_origin: &str,
    ) -> Result<ReadingMessage> {
        let source = self.source(id)?;
        let cached = source
            .path
            .as_deref()
            .and_then(|path| self.reader_cache.get(id, path));
        let mut new_evidence = false;
        let content = if let Some(content) = cached {
            Ok(content)
        } else {
            let (raw, path) = self.read_raw_source(id, &source).await?;
            let mut evidence = crate::recipient_evidence::Evidence::default();
            evidence.headers(&raw);
            new_evidence = self.database.with_connection(|db| evidence.store(db, id))?;
            ReaderContent::parse(&raw).map(|content| {
                let content = Arc::new(content);
                self.reader_cache.insert(id, path, content.clone());
                content
            })
        };
        let headers = headers(&self.database, id)?;
        if new_evidence {
            self.emit(crate::events::CoreEvent::MailChanged {
                account_id: headers.summary.account_id.clone(),
            });
        }
        let address = headers.summary.sender_address.trim().to_lowercase();
        let trust = self.database.with_connection(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM trusted_senders WHERE address=?1)",
                [&address],
                |row| row.get::<_, bool>(0),
            )?)
        })?;
        let content = content?;
        let text = &content.text;
        if !text.is_empty() && headers.summary.preview.is_empty() {
            let preview = build_preview(text, 220);
            let _ = self.database.with_connection(|db| {
                db.execute(
                    "UPDATE messages SET body_text=?2,preview=?3 WHERE id=?1 AND (body_text='' OR preview='')",
                    rusqlite::params![id, text, &preview],
                )?;
                Ok(())
            });
        }
        let remote_images_allowed = load_images || trust;
        let cid_base = format!("{cid_origin}/{id}");
        let (html, stylesheet, remote_images_blocked) =
            self.reader_cache
                .sanitized(&content, remote_images_allowed, &cid_base);
        Ok(ReadingMessage {
            headers,
            html,
            stylesheet,
            text: text.clone(),
            remote_images_blocked,
            remote_images_allowed,
            references: content.references.clone(),
        })
    }

    pub fn trust_sender(&self, message_id: &str) -> Result<()> {
        let headers = headers(&self.database, message_id)?;
        let address = headers.summary.sender_address.trim().to_lowercase();
        if address.is_empty() {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "此邮件没有可识别的发件人地址",
                    "This message has no recognizable sender address",
                )
                .into(),
            ));
        }
        self.database.with_connection(|db| {
            db.execute(
                "INSERT OR IGNORE INTO trusted_senders(address) VALUES (?1)",
                [&address],
            )?;
            Ok(())
        })
    }

    pub fn cached_inline_image(&self, id: &str, index: u32) -> Result<(String, Vec<u8>)> {
        let path = self.cached_path(id)?;
        if let Some(image) = self
            .reader_cache
            .get(id, &path)
            .and_then(|content| content.inline_images.get(&(index as usize)).cloned())
        {
            return Ok(image);
        }
        let raw = self.blobs.read_eml(&path)?;
        let parsed = MessageParser::default().parse(&raw).ok_or_else(|| {
            CoreError::NotFound(
                i18n::pick("无法读取内嵌图片", "Could not read the inline image").into(),
            )
        })?;
        let part = parsed
            .part(index)
            .filter(|part| part.content_id().is_some())
            .ok_or_else(|| {
                CoreError::NotFound(
                    i18n::pick("内嵌图片已不存在", "Inline image no longer exists").into(),
                )
            })?;
        let mime = safe_image_type(part).ok_or_else(|| {
            CoreError::InvalidInput(
                i18n::pick(
                    "不支持此内嵌图片类型",
                    "This inline image type is unsupported",
                )
                .into(),
            )
        })?;
        Ok((mime, part.contents().to_vec()))
    }

    pub fn cached_path(&self, id: &str) -> Result<String> {
        self.database.with_connection(|db| {
            db.query_row(
                "SELECT eml_path FROM messages WHERE id=?1 AND eml_path IS NOT NULL",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                CoreError::NotFound(
                    i18n::pick(
                        "本地暂无该邮件原文",
                        "The original message is not available locally",
                    )
                    .into(),
                )
            })
        })
    }
}

pub(crate) fn build_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.min(text.len()));
    let mut count = 0usize;
    for word in text.split_whitespace() {
        if count >= max_chars {
            break;
        }
        if count > 0 {
            out.push(' ');
            count += 1;
            if count >= max_chars {
                break;
            }
        }
        for ch in word.chars() {
            if count >= max_chars {
                break;
            }
            out.push(ch);
            count += 1;
        }
    }
    out
}

pub(crate) fn extract_body_html(message: &Message<'_>) -> String {
    if let Some(html) = message.body_html(0).filter(|value| !value.is_empty()) {
        return html.into_owned();
    }
    if let Some(html) = recover_body_part(message, true) {
        return html;
    }
    if let Some(text) = recover_body_part(message, false) {
        return text_to_html(&text);
    }
    String::new()
}

pub(crate) fn extract_body_text(message: &Message<'_>) -> String {
    if let Some(text) = message.body_text(0).filter(|value| !value.is_empty()) {
        return text.into_owned();
    }
    if let Some(text) = recover_body_part(message, false) {
        return text;
    }
    if let Some(html) = recover_body_part(message, true) {
        return html_to_text(&html);
    }
    String::new()
}

fn recover_body_part(message: &Message<'_>, want_html: bool) -> Option<String> {
    for part in &message.parts {
        if part
            .content_disposition()
            .is_some_and(|disposition| disposition.is_attachment())
        {
            continue;
        }
        let Some(ct) = part.content_type() else {
            if !want_html {
                if let Some(decoded) = decode_part_text(message, part) {
                    if !decoded.is_empty() {
                        return Some(decoded);
                    }
                }
            }
            continue;
        };
        if !ct.ctype().eq_ignore_ascii_case("text") {
            continue;
        }
        let subtype = ct.subtype().unwrap_or("plain");
        let matches_kind = if want_html {
            subtype.eq_ignore_ascii_case("html")
        } else {
            subtype.eq_ignore_ascii_case("plain")
        };
        if !matches_kind {
            continue;
        }
        if let Some(decoded) = decode_part_text(message, part) {
            if !decoded.is_empty() {
                return Some(decoded);
            }
        }
    }
    None
}

pub(crate) fn decode_part_text(message: &Message<'_>, part: &MessagePart<'_>) -> Option<String> {
    if !part.is_encoding_problem {
        return match &part.body {
            PartType::Html(value) | PartType::Text(value) => Some(value.as_ref().to_owned()),
            _ => None,
        };
    }
    let raw_slice = message
        .raw_message
        .get(part.offset_body as usize..part.offset_end as usize)?;
    let encoding = part
        .headers
        .iter()
        .find(|header| header.name == HeaderName::ContentTransferEncoding)
        .and_then(|header| header.value.as_text())
        .unwrap_or_default();
    let decoded_bytes = if encoding.eq_ignore_ascii_case("base64") {
        lenient_base64_decode(raw_slice)?
    } else if encoding.eq_ignore_ascii_case("quoted-printable") {
        mail_parser::decoders::quoted_printable::quoted_printable_decode(raw_slice)
            .unwrap_or_else(|| raw_slice.to_vec())
    } else {
        raw_slice.to_vec()
    };
    let charset = part
        .content_type()
        .and_then(|ct| ct.attribute("charset"))
        .and_then(|name| charset_decoder(name.as_bytes()));
    let text = match charset {
        Some(decoder) => decoder(&decoded_bytes),
        None => String::from_utf8(decoded_bytes)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()),
    };
    Some(text)
}

fn lenient_base64_decode(input: &[u8]) -> Option<Vec<u8>> {
    // Strip trailing SMTP dot-termination artifacts (e.g. "\r\n.\r\n" or "\r\n.") and decode
    // valid base64 lines, tolerating stray non-base64 trailing lines while rejecting garbage.
    let mut cleaned = Vec::with_capacity(input.len());
    for line in input.split(|&byte| byte == b'\n') {
        let trimmed = line.strip_suffix(b"\r").unwrap_or(line);
        let trimmed = trimmed
            .iter()
            .copied()
            .filter(|byte| !matches!(byte, b' ' | b'\t'))
            .collect::<Vec<_>>();
        if trimmed.is_empty() || trimmed == b"." {
            continue;
        }
        if trimmed
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
        {
            cleaned.extend_from_slice(&trimmed);
        } else {
            break;
        }
    }
    if cleaned.is_empty() {
        return None;
    }
    if let Some(pos) = cleaned.iter().position(|&byte| byte == b'=') {
        // Keep up to the first padding group (at most two '=' characters).
        let end = (pos + 2).min(cleaned.len());
        let mut pad_end = pos;
        while pad_end < end && cleaned[pad_end] == b'=' {
            pad_end += 1;
        }
        cleaned.truncate(pad_end);
    }
    while cleaned.len() % 4 == 1 {
        cleaned.pop();
    }
    while cleaned.len() % 4 != 0 {
        cleaned.push(b'=');
    }
    STANDARD.decode(&cleaned).ok()
}

pub fn safe_image_type<'a>(part: &impl MimeHeaders<'a>) -> Option<String> {
    let mime = part.content_type()?;
    let subtype = mime.subtype()?.to_ascii_lowercase();
    (mime.ctype().eq_ignore_ascii_case("image")
        && RASTER_IMAGE_SUBTYPES.contains(&subtype.as_str()))
    .then(|| format!("image/{subtype}"))
}

fn data_image(url: &Url) -> Option<String> {
    let (metadata, encoded) = url.path().split_once(',')?;
    let metadata = metadata.to_ascii_lowercase();
    let before_base64 = metadata.strip_suffix(";base64")?;
    let media_type = before_base64.split(';').next()?;
    let subtype = media_type.strip_prefix("image/")?;
    let canonical_subtype = match subtype {
        "jpg" => "jpeg",
        other => other,
    };
    if encoded.len() > MAX_DATA_IMAGE_LENGTH {
        return None;
    }
    let signature: &[&[u8]] = match canonical_subtype {
        "jpeg" => &[b"\xff\xd8\xff"],
        "png" => &[b"\x89PNG\r\n\x1a\n"],
        "gif" => &[b"GIF87a", b"GIF89a"],
        "webp" => &[b"WEBP"],
        "bmp" => &[b"BM"],
        "avif" => &[b"ftypavif", b"ftypavis"],
        _ => return None,
    };
    let bytes = STANDARD.decode(encoded).ok()?;
    let header = match canonical_subtype {
        "webp" if bytes.starts_with(b"RIFF") => bytes.get(8..)?,
        "webp" => return None,
        "avif" => bytes.get(4..)?,
        _ => &bytes[..],
    };
    signature
        .iter()
        .any(|magic| header.starts_with(magic))
        .then(|| format!("data:image/{canonical_subtype};base64,{encoded}"))
}

pub(crate) fn sanitize_with_styles(
    html: &str,
    allow_remote: bool,
    parts: HashMap<String, usize>,
    cid_base: String,
) -> (String, String, bool) {
    let blocked = Arc::new(AtomicBool::new(false));
    let parts = Arc::new(parts);
    let cid_base = Arc::new(cid_base);
    let css_policy = styles::CssImagePolicy {
        allow_remote,
        parts: parts.clone(),
        cid_base: cid_base.clone(),
        blocked: blocked.clone(),
    };
    let stylesheet = styles::embedded_styles(html, &css_policy);
    let record = blocked.clone();
    let style_policy = css_policy.clone();
    let mut sanitizer = Builder::default();
    sanitizer
        .add_clean_content_tags([
            "form", "iframe", "object", "embed", "svg", "math", "template", "video", "audio",
            "title", "noscript",
        ])
        .add_generic_attributes(["style", "align", "dir", "class", "id"])
        .add_tag_attributes(
            "table",
            [
                "width",
                "cellpadding",
                "cellspacing",
                "border",
                "bgcolor",
                "background",
            ],
        )
        .add_tag_attributes("td", ["width", "height", "valign", "bgcolor", "background"])
        .add_tag_attributes("th", ["width", "height", "valign", "bgcolor", "background"])
        .add_tag_attributes("tr", ["valign", "bgcolor"])
        .url_relative(UrlRelative::Deny)
        .url_schemes(
            ["http", "https", "mailto", "cid", "data"]
                .into_iter()
                .collect(),
        )
        .set_tag_attribute_value("a", "target", "_blank")
        .link_rel(Some("noopener noreferrer"))
        .attribute_filter(move |element, attr, value| match (element, attr) {
            ("a", "href") => {
                let url = Url::parse(value).ok()?;
                (matches!(url.scheme(), "http" | "https" | "mailto")
                    && url.username().is_empty()
                    && url.password().is_none())
                .then(|| Cow::Owned(url.into()))
            }
            ("img", "src") | ("table" | "td" | "th", "background") => {
                let url = Url::parse(value).ok()?;
                match url.scheme() {
                    "cid" => {
                        let key = url.path().trim_matches(['<', '>']).to_ascii_lowercase();
                        let part = parts.get(&key)?;
                        Some(Cow::Owned(format!("{cid_base}/{part}")))
                    }
                    "data" => data_image(&url).map(Cow::Owned),
                    "https" | "http" if url.username().is_empty() && url.password().is_none() => {
                        if allow_remote {
                            Some(Cow::Owned(url.into()))
                        } else {
                            record.store(true, Ordering::Relaxed);
                            None
                        }
                    }
                    _ => None,
                }
            }
            (_, "style") => styles::sanitize_style(value, &style_policy).map(Cow::Owned),
            (_, "srcset" | "background" | "ping" | "poster") => None,
            _ => Some(Cow::Borrowed(value)),
        });
    (
        sanitizer.clean(html).to_string(),
        stylesheet,
        blocked.load(Ordering::Relaxed),
    )
}

pub(crate) fn sanitize_translation_source(html: &str) -> String {
    // Image permissions affect attributes only. The reader applies text edits to
    // its own sanitized HTML, retaining its current image settings and stylesheet.
    sanitize_with_styles(html, false, HashMap::new(), String::new()).0
}

#[cfg(test)]
fn sanitize(
    html: &str,
    allow_remote: bool,
    parts: HashMap<String, usize>,
    cid_base: String,
) -> (String, bool) {
    let (clean, _, blocked) = sanitize_with_styles(html, allow_remote, parts, cid_base);
    (clean, blocked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow_tests::Fixture;

    #[tokio::test]
    async fn reopens_cached_body_and_inline_images_with_current_headers_and_image_policy() {
        let fixture = Fixture::new();
        let (account, inbox) = fixture.account("generic");
        let id = fixture.message(&account, &inbox, "Cached mail", false);
        let mail = &fixture.sync;
        let raw = concat!(
            "Subject: Cached mail\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/related; boundary=parts\r\n\r\n",
            "--parts\r\nContent-Type: text/html; charset=utf-8\r\n\r\n",
            "<p>Cached body</p><img src=\"cid:picture\"><img src=\"cid:vector\">",
            "<img src=\"https://example.test/remote.png\">\r\n",
            "--parts\r\nContent-Type: image/png\r\nContent-ID: <picture>\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\n",
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jZ1sAAAAASUVORK5CYII=\r\n",
            "--parts\r\nContent-Type: image/svg+xml\r\nContent-ID: <vector>\r\n\r\nimage\r\n",
            "--parts--\r\n",
        );
        let blob = mail
            .blobs
            .store_eml(&account, &id, "2026-11", raw.as_bytes())
            .unwrap();
        mail.blobs.link_eml(&id, &blob).unwrap();
        let windows_origin = "http://pipit-cid.localhost";
        let first = mail.read_message(&id, false, windows_origin).await.unwrap();
        assert!(first.text.contains("Cached body"));
        assert!(first.html.contains(&format!("{windows_origin}/{id}/2")));
        assert!(first.remote_images_blocked);
        assert!(!first.html.contains("remote.png"));
        let prepared = mail.reader_cache.get(&id, &blob.id).unwrap();
        assert_eq!(prepared.inline_images.len(), 1);
        let (mime, image) = mail.cached_inline_image(&id, 2).unwrap();
        assert_eq!(mime, "image/png");
        assert!(image.starts_with(b"\x89PNG"));
        assert!(matches!(
            mail.cached_inline_image(&id, 3),
            Err(CoreError::InvalidInput(_))
        ));

        fixture
            .database
            .with_connection(|db| {
                db.execute("UPDATE messages SET is_read=1 WHERE id=?1", [&id])?;
                Ok(())
            })
            .unwrap();
        let other_origin = "pipit-cid://localhost";
        let reopened = mail.read_message(&id, true, other_origin).await.unwrap();
        assert!(reopened.headers.summary.is_read);
        assert!(reopened.html.contains(&format!("{other_origin}/{id}/2")));
        assert!(reopened.html.contains("remote.png"));
        assert!(!reopened.remote_images_blocked);
        assert!(Arc::ptr_eq(
            &prepared,
            &mail.reader_cache.get(&id, &blob.id).unwrap()
        ));
        let blocked_again = mail.read_message(&id, false, windows_origin).await.unwrap();
        assert!(!blocked_again.html.contains("remote.png"));
        mail.trust_sender(&id).unwrap();
        let trusted = mail.read_message(&id, false, windows_origin).await.unwrap();
        assert!(trusted.remote_images_allowed);
        assert!(trusted.html.contains("remote.png"));

        let replacement = mail
            .blobs
            .store_eml(
                &account,
                &id,
                "2026-12",
                b"Subject: Replaced\r\n\r\nNew body",
            )
            .unwrap();
        mail.blobs.link_eml(&id, &replacement).unwrap();
        assert!(mail.cached_inline_image(&id, 2).is_err());
        let current = mail.read_message(&id, false, windows_origin).await.unwrap();
        assert!(current.text.contains("New body"));
        assert!(mail.reader_cache.get(&id, &blob.id).is_none());
    }

    #[test]
    fn sanitized_body_respects_cache_budget_and_evicts_older_entries() {
        let cache = ReaderCache::default();
        let raw = b"Subject: Example\r\n\r\nBody";
        let content = Arc::new(ReaderContent::parse(raw).unwrap());
        let older = Arc::new(ReaderContent {
            cache_bytes: READER_CACHE_BYTES - content.cache_bytes,
            ..ReaderContent::parse(raw).unwrap()
        });
        cache.insert("older", "path".into(), older);
        cache.insert("new", "path".into(), content.clone());
        assert_eq!(cache.0.lock().unwrap().len(), 2);
        let result = cache.sanitized(&content, false, "cid/new");
        assert!(cache.get("older", "path").is_none());
        assert!(cache.0.lock().unwrap()[0].sanitized.is_some());
        assert_eq!(cache.sanitized(&content, false, "cid/new"), result);

        let full = Arc::new(ReaderContent {
            cache_bytes: READER_CACHE_BYTES,
            ..ReaderContent::parse(raw).unwrap()
        });
        cache.insert("full", "path".into(), full.clone());
        assert_eq!(cache.sanitized(&full, false, "cid/full"), result);
        assert!(cache.get("full", "path").is_some());
        assert!(cache.0.lock().unwrap()[0].sanitized.is_none());
    }

    #[test]
    fn reader_cache_evicts_least_recently_used_messages_within_its_limits() {
        let cache = ReaderCache::default();
        let raw = b"Subject: Example\r\n\r\nBody";
        let content = Arc::new(ReaderContent::parse(raw).unwrap());
        for index in 0..READER_CACHE_MESSAGES {
            cache.insert(&index.to_string(), "path".into(), content.clone());
        }
        assert!(cache.get("0", "path").is_some());
        cache.insert("extra", "path".into(), content);
        assert!(cache.get("1", "path").is_none());
        assert!(cache.get("0", "path").is_some());

        let large = Arc::new(ReaderContent {
            cache_bytes: READER_CACHE_BYTES,
            ..ReaderContent::parse(raw).unwrap()
        });
        cache.insert("large", "path".into(), large);
        assert_eq!(cache.0.lock().unwrap().len(), 1);
        assert!(cache.get("large", "path").is_some());
    }

    #[test]
    fn restricts_remote_and_active_content_and_keeps_inline_cid() {
        let html = r#"<script>alert(0)</script><form><input></form><img src="https://example.invalid/pixel" srcset="https://example.invalid/pixel" onerror="alert(0)"><img src="cid:logo"><img src="pipit-cid://localhost/other"><a href="https://example.invalid/">website</a><a href="javascript:alert(0)">bad</a>"#;
        let data = HashMap::from([("logo".to_owned(), 3)]);
        let base = "pipit-cid://localhost/message";
        let (clean, blocked) = sanitize(html, false, data.clone(), base.into());
        assert!(blocked);
        assert!(clean.contains(&format!("{base}/3")));
        assert!(clean.contains("target=\"_blank\""));
        assert!(!clean.contains("/pixel"));
        assert!(!clean.contains("onerror"));
        assert!(!clean.contains("alert"));
        assert!(!clean.contains("localhost/other"));
        let (clean, blocked) = sanitize(html, true, data, base.into());
        assert!(!blocked);
        assert!(clean.contains("https://example.invalid/pixel"));
    }

    #[test]
    fn preserves_mail_table_backgrounds_and_raster_data_images_with_image_privacy() {
        let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jZ1sAAAAASUVORK5CYII=";
        let svg = "data:image/svg+xml;base64,PHN2Zy8+";
        let disguised_svg = "data:image/png;base64,PHN2Zy8+";
        let background = "https://example.invalid/background";
        let html = format!(
            r#"<table background="{background}"><tr><td background="cid:logo">
            <img src="{png}"><img src="{svg}"><img src="{disguised_svg}">
            <a href="{png}">data link</a></td>
            <th background="javascript:alert(1)">Unsafe background</th></tr></table>"#
        );
        for allow_remote in [false, true] {
            let (clean, blocked) = sanitize(
                &html,
                allow_remote,
                HashMap::from([("logo".into(), 2)]),
                "pipit-cid://localhost/message".into(),
            );
            assert_eq!(blocked, !allow_remote);
            assert_eq!(
                clean.contains(&format!(r#"background="{background}""#)),
                allow_remote
            );
            assert!(clean.contains(r#"background="pipit-cid://localhost/message/2""#));
            assert!(clean.contains(&format!(r#"src="{png}""#)));
            for removed in [svg, disguised_svg, "href=", "javascript:"] {
                assert!(!clean.contains(removed), "Unexpected {removed} in {clean}");
            }
        }
    }

    #[test]
    fn preserves_inline_mail_layout_without_external_css_resources() {
        let html = r##"<style>p { color:red; }</style>
            <p align="center" style="TEXT-ALIGN: center; font-size:19px; color:rgb(185, 36, 36) !important;
            background-color:#fff; margin:12px 0; background-image:url(https://example.invalid/image);
            border-color:url(https://example.invalid/border); position:fixed; font-family:'PingFang SC';">
              Newsletter heading
            </p><table width="640"><tr><td valign="top" style="text-align:right">Table cell</td></tr></table>"##;
        let (clean, blocked) = sanitize(html, false, HashMap::new(), String::new());
        assert!(blocked);
        for value in [
            "text-align:center",
            "font-size:19px",
            "color:rgb(185, 36, 36)",
            "background-color:#fff",
            "margin:12px 0",
            "font-family:'PingFang SC'",
            "width=\"640\"",
            "text-align:right",
            "valign=\"top\"",
        ] {
            assert!(clean.contains(value), "Missing {value} in {clean}");
        }
        for value in [
            "<style",
            "!important",
            "example.invalid",
            "position:",
            "background-image:",
        ] {
            assert!(!clean.contains(value), "Unexpected {value} in {clean}");
        }
    }

    #[test]
    fn preserves_css_background_urls_respecting_remote_image_policy() {
        let img = "https://scontent.cdninstagram.com/v/photo.jpg?a=1&b=2";
        let html = format!(
            r#"<div style="width:130px;height:162px;background:url({img}) no-repeat center / cover;background-size:cover;"></div>
            <div style="background-image:url('cid:hero');border-color:url(https://example.invalid/bad.png);"></div>"#
        );
        let parts = HashMap::from([("hero".to_owned(), 4)]);
        let (clean_blocked, _, blocked) = sanitize_with_styles(
            &html,
            false,
            parts.clone(),
            "pipit-cid://localhost/msg".into(),
        );
        assert!(blocked);
        assert!(!clean_blocked.contains("scontent.cdninstagram.com"));
        assert!(clean_blocked.contains("pipit-cid://localhost/msg/4"));
        assert!(!clean_blocked.contains("example.invalid"));

        let (clean_allowed, _, blocked_after) =
            sanitize_with_styles(&html, true, parts, "pipit-cid://localhost/msg".into());
        assert!(!blocked_after);
        assert!(
            clean_allowed.contains("scontent.cdninstagram.com/v/photo.jpg?a=1&amp;b=2")
                || clean_allowed.contains("scontent.cdninstagram.com/v/photo.jpg?a=1&b=2")
        );
        assert!(clean_allowed.contains("no-repeat center / cover"));
        assert!(clean_allowed.contains("background-size:cover"));
        assert!(!clean_allowed.contains("example.invalid"));
    }

    #[test]
    fn retains_sale_template_styles_only_inside_the_message() {
        let source = r##"<html><head><title>Invisible metadata</title><style>
            @import url("https://example.invalid/theme.css");
            html, body { background: #f5f7fa; margin: 0; }
            .offer { background: linear-gradient(135deg, #e1251b, #c71d14); color: #fff; }
            .badges { display: flex; gap: 8px; }
            .offer img { max-width: 66.66%; background-image: url("https://example.invalid/logo.png"); }
            .card { position: relative; margin-top: -25px; }
            .price { color: #e1251b; position: fixed; }
            @media screen and (max-width: 360px) { .price { font-size: 18px; } }
        </style><script>const ignored = '<style>.price { color: blue; }</style>';</script></head>
        <body><div class="offer"><div class="price">1.9</div>
        <img src="https://example.invalid/product.png"></div></body></html>"##;
        let (html, css, blocked) =
            sanitize_with_styles(source, false, HashMap::new(), String::new());
        assert!(blocked);
        assert!(html.contains("class=\"offer\""));
        assert!(html.contains("class=\"price\""));
        for removed in ["<style", "<script", "Invisible metadata", "example.invalid"] {
            assert!(!html.contains(removed), "Unexpected {removed} in {html}");
        }
        for layout in [
            ":where([data-mail-body]) .offer{background:linear-gradient(135deg, #e1251b, #c71d14);color:#fff}",
            ":where([data-mail-body]) .offer img{max-width:66.66%}",
            ":where([data-mail-body]) .badges{display:flex;gap:8px}",
            ":where([data-mail-body]) .card{position:relative;margin-top:-25px}",
            "@media screen and (max-width: 360px){:where([data-mail-body]) .price{font-size:18px}}",
        ] {
            assert!(css.contains(layout), "Missing {layout} in {css}");
        }
        for removed in ["position:fixed", "color:blue", "@import", "example.invalid"] {
            assert!(!css.contains(removed), "Unexpected {removed} in {css}");
        }
    }

    #[test]
    fn recovers_base64_html_with_trailing_smtp_dot_and_gbk_charset() {
        // GBK bytes for "<p>尊敬的陈强</p>"
        let gbk_html: Vec<u8> = vec![
            b'<', b'p', b'>', 0xD7, 0xF0, 0xBE, 0xB4, 0xB5, 0xC4, 0xB3, 0xC2, 0xC7, 0xBF, b'<',
            b'/', b'p', b'>',
        ];
        let encoded = STANDARD.encode(&gbk_html);
        let raw = format!(
            "From: card@example.com\r\nSubject: Test\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=\"gbk\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{encoded}\r\n\r\n."
        );
        let parsed = MessageParser::default().parse(raw.as_bytes()).unwrap();
        assert!(parsed.body_html(0).is_none());
        let html = extract_body_html(&parsed);
        let text = extract_body_text(&parsed);
        assert_eq!(html, "<p>尊敬的陈强</p>");
        assert!(text.contains("尊敬的陈强"), "Unexpected text: {text}");
    }

    #[test]
    fn recovers_html_body_after_inline_images_in_multipart_mixed() {
        let html_b64 = STANDARD.encode("<html><body><p>各位老师你好</p></body></html>");
        let raw = format!(
            concat!(
                "From: sender@example.com\r\n",
                "Subject: Mixed\r\n",
                "MIME-Version: 1.0\r\n",
                "Content-Type: multipart/mixed; boundary=\"----=_Part_1\"\r\n\r\n",
                "------=_Part_1\r\n",
                "Content-Type: image/png; name=\"a.png\"\r\n",
                "Content-Transfer-Encoding: base64\r\n",
                "Content-ID: <img1@example.com>\r\n\r\n",
                "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jZ1sAAAAASUVORK5CYII=\r\n",
                "------=_Part_1\r\n",
                "Content-Type: text/html; charset=utf-8\r\n",
                "Content-Transfer-Encoding: base64\r\n\r\n",
                "{html_b64}\r\n",
                "------=_Part_1--\r\n"
            ),
            html_b64 = html_b64
        );
        let parsed = MessageParser::default().parse(raw.as_bytes()).unwrap();
        let html = extract_body_html(&parsed);
        let text = extract_body_text(&parsed);
        assert!(html.contains("各位老师你好"), "Unexpected html: {html}");
        assert!(text.contains("各位老师你好"), "Unexpected text: {text}");
    }
}
