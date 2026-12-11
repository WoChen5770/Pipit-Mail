use super::privacy::PrivacyRule;
use crate::i18n;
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

pub(super) const AZURE_DEFAULT_ENDPOINT: &str =
    "https://api.cognitive.microsofttranslator.com/translate";
pub(super) const DEEPL_FREE_ENDPOINT: &str = "https://api-free.deepl.com/v2/translate";
pub(super) const DEEPL_PRO_ENDPOINT: &str = "https://api.deepl.com/v2/translate";

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TranslationService {
    #[default]
    AiModel,
    Microsoft,
    Yandex,
    Azure,
    #[serde(rename = "deepl")]
    DeepL,
}

impl TranslationService {
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::AiModel => "ai_model",
            Self::Microsoft => "microsoft",
            Self::Yandex => "yandex",
            Self::Azure => "azure",
            Self::DeepL => "deepl",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::AiModel => "模型",
            Self::Microsoft => "微软翻译",
            Self::Yandex => "Yandex",
            Self::Azure => "Azure Translator",
            Self::DeepL => "DeepL",
        }
    }

    pub(super) fn display_label(self) -> &'static str {
        match self {
            Self::AiModel => i18n::pick("模型", "Model"),
            Self::Microsoft => i18n::pick("微软翻译", "Microsoft Translator"),
            _ => self.label(),
        }
    }

    pub(super) fn builtin_endpoint(self) -> Option<&'static str> {
        match self {
            Self::Microsoft => Some("https://edge.microsoft.com/translate/translatetext"),
            Self::Yandex => Some("https://translate.yandex.net/api/v1/tr.json/translate"),
            Self::AiModel | Self::Azure | Self::DeepL => None,
        }
    }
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
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::SimplifiedChinese => "zh_cn",
            Self::TraditionalChinese => "zh_tw",
            Self::English => "en",
            Self::Japanese => "ja",
            Self::Korean => "ko",
            Self::French => "fr",
            Self::German => "de",
            Self::Spanish => "es",
        }
    }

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
    pub privacy_mode: bool,
    pub custom_rules: Vec<PrivacyRule>,
    pub allowlist: Vec<String>,
    pub providers: Vec<ProviderConfig>,
    pub translation_service: TranslationService,
    pub azure_translation: TranslationProviderConfig,
    pub deepl_translation: TranslationProviderConfig,
    pub translation_enabled: bool,
    pub summarization_enabled: bool,
    pub target_language: TargetLanguage,
    pub translation_version: String,
    pub summarization_version: String,
    pub cleanup_pending: usize,
    pub request_mode: RequestMode,
    pub max_concurrency: usize,
    pub auto_digest_enabled: bool,
    pub auto_digest_scope: AutoDigestScope,
    pub auto_digest_since: Option<i64>,
    pub auto_digest_error: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestMode {
    #[default]
    Concurrent,
    Queue,
}

pub(super) fn default_concurrency() -> usize {
    3
}

pub(super) fn default_privacy_mode() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct SchedulingSelection {
    pub request_mode: RequestMode,
    pub max_concurrency: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AutoDigestScope {
    #[default]
    NewOnly,
    RecentDays {
        days: u8,
    },
    DateRange {
        start_date: String,
        end_date: String,
    },
}

impl AutoDigestScope {
    pub(super) fn validate(&self) -> Result<()> {
        match self {
            Self::NewOnly | Self::RecentDays { days: 1 | 3 | 7 } => Ok(()),
            Self::RecentDays { .. } => Err(CoreError::InvalidInput(
                i18n::pick("请选择最近 1、3 或 7 天", "Choose the last 1, 3 or 7 days").into(),
            )),
            Self::DateRange {
                start_date,
                end_date,
            } => {
                let start = parse_calendar_date(start_date)?;
                let end = parse_calendar_date(end_date)?;
                if start > end {
                    return Err(CoreError::InvalidInput(
                        i18n::pick(
                            "开始日期不能晚于结束日期",
                            "The start date must be on or before the end date",
                        )
                        .into(),
                    ));
                }
                Ok(())
            }
        }
    }
}

pub(super) fn parse_calendar_date(value: &str) -> Result<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .ok()
        .filter(|date| date.format("%Y-%m-%d").to_string() == value && value.len() == 10)
        .ok_or_else(|| {
            CoreError::InvalidInput(i18n::pick("请输入有效日期", "Enter a valid date").into())
        })
}

#[derive(Debug, Clone, Deserialize)]
pub struct AutoDigestSelection {
    pub enabled: bool,
    pub scope: AutoDigestScope,
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TranslationProviderConfig {
    pub name: &'static str,
    pub endpoint: String,
    pub region: String,
    pub has_api_key: bool,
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

impl CredentialUpdate {
    pub(super) fn validate(&self) -> Result<()> {
        if let Self::Replace { key } = self {
            // Keep keys within both native stores' size limits; never echo invalid input.
            if key.expose().is_empty()
                || key.expose().len() > 1024
                || !key.expose().bytes().all(|byte| (33..=126).contains(&byte))
            {
                return Err(CoreError::InvalidInput(
                    i18n::pick("API Key 须为 1–1024 字节的可见英文字符，请勿包含空格或换行", "Use 1–1,024 visible ASCII characters for the API key, with no spaces or line breaks").into(),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "service", rename_all = "snake_case")]
pub enum TranslationProviderDraft {
    Azure {
        endpoint: String,
        region: String,
        credential: CredentialUpdate,
    },
    #[serde(rename = "deepl")]
    DeepL { credential: CredentialUpdate },
}

pub(super) struct TranslationConnection<'a> {
    pub service: TranslationService,
    pub endpoint: Url,
    pub region: String,
    pub credential: &'a CredentialUpdate,
}

impl TranslationProviderDraft {
    pub(super) fn connection(&self) -> Result<TranslationConnection<'_>> {
        let (service, endpoint, region, credential) = match self {
            Self::Azure {
                endpoint,
                region,
                credential,
            } => (
                TranslationService::Azure,
                azure_endpoint(endpoint)?,
                azure_region(region)?,
                credential,
            ),
            Self::DeepL { credential } => {
                let endpoint = match credential {
                    CredentialUpdate::Replace { key } if key.expose().ends_with(":fx") => {
                        DEEPL_FREE_ENDPOINT
                    }
                    _ => DEEPL_PRO_ENDPOINT,
                };
                (
                    TranslationService::DeepL,
                    Url::parse(endpoint).expect("valid DeepL endpoint"),
                    String::new(),
                    credential,
                )
            }
        };
        credential.validate()?;
        Ok(TranslationConnection {
            service,
            endpoint,
            region,
            credential,
        })
    }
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
            return Err(CoreError::InvalidInput(
                i18n::pick("一次只能选中一个模型", "Select only one model at a time").into(),
            ));
        }
        if let Some(id) = &self.id {
            validate_id(id)?;
        }
        self.credential.validate()?;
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
            i18n::pick(
                "模型商名称不能为空，且须在 80 个字符以内",
                "Enter a provider name of up to 80 characters",
            )
            .into(),
        ));
    }
    let mut ids = HashSet::new();
    for entry in models {
        let model = entry.model.trim();
        if !valid_model_id(model) {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "模型 ID 不能为空，且须在 256 字节以内",
                    "Enter a model ID of up to 256 bytes",
                )
                .into(),
            ));
        }
        if !ids.insert(model) {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "同一模型商下的模型 ID 不能重复",
                    "Model IDs must be unique within a provider",
                )
                .into(),
            ));
        }
    }
    normalize_endpoint(endpoint)
}

pub(super) fn valid_model_id(model: &str) -> bool {
    !model.is_empty() && model.len() <= 256 && !model.chars().any(char::is_control)
}

pub fn normalize_endpoint(value: &str) -> Result<Url> {
    let mut url = parse_service_endpoint(value)?;
    let path = url.path().trim_end_matches('/');
    let path = if path.ends_with("/chat/completions") {
        path.to_owned()
    } else {
        format!("{path}/chat/completions")
    };
    url.set_path(&path);
    Ok(url)
}

pub(super) fn azure_endpoint(value: &str) -> Result<Url> {
    let mut url = parse_service_endpoint(if value.trim().is_empty() {
        AZURE_DEFAULT_ENDPOINT
    } else {
        value
    })?;
    let path = url.path().trim_end_matches('/');
    let resource_host = url.host_str().is_some_and(|host| {
        host.ends_with(".cognitiveservices.azure.com")
            || host.ends_with(".cognitiveservices.azure.cn")
    });
    let path = if path.ends_with("/translate") {
        path.to_owned()
    } else if path.is_empty() && resource_host {
        "/translator/text/v3.0/translate".into()
    } else {
        format!("{path}/translate")
    };
    url.set_path(&path);
    Ok(url)
}

pub(super) fn azure_region(value: &str) -> Result<String> {
    let value = value.trim();
    if value.len() > 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "请输入有效的 Azure 资源区域",
                "Enter a valid Azure resource region",
            )
            .into(),
        ));
    }
    Ok(value.to_ascii_lowercase())
}

fn parse_service_endpoint(value: &str) -> Result<Url> {
    let value = value.trim();
    let invalid = || {
        CoreError::InvalidInput(i18n::pick("接口地址无效，请输入 HTTPS 地址或本机环回 HTTP 地址，且不要包含账号、密码、查询参数或片段", "Enter a valid HTTPS or local loopback HTTP endpoint without credentials, query parameters or fragments").into())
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
    let url = Url::parse(value).map_err(|_| invalid())?;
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
        Err(CoreError::InvalidInput(
            i18n::pick(
                "配置或凭据 ID 无效",
                "Invalid configuration or credential ID",
            )
            .into(),
        ))
    }
}
