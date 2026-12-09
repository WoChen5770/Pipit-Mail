use crate::config::UiLanguage;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailNotice {
    pub account_id: String,
    pub message_id: String,
    pub subject: String,
    pub sender: String,
}

pub const EVENT_NAME: &str = "pipit:event";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreEvent {
    AccountsChanged,
    ContactsChanged,
    TodosChanged,
    OpenTodo {
        todo_id: String,
    },
    MailChanged {
        account_id: String,
    },
    SyncStatus {
        account_id: String,
        phase: String,
        message: Option<String>,
        #[serde(default)]
        language: UiLanguage,
    },
    AttachmentProgress {
        attachment_id: String,
        downloaded: u64,
        total: u64,
    },
    OpenMessage {
        message_id: String,
    },
    UnreadChanged {
        count: u64,
    },
    PreferencesChanged,
    EmailAiSettingsChanged,
    EmailAiDigestChanged {
        message_id: String,
    },
    EmailAiDigestCacheCleared,
    NewMail {
        messages: Vec<MailNotice>,
    },
}
