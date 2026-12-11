use crate::i18n;
use crate::{
    reader::{decode_part_text, extract_body_html, sanitize_translation_source},
    CoreError, Result,
};
use dom_query::Document;
use mail_parser::{
    decoders::html::{html_to_text, text_to_html},
    Message, MessageParser, MessagePart, MimeHeaders, PartType,
};
use serde::Serialize;
use std::collections::HashSet;

pub(super) const MAX_INPUT_BYTES: usize = 64 * 1024;

#[derive(Debug, Serialize)]
pub(super) struct EmailText {
    pub subject: String,
    pub body: String,
}

pub(super) fn extract_email(raw: &[u8]) -> Result<(EmailText, Option<mail_parser::DateTime>)> {
    let message = parse_message(raw)?;
    let subject = message.subject().unwrap_or_default().trim().to_owned();
    let body = extract_body(&message).ok_or_else(|| {
        CoreError::InvalidInput(
            i18n::pick(
                "此邮件没有可供 AI 处理的正文",
                "This message has no body for AI processing",
            )
            .into(),
        )
    })?;
    Ok((EmailText { subject, body }, message.date().copied()))
}

pub(super) fn translation_source(raw: &[u8]) -> Result<(String, String)> {
    let message = parse_message(raw)?;
    let markup = extract_body_html(&message);
    // The reader can recover visually usable markup from malformed MIME. Only use
    // its markup for translation if it came from an actual body part.
    let is_body = readable_parts(&message).into_iter().any(|(part, is_html)| {
        decode_part_text(&message, part).is_some_and(|text| {
            if is_html {
                text == markup
            } else {
                text_to_html(&text) == markup
            }
        })
    });
    if !is_body {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "无法识别这封邮件的正文，无法保留排版翻译",
                "Could not identify the message body for translation with formatting",
            )
            .into(),
        ));
    }
    let subject = message.subject().unwrap_or_default().trim().to_owned();
    Ok((subject, sanitize_translation_source(&markup)))
}

fn parse_message(raw: &[u8]) -> Result<Message<'_>> {
    MessageParser::default().parse(raw).ok_or_else(|| {
        CoreError::InvalidInput(
            i18n::pick(
                "无法提取此邮件的正文，请检查本地原文",
                "Could not extract the message body. Check the local original.",
            )
            .into(),
        )
    })
}

fn readable_parts<'a, 'x>(message: &'a Message<'x>) -> Vec<(&'a MessagePart<'x>, bool)> {
    let attachments: HashSet<_> = message.attachments.iter().copied().collect();
    let mut pending = vec![(0, true)];
    let mut parts = Vec::new();

    while let Some((id, body_root)) = pending.pop() {
        let Some(part) = message.part(id) else {
            continue;
        };
        if part.attachment_name().is_some()
            || part
                .content_disposition()
                .is_some_and(|value| value.is_attachment())
            || (!body_root && (attachments.contains(&id) || part.content_id().is_some()))
        {
            continue;
        }

        let mime = part.content_type();
        if let PartType::Multipart(children) = &part.body {
            if let Some(related) = mime.filter(|mime| mime.subtype() == Some("related")) {
                // The other children are resources for the designated body, even when textual.
                let root = match related.attribute("start") {
                    Some(start) => children.iter().find(|&&child| {
                        message
                            .part(child)
                            .and_then(|part| part.content_id())
                            .is_some_and(|id| {
                                id.trim_matches(['<', '>']) == start.trim_matches(['<', '>'])
                            })
                    }),
                    None => children.first(),
                };
                if let Some(root) = root {
                    pending.push((*root, true));
                }
            } else {
                pending.extend(children.iter().rev().map(|&child| (child, false)));
            }
            continue;
        }
        if !matches!(part.body, PartType::Text(_) | PartType::Html(_)) {
            continue;
        }

        match mime.map(|mime| (mime.ctype(), mime.subtype().unwrap_or("plain"))) {
            None | Some(("text", "plain")) => parts.push((part, false)),
            Some(("text", "html")) => parts.push((part, true)),
            _ => {}
        }
    }
    parts
}

fn extract_body(message: &Message<'_>) -> Option<String> {
    let parts = readable_parts(message);
    if let Some(text) = parts
        .iter()
        .filter(|(_, html)| !html)
        .find_map(|(part, _)| {
            decode_part_text(message, part).filter(|text| !text.trim().is_empty())
        })
    {
        return Some(text.trim().to_owned());
    }
    let mut cleaner = ammonia::Builder::default();
    cleaner.url_schemes(HashSet::new());
    parts
        .into_iter()
        .filter(|(_, html)| *html)
        .find_map(|(part, _)| {
            let html = decode_part_text(message, part)?;
            let cleaned = cleaner.clean(&html).to_string();
            let document = Document::fragment(cleaned.as_str());
            // html_to_text recognizes <br> and </p>, but merges adjacent table cells
            // and divs. Preserve visible block boundaries so labels cannot join values.
            let blocks = document.select("td,th,div,li,dt,dd,pre,blockquote,h1,h2,h3,h4,h5,h6");
            blocks.prepend_html("<br>");
            blocks.append_html("<br>");
            let text = html_to_text(&document.html());
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        })
}
