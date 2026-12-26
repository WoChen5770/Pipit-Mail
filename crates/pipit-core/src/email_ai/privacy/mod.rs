mod codec;
mod detect;
mod protect;
mod rules;

pub(super) use codec::{placeholders, snap_boundary};
pub(super) use detect::detect;
pub(super) use protect::{
    load_message_tokens, load_messages_tokens, restore, save_tokens, validate_translation, Context,
    TokenMap,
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
}

#[derive(Clone)]
pub(super) struct Settings {
    pub enabled: bool,
    pub custom_rules: Vec<PrivacyRule>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            custom_rules: vec![],
        }
    }
}

pub(super) fn validate_rules(rules: &[PrivacyRule]) -> Result<()> {
    if rules.len() > 100 {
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
    Ok(())
}

fn rule_error() -> CoreError {
    CoreError::InvalidInput(i18n::pick(
        "隐私规则无效：最多 100 条，请填写非空词语或有效且不匹配空串的正则表达式。",
        "Invalid privacy rules: use up to 100 nonempty terms or valid regular expressions that do not match empty strings.",
    ).into())
}

#[cfg(test)]
mod tests;
