use crate::i18n;
use crate::{CoreError, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub(crate) const DEFAULT_GMAIL_CLIENT_ID: &str =
    "612026589484-1t63veldpvhsbbqb2tpgdintmdcvlvo5.apps.googleusercontent.com";
const DEFAULT_OUTLOOK_CLIENT_ID: &str = "b775cdeb-2dd3-4265-8440-2aa4816fda97";

#[derive(Debug, Clone, Serialize)]
pub struct DataPaths {
    pub root: PathBuf,
    pub config: PathBuf,
    pub database: PathBuf,
    pub search_index: PathBuf,
    pub eml: PathBuf,
    pub attachments: PathBuf,
    pub avatars: PathBuf,
}

impl DataPaths {
    pub fn initialize(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let paths = Self {
            config: root.join("config.toml"),
            database: root.join("mail.db"),
            search_index: root.join("search_index"),
            eml: root.join("blobs/eml"),
            attachments: root.join("blobs/attachments"),
            avatars: root.join("blobs/avatars"),
            root,
        };
        for path in [
            &paths.root,
            &paths.search_index,
            &paths.eml,
            &paths.attachments,
            &paths.avatars,
        ] {
            fs::create_dir_all(path)?;
        }
        if !paths.config.exists() {
            paths.save_preferences(&Preferences::default())?;
        }
        Ok(paths)
    }

    pub fn preferences(&self) -> Result<Preferences> {
        let data = fs::read_to_string(&self.config)?;
        let mut preferences: Preferences = toml::from_str(&data).map_err(|_| {
            CoreError::Storage(
                i18n::pick(
                    "config.toml 格式无效，请检查配置文件",
                    "Invalid config.toml. Check the configuration file.",
                )
                .into(),
            )
        })?;
        let raw_table: toml::Value = toml::from_str(&data).map_err(|_| {
            CoreError::Storage(
                i18n::pick(
                    "config.toml 格式无效，请检查配置文件",
                    "Invalid config.toml. Check the configuration file.",
                )
                .into(),
            )
        })?;
        if !raw_table
            .as_table()
            .is_some_and(|table| table.contains_key("ui_style"))
        {
            let legacy: LegacyPreferences = toml::from_str(&data).map_err(|_| {
                CoreError::Storage(
                    i18n::pick(
                        "config.toml 格式无效，请检查配置文件",
                        "Invalid config.toml. Check the configuration file.",
                    )
                    .into(),
                )
            })?;
            if legacy.theme.as_deref() == Some("dark") {
                preferences.ui_style = UiStyle::ObsidianPrecision;
            }
        }
        preferences.normalize_sync_intervals();
        Ok(preferences)
    }

    pub fn save_preferences(&self, preferences: &Preferences) -> Result<()> {
        preferences.validate_draft_interval()?;
        let mut normalized = preferences.clone();
        normalized.normalize_sync_intervals();
        let data = toml::to_string_pretty(&normalized).map_err(|_| {
            CoreError::Internal(
                i18n::pick("无法保存应用设置", "Could not save app settings").into(),
            )
        })?;
        let temp = self
            .root
            .join(format!("config.{}.tmp", uuid::Uuid::new_v4()));
        let write_result = (|| -> Result<()> {
            let mut options = fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temp)?;
            file.write_all(data.as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        if let Err(error) = fs::rename(&temp, &self.config) {
            let _ = fs::remove_file(temp);
            return Err(error.into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiStyle {
    WarmEditorial,
    #[default]
    QuietPaper,
    FloatingIsland,
    ObsidianPrecision,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum UiLanguage {
    #[default]
    ZhCn,
    En,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct LegacyPreferences {
    theme: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SidebarCountMode {
    #[default]
    Unread,
    All,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReaderContent {
    #[default]
    Body,
    Summary,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum UnifiedView {
    Inbox,
    Starred,
    Sent,
    Drafts,
    Contacts,
    AiSummary,
    Todos,
    Attachments,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Preferences {
    pub ui_style: UiStyle,
    pub ui_language: UiLanguage,
    pub show_list_avatars: bool,
    pub hidden_unified_views: Vec<UnifiedView>,
    pub sidebar_count_mode: SidebarCountMode,
    pub group_matching_messages: bool,
    pub reader_default_content: ReaderContent,
    pub full_sync_interval_minutes: u32,
    pub fallback_poll_interval_seconds: u32,
    pub draft_autosave_enabled: bool,
    #[serde(default, deserialize_with = "deserialize_draft_interval")]
    pub draft_autosave_interval_seconds: Option<u32>,
    #[serde(
        default = "default_undo_send_seconds",
        deserialize_with = "deserialize_undo_send_seconds"
    )]
    pub undo_send_seconds: u32,
    #[serde(default = "default_true")]
    pub pre_send_checks_enabled: bool,
    pub load_remote_images: bool,
    pub close_to_tray: bool,
    pub close_to_tray_hint_shown: bool,
    pub notifications_muted: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default = "default_true")]
    pub auto_download_updates: bool,
    #[serde(default)]
    pub auto_restart_updates: bool,
    pub gmail_client_id: String,
    pub outlook_client_id: String,
    pub sidebar_width: u32,
    pub list_width: u32,
}

impl Preferences {
    pub fn validate_draft_interval(&self) -> Result<()> {
        if self
            .draft_autosave_interval_seconds
            .is_some_and(|seconds| !matches!(seconds, 30 | 60 | 120 | 300))
        {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请选择有效的草稿定时间隔",
                    "Choose a valid draft autosave interval",
                )
                .into(),
            ));
        }
        if !matches!(self.undo_send_seconds, 0 | 5 | 10 | 15) {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请选择有效的撤销发送等待时间",
                    "Choose a valid undo send delay",
                )
                .into(),
            ));
        }
        Ok(())
    }

    pub fn gmail_oauth_client_id(&self) -> &str {
        Self::oauth_client_id_or_default(&self.gmail_client_id, DEFAULT_GMAIL_CLIENT_ID)
    }

    pub fn outlook_oauth_client_id(&self) -> &str {
        Self::oauth_client_id_or_default(&self.outlook_client_id, DEFAULT_OUTLOOK_CLIENT_ID)
    }

    fn oauth_client_id_or_default<'a>(configured: &'a str, default: &'static str) -> &'a str {
        let configured = configured.trim();
        if configured.is_empty() {
            default
        } else {
            configured
        }
    }

    pub fn normalize_sync_intervals(&mut self) {
        self.full_sync_interval_minutes = self.full_sync_interval_minutes.clamp(1, 60);
        self.fallback_poll_interval_seconds = self.fallback_poll_interval_seconds.clamp(15, 300);
    }
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            ui_style: UiStyle::QuietPaper,
            ui_language: UiLanguage::ZhCn,
            show_list_avatars: true,
            hidden_unified_views: Vec::new(),
            sidebar_count_mode: SidebarCountMode::Unread,
            group_matching_messages: false,
            reader_default_content: ReaderContent::Body,
            full_sync_interval_minutes: 5,
            fallback_poll_interval_seconds: 45,
            draft_autosave_enabled: false,
            draft_autosave_interval_seconds: None,
            undo_send_seconds: default_undo_send_seconds(),
            pre_send_checks_enabled: true,
            load_remote_images: false,
            close_to_tray: true,
            close_to_tray_hint_shown: false,
            notifications_muted: false,
            auto_check_updates: true,
            auto_download_updates: true,
            auto_restart_updates: false,
            gmail_client_id: String::new(),
            outlook_client_id: String::new(),
            sidebar_width: 232,
            list_width: 360,
        }
    }
}

fn default_undo_send_seconds() -> u32 {
    5
}

fn default_true() -> bool {
    true
}

fn deserialize_undo_send_seconds<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<u32, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_u64()
        .and_then(|seconds| u32::try_from(seconds).ok())
        .filter(|seconds| matches!(seconds, 0 | 5 | 10 | 15))
        .unwrap_or_else(default_undo_send_seconds))
}

fn deserialize_draft_interval<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<u32>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_u64()
        .and_then(|seconds| u32::try_from(seconds).ok())
        .filter(|seconds| matches!(seconds, 30 | 60 | 120 | 300)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_language_defaults_for_new_and_legacy_profiles() {
        let temp = tempfile::tempdir().unwrap();
        let paths = DataPaths::initialize(temp.path()).unwrap();
        assert_eq!(paths.preferences().unwrap().ui_language, UiLanguage::ZhCn);
        fs::write(&paths.config, "ui_style = \"quiet_paper\"\n").unwrap();
        assert_eq!(paths.preferences().unwrap().ui_language, UiLanguage::ZhCn);
    }

    #[test]
    fn interface_language_is_restored_on_restart() {
        let temp = tempfile::tempdir().unwrap();
        let paths = DataPaths::initialize(temp.path()).unwrap();
        let mut preferences = paths.preferences().unwrap();
        preferences.ui_language = UiLanguage::En;
        paths.save_preferences(&preferences).unwrap();
        assert!(fs::read_to_string(&paths.config)
            .unwrap()
            .contains("ui_language = \"en\""));
        let restarted = DataPaths::initialize(temp.path()).unwrap();
        assert_eq!(restarted.preferences().unwrap().ui_language, UiLanguage::En);
    }

    #[test]
    fn automatic_update_checks_default_on_for_new_and_legacy_profiles() {
        let temp = tempfile::tempdir().unwrap();
        let paths = DataPaths::initialize(temp.path()).unwrap();
        let defaults = paths.preferences().unwrap();
        assert!(defaults.auto_check_updates);
        assert!(defaults.auto_download_updates);
        assert!(!defaults.auto_restart_updates);

        fs::write(&paths.config, "ui_style = \"quiet_paper\"\n").unwrap();
        let legacy = paths.preferences().unwrap();
        assert!(legacy.auto_check_updates);
        assert!(legacy.auto_download_updates);
        assert!(!legacy.auto_restart_updates);

        let disabled: Preferences = toml::from_str("auto_check_updates = false\n").unwrap();
        assert!(!disabled.auto_check_updates);

        let configured: Preferences = toml::from_str(
            "auto_check_updates = false\nauto_download_updates = false\nauto_restart_updates = true\n",
        )
        .unwrap();
        assert!(!configured.auto_check_updates);
        assert!(!configured.auto_download_updates);
        assert!(configured.auto_restart_updates);
    }

    #[test]
    fn draft_autosave_requires_explicit_preferences() {
        let preferences: Preferences = toml::from_str("").unwrap();
        assert!(!preferences.draft_autosave_enabled);
        assert_eq!(preferences.draft_autosave_interval_seconds, None);
        for interval in ["0", "-1", "1.5", "29", "\"30\""] {
            let preferences: Preferences = toml::from_str(&format!(
                "draft_autosave_enabled = true\ndraft_autosave_interval_seconds = {interval}"
            ))
            .unwrap();
            assert!(preferences.draft_autosave_enabled);
            assert_eq!(preferences.draft_autosave_interval_seconds, None);
        }
    }

    #[test]
    fn draft_autosave_settings_persist_and_reject_unsupported_intervals() {
        let temp = tempfile::tempdir().unwrap();
        let paths = DataPaths::initialize(temp.path()).unwrap();
        let mut preferences = paths.preferences().unwrap();
        for seconds in [30, 60, 120, 300] {
            preferences.draft_autosave_enabled = true;
            preferences.draft_autosave_interval_seconds = Some(seconds);
            paths.save_preferences(&preferences).unwrap();
            assert_eq!(paths.preferences().unwrap(), preferences);
        }
        preferences.draft_autosave_enabled = false;
        paths.save_preferences(&preferences).unwrap();
        assert_eq!(
            paths.preferences().unwrap().draft_autosave_interval_seconds,
            Some(300)
        );
        preferences.draft_autosave_interval_seconds = Some(0);
        assert!(paths.save_preferences(&preferences).is_err());
        assert_eq!(
            paths.preferences().unwrap().draft_autosave_interval_seconds,
            Some(300)
        );
    }

    #[test]
    fn oauth_uses_builtin_ids_when_config_is_blank() {
        for config in [
            "",
            "gmail_client_id = \"\"\noutlook_client_id = \"\"",
            "gmail_client_id = \"   \"\noutlook_client_id = \"   \"",
        ] {
            let preferences: Preferences = toml::from_str(config).unwrap();
            assert_eq!(preferences.gmail_oauth_client_id(), DEFAULT_GMAIL_CLIENT_ID);
            assert_eq!(
                preferences.outlook_oauth_client_id(),
                DEFAULT_OUTLOOK_CLIENT_ID
            );
        }
    }

    #[test]
    fn configured_oauth_client_ids_take_precedence() {
        let preferences = Preferences {
            gmail_client_id: " custom-client.apps.googleusercontent.com ".into(),
            outlook_client_id: " 6ffdc6aa-4c8c-4444-8b73-fca4effb348b ".into(),
            ..Preferences::default()
        };
        assert_eq!(
            preferences.gmail_oauth_client_id(),
            "custom-client.apps.googleusercontent.com"
        );
        assert_eq!(
            preferences.outlook_oauth_client_id(),
            "6ffdc6aa-4c8c-4444-8b73-fca4effb348b"
        );
    }

    #[test]
    fn layout_and_preferences_survive_restart() {
        let temp = tempfile::tempdir().unwrap();
        let paths = DataPaths::initialize(temp.path()).unwrap();
        assert!(paths.eml.is_dir());
        assert!(paths.attachments.is_dir());
        assert!(paths.avatars.is_dir());
        let mut preferences = paths.preferences().unwrap();
        preferences.ui_style = UiStyle::QuietPaper;
        preferences.show_list_avatars = false;
        preferences.hidden_unified_views = vec![UnifiedView::Attachments, UnifiedView::AiSummary];
        preferences.load_remote_images = true;
        preferences.sidebar_count_mode = SidebarCountMode::All;
        preferences.group_matching_messages = true;
        preferences.reader_default_content = ReaderContent::Summary;
        preferences.full_sync_interval_minutes = 10;
        preferences.fallback_poll_interval_seconds = 60;
        paths.save_preferences(&preferences).unwrap();
        assert_eq!(
            DataPaths::initialize(temp.path())
                .unwrap()
                .preferences()
                .unwrap(),
            preferences
        );
    }

    #[test]
    fn legacy_dark_theme_migrates_to_obsidian() {
        let temp = tempfile::tempdir().unwrap();
        let paths = DataPaths::initialize(temp.path()).unwrap();
        fs::write(&paths.config, "theme = \"dark\"\n").unwrap();
        assert_eq!(
            paths.preferences().unwrap().ui_style,
            UiStyle::ObsidianPrecision
        );
    }

    #[test]
    fn other_legacy_themes_use_quiet_paper() {
        for theme in ["light", "system"] {
            let temp = tempfile::tempdir().unwrap();
            let paths = DataPaths::initialize(temp.path()).unwrap();
            fs::write(&paths.config, format!("theme = \"{theme}\"\n")).unwrap();
            let preferences = paths.preferences().unwrap();
            assert_eq!(preferences.ui_style, UiStyle::QuietPaper);
            assert!(preferences.show_list_avatars);
            assert!(preferences.hidden_unified_views.is_empty());
            assert_eq!(preferences.reader_default_content, ReaderContent::Body);
        }
    }

    #[test]
    fn undo_send_and_pre_send_preferences_default_persist_and_validate() {
        let temp = tempfile::tempdir().unwrap();
        let paths = DataPaths::initialize(temp.path()).unwrap();
        let mut preferences = paths.preferences().unwrap();
        assert_eq!(preferences.undo_send_seconds, 5);
        assert!(preferences.pre_send_checks_enabled);

        for seconds in [0, 5, 10, 15] {
            preferences.undo_send_seconds = seconds;
            preferences.pre_send_checks_enabled = seconds != 0;
            paths.save_preferences(&preferences).unwrap();
            assert_eq!(paths.preferences().unwrap(), preferences);
        }

        preferences.undo_send_seconds = 30;
        assert!(paths.save_preferences(&preferences).is_err());

        let corrupted: Preferences = toml::from_str("undo_send_seconds = 99").unwrap();
        assert_eq!(corrupted.undo_send_seconds, 5);
        assert!(corrupted.pre_send_checks_enabled);
    }
}
