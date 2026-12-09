pub mod accounts;
pub mod aliases;
pub mod attachments;
pub mod avatars;
pub mod blobs;
pub mod compose;
pub mod config;
pub mod contacts;
pub mod database;
pub mod discovery;
pub mod email_ai;
pub mod error;
pub mod events;
pub mod i18n;
pub mod mailbox;
mod oauth;
pub mod protocol;
pub mod provider;
pub mod reader;
mod recipient_evidence;
pub mod rules;
pub mod search;
pub mod secrets;
pub mod setup;
pub mod signatures;
pub mod sync;
pub mod todos;

pub use error::{CoreError, Result};

pub const APP_NAME: &str = "Pipit Mail";

#[cfg(test)]
mod workflow_tests;
