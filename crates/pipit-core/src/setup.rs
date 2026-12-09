use crate::{
    config::UiLanguage,
    i18n,
    provider::{AuthType, Endpoint, ProviderDialect, TlsMode},
    CoreError, Result,
};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SetupProfileId {
    Qq,
    Gmail,
    GoogleWorkspace,
    OutlookCom,
    Microsoft365,
    Icloud,
    Yahoo,
    Netease,
}

#[derive(Debug, Serialize)]
pub struct SetupProfile {
    pub id: SetupProfileId,
    pub name: &'static str,
    pub provider: ProviderDialect,
    pub imap: Endpoint,
    pub smtp: Endpoint,
    pub sign_in: &'static [SignInOption],
    pub localized: SetupProfileLocalizations,
    pub allow_username_override: bool,
}

#[derive(Debug, Serialize)]
pub struct SetupProfileLocalizations {
    pub zh_cn: SetupProfileText,
    pub en: SetupProfileText,
}

#[derive(Debug, Serialize)]
pub struct SetupProfileText {
    pub name: &'static str,
    pub sign_in: &'static [SignInOption],
}

#[derive(Debug, Serialize)]
pub struct SignInOption {
    pub auth_type: AuthType,
    pub label: &'static str,
    pub guidance: &'static str,
    pub help_url: &'static str,
}

#[derive(Debug, Serialize)]
pub struct SetupMatch {
    pub email: String,
    pub domain: String,
    pub profile: Option<SetupProfile>,
    pub hosted_profiles: Vec<SetupProfile>,
}

const GOOGLE_APP_PASSWORD: SignInOption = SignInOption {
    auth_type: AuthType::Password,
    label: "应用专用密码",
    guidance: "请启用 Google 两步验证并生成应用专用密码。账户和组织政策必须允许使用该密码。",
    help_url: "https://support.google.com/accounts/answer/185833?hl=zh-Hans",
};

const GMAIL: &[SignInOption] = &[
    SignInOption {
        auth_type: AuthType::Oauth2,
        label: "使用浏览器授权",
        guidance: "在浏览器中登录此 Google 账户，并授权 Pipit Mail 访问邮箱。",
        help_url: "https://developers.google.com/workspace/gmail/imap/imap-smtp?hl=zh-cn",
    },
    GOOGLE_APP_PASSWORD,
];

const GOOGLE_APP_PASSWORD_EN: SignInOption = SignInOption {
    auth_type: AuthType::Password,
    label: "App Password",
    guidance: "Enable Google 2-Step Verification and create an app password. Your account and organization must allow app passwords.",
    help_url: "https://support.google.com/accounts/answer/185833?hl=en",
};

const WORKSPACE: &[SignInOption] = &[
    SignInOption {
        auth_type: AuthType::Oauth2,
        label: "使用浏览器授权",
        guidance: "使用组织分配的 Google 账户授权。组织管理员需允许 IMAP 和此 OAuth 应用访问邮箱。",
        help_url: "https://support.google.com/a/answer/105694?hl=zh-Hans",
    },
    GOOGLE_APP_PASSWORD,
];

impl SetupProfileId {
    pub(crate) fn matching(domain: &str) -> Option<Self> {
        match domain {
            "qq.com" => Some(Self::Qq),
            "gmail.com" | "googlemail.com" => Some(Self::Gmail),
            "outlook.com" | "hotmail.com" | "live.com" | "msn.com" => Some(Self::OutlookCom),
            "icloud.com" | "me.com" | "mac.com" => Some(Self::Icloud),
            "yahoo.com" => Some(Self::Yahoo),
            "163.com" | "126.com" | "yeah.net" => Some(Self::Netease),
            _ => None,
        }
    }

    pub(crate) fn for_domain(self, domain: &str) -> Result<SetupProfile> {
        let matched = Self::matching(domain);
        if matched == Some(self)
            || (matched.is_none() && matches!(self, Self::GoogleWorkspace | Self::Microsoft365))
        {
            return Ok(self.profile(domain));
        }
        Err(CoreError::InvalidInput(
            i18n::pick(
                "此邮箱地址与所选服务商不匹配",
                "This email address does not match the selected provider",
            )
            .into(),
        ))
    }

    fn profile(self, domain: &str) -> SetupProfile {
        self.profile_for_language(domain, i18n::current_language())
    }

    fn profile_for_language(self, domain: &str, language: UiLanguage) -> SetupProfile {
        use ProviderDialect::{Generic, Gmail, Outlook, Qq};
        use TlsMode::{Starttls, Tls};
        let (name, provider, imap_host, smtp, sign_in): (_, _, String, _, &'static [_]) =
            match self {
                Self::Qq => (
                    "QQ 邮箱",
                    Qq,
                    "imap.qq.com".into(),
                    Endpoint::new("smtp.qq.com", 465, Tls),
                    &[SignInOption {
                        auth_type: AuthType::Password,
                        label: "IMAP/SMTP 授权码",
                        guidance: "在 QQ 邮箱设置中开启 IMAP/SMTP 服务，然后生成授权码。",
                        help_url: "https://service.mail.qq.com/detail/123/141",
                    }],
                ),
                Self::Gmail | Self::GoogleWorkspace => {
                    let (name, sign_in) = if self == Self::Gmail {
                        ("Gmail", GMAIL)
                    } else {
                        ("Google Workspace", WORKSPACE)
                    };
                    (
                        name,
                        Gmail,
                        "imap.gmail.com".into(),
                        Endpoint::new("smtp.gmail.com", 587, Starttls),
                        sign_in,
                    )
                }
                Self::OutlookCom => (
                    "Outlook.com（个人）",
                    Outlook,
                    "outlook.office365.com".into(),
                    Endpoint::new("smtp-mail.outlook.com", 587, Starttls),
                    &[SignInOption {
                        auth_type: AuthType::Oauth2,
                        label: "使用浏览器授权",
                        guidance: "使用个人 Microsoft 账户授权。如果 IMAP 登录失败，请在 Outlook.com 设置中启用 IMAP。",
                        help_url: "https://support.microsoft.com/zh-cn/outlook/pop-imap-and-smtp-settings-for-outlook-com",
                    }],
                ),
                Self::Microsoft365 => (
                    "Microsoft 365（工作或学校）",
                    Outlook,
                    "outlook.office365.com".into(),
                    Endpoint::new("smtp.office365.com", 587, Starttls),
                    &[SignInOption {
                        auth_type: AuthType::Oauth2,
                        label: "使用浏览器授权",
                        guidance: "使用工作或学校账户授权。请向管理员确认组织和邮箱允许使用 IMAP 和 SMTP AUTH。",
                        help_url: "https://learn.microsoft.com/zh-cn/exchange/clients-and-mobile-in-exchange-online/authenticated-client-smtp-submission",
                    }],
                ),
                Self::Icloud => (
                    "iCloud 邮件",
                    Generic,
                    "imap.mail.me.com".into(),
                    Endpoint::new("smtp.mail.me.com", 587, Starttls),
                    &[SignInOption {
                        auth_type: AuthType::Password,
                        label: "App 专用密码",
                        guidance: "请在 Apple 账户中生成 App 专用密码。若使用别名登录失败，可将登录名改为主 iCloud 邮件地址。",
                        help_url: "https://support.apple.com/zh-cn/102525",
                    }],
                ),
                Self::Yahoo => (
                    "Yahoo Mail",
                    Generic,
                    "imap.mail.yahoo.com".into(),
                    Endpoint::new("smtp.mail.yahoo.com", 465, Tls),
                    &[SignInOption {
                        auth_type: AuthType::Password,
                        label: "应用专用密码",
                        guidance: "在 Yahoo 账户安全设置中生成第三方应用密码。此方式需要账户支持生成应用密码。",
                        help_url: "https://help.yahoo.com/kb/SLN15241.html",
                    }],
                ),
                Self::Netease => (
                    "网易邮箱",
                    Generic,
                    format!("imap.{domain}"),
                    Endpoint::new(&format!("smtp.{domain}"), 465, Tls),
                    &[SignInOption {
                        auth_type: AuthType::Password,
                        label: "客户端授权码",
                        guidance: "在网易邮箱网页版的 POP/SMTP/IMAP 设置中开启 IMAP/SMTP 并生成客户端授权码。",
                        help_url: "https://help.mail.163.com/faqDetail.do?code=d7a5dc8471cd0c0e8b4b8f4f8e49998b374173cfe9171305fa1ce630d7f67ac2f4d4bd43fa3aaee0",
                    }],
                ),
            };
        let localized = SetupProfileLocalizations {
            zh_cn: SetupProfileText { name, sign_in },
            en: self.english_text(),
        };
        let text = i18n::pick_for(language, &localized.zh_cn, &localized.en);
        SetupProfile {
            id: self,
            name: text.name,
            provider,
            imap: Endpoint {
                host: imap_host,
                port: 993,
                tls: Tls,
            },
            smtp,
            sign_in: text.sign_in,
            localized,
            allow_username_override: self == Self::Icloud,
        }
    }

    fn english_text(self) -> SetupProfileText {
        let (name, sign_in): (_, &'static [_]) = match self {
            Self::Qq => ("QQ Mail", &[SignInOption {
                auth_type: AuthType::Password,
                label: "IMAP/SMTP Authorization Code",
                guidance: "In QQ Mail settings, enable IMAP/SMTP and generate an authorization code.",
                help_url: "https://service.mail.qq.com/detail/123/141",
            }]),
            Self::Gmail => ("Gmail", &[SignInOption {
                auth_type: AuthType::Oauth2,
                label: "Authorize in Browser",
                guidance: "Sign in to this Google Account in your browser and grant Pipit Mail access to your mailbox.",
                help_url: "https://developers.google.com/workspace/gmail/imap/imap-smtp?hl=en",
            }, GOOGLE_APP_PASSWORD_EN]),
            Self::GoogleWorkspace => ("Google Workspace", &[SignInOption {
                auth_type: AuthType::Oauth2,
                label: "Authorize in Browser",
                guidance: "Sign in with your Google Workspace account. Your administrator must allow IMAP and access by this OAuth app.",
                help_url: "https://support.google.com/a/answer/105694?hl=en",
            }, GOOGLE_APP_PASSWORD_EN]),
            Self::OutlookCom => ("Outlook.com (Personal)", &[SignInOption {
                auth_type: AuthType::Oauth2,
                label: "Authorize in Browser",
                guidance: "Sign in with a personal Microsoft account. If IMAP sign-in fails, enable IMAP in Outlook.com settings.",
                help_url: "https://support.microsoft.com/en-us/outlook/pop-imap-and-smtp-settings-for-outlook-com",
            }]),
            Self::Microsoft365 => ("Microsoft 365 (Work or School)", &[SignInOption {
                auth_type: AuthType::Oauth2,
                label: "Authorize in Browser",
                guidance: "Sign in with your work or school account. Ask your administrator to confirm that the organization and mailbox allow IMAP and SMTP AUTH.",
                help_url: "https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/authenticated-client-smtp-submission",
            }]),
            Self::Icloud => ("iCloud Mail", &[SignInOption {
                auth_type: AuthType::Password,
                label: "App-Specific Password",
                guidance: "Create an app-specific password in your Apple Account. If you cannot sign in with an alias, use your primary iCloud Mail address as the username.",
                help_url: "https://support.apple.com/en-us/102525",
            }]),
            Self::Yahoo => ("Yahoo Mail", &[SignInOption {
                auth_type: AuthType::Password,
                label: "App Password",
                guidance: "Generate a third-party app password in your Yahoo account security settings. Your account must support app passwords.",
                help_url: "https://help.yahoo.com/kb/SLN15241.html",
            }]),
            Self::Netease => ("NetEase Mail", &[SignInOption {
                auth_type: AuthType::Password,
                label: "Client Authorization Code",
                guidance: "In NetEase Mail on the web, open POP/SMTP/IMAP settings, enable IMAP/SMTP and generate a client authorization code.",
                help_url: "https://help.mail.163.com/faqDetail.do?code=d7a5dc8471cd0c0e8b4b8f4f8e49998b374173cfe9171305fa1ce630d7f67ac2f4d4bd43fa3aaee0",
            }]),
        };
        SetupProfileText { name, sign_in }
    }
}

pub fn match_email_setup(email: &str) -> Result<SetupMatch> {
    let (email, domain) = normalize_email(email)?;
    let profile = SetupProfileId::matching(&domain).map(|id| id.profile(&domain));
    let hosted_profiles = if profile.is_none() {
        [
            SetupProfileId::GoogleWorkspace,
            SetupProfileId::Microsoft365,
        ]
        .map(|id| id.profile(&domain))
        .into()
    } else {
        Vec::new()
    };
    Ok(SetupMatch {
        email,
        domain,
        profile,
        hosted_profiles,
    })
}

pub(crate) fn normalize_email(email: &str) -> Result<(String, String)> {
    let invalid_email = || {
        CoreError::InvalidInput(
            i18n::pick("请填写有效的邮箱地址", "Enter a valid email address").into(),
        )
    };
    let email = email.trim();
    if email.len() > 1024 || email.chars().any(char::is_control) {
        return Err(invalid_email());
    }
    let (local, domain) = email.rsplit_once('@').ok_or_else(invalid_email)?;
    let domain = normalize_domain(domain).ok_or_else(invalid_email)?;
    let email = format!("{local}@{domain}");
    if email.len() > 254 || email.parse::<lettre::Address>().is_err() {
        return Err(invalid_email());
    }
    Ok((email, domain))
}

pub(crate) fn normalize_domain(domain: &str) -> Option<String> {
    if domain.len() > 1024 {
        return None;
    }
    let ascii = idna::domain_to_ascii_strict(domain).ok()?;
    if ascii.parse::<IpAddr>().is_ok() || !ascii.split('.').all(valid_dns_label) {
        return None;
    }
    Some(ascii)
}

fn valid_dns_label(label: &str) -> bool {
    label.starts_with(|c: char| c.is_ascii_alphanumeric())
        && label.ends_with(|c: char| c.is_ascii_alphanumeric())
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub(crate) fn approved_oauth_endpoints(
    provider: ProviderDialect,
    imap: &Endpoint,
    smtp: &Endpoint,
) -> bool {
    [
        SetupProfileId::Gmail,
        SetupProfileId::OutlookCom,
        SetupProfileId::Microsoft365,
    ]
    .into_iter()
    .map(|id| id.profile(""))
    .any(|profile| profile.provider == provider && profile.imap == *imap && profile.smtp == *smtp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_domain_matching_preserves_the_local_part_and_normalizes_idna() {
        let gmail = match_email_setup(" Name+tag@ＧＭＡＩＬ.COM ").unwrap();
        assert_eq!(gmail.email, "Name+tag@gmail.com");
        assert_eq!(gmail.profile.unwrap().id, SetupProfileId::Gmail);
        let custom = match_email_setup("Case+tag@bücher.example").unwrap();
        assert_eq!(custom.email, "Case+tag@xn--bcher-kva.example");
        assert_eq!(custom.hosted_profiles.len(), 2);
        assert!(match_email_setup("name@gmail.com.example.test")
            .unwrap()
            .profile
            .is_none());
        for invalid in [
            "",
            "name@example..com",
            "name@%67mail.com",
            "name@127.0.0.1",
            "name\r\n@example.com",
            "Name <name@example.com>",
        ] {
            assert!(match_email_setup(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn documented_aliases_pick_their_profile_and_endpoints() {
        use SetupProfileId::*;
        for (domains, id, provider, imap, smtp, port, mode) in [
            (
                "qq.com",
                Qq,
                ProviderDialect::Qq,
                "imap.qq.com",
                "smtp.qq.com",
                465,
                TlsMode::Tls,
            ),
            (
                "gmail.com googlemail.com",
                Gmail,
                ProviderDialect::Gmail,
                "imap.gmail.com",
                "smtp.gmail.com",
                587,
                TlsMode::Starttls,
            ),
            (
                "outlook.com hotmail.com live.com msn.com",
                OutlookCom,
                ProviderDialect::Outlook,
                "outlook.office365.com",
                "smtp-mail.outlook.com",
                587,
                TlsMode::Starttls,
            ),
            (
                "icloud.com me.com mac.com",
                Icloud,
                ProviderDialect::Generic,
                "imap.mail.me.com",
                "smtp.mail.me.com",
                587,
                TlsMode::Starttls,
            ),
            (
                "yahoo.com",
                Yahoo,
                ProviderDialect::Generic,
                "imap.mail.yahoo.com",
                "smtp.mail.yahoo.com",
                465,
                TlsMode::Tls,
            ),
        ] {
            for domain in domains.split_whitespace() {
                let profile = match_email_setup(&format!("name@{domain}"))
                    .unwrap()
                    .profile
                    .unwrap();
                assert_eq!(profile.id, id);
                assert_eq!(profile.provider, provider);
                assert_eq!(profile.imap, Endpoint::new(imap, 993, TlsMode::Tls));
                assert_eq!(profile.smtp, Endpoint::new(smtp, port, mode));
            }
        }
        for domain in ["163.com", "126.com", "yeah.net"] {
            let profile = Netease.for_domain(domain).unwrap();
            assert_eq!(profile.imap.host, format!("imap.{domain}"));
            assert_eq!(profile.smtp.host, format!("smtp.{domain}"));
            assert_eq!(profile.sign_in[0].label, "客户端授权码");
        }
        assert_eq!(
            Microsoft365.for_domain("example.com").unwrap().smtp.host,
            "smtp.office365.com"
        );
        assert!(Microsoft365.for_domain("msn.com").is_err());
    }
}
