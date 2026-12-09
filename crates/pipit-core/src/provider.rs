use crate::i18n;
use crate::{CoreError, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderDialect {
    Qq,
    Gmail,
    Outlook,
    Generic,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TlsMode {
    Tls,
    Starttls,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthType {
    Password,
    Oauth2,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub tls: TlsMode,
}

impl Endpoint {
    pub(crate) fn new(host: &str, port: u16, tls: TlsMode) -> Self {
        Self {
            host: host.into(),
            port,
            tls,
        }
    }

    pub(crate) fn validate(&mut self, protocol: &str) -> Result<()> {
        self.host = self.host.trim().trim_end_matches('.').into();
        if self.port == 0
            || url::Host::parse(&self.host).is_err()
            || self.host.contains(['/', '\\', ':', '@', '%'])
        {
            return Err(CoreError::InvalidInput(i18n::format!(
                "请填写有效的 {protocol} 服务器和端口",
                "Enter a valid {protocol} server and port"
            )));
        }
        self.host = url::Host::parse(&self.host)
            .map_err(|_| {
                CoreError::InvalidInput(i18n::format!(
                    "{protocol} 服务器无效",
                    "Invalid {protocol} server"
                ))
            })?
            .to_string();
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderRole {
    Inbox,
    Sent,
    Drafts,
    Trash,
    Junk,
    Archive,
    All,
    Starred,
}

impl FolderRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Sent => "sent",
            Self::Drafts => "drafts",
            Self::Trash => "trash",
            Self::Junk => "junk",
            Self::Archive => "archive",
            Self::All => "all",
            Self::Starred => "starred",
        }
    }
}

impl ProviderDialect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Qq => "qq",
            Self::Gmail => "gmail",
            Self::Outlook => "outlook",
            Self::Generic => "generic",
        }
    }

    pub(crate) fn saves_sent_on_server(self, configured: bool) -> bool {
        match self {
            Self::Qq | Self::Gmail | Self::Outlook => true,
            Self::Generic => configured,
        }
    }

    pub(crate) fn supports_auth_type(self, auth_type: AuthType) -> bool {
        match auth_type {
            AuthType::Password => self != Self::Outlook,
            AuthType::Oauth2 => matches!(self, Self::Gmail | Self::Outlook),
        }
    }

    pub fn sends_imap_id(self, advertised: bool) -> bool {
        self == Self::Qq || (self == Self::Generic && advertised)
    }

    pub fn folder_role(
        self,
        name: &str,
        attributes: &[imap_proto::NameAttribute<'_>],
    ) -> Option<FolderRole> {
        use imap_proto::NameAttribute;
        use FolderRole::*;
        if name.eq_ignore_ascii_case("INBOX") {
            return Some(Inbox);
        }
        if let Some(role) = attributes.iter().find_map(|attribute| match attribute {
            NameAttribute::Sent => Some(Sent),
            NameAttribute::Drafts => Some(Drafts),
            NameAttribute::Trash => Some(Trash),
            NameAttribute::Junk => Some(Junk),
            NameAttribute::Archive => Some(Archive),
            NameAttribute::All => Some(All),
            NameAttribute::Flagged => Some(Starred),
            _ => None,
        }) {
            return Some(role);
        }
        let name = name.to_lowercase();
        let name = if self == Self::Gmail {
            name.strip_prefix("[gmail]/")
                .or_else(|| name.strip_prefix("[google mail]/"))
                .unwrap_or(&name)
        } else {
            &name
        };
        match name {
            "sent" | "sent mail" | "sent items" | "sent messages" | "已发送" | "已发送邮件" => {
                Some(Sent)
            }
            "drafts" | "draft" | "草稿" | "草稿箱" => Some(Drafts),
            "trash" | "deleted items" | "deleted messages" | "已删除" | "已删除邮件" => {
                Some(Trash)
            }
            "spam" | "junk" | "junk email" | "垃圾邮件" | "垃圾箱" => Some(Junk),
            "archive" | "存档" => Some(Archive),
            "all mail" | "所有邮件" if self == Self::Gmail => Some(All),
            "starred" if self == Self::Gmail => Some(Starred),
            _ => None,
        }
    }
}

impl AuthType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Oauth2 => "oauth2",
        }
    }
}

impl TlsMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::Starttls => "starttls",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_use_takes_precedence_over_localized_names() {
        assert_eq!(
            ProviderDialect::Qq.folder_role("草稿箱", &[]),
            Some(FolderRole::Drafts)
        );
        assert_eq!(
            ProviderDialect::Qq.folder_role("Sent Messages", &[]),
            Some(FolderRole::Sent)
        );
        assert_eq!(
            ProviderDialect::Generic.folder_role("Archive", &[imap_proto::NameAttribute::Trash]),
            Some(FolderRole::Trash)
        );
        assert_eq!(
            ProviderDialect::Gmail.folder_role("[Google Mail]/All Mail", &[]),
            Some(FolderRole::All)
        );
        assert!(ProviderDialect::Qq.saves_sent_on_server(false));
        assert!(ProviderDialect::Qq.sends_imap_id(false));
        assert!(!ProviderDialect::Generic.saves_sent_on_server(false));
        assert!(ProviderDialect::Outlook.saves_sent_on_server(false));
    }
}
