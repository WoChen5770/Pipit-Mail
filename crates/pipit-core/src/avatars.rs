use crate::i18n;
use crate::{
    accounts::Account,
    config::DataPaths,
    database::Database,
    provider::{AuthType, ProviderDialect},
    secrets::Secret,
    CoreError, Result,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};
use url::{Host, Url};

const MAX_REMOTE_BYTES: usize = 256 * 1024;
const MAX_CUSTOM_BYTES: usize = 512 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AccountAvatar {
    pub account_id: String,
    pub source: String,
    pub data_url: String,
    pub updated_at: i64,
}

#[derive(Clone)]
pub struct AvatarStore {
    paths: DataPaths,
    database: Arc<Database>,
}

#[derive(Clone, Copy)]
struct ImageFormat {
    extension: &'static str,
    mime: &'static str,
}

impl AvatarStore {
    pub fn new(paths: DataPaths, database: Arc<Database>) -> Self {
        Self { paths, database }
    }

    pub fn get(&self, account_id: &str) -> Result<Option<AccountAvatar>> {
        let record = self
            .database
            .with_connection(|db| {
                db.query_row(
                    "SELECT avatar_source,avatar_path,avatar_updated_at FROM accounts WHERE id=?1",
                    [account_id],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<i64>>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(CoreError::from)
            })?
            .ok_or_else(|| {
                CoreError::NotFound(
                    i18n::pick("邮箱账户已不存在", "Mail account no longer exists").into(),
                )
            })?;
        let (Some(source), Some(path), Some(updated_at)) = record else {
            return Ok(None);
        };
        if Path::new(&path).file_name().and_then(|name| name.to_str()) != Some(path.as_str()) {
            return Ok(None);
        }
        let bytes = match fs::read(self.paths.avatars.join(&path)) {
            Ok(bytes) => bytes,
            Err(_) => return Ok(None),
        };
        let Some(format) = validate_image(&bytes, MAX_CUSTOM_BYTES, true) else {
            return Ok(None);
        };
        Ok(Some(AccountAvatar {
            account_id: account_id.into(),
            source,
            data_url: format!("data:{};base64,{}", format.mime, STANDARD.encode(bytes)),
            updated_at,
        }))
    }

    pub fn upload(&self, account_id: &str, path: &Path) -> Result<Option<AccountAvatar>> {
        let mut bytes = Vec::new();
        fs::File::open(path)
            .and_then(|file| {
                file.take((MAX_CUSTOM_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)
            })
            .map_err(|_| {
                CoreError::InvalidInput(
                    i18n::pick(
                        "无法读取所选头像文件",
                        "Could not read the selected avatar file",
                    )
                    .into(),
                )
            })?;
        let format = validate_image(&bytes, MAX_CUSTOM_BYTES, false).ok_or_else(|| {
            CoreError::InvalidInput(
                i18n::pick(
                    "请选择不超过 512 KiB 的 PNG、JPEG 或 WebP 图片",
                    "Choose a PNG, JPEG or WebP image up to 512 KiB",
                )
                .into(),
            )
        })?;
        self.store(account_id, &bytes, format, "custom")?;
        self.get(account_id)
    }

    pub async fn refresh(
        &self,
        account: &Account,
        token: Option<Secret>,
    ) -> Result<Option<AccountAvatar>> {
        let Some(is_custom) = self.database.with_connection(|db| {
            db.query_row(
                "SELECT COALESCE(avatar_source='custom', 0) FROM accounts WHERE id=?1",
                [&account.id],
                |row| row.get::<_, bool>(0),
            )
            .optional()
            .map_err(CoreError::from)
        })?
        else {
            return Ok(None);
        };
        if is_custom {
            return self.get(&account.id);
        }
        let email = account.settings.email.trim().to_ascii_lowercase();
        let mut candidates = Vec::new();
        if account.settings.provider == ProviderDialect::Gmail
            && account.settings.auth_type == AuthType::Oauth2
        {
            if let Some(token) = token {
                if let Ok(picture) = gmail_picture(token).await {
                    candidates.push(picture);
                }
            }
        }
        if account.settings.provider == ProviderDialect::Qq {
            if let Some((local, "qq.com")) = email.rsplit_once('@') {
                if !local.is_empty() && local.bytes().all(|byte| byte.is_ascii_digit()) {
                    candidates.push(format!("https://q1.qlogo.cn/g?b=qq&nk={local}&s=100"));
                }
            }
        }
        for candidate in candidates {
            if let Ok(Some((bytes, format))) = fetch_image(&candidate).await {
                self.store(&account.id, &bytes, format, "automatic")?;
                return self.get(&account.id);
            }
        }
        // Built-in provider icons are rendered locally by the UI; avoid unnecessary requests.
        if known_provider(account).is_none() {
            let mut domains = Vec::new();
            if let Some((_, domain)) = email.rsplit_once('@') {
                if !domain.is_empty() {
                    domains.push(domain.to_owned());
                }
            }
            for host in [&account.settings.imap.host, &account.settings.smtp.host] {
                let domain = root_host(host);
                if !domain.is_empty() && !domains.contains(&domain) {
                    domains.push(domain);
                }
            }
            for domain in domains {
                if let Some((bytes, format)) = fetch_domain_icon(&domain).await {
                    self.store(&account.id, &bytes, format, "automatic")?;
                    return self.get(&account.id);
                }
            }
        }
        self.get(&account.id)
    }

    pub fn reset(&self, account_id: &str) -> Result<()> {
        remove_files(&self.paths, account_id)?;
        self.database.with_connection(|db| {
            db.execute("UPDATE accounts SET avatar_source=NULL,avatar_path=NULL,avatar_updated_at=NULL WHERE id=?1", [account_id])?;
            Ok(())
        })
    }

    fn store(
        &self,
        account_id: &str,
        bytes: &[u8],
        format: ImageFormat,
        source: &str,
    ) -> Result<()> {
        if !uuid::Uuid::parse_str(account_id).is_ok() {
            return Err(CoreError::InvalidInput(
                i18n::pick("账户标识无效", "Invalid account identifier").into(),
            ));
        }
        let name = format!("{account_id}.{}", format.extension);
        let path = self.paths.avatars.join(&name);
        let temp = self
            .paths
            .avatars
            .join(format!(".{account_id}.{}.tmp", uuid::Uuid::new_v4()));
        let write_result = (|| -> Result<()> {
            let mut file = fs::File::create_new(&temp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        write_result?;
        let stored = self.database.with_connection(|db| {
            let current_source: Option<Option<String>> = db
                .query_row(
                    "SELECT avatar_source FROM accounts WHERE id=?1",
                    [account_id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(current_source) = current_source else {
                return Err(CoreError::NotFound(
                    i18n::pick("邮箱账户已不存在", "Mail account no longer exists").into(),
                ));
            };
            if source == "automatic" && current_source.as_deref() == Some("custom") {
                return Ok(false);
            }
            fs::rename(&temp, &path)?;
            let sql = if source == "automatic" {
                "UPDATE accounts SET avatar_source=?2,avatar_path=?3,avatar_updated_at=unixepoch() WHERE id=?1 AND COALESCE(avatar_source,'') <> 'custom'"
            } else {
                "UPDATE accounts SET avatar_source=?2,avatar_path=?3,avatar_updated_at=unixepoch() WHERE id=?1"
            };
            db.execute(sql, params![account_id, source, name])?;
            Ok(true)
        });
        let stored = match stored {
            Ok(true) => true,
            Ok(false) => {
                let _ = fs::remove_file(&temp);
                false
            }
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
        };
        if !stored {
            return Ok(());
        }
        // Remove the previous custom/cached image if its extension changed.
        for entry in fs::read_dir(&self.paths.avatars)? {
            let entry = entry?;
            let old = entry.file_name().to_string_lossy().into_owned();
            if old.starts_with(&format!("{account_id}.")) && old != name {
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(())
    }
}

pub fn remove_files(paths: &DataPaths, account_id: &str) -> Result<()> {
    if uuid::Uuid::parse_str(account_id).is_err() {
        return Ok(());
    }
    for entry in fs::read_dir(&paths.avatars)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(&format!("{account_id}."))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

fn known_provider(account: &Account) -> Option<&'static str> {
    let value = format!(
        "{} {} {}",
        account.settings.email, account.settings.imap.host, account.settings.smtp.host
    )
    .to_ascii_lowercase();
    [
        ("qq.com", "qq"),
        ("gmail.com", "gmail"),
        ("outlook.", "outlook"),
        ("hotmail.", "outlook"),
        ("live.com", "outlook"),
        ("163.com", "163"),
        ("126.com", "126"),
        ("yeah.net", "163"),
        ("aliyun.com", "aliyun"),
        ("feishu.cn", "feishu"),
        ("icloud.com", "icloud"),
        ("fastmail.", "fastmail"),
        ("yahoo.", "yahoo"),
    ]
    .into_iter()
    .find_map(|(needle, provider)| value.contains(needle).then_some(provider))
}

fn root_host(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    for prefix in ["imap.", "smtp.", "mail.", "mx."] {
        if let Some(root) = host.strip_prefix(prefix) {
            return root.into();
        }
    }
    host
}

fn validate_image(bytes: &[u8], cap: usize, ico: bool) -> Option<ImageFormat> {
    if bytes.is_empty() || bytes.len() > cap {
        return None;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat {
            extension: "png",
            mime: "image/png",
        })
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some(ImageFormat {
            extension: "jpg",
            mime: "image/jpeg",
        })
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat {
            extension: "webp",
            mime: "image/webp",
        })
    } else if ico && bytes.starts_with(b"\x00\x00\x01\x00") {
        Some(ImageFormat {
            extension: "ico",
            mime: "image/x-icon",
        })
    } else {
        None
    }
}

fn public_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [first, second, third, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_multicast()
                || ip.is_documentation()
                || matches!(
                    (first, second, third),
                    (0 | 224..=255, _, _)
                        | (100, 64..=127, _)
                        | (192, 0, 0)
                        | (192, 88, 99)
                        | (198, 18..=19, _)
                ))
        }
        IpAddr::V6(ip) => {
            let [first, second, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&first)
                && !matches!(
                    (first, second),
                    (0x2001, 0..=0x01ff | 0x0db8) | (0x2002 | 0x3ffe | 0x3fff, _)
                )
        }
    }
}

async fn public_addresses(url: &Url) -> Result<(String, Vec<SocketAddr>)> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(CoreError::InvalidInput(
            i18n::pick("头像地址协议无效", "Invalid protocol for the avatar URL").into(),
        ));
    }
    let host = url.host().ok_or_else(|| {
        CoreError::InvalidInput(i18n::pick("头像地址无效", "Invalid avatar URL").into())
    })?;
    let host = match host {
        Host::Domain(domain) => domain.to_owned(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip.to_string(),
    };
    let port = url.port_or_known_default().ok_or_else(|| {
        CoreError::InvalidInput(i18n::pick("头像端口无效", "Invalid avatar URL port").into())
    })?;
    let addresses = match url.host() {
        Some(Host::Ipv4(ip)) => vec![SocketAddr::new(IpAddr::V4(ip), port)],
        Some(Host::Ipv6(ip)) => vec![SocketAddr::new(IpAddr::V6(ip), port)],
        _ => tokio::net::lookup_host((host.as_str(), port))
            .await?
            .collect(),
    };
    if addresses.is_empty() || addresses.iter().any(|address| !public_ip(address.ip())) {
        return Err(CoreError::Network(
            i18n::pick(
                "头像服务地址不是公共网络地址",
                "The avatar service address is not publicly reachable",
            )
            .into(),
        ));
    }
    Ok((host, addresses))
}

async fn fetch_image(url: &str) -> Result<Option<(Vec<u8>, ImageFormat)>> {
    let mut url = Url::parse(url).map_err(|_| {
        CoreError::InvalidInput(i18n::pick("头像地址无效", "Invalid avatar URL").into())
    })?;
    for _ in 0..=3 {
        let (host, addresses) = public_addresses(&url).await?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(&host, &addresses)
            .timeout(FETCH_TIMEOUT)
            .build()
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick("无法初始化头像下载", "Could not start the avatar download").into(),
                )
            })?;
        let mut response = client.get(url.clone()).send().await.map_err(|_| {
            CoreError::Network(i18n::pick("头像下载失败", "Avatar download failed").into())
        })?;
        if response.status().is_redirection() {
            let Some(location) = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
            else {
                return Ok(None);
            };
            let next = url.join(location).map_err(|_| {
                CoreError::InvalidInput(
                    i18n::pick("头像重定向无效", "Invalid avatar redirect").into(),
                )
            })?;
            if url.scheme() == "https" && next.scheme() != "https" {
                return Ok(None);
            }
            url = next;
            continue;
        }
        if !response.status().is_success() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| {
            CoreError::Network(i18n::pick("头像下载中断", "Avatar download was interrupted").into())
        })? {
            if bytes.len().saturating_add(chunk.len()) > MAX_REMOTE_BYTES {
                return Ok(None);
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok(validate_image(&bytes, MAX_REMOTE_BYTES, true).map(|format| (bytes, format)));
    }
    Ok(None)
}

async fn fetch_domain_icon(domain: &str) -> Option<(Vec<u8>, ImageFormat)> {
    for protocol in ["https", "http"] {
        let Ok(base) = Url::parse(&format!("{protocol}://{domain}/")) else {
            continue;
        };
        for direct in ["apple-touch-icon.png", "favicon.ico"] {
            if let Ok(icon_url) = base.join(direct) {
                if let Ok(Some(image)) = fetch_image(icon_url.as_str()).await {
                    return Some(image);
                }
            }
        }
        if let Ok(Some((html, final_url))) = fetch_html(base.as_str()).await {
            for href in extract_icon_hrefs(&html) {
                if let Ok(icon_url) = final_url.join(&href) {
                    if let Ok(Some(image)) = fetch_image(icon_url.as_str()).await {
                        return Some(image);
                    }
                }
            }
        }
    }
    None
}

async fn fetch_html(url: &str) -> Result<Option<(String, Url)>> {
    let mut url = Url::parse(url).map_err(|_| {
        CoreError::InvalidInput(i18n::pick("头像地址无效", "Invalid avatar URL").into())
    })?;
    for _ in 0..=3 {
        let (host, addresses) = public_addresses(&url).await?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(&host, &addresses)
            .timeout(FETCH_TIMEOUT)
            .build()
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick("无法初始化头像下载", "Could not start the avatar download").into(),
                )
            })?;
        let mut response = client.get(url.clone()).send().await.map_err(|_| {
            CoreError::Network(
                i18n::pick("网站图标发现失败", "Could not find the site icon").into(),
            )
        })?;
        if response.status().is_redirection() {
            let Some(location) = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
            else {
                return Ok(None);
            };
            let next = url.join(location).map_err(|_| {
                CoreError::InvalidInput(
                    i18n::pick("头像重定向无效", "Invalid avatar redirect").into(),
                )
            })?;
            if url.scheme() == "https" && next.scheme() != "https" {
                return Ok(None);
            }
            url = next;
            continue;
        }
        if !response.status().is_success() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| {
            CoreError::Network(
                i18n::pick("网站图标发现中断", "The site icon lookup was interrupted").into(),
            )
        })? {
            if bytes.len().saturating_add(chunk.len()) > 64 * 1024 {
                bytes.extend_from_slice(&chunk[..64 * 1024 - bytes.len()]);
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok(Some((String::from_utf8_lossy(&bytes).into_owned(), url)));
    }
    Ok(None)
}

fn extract_icon_hrefs(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut results = Vec::new();
    let mut cursor = 0;
    while let Some(start) = lower[cursor..].find("<link") {
        let tag_start = cursor + start;
        let Some(end) = lower[tag_start..].find('>') else {
            break;
        };
        let tag = &html[tag_start..tag_start + end + 1];
        let tag_lower = &lower[tag_start..tag_start + end + 1];
        cursor = tag_start + end + 1;
        if tag_lower.contains("rel=") && tag_lower.contains("icon") {
            if let Some(href) = extract_attr(tag, "href") {
                if !href.is_empty() && !results.contains(&href) {
                    results.push(href);
                }
            }
        }
    }
    results
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{name}=");
    let pos = lower.find(&needle)?;
    let rest = tag[pos + needle.len()..].trim_start();
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == b'"' || bytes[0] == b'\'' {
        let quote = bytes[0] as char;
        let end = rest[1..].find(quote)?;
        Some(rest[1..1 + end].trim().to_owned())
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        Some(rest[..end].trim().to_owned())
    }
}

#[derive(Deserialize)]
struct UserInfo {
    picture: Option<String>,
}
async fn gmail_picture(token: Secret) -> Result<String> {
    static CLIENT: std::sync::LazyLock<std::result::Result<reqwest::Client, ()>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(FETCH_TIMEOUT)
                .build()
                .map_err(|_| ())
        });
    let client = CLIENT.as_ref().map_err(|_| {
        CoreError::Internal(
            i18n::pick(
                "无法初始化账户头像客户端",
                "Could not initialize the account avatar client",
            )
            .into(),
        )
    })?;
    let response = client
        .get("https://openidconnect.googleapis.com/v1/userinfo")
        .bearer_auth(token.expose())
        .send()
        .await
        .map_err(|_| {
            CoreError::Network(
                i18n::pick(
                    "账户资料暂时不可用",
                    "Account profile is temporarily unavailable",
                )
                .into(),
            )
        })?;
    if !response.status().is_success() {
        return Err(CoreError::Network(
            i18n::pick(
                "当前授权不包含账户头像",
                "The current authorization does not include access to the account avatar",
            )
            .into(),
        ));
    }
    let info: UserInfo = response.json().await.map_err(|_| {
        CoreError::Network(
            i18n::pick("账户资料响应无效", "Invalid account profile response").into(),
        )
    })?;
    info.picture
        .filter(|url| url.starts_with("https://"))
        .ok_or_else(|| {
            CoreError::NotFound(i18n::pick("账户未设置头像", "This account has no avatar").into())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_raster_images_and_rejects_scripts() {
        assert!(validate_image(b"\x89PNG\r\n\x1a\nrest", 1024, false).is_some());
        assert!(validate_image(b"\xff\xd8\xffrest", 1024, false).is_some());
        assert!(validate_image(b"RIFF\x00\x00\x00\x00WEBPrest", 1024, false).is_some());
        assert!(validate_image(b"<svg onload=alert(1)>", 1024, false).is_none());
        assert!(validate_image(b"\x89PNG\r\n\x1a\nX", 8, false).is_none());
    }
    #[test]
    fn network_guard_blocks_non_public_addresses() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.2",
            "169.254.1.2",
            "::1",
            "fe80::1",
            "fc00::1",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(public_ip("8.8.8.8".parse().unwrap()));
    }
    #[test]
    fn derives_favicon_root_domains() {
        assert_eq!(root_host("imap.example.com"), "example.com");
        assert_eq!(root_host("mail.example.com"), "example.com");
        assert_eq!(root_host("example.com"), "example.com");
    }
    #[test]
    fn network_guard_blocks_cgnat_shared_range() {
        assert!(!public_ip("100.64.0.1".parse().unwrap()));
        assert!(!public_ip("100.127.255.254".parse().unwrap()));
        assert!(public_ip("100.128.0.1".parse().unwrap()));
    }
    #[test]
    fn extracts_icon_hrefs_from_html_head() {
        let html = r#"<html><head><link rel="apple-touch-icon" href="/icons/touch.png"><link rel="shortcut icon" href='/favicon.ico'></head></html>"#;
        assert_eq!(
            extract_icon_hrefs(html),
            vec!["/icons/touch.png".to_string(), "/favicon.ico".to_string()]
        );
    }
}
