use crate::i18n;
use serde::Serialize;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, CoreError>;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("{0}")]
    InvalidInput(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{prefix}{source}", prefix = i18n::pick("本地数据读写失败：", "Could not read or write local data: "), source = .0)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Storage(String),
    #[error("{0}")]
    Authentication(String),
    #[error("{0}")]
    ReauthorizationRequired(String),
    #[error("{0}")]
    Network(String),
    #[error("{0}")]
    Internal(String),
}

impl From<rusqlite::Error> for CoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(i18n::format!(
            "本地数据库操作失败：{error}",
            "Local database operation failed: {error}"
        ))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct IpcError {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
}

impl From<CoreError> for IpcError {
    fn from(error: CoreError) -> Self {
        let (code, retryable) = match &error {
            CoreError::InvalidInput(_) => ("invalid_input", false),
            CoreError::NotFound(_) => ("not_found", false),
            CoreError::Io(_) | CoreError::Storage(_) => ("storage", false),
            CoreError::Authentication(_) | CoreError::ReauthorizationRequired(_) => {
                ("authentication", false)
            }
            CoreError::Network(_) => ("network", true),
            CoreError::Internal(_) => ("internal", false),
        };
        Self {
            code,
            message: error.to_string(),
            retryable,
        }
    }
}
