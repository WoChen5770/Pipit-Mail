use cssparser::{
    parse_important, AtRuleParser, CowRcStr, DeclarationParser, Delimiter, ParseError, Parser,
    ParserState, QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, StyleSheetParser, Token,
};
use html5ever::tokenizer::{
    states::RawKind, BufferQueue, CharacterTokens, EndTag, StartTag, TagToken, Token as HtmlToken,
    TokenSink, TokenSinkResult, Tokenizer,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use url::Url;

use super::data_image;

const MAIL_STYLE_PROPERTIES: &[&str] = &[
    "color",
    "background",
    "background-color",
    "background-image",
    "background-position",
    "background-position-x",
    "background-position-y",
    "background-repeat",
    "background-size",
    "background-origin",
    "background-clip",
    "font",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "line-height",
    "letter-spacing",
    "word-spacing",
    "text-align",
    "text-decoration",
    "text-decoration-color",
    "text-shadow",
    "text-transform",
    "text-indent",
    "vertical-align",
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "width",
    "max-width",
    "min-width",
    "height",
    "max-height",
    "min-height",
    "border",
    "border-top",
    "border-right",
    "border-bottom",
    "border-left",
    "border-color",
    "border-style",
    "border-width",
    "border-radius",
    "border-collapse",
    "border-spacing",
    "table-layout",
    "display",
    "box-sizing",
    "box-shadow",
    "white-space",
    "overflow",
    "overflow-x",
    "overflow-y",
    "overflow-wrap",
    "position",
    "z-index",
    "top",
    "right",
    "bottom",
    "left",
    "transform",
    "flex",
    "flex-direction",
    "flex-wrap",
    "align-items",
    "justify-content",
    "gap",
    "row-gap",
    "column-gap",
    "content",
];

const MAIL_STYLE_FUNCTIONS: &[&str] = &[
    "rgb",
    "rgba",
    "hsl",
    "hsla",
    "linear-gradient",
    "radial-gradient",
    "repeating-linear-gradient",
    "repeating-radial-gradient",
    "calc",
    "min",
    "max",
    "clamp",
    "translate",
    "translatex",
    "translatey",
    "scale",
];

#[derive(Clone)]
pub(super) struct CssImagePolicy {
    pub(super) allow_remote: bool,
    pub(super) parts: Arc<HashMap<String, usize>>,
    pub(super) cid_base: Arc<String>,
    pub(super) blocked: Arc<AtomicBool>,
}

impl CssImagePolicy {
    fn resolve_url(&self, raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        let url = Url::parse(trimmed).ok()?;
        match url.scheme() {
            "cid" => {
                let key = url.path().trim_matches(['<', '>']).to_ascii_lowercase();
                let part = self.parts.get(&key)?;
                Some(format!("{}/{part}", self.cid_base))
            }
            "data" => data_image(&url),
            "https" | "http" if url.username().is_empty() && url.password().is_none() => {
                if self.allow_remote {
                    Some(url.into())
                } else {
                    self.blocked.store(true, Ordering::Relaxed);
                    None
                }
            }
            _ => None,
        }
    }
}

fn quote_css_url(url: &str) -> String {
    let mut escaped = String::with_capacity(url.len() + 7);
    escaped.push_str("url(\"");
    for ch in url.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' | '\r' | '\u{000c}' => {}
            _ => escaped.push(ch),
        }
    }
    escaped.push_str("\")");
    escaped
}

const MAX_VALUE_DEPTH: usize = 16;
const MAX_STYLE_BLOCK_BYTES: usize = 256 * 1024;

fn sanitize_value(
    input: &mut Parser<'_>,
    allow_urls: bool,
    policy: &CssImagePolicy,
    out: &mut String,
    depth: usize,
) -> Result<(), ParseError<()>> {
    if depth > MAX_VALUE_DEPTH {
        return Err(ParseError::unexpected_token());
    }
    while !input.is_exhausted() {
        let start = input.position();
        let token = input.next_including_whitespace()?.clone();
        match token {
            Token::WhiteSpace(_) => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            Token::Ident(_)
            | Token::QuotedString(_)
            | Token::Hash(_)
            | Token::IDHash(_)
            | Token::Dimension { .. }
            | Token::Number { .. }
            | Token::Percentage { .. }
            | Token::Comma
            | Token::Delim('/' | '*' | '+' | '-') => {
                out.push_str(input.slice_from(start));
            }
            Token::UnquotedUrl(raw) if allow_urls => {
                let resolved = policy
                    .resolve_url(raw.as_ref())
                    .ok_or_else(ParseError::unexpected_token)?;
                out.push_str(&quote_css_url(&resolved));
            }
            Token::Function(name) if allow_urls && name.eq_ignore_ascii_case("url") => {
                let raw = input.parse_nested_block(|nested| {
                    let s = nested.expect_string()?.as_ref().to_owned();
                    nested.expect_exhausted()?;
                    Ok(s)
                })?;
                let resolved = policy
                    .resolve_url(&raw)
                    .ok_or_else(ParseError::unexpected_token)?;
                out.push_str(&quote_css_url(&resolved));
            }
            Token::ParenthesisBlock => {
                out.push('(');
                input.parse_nested_block(|nested| {
                    sanitize_value(nested, allow_urls, policy, out, depth + 1)
                })?;
                out.push(')');
            }
            Token::Function(name)
                if MAIL_STYLE_FUNCTIONS
                    .iter()
                    .any(|allowed| name.eq_ignore_ascii_case(allowed)) =>
            {
                out.push_str(name.as_ref());
                out.push('(');
                input.parse_nested_block(|nested| {
                    sanitize_value(nested, false, policy, out, depth + 1)
                })?;
                out.push(')');
            }
            _ => return Err(ParseError::unexpected_token()),
        }
    }
    Ok(())
}

struct MailStyle<'a> {
    policy: &'a CssImagePolicy,
    is_root: bool,
}

impl<'i, 'a> DeclarationParser<'i> for MailStyle<'a> {
    type Declaration = String;
    type Error = ();

    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _: &ParserState,
    ) -> std::result::Result<String, ParseError<()>> {
        let property = name.to_ascii_lowercase();
        if !MAIL_STYLE_PROPERTIES.contains(&property.as_str()) {
            return Err(ParseError::unexpected_token());
        }
        if self.is_root
            && matches!(
                property.as_str(),
                "position" | "top" | "right" | "bottom" | "left" | "z-index" | "transform"
            )
        {
            return Err(ParseError::unexpected_token());
        }
        let allow_urls = matches!(property.as_str(), "background" | "background-image");
        let value = input.parse_until_before(Delimiter::Bang, |input| {
            let mut sanitized = String::new();
            sanitize_value(input, allow_urls, self.policy, &mut sanitized, 0)?;
            let trimmed = sanitized.trim();
            if trimmed.is_empty()
                || (property == "position"
                    && !["static", "relative", "absolute"]
                        .iter()
                        .any(|keyword| trimmed.eq_ignore_ascii_case(keyword)))
            {
                return Err(ParseError::unexpected_token());
            }
            Ok(trimmed.to_owned())
        })?;
        // Let the reader replace authored colors in dark mode.
        if !input.is_exhausted() {
            parse_important(input)?;
        }
        Ok(format!("{property}:{value}"))
    }
}

impl<'i, 'a> AtRuleParser<'i> for MailStyle<'a> {
    type Prelude = ();
    type AtRule = String;
    type Error = ();
}

impl<'i, 'a> QualifiedRuleParser<'i> for MailStyle<'a> {
    type Prelude = ();
    type QualifiedRule = String;
    type Error = ();
}

impl<'i, 'a> RuleBodyItemParser<'i, String, ()> for MailStyle<'a> {
    fn parse_declarations(&self) -> bool {
        true
    }

    fn parse_qualified(&self) -> bool {
        false
    }
}

pub(super) fn sanitize_style(value: &str, policy: &CssImagePolicy) -> Option<String> {
    let css = declarations(&mut Parser::new(value), policy, false);
    (!css.is_empty()).then_some(css)
}

fn declarations(input: &mut Parser<'_>, policy: &CssImagePolicy, is_root: bool) -> String {
    RuleBodyParser::new(input, &mut MailStyle { policy, is_root })
        .filter_map(std::result::Result::ok)
        .collect::<Vec<_>>()
        .join(";")
}

const BODY_SELECTOR: &str = ":where([data-mail-body])";

fn scoped_selector(input: &mut Parser<'_>) -> Result<String, ParseError<()>> {
    let start = input.position();
    let root_element = match input.next()? {
        Token::Ident(name) if name.eq_ignore_ascii_case("html") => {
            // A full document and its body share the reader's inner element.
            let _ = input.try_parse(|input| {
                let _ = input.try_parse(|input| input.expect_delim('>'));
                input.expect_ident_matching("body")
            });
            true
        }
        Token::Ident(name) => name.eq_ignore_ascii_case("body"),
        Token::Colon => input
            .try_parse(|input| input.expect_ident_matching("root"))
            .is_ok(),
        Token::IDHash(_) | Token::Delim('.' | '*') => false,
        _ => return Err(ParseError::unexpected_token()),
    };
    let rest = input.position();
    while !input.is_exhausted() {
        match input.next()? {
            Token::Ident(_)
            | Token::IDHash(_)
            | Token::Colon
            | Token::Delim('.' | '*' | '>' | '+' | '~') => {}
            _ => return Err(ParseError::unexpected_token()),
        }
    }
    if root_element {
        Ok(format!(
            "{BODY_SELECTOR}{}",
            input.slice_from(rest).trim_end()
        ))
    } else {
        Ok(format!(
            "{BODY_SELECTOR} {}",
            input.slice_from(start).trim()
        ))
    }
}

fn media_query(input: &mut Parser<'_>) -> Result<String, ParseError<()>> {
    let start = input.position();
    while !input.is_exhausted() {
        match input.next()? {
            Token::Ident(name)
                if ["screen", "all", "print", "only", "not", "and", "or"]
                    .iter()
                    .any(|keyword| name.eq_ignore_ascii_case(keyword)) => {}
            Token::Comma => {}
            Token::ParenthesisBlock => input.parse_nested_block(|feature| {
                let name = feature.expect_ident()?;
                if !["width", "min-width", "max-width"]
                    .iter()
                    .any(|width| name.eq_ignore_ascii_case(width))
                {
                    return Err(ParseError::unexpected_token());
                }
                feature.expect_colon()?;
                match feature.next()? {
                    Token::Dimension { unit, .. }
                        if ["px", "em", "rem"]
                            .iter()
                            .any(|length_unit| unit.eq_ignore_ascii_case(length_unit)) =>
                    {
                        Ok(())
                    }
                    Token::Number { value, .. } if *value == 0.0 => Ok(()),
                    _ => Err(ParseError::unexpected_token()),
                }
            })?,
            _ => return Err(ParseError::unexpected_token()),
        }
    }
    let query = input.slice_from(start).trim();
    if query.is_empty() {
        return Err(ParseError::unexpected_token());
    }
    Ok(query.into())
}

struct StylesheetRules<'a> {
    policy: &'a CssImagePolicy,
}

impl<'i, 'a> QualifiedRuleParser<'i> for StylesheetRules<'a> {
    type Prelude = Vec<String>;
    type QualifiedRule = String;
    type Error = ();

    fn parse_prelude(&mut self, input: &mut Parser<'i>) -> Result<Self::Prelude, ParseError<()>> {
        input.parse_comma_separated(scoped_selector)
    }

    fn parse_block(
        &mut self,
        selectors: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<String, ParseError<()>> {
        let targets_root = selectors.iter().any(|selector| selector == BODY_SELECTOR);
        let css = declarations(input, self.policy, targets_root);
        Ok(if css.is_empty() {
            String::new()
        } else {
            format!("{}{{{css}}}", selectors.join(","))
        })
    }
}

impl<'i, 'a> AtRuleParser<'i> for StylesheetRules<'a> {
    type Prelude = String;
    type AtRule = String;
    type Error = ();

    fn parse_prelude(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<Self::Prelude, ParseError<()>> {
        if !name.eq_ignore_ascii_case("media") {
            return Err(ParseError::unexpected_token());
        }
        media_query(input)
    }

    fn parse_block(
        &mut self,
        media: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<String, ParseError<()>> {
        Ok(wrap_media(&media, rules(input, self.policy)))
    }
}

fn wrap_media(media: &str, css: String) -> String {
    if css.is_empty() || media.is_empty() {
        return css;
    }
    format!("@media {media}{{{css}}}")
}

fn rules(input: &mut Parser<'_>, policy: &CssImagePolicy) -> String {
    StyleSheetParser::new(input, &mut StylesheetRules { policy })
        .filter_map(std::result::Result::ok)
        .collect()
}

struct StyleTags<'a> {
    policy: &'a CssImagePolicy,
    current: RefCell<Option<(String, String)>>,
    output: RefCell<String>,
}

impl<'a> StyleTags<'a> {
    fn new(policy: &'a CssImagePolicy) -> Self {
        Self {
            policy,
            current: RefCell::new(None),
            output: RefCell::new(String::new()),
        }
    }

    fn finish_rule_group(&self) {
        let Some((media, raw)) = self.current.borrow_mut().take() else {
            return;
        };
        self.output.borrow_mut().push_str(&wrap_media(
            &media,
            rules(&mut Parser::new(&raw), self.policy),
        ));
    }
}

impl<'a> TokenSink for StyleTags<'a> {
    type Handle = ();

    fn process_token(&self, token: HtmlToken, _: u64) -> TokenSinkResult<()> {
        match token {
            TagToken(tag) => match (tag.kind, tag.name.as_ref()) {
                (StartTag, "style") => {
                    let attr = |name: &str| {
                        tag.attrs
                            .iter()
                            .find(|attr| &*attr.name.local == name)
                            .map(|attr| attr.value.as_ref().trim())
                            .unwrap_or("")
                    };
                    let style_type = attr("type");
                    let media = attr("media");
                    if style_type.is_empty() || style_type.eq_ignore_ascii_case("text/css") {
                        let query = if media.is_empty() {
                            Ok(String::new())
                        } else {
                            media_query(&mut Parser::new(media))
                        };
                        if let Ok(query) = query {
                            self.current.replace(Some((query, String::new())));
                        }
                    }
                    return TokenSinkResult::RawData(RawKind::Rawtext);
                }
                (EndTag, "style") => self.finish_rule_group(),
                (StartTag, "script") => return TokenSinkResult::RawData(RawKind::ScriptData),
                (StartTag, "title" | "textarea") => {
                    return TokenSinkResult::RawData(RawKind::Rcdata)
                }
                (StartTag, "iframe" | "xmp" | "noembed" | "noframes" | "noscript") => {
                    return TokenSinkResult::RawData(RawKind::Rawtext);
                }
                (StartTag, "plaintext") => return TokenSinkResult::Plaintext,
                _ => {}
            },
            CharacterTokens(text) => {
                if let Some((_, raw)) = self.current.borrow_mut().as_mut() {
                    if raw.len() < MAX_STYLE_BLOCK_BYTES {
                        let remaining = MAX_STYLE_BLOCK_BYTES - raw.len();
                        if text.len() <= remaining {
                            raw.push_str(&text);
                        }
                    }
                }
            }
            HtmlToken::EOFToken => self.finish_rule_group(),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

pub(super) fn embedded_styles(html: &str, policy: &CssImagePolicy) -> String {
    if !html
        .as_bytes()
        .windows(6)
        .any(|prefix| prefix.eq_ignore_ascii_case(b"<style"))
    {
        return String::new();
    }
    let tokenizer = Tokenizer::new(StyleTags::new(policy), Default::default());
    let input = BufferQueue::default();
    input.push_back(html.into());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    // Keep CSS strings from ending the reader's HTML style element.
    tokenizer.sink.output.into_inner().replace("</", "\\3c /")
}
