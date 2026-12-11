mod codec;
mod detect;
mod protect;
mod rules;

pub(super) use codec::{placeholders, snap_boundary};
pub(super) use detect::detect;
pub(super) use protect::{
    load_message_tokens, restore, save_tokens, validate_translation, Context, TokenMap,
};

use crate::{i18n, CoreError, Result};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PrivacyCategory {
    Code,
    Password,
    ApiKey,
    PrivateKey,
    Cookie,
    Token,
    Phone,
    Email,
    IdCard,
    Passport,
    BankCard,
    Ip,
    Address,
    Account,
    Link,
    Custom,
}

impl PrivacyCategory {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Code => "CODE",
            Self::Password => "PASSWORD",
            Self::ApiKey => "API_KEY",
            Self::PrivateKey => "PRIVATE_KEY",
            Self::Cookie => "COOKIE",
            Self::Token => "TOKEN",
            Self::Phone => "PHONE",
            Self::Email => "EMAIL",
            Self::IdCard => "ID_CARD",
            Self::Passport => "PASSPORT",
            Self::BankCard => "BANK_CARD",
            Self::Ip => "IP",
            Self::Address => "ADDRESS",
            Self::Account => "ACCOUNT",
            Self::Link => "LINK",
            Self::Custom => "CUSTOM",
        }
    }

    pub(super) fn parse(value: &str) -> Option<Self> {
        [
            Self::Code,
            Self::Password,
            Self::ApiKey,
            Self::PrivateKey,
            Self::Cookie,
            Self::Token,
            Self::Phone,
            Self::Email,
            Self::IdCard,
            Self::Passport,
            Self::BankCard,
            Self::Ip,
            Self::Address,
            Self::Account,
            Self::Link,
            Self::Custom,
        ]
        .into_iter()
        .find(|category| category.as_str() == value)
    }

    pub(super) fn credential(self) -> bool {
        matches!(
            self,
            Self::Code
                | Self::Password
                | Self::ApiKey
                | Self::PrivateKey
                | Self::Cookie
                | Self::Token
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyRuleKind {
    Literal,
    Regex,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PrivacyRule {
    pub kind: PrivacyRuleKind,
    pub pattern: String,
    pub category: PrivacyCategory,
}

#[derive(Deserialize)]
pub struct PrivacySelection {
    pub privacy_mode: bool,
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Deserialize)]
pub struct PrivacyRulesSelection {
    pub custom_rules: Vec<PrivacyRule>,
    pub allowlist: Vec<String>,
}

#[derive(Clone)]
pub(super) struct Settings {
    pub enabled: bool,
    pub custom_rules: Vec<PrivacyRule>,
    pub allowlist: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            custom_rules: vec![],
            allowlist: vec![],
        }
    }
}

pub(super) fn validate_rules(rules: &[PrivacyRule], allowlist: &[String]) -> Result<()> {
    if rules.len() > 100 || allowlist.len() > 200 {
        return Err(rule_error());
    }
    for rule in rules {
        if rule.pattern.trim().is_empty() || rule.pattern.len() > 4096 || rule.category.credential()
        {
            return Err(rule_error());
        }
        if rule.kind == PrivacyRuleKind::Regex {
            let regex = RegexBuilder::new(&rule.pattern)
                .size_limit(1024 * 1024)
                .build()
                .map_err(|_| rule_error())?;
            if regex.is_match("") {
                return Err(rule_error());
            }
        }
    }
    if allowlist
        .iter()
        .any(|value| value.trim().is_empty() || value.len() > 4096)
    {
        return Err(rule_error());
    }
    Ok(())
}

fn rule_error() -> CoreError {
    CoreError::InvalidInput(i18n::pick(
        "隐私规则无效：请填写非空内容、有效且不过大的正则表达式，并选择非凭据类别（最多 100 条规则、200 项白名单）",
        "Invalid privacy rules: use nonempty terms, valid bounded regular expressions and a non-credential category (up to 100 rules and 200 allowlist entries)",
    ).into())
}

#[cfg(test)]
mod tests;
