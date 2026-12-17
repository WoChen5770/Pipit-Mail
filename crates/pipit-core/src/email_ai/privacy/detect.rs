// Built-in and custom detectors return byte ranges in the complete visible text.
use super::{
    codec,
    rules::{regex, API_KEYS},
    PrivacyCategory as C, PrivacyRuleKind, Settings,
};
use chrono::Datelike;
use regex::{Regex, RegexBuilder};
use std::{
    collections::HashMap,
    ops::Range,
    sync::{LazyLock, Mutex},
};

static CUSTOM_REGEX_CACHE: LazyLock<Mutex<HashMap<String, Option<Regex>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cached_custom_regex(pattern: &str) -> Option<Regex> {
    let mut cache = CUSTOM_REGEX_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entry) = cache.get(pattern) {
        return entry.clone();
    }
    let compiled = RegexBuilder::new(pattern)
        .size_limit(1024 * 1024)
        .build()
        .ok();
    if cache.len() >= 128 {
        cache.clear();
    }
    cache.insert(pattern.to_owned(), compiled.clone());
    compiled
}

pub(in crate::email_ai) struct Match {
    pub range: Range<usize>,
    pub category: C,
    pub credential: bool,
    pub priority: u8,
}

static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?s)-----BEGIN (?:[A-Z0-9]+ )?PRIVATE KEY-----.*?(?:-----END (?:[A-Z0-9]+ )?PRIVATE KEY-----|\z)|-----BEGIN PGP PRIVATE KEY BLOCK-----.*?(?:-----END PGP PRIVATE KEY BLOCK-----|\z)",
    )
});
static PASSWORD: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(?:密码|密碼|口令|\b(?:password|passwd|pwd)\b)[ \t]*(?:(?:[:：=]|[为為是]|\bis\b)[ \t]*|[\r\n]+[ \t]*|[ \t]+)(?P<value>[^\r\n]+)",
    )
});
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(?:验证码|驗證碼|校验码|校驗碼|动态码|動態碼|\b(?:verification|login|security|one[ -]?time|authentication)\s+code\b|\b(?:otp|pin)\b)[ \t]*(?:(?:[:：=]|[为為是]|\bis\b)[ \t]*|[\r\n]+[ \t]*|[ \t]+)(?P<value>[^\r\n]+)",
    )
});
static REVERSE_CODE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(?P<value>[0-9]{4,8})[ \t]*(?:是|为|為|is)[ \t]*(?:您[的]?|你[的]?|your)?[ \t]*(?:登录|登錄|login[ \t]+)?(?:验证码|驗證碼|verification[ \t]+code|one[ -]?time[ \t]+code|otp)",
    )
});
static KEYWORD_KEY: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(?:\b(?:api[_ -]?key|access[_ -]?key|secret[_ -]?key|client[_ -]?secret)\b|密钥|密鑰)[ \t]*(?:[:：=]|[为為是])[ \t\r\n]*(?P<value>[^\r\n]+)",
    )
});
static AUTHORIZATION: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(?:\bAuthorization[ \t]*:[ \t\r\n]*(?:Bearer[ \t\r\n]+)?|\bBearer[ \t\r\n]+)(?P<value>[^\r\n]+)",
    )
});
static COOKIE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(?:Cookie|Set-Cookie)[ \t]*:[ \t\r\n]*(?P<value>[^\r\n]+)"));
static JWT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}"));
static PHONE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?:\+?86[ \t-]*)?1[3-9][0-9](?:[ \t\r\n-]*[0-9]){8}|\+86[ \t-]*0?[1-9][0-9]{1,2}[ \t-]?[0-9]{7,8}|(?:86[ \t-]*)?0[1-9][0-9]{1,2}[ \t-]?[0-9]{7,8}",
    )
});
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)[a-z0-9.!#$%&'*+/=?^_`{|}~-]+@[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+",
    )
});
static ID: LazyLock<Regex> = LazyLock::new(|| regex(r"[1-9][0-9]{16}[0-9Xx]"));
static PASSPORT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)(?:[EGDSP][0-9]{8}|E[A-Z][0-9]{7})"));
static PASSPORT_CONTEXT: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(?:护照|護照|\bpassport(?:\s+(?:number|no\.?))?)[ \t]*(?:[:：=]|[为為是])?[ \t]*(?P<value>[A-Z0-9]{6,12})",
    )
});
static BANK: LazyLock<Regex> = LazyLock::new(|| regex(r"[0-9](?:[ -]?[0-9]){12,18}"));
static IPV4: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:[0-9]{1,3}\.){3}[0-9]{1,3}"));
static IPV6: LazyLock<Regex> = LazyLock::new(|| regex(r"[0-9A-Fa-f:]{2,}(?:%[A-Za-z0-9_.-]+)?"));
static ACCOUNT: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(?:银行账号|銀行帳號|账号|帳號|账户|賬戶|\b(?:account(?:\s+number)?|acct|iban)\b)(?:[ \t]*(?:[:：=]|[为為是])[ \t\r\n]*|[ \t]+)(?P<value>[A-Za-z0-9][A-Za-z0-9 -]{3,63})",
    )
});
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?im)(?:邮寄地址|收货地址|送货地址|联系地址|地址|postal\s+address|shipping\s+address|mailing\s+address|\baddress)[ \t]*[:：][ \t]*(?P<value>[^\r\n]{5,200})",
    )
});
static CN_ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"[\p{Han}]{2,12}(?:省|自治区|市)[^\r\n，,。;；]{3,100}(?:街|路|巷|号|室)")
});
static LINK: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"(?i)(?:https?://|ftp://|www\.)[^\s<>"'⟦⟧]+"#));

pub(in crate::email_ai) fn detect(
    text: &str,
    settings: &Settings,
    credentials_only: bool,
) -> Vec<Match> {
    if !settings.enabled {
        return vec![];
    }
    let existing = codec::placeholders(text);
    let mut candidates = Vec::new();
    let mut add = |mut range: Range<usize>, category: C, credential: bool, priority: u8| {
        let source = &text[range.clone()];
        range.start += source.len() - source.trim_start().len();
        range.end -= source.len() - source.trim_end().len();
        if existing
            .iter()
            .any(|(token, _)| token.start <= range.start && range.start < token.end)
        {
            return;
        }
        if let Some((token, _)) = existing
            .iter()
            .find(|(token, _)| range.start < token.start && token.start < range.end)
        {
            range.end = token.start;
        }
        if range.is_empty() {
            return;
        }
        candidates.push(Match {
            range,
            category,
            credential,
            priority,
        });
    };
    for found in PRIVATE_KEY.find_iter(text) {
        add(found.range(), C::PrivateKey, true, 0);
    }
    for (rule, category, to_line_end) in [
        (&*PASSWORD, C::Password, true),
        (&*CODE, C::Code, true),
        (&*REVERSE_CODE, C::Code, false),
        (&*KEYWORD_KEY, C::ApiKey, true),
        (&*AUTHORIZATION, C::Token, true),
        (&*COOKIE, C::Cookie, true),
    ] {
        let mut search = 0;
        while search < text.len() {
            let Some(capture) = rule.captures_at(text, search) else {
                break;
            };
            let whole = capture.get(0).expect("credential match");
            let value = capture.name("value").expect("credential value capture");
            if !credential_value(value.as_str(), category) {
                search = whole.start()
                    + text[whole.start()..]
                        .chars()
                        .next()
                        .map_or(1, char::len_utf8);
                continue;
            }
            let end = if to_line_end {
                line_end(text, value.end())
            } else {
                value.end()
            };
            add(value.start()..end, category, true, 1);
            search = whole.end();
        }
    }
    for (rule, category) in [(&*API_KEYS, C::ApiKey), (&*JWT, C::Token)] {
        for found in rule.find_iter(text) {
            add(
                found.start()..line_end(text, found.end()),
                category,
                true,
                2,
            );
        }
    }
    if !credentials_only {
        for found in ID.find_iter(text) {
            if numeric_boundary(text, &found.range()) && gb11643(found.as_str()) {
                add(found.range(), C::IdCard, false, 3);
            }
        }
        for found in PHONE.find_iter(text) {
            if numeric_boundary(text, &found.range()) {
                add(found.range(), C::Phone, false, 5);
            }
        }
        for found in EMAIL.find_iter(text) {
            add(found.range(), C::Email, false, 4);
        }
        for found in PASSPORT.find_iter(text) {
            if alphanumeric_boundary(text, &found.range()) {
                add(found.range(), C::Passport, false, 4);
            }
        }
        for capture in PASSPORT_CONTEXT.captures_iter(text) {
            let value = capture.name("value").unwrap();
            if value.as_str().chars().any(|ch| ch.is_ascii_digit()) {
                add(value.range(), C::Passport, false, 4);
            }
        }
        for found in BANK.find_iter(text) {
            let digits: String = found
                .as_str()
                .chars()
                .filter(char::is_ascii_digit)
                .collect();
            if numeric_boundary(text, &found.range())
                && luhn(&digits)
                && (known_bin(&digits)
                    || nearby(
                        text,
                        found.start(),
                        &["银行卡", "卡号", "信用卡", "借记卡", "bank", "card"],
                    ))
            {
                add(found.range(), C::BankCard, false, 4);
            }
        }
        for found in IPV4.find_iter(text) {
            if alphanumeric_boundary(text, &found.range())
                && found.as_str().parse::<std::net::Ipv4Addr>().is_ok()
                && !nearby(text, found.start(), &["版本", "version", "release"])
            {
                add(found.range(), C::Ip, false, 6);
            }
        }
        for found in IPV6.find_iter(text) {
            let value = found.as_str().split('%').next().unwrap();
            if alphanumeric_boundary(text, &found.range())
                && value != "::"
                && value.contains(':')
                && value.parse::<std::net::Ipv6Addr>().is_ok()
            {
                add(found.range(), C::Ip, false, 6);
            }
        }
        for capture in ACCOUNT.captures_iter(text) {
            let value = capture.name("value").unwrap();
            let label = &text[capture.get(0).unwrap().start()..value.start()];
            if value.as_str().chars().any(|ch| ch.is_ascii_digit())
                || label.contains([':', '：', '=', '为', '是'])
            {
                add(value.range(), C::Account, false, 7);
            }
        }
        for capture in ADDRESS.captures_iter(text) {
            add(capture.name("value").unwrap().range(), C::Address, false, 7);
        }
        for found in CN_ADDRESS.find_iter(text) {
            add(found.range(), C::Address, false, 7);
        }
        for found in LINK.find_iter(text) {
            let value = found.as_str().trim_end_matches([
                '.', ',', ';', ':', '!', ')', ']', '，', '。', '；', '！', '？', '、',
            ]);
            add(
                found.start()..found.start() + value.len(),
                C::Link,
                false,
                3,
            );
        }
        for rule in &settings.custom_rules {
            match rule.kind {
                PrivacyRuleKind::Literal => {
                    for (start, value) in text.match_indices(&rule.pattern) {
                        add(start..start + value.len(), rule.category, false, 2);
                    }
                }
                PrivacyRuleKind::Regex => {
                    if let Some(regex) = cached_custom_regex(&rule.pattern) {
                        for found in regex.find_iter(text).filter(|found| !found.is_empty()) {
                            add(found.range(), rule.category, false, 2);
                        }
                    }
                }
            }
        }
    }
    // A credential inside a URL must also hide its surrounding URL, including the query.
    if candidates.iter().any(|found| found.credential) {
        let links: Vec<_> = LINK.find_iter(text).map(|found| found.range()).collect();
        for found in &mut candidates {
            if found.credential {
                for link in &links {
                    if link.start < found.range.end && found.range.start < link.end {
                        found.range.start = found.range.start.min(link.start);
                        found.range.end = found.range.end.max(link.end);
                    }
                }
            }
        }
    }
    // Preserve the highest-priority category but cover the entire overlap. A
    // shorter custom term must not expose the rest of a URL or another rule.
    candidates.sort_by_key(|found| {
        (
            found.range.start,
            found.priority,
            std::cmp::Reverse(found.range.len()),
        )
    });
    let mut accepted: Vec<Match> = Vec::new();
    for found in candidates {
        if let Some(previous) = accepted
            .last_mut()
            .filter(|m| found.range.start < m.range.end)
        {
            if (!found.credential, found.priority) < (!previous.credential, previous.priority) {
                previous.credential = found.credential;
                previous.priority = found.priority;
                previous.category = found.category;
            }
            previous.range.end = previous.range.end.max(found.range.end);
        } else {
            accepted.push(found);
        }
    }
    accepted
}

fn line_end(text: &str, from: usize) -> usize {
    text[from..]
        .find(['\r', '\n'])
        .map_or(text.len(), |length| from + length)
}

fn credential_value(value: &str, category: C) -> bool {
    let value = value.trim();
    if value.starts_with('⟦') || value.is_empty() {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if [
        "reset", "forgot", "required", "invalid", "重置", "忘记", "修改", "请", "？", "?", "点击",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
    {
        return false;
    }
    if category == C::Code {
        if [
            "will", "must", "please", "expires", "expired", "request", "sent", "code",
        ]
        .iter()
        .any(|word| lower.starts_with(word))
        {
            return false;
        }
        let length = value
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric())
            .count();
        return (4..=16).contains(&length);
    }
    true
}

fn numeric_boundary(text: &str, range: &Range<usize>) -> bool {
    !text[..range.start]
        .chars()
        .next_back()
        .is_some_and(|ch| ch.is_ascii_digit())
        && !text[range.end..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_digit())
}

fn alphanumeric_boundary(text: &str, range: &Range<usize>) -> bool {
    !text[..range.start]
        .chars()
        .next_back()
        .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && !text[range.end..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn nearby(text: &str, start: usize, keywords: &[&str]) -> bool {
    let window_start = text[..start]
        .char_indices()
        .rev()
        .nth(31)
        .map_or(0, |(index, _)| index);
    let lower = text[window_start..start].to_ascii_lowercase();
    keywords.iter().any(|keyword| lower.contains(keyword))
}

fn gb11643(value: &str) -> bool {
    if value.len() != 18 || !value[..17].bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let Ok(date) = chrono::NaiveDate::parse_from_str(&value[6..14], "%Y%m%d") else {
        return false;
    };
    if date.year() < 1800 || date > chrono::Local::now().date_naive() {
        return false;
    }
    let weights = [7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2];
    let sum: usize = value
        .bytes()
        .zip(weights)
        .map(|(byte, weight)| usize::from(byte - b'0') * weight)
        .sum();
    b"10X98765432"[sum % 11] == value.as_bytes()[17].to_ascii_uppercase()
}

fn luhn(value: &str) -> bool {
    if !(13..=19).contains(&value.len()) {
        return false;
    }
    let sum: u32 = value
        .bytes()
        .rev()
        .enumerate()
        .map(|(index, byte)| {
            let digit = u32::from(byte - b'0');
            if index % 2 == 0 {
                digit
            } else {
                let twice = digit * 2;
                if twice > 9 {
                    twice - 9
                } else {
                    twice
                }
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

fn known_bin(value: &str) -> bool {
    value.starts_with(['4'])
        || ["34", "37", "35", "51", "52", "53", "54", "55", "60", "62"]
            .iter()
            .any(|prefix| value.starts_with(prefix))
        || value
            .get(..4)
            .and_then(|prefix| prefix.parse::<u16>().ok())
            .is_some_and(|prefix| (2221..=2720).contains(&prefix))
}
