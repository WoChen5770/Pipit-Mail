use crate::{secrets::Secret, CoreError, Result};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;
use url::{Host, Url};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EmailAiAction {
    Translate,
    Summarize,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum TargetLanguage {
    #[default]
    #[serde(rename = "zh_cn")]
    SimplifiedChinese,
    #[serde(rename = "zh_tw")]
    TraditionalChinese,
    #[serde(rename = "en")]
    English,
    #[serde(rename = "ja")]
    Japanese,
    #[serde(rename = "ko")]
    Korean,
    #[serde(rename = "fr")]
    French,
    #[serde(rename = "de")]
    German,
    #[serde(rename = "es")]
    Spanish,
}

impl TargetLanguage {
    pub fn label(self) -> &'static str {
        match self {
            Self::SimplifiedChinese => "简体中文",
            Self::TraditionalChinese => "繁体中文",
            Self::English => "英语",
            Self::Japanese => "日语",
            Self::Korean => "韩语",
            Self::French => "法语",
            Self::German => "德语",
            Self::Spanish => "西班牙语",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderModel {
    pub model: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub endpoint: String,
    pub models: Vec<ProviderModel>,
    pub has_api_key: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmailAiSettings {
    pub providers: Vec<ProviderConfig>,
    pub translation_enabled: bool,
    pub summarization_enabled: bool,
    pub target_language: TargetLanguage,
    pub translation_version: String,
    pub summarization_version: String,
    pub cleanup_pending: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FeatureSelection {
    pub translation_enabled: bool,
    pub summarization_enabled: bool,
    pub target_language: TargetLanguage,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum CredentialUpdate {
    Keep,
    Replace {
        #[serde(deserialize_with = "deserialize_secret")]
        key: Secret,
    },
    Remove,
}

fn deserialize_secret<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Secret, D::Error> {
    String::deserialize(deserializer).map(Secret::new)
}

#[derive(Debug, Deserialize)]
pub struct ProviderDraft {
    pub id: Option<String>,
    pub name: String,
    pub endpoint: String,
    pub models: Vec<ProviderModel>,
    pub credential: CredentialUpdate,
}

impl ProviderDraft {
    pub(super) fn validate(&self) -> Result<Url> {
        if self
            .models
            .iter()
            .filter(|entry| entry.enabled)
            .nth(1)
            .is_some()
        {
            return Err(CoreError::InvalidInput("一次只能选中一个模型".into()));
        }
        if let Some(id) = &self.id {
            validate_id(id)?;
        }
        if let CredentialUpdate::Replace { key } = &self.credential {
            // Keep keys within both native stores' size limits; never echo invalid input.
            if key.expose().is_empty()
                || key.expose().len() > 1024
                || !key.expose().bytes().all(|byte| (33..=126).contains(&byte))
            {
                return Err(CoreError::InvalidInput(
                    "API Key 须为 1–1024 字节的可见英文字符，请勿包含空格或换行".into(),
                ));
            }
        }
        validate_provider(&self.name, &self.endpoint, &self.models)
    }
}

pub(super) fn validate_provider(
    name: &str,
    endpoint: &str,
    models: &[ProviderModel],
) -> Result<Url> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput(
            "模型商名称不能为空，且须在 80 个字符以内".into(),
        ));
    }
    let mut ids = HashSet::new();
    for entry in models {
        let model = entry.model.trim();
        if model.is_empty() || model.len() > 256 || model.chars().any(char::is_control) {
            return Err(CoreError::InvalidInput(
                "模型 ID 不能为空，且须在 256 字节以内".into(),
            ));
        }
        if !ids.insert(model) {
            return Err(CoreError::InvalidInput(
                "同一模型商下的模型 ID 不能重复".into(),
            ));
        }
    }
    normalize_endpoint(endpoint)
}

pub fn normalize_endpoint(value: &str) -> Result<Url> {
    let value = value.trim();
    let invalid = || {
        CoreError::InvalidInput("接口地址无效，请输入 HTTPS 地址或本机环回 HTTP 地址，且不要包含账号、密码、查询参数或片段".into())
    };
    let authority = value
        .split_once("://")
        .map(|(_, tail)| tail.split('/').next().unwrap_or_default());
    if value.len() > 2048
        || value.contains('\\')
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
        || authority.is_none_or(|authority| authority.is_empty() || authority.contains('@'))
    {
        return Err(invalid());
    }
    let mut url = Url::parse(value).map_err(|_| invalid())?;
    if url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.scheme(), "https" | "http")
        || (url.scheme() == "http" && !is_loopback(&url))
    {
        return Err(invalid());
    }
    let path = url.path().trim_end_matches('/');
    let path = if path.ends_with("/chat/completions") {
        path.to_owned()
    } else {
        format!("{path}/chat/completions")
    };
    url.set_path(&path);
    Ok(url)
}

pub(super) fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    }
}

pub(super) fn validate_id(value: &str) -> Result<()> {
    if uuid::Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value) {
        Ok(())
    } else {
        Err(CoreError::InvalidInput("配置或凭据 ID 无效".into()))
    }
}
