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
        let mut preferences: Preferences = toml::from_str(&data)
            .map_err(|_| CoreError::Storage("config.toml 格式无效，请检查配置文件".into()))?;
        if !data
            .lines()
            .any(|line| line.trim_start().starts_with("ui_style"))
        {
            let legacy: LegacyPreferences = toml::from_str(&data)
                .map_err(|_| CoreError::Storage("config.toml 格式无效，请检查配置文件".into()))?;
            if legacy.theme.as_deref() == Some("dark") {
                preferences.ui_style = UiStyle::ObsidianPrecision;
            }
        }
        preferences.normalize_sync_intervals();
        Ok(preferences)
    }

    pub fn save_preferences(&self, preferences: &Preferences) -> Result<()> {
        let data = toml::to_string_pretty(preferences)
            .map_err(|_| CoreError::Internal("无法保存应用设置".into()))?;
        let temp = self
            .root
            .join(format!("config.{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)?;
        file.write_all(data.as_bytes())?;
        file.sync_all()?;
        drop(file);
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
    #[default]
    WarmEditorial,
    QuietPaper,
    FloatingIsland,
    ObsidianPrecision,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Preferences {
    pub ui_style: UiStyle,
    pub show_list_avatars: bool,
    pub sidebar_count_mode: SidebarCountMode,
    pub group_matching_messages: bool,
    pub full_sync_interval_minutes: u32,
    pub fallback_poll_interval_seconds: u32,
    pub load_remote_images: bool,
    pub close_to_tray: bool,
    pub close_to_tray_hint_shown: bool,
    pub notifications_muted: bool,
    pub gmail_client_id: String,
    pub outlook_client_id: String,
    pub sidebar_width: u32,
    pub list_width: u32,
}

impl Preferences {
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
            ui_style: UiStyle::WarmEditorial,
            show_list_avatars: true,
            sidebar_count_mode: SidebarCountMode::Unread,
            group_matching_messages: false,
            full_sync_interval_minutes: 5,
            fallback_poll_interval_seconds: 45,
            load_remote_images: false,
            close_to_tray: true,
            close_to_tray_hint_shown: false,
            notifications_muted: false,
            gmail_client_id: String::new(),
            outlook_client_id: String::new(),
            sidebar_width: 232,
            list_width: 360,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        preferences.load_remote_images = true;
        preferences.sidebar_count_mode = SidebarCountMode::All;
        preferences.group_matching_messages = true;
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
    fn other_legacy_themes_use_warm_editorial() {
        for theme in ["light", "system"] {
            let temp = tempfile::tempdir().unwrap();
            let paths = DataPaths::initialize(temp.path()).unwrap();
            fs::write(&paths.config, format!("theme = \"{theme}\"\n")).unwrap();
            let preferences = paths.preferences().unwrap();
            assert_eq!(preferences.ui_style, UiStyle::WarmEditorial);
            assert!(preferences.show_list_avatars);
        }
    }
}
