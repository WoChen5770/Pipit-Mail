use crate::i18n;
use crate::{
    provider::{AuthType, Endpoint, ProviderDialect, TlsMode},
    secrets::Secret,
    CoreError, Result, APP_NAME,
};
use async_imap::{
    error::{Error as ImapError, ParseError},
    types::{Capabilities, Fetch},
    Authenticator, Client, Session,
};
use futures_util::TryStreamExt;
use imap_proto::{MailboxDatum, Response, Status};
use lettre::{
    transport::smtp::authentication::{Credentials, Mechanism},
    AsyncSmtpTransport, Tokio1Executor,
};
use std::{
    collections::{HashMap, HashSet},
    fmt::Debug,
    future::Future,
    io,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};
use tokio_native_tls::{native_tls, TlsConnector, TlsStream};
use zeroize::Zeroizing;

pub const NETWORK_TIMEOUT: Duration = Duration::from_secs(25);

pub(crate) fn mail_tls_connector() -> std::result::Result<TlsConnector, native_tls::Error> {
    let mut tls = native_tls::TlsConnector::builder();
    tls.min_protocol_version(Some(native_tls::Protocol::Tlsv12));
    tls.build().map(TlsConnector::from)
}

#[derive(Clone, Copy)]
pub(crate) enum MetadataFetch {
    BodyStructure,
    Envelope,
    Headers,
}

impl MetadataFetch {
    pub(crate) fn fallback(self) -> Option<Self> {
        match self {
            Self::BodyStructure => Some(Self::Envelope),
            Self::Envelope => Some(Self::Headers),
            Self::Headers => None,
        }
    }

    fn has_metadata(self, item: &Fetch) -> bool {
        match self {
            Self::BodyStructure => item.envelope().is_some() && item.bodystructure().is_some(),
            Self::Envelope => item.envelope().is_some(),
            Self::Headers => item.header().is_some(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct MetadataItem {
    pub(crate) fetch: Fetch,
    extra_headers: Vec<Fetch>,
}

impl MetadataItem {
    pub(crate) fn headers(&self) -> impl Iterator<Item = &[u8]> {
        std::iter::once(&self.fetch)
            .chain(&self.extra_headers)
            .filter_map(Fetch::header)
    }
}

pub struct ImapConnection {
    pub session: Session<TlsStream<TcpStream>>,
    pub capabilities: Capabilities,
    pub(crate) metadata_fetch: MetadataFetch,
    pub(crate) fetch_delivery_headers: bool,
    gmail_extensions: bool,
}

impl ImapConnection {
    pub async fn connect(
        endpoint: &Endpoint,
        provider: ProviderDialect,
        username: &str,
        kind: AuthType,
        secret: &Secret,
    ) -> Result<Self> {
        tokio::time::timeout(
            NETWORK_TIMEOUT,
            Self::connect_inner(endpoint, provider, username, kind, secret),
        )
        .await
        .map_err(|_| {
            CoreError::Network(
                i18n::pick(
                    "IMAP 连接超时，请检查地址和网络",
                    "The IMAP connection timed out. Check the address and network.",
                )
                .into(),
            )
        })?
    }

    async fn connect_inner(
        endpoint: &Endpoint,
        provider: ProviderDialect,
        username: &str,
        kind: AuthType,
        secret: &Secret,
    ) -> Result<Self> {
        let mut stream = TcpStream::connect((endpoint.host.as_str(), endpoint.port))
            .await
            .map_err(|_| {
                CoreError::Network(
                    i18n::pick(
                        "无法连接 IMAP，请检查服务器地址、端口和网络",
                        "Could not connect to IMAP. Check the server address, port and network.",
                    )
                    .into(),
                )
            })?;
        if endpoint.tls == TlsMode::Starttls {
            let mut plain = Client::new(stream);
            read_greeting(&mut plain).await?;
            plain
                .run_command_and_check_ok("STARTTLS", None)
                .await
                .map_err(|_| {
                    CoreError::Network(i18n::pick("IMAP 服务器未能启动 STARTTLS，请检查端口和加密方式", "The IMAP server could not start STARTTLS. Check the port and encryption settings.").into())
                })?;
            stream = plain.into_inner();
        }
        let connector = mail_tls_connector().map_err(|_| {
            CoreError::Internal(
                i18n::pick("无法初始化 IMAP TLS", "Could not initialize IMAP TLS").into(),
            )
        })?;
        let stream = connector
            .connect(&endpoint.host, stream)
            .await
            .map_err(|_| {
                CoreError::Network(
                    i18n::pick(
                        "IMAP TLS 握手失败，请检查证书和加密方式",
                        "IMAP TLS handshake failed. Check the certificate and encryption settings.",
                    )
                    .into(),
                )
            })?;
        let mut client = Client::new(stream);
        if endpoint.tls == TlsMode::Tls {
            read_greeting(&mut client).await?;
        }
        let mut identified = false;
        if provider.sends_imap_id(false) {
            let identification = format!(
                "ID (\"name\" \"{APP_NAME}\" \"version\" \"{}\")",
                env!("CARGO_PKG_VERSION")
            );
            match client.run_command_and_check_ok(&identification, None).await {
                Ok(()) => identified = true,
                Err(ImapError::Bad(_) | ImapError::No(_)) => {}
                Err(error) => return Err(imap_error(error)),
            }
        }
        let mut session = match kind {
            AuthType::Password => client.login(username, secret.expose()).await,
            AuthType::Oauth2 => {
                let response = Zeroizing::new(format!(
                    "user={username}\x01auth=Bearer {}\x01\x01",
                    secret.expose()
                ));
                client
                    .authenticate(
                        "XOAUTH2",
                        Xoauth2 {
                            response,
                            sent: false,
                        },
                    )
                    .await
            }
        }
        .map_err(|(error, _)| match error {
            ImapError::No(_) | ImapError::Bad(_)
                if kind == AuthType::Oauth2 && provider == ProviderDialect::Outlook =>
            {
                CoreError::Authentication(
                    i18n::pick("Microsoft IMAP 拒绝了登录，请确认浏览器授权使用了对应的 Microsoft 账户，并检查邮箱的 IMAP 设置", "Microsoft IMAP rejected the sign-in. Check that you authorized the correct Microsoft account and that IMAP is enabled.").into(),
                )
            }
            ImapError::No(_) | ImapError::Bad(_) => CoreError::Authentication(
                i18n::pick("IMAP 登录被拒绝，请检查账户凭据并确保服务商已启用 IMAP", "IMAP rejected the sign-in. Check the account credentials and confirm that the provider has enabled IMAP.").into(),
            ),
            _ => imap_error(error),
        })?;
        let capabilities = session.capabilities().await.map_err(imap_error)?;
        if !identified && provider.sends_imap_id(capabilities.has_str("ID")) {
            match session
                .id([
                    ("name", Some(APP_NAME)),
                    ("version", Some(env!("CARGO_PKG_VERSION"))),
                ])
                .await
            {
                Ok(_) | Err(ImapError::Bad(_) | ImapError::No(_)) => {}
                Err(error) => return Err(imap_error(error)),
            }
        }
        let gmail_extensions =
            provider == ProviderDialect::Gmail && capabilities.has_str("X-GM-EXT-1");
        Ok(Self {
            session,
            capabilities,
            metadata_fetch: MetadataFetch::BodyStructure,
            fetch_delivery_headers: true,
            gmail_extensions,
        })
    }

    fn envelope_query(&self) -> String {
        let metadata = match self.metadata_fetch {
            MetadataFetch::BodyStructure => "ENVELOPE BODYSTRUCTURE",
            MetadataFetch::Envelope => "ENVELOPE",
            MetadataFetch::Headers => "BODY.PEEK[HEADER]",
        };
        let delivery = if self.fetch_delivery_headers
            && !matches!(self.metadata_fetch, MetadataFetch::Headers)
        {
            " BODY.PEEK[HEADER.FIELDS (DELIVERED-TO X-ORIGINAL-TO)]"
        } else {
            ""
        };
        let gmail = if self.gmail_extensions {
            " X-GM-MSGID X-GM-LABELS"
        } else {
            ""
        };
        format!("(UID FLAGS INTERNALDATE {metadata}{delivery}{gmail})")
    }

    pub(crate) async fn fetch_metadata(
        &mut self,
        ids: &[u32],
    ) -> async_imap::error::Result<Vec<MetadataItem>> {
        let query = self.envelope_query();
        metadata_items(&mut self.session, ids, &query, self.metadata_fetch).await
    }

    pub(crate) fn flags_query(&self) -> &'static str {
        if self.gmail_extensions {
            "(UID FLAGS X-GM-LABELS)"
        } else {
            "(UID FLAGS)"
        }
    }

    pub(crate) async fn search_uids(
        &mut self,
        criteria: impl AsRef<str>,
    ) -> async_imap::error::Result<HashSet<u32>> {
        search_uids(&mut self.session, criteria.as_ref()).await
    }

    pub fn gmail_metadata(fetch: &Fetch) -> (Option<String>, Vec<String>) {
        let message_id = fetch.gmail_msg_id().map(u64::to_string);
        let labels = fetch
            .gmail_labels()
            .into_iter()
            .flatten()
            .map(|label| label.to_string())
            .collect();
        (message_id, labels)
    }
}

pub(crate) fn uid_set(ids: &[u32]) -> String {
    ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

pub(crate) async fn metadata_items<T>(
    session: &mut Session<T>,
    ids: &[u32],
    query: &str,
    mode: MetadataFetch,
) -> async_imap::error::Result<Vec<MetadataItem>>
where
    T: AsyncRead + AsyncWrite + Unpin + Debug + Send,
{
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sequence = uid_set(ids);
    let responses: Vec<Fetch> = session
        .uid_fetch(&sequence, query)
        .await?
        .try_collect()
        .await?;
    let requested: HashSet<_> = ids.iter().copied().collect();
    let mut missing = requested.clone();
    let mut items = Vec::new();
    let mut headers_by_uid = HashMap::<u32, Vec<Fetch>>::new();
    for fetch in responses {
        let Some(uid) = fetch.uid.filter(|uid| requested.contains(uid)) else {
            continue;
        };
        if mode.has_metadata(&fetch) && missing.remove(&uid) {
            items.push((uid, fetch));
        } else if fetch.header().is_some() {
            headers_by_uid.entry(uid).or_default().push(fetch);
        }
    }
    if !missing.is_empty() {
        // A message may have been expunged since the initial search.
        let absent: Vec<_> = ids
            .iter()
            .copied()
            .filter(|uid| missing.contains(uid))
            .collect();
        let existing = search_uids(session, &format!("UID {}", uid_set(&absent))).await?;
        if !missing.is_disjoint(&existing) {
            return Err(ParseError::ExpectedResponseNotFound("FETCH".into()).into());
        }
    }
    Ok(items
        .into_iter()
        .map(|(uid, fetch)| MetadataItem {
            fetch,
            extra_headers: headers_by_uid.remove(&uid).unwrap_or_default(),
        })
        .collect())
}

async fn search_uids<T>(
    session: &mut Session<T>,
    criteria: &str,
) -> async_imap::error::Result<HashSet<u32>>
where
    T: AsyncRead + AsyncWrite + Unpin + Debug + Send,
{
    let tag = session
        .run_command(format!("UID SEARCH {criteria}"))
        .await?;
    // Require a successful tagged response before callers update local UID mappings.
    let mut uids = None::<HashSet<u32>>;
    while let Some(reply) = session.read_response().await? {
        match reply.parsed() {
            Response::MailboxData(MailboxDatum::Search(found)) => {
                uids.get_or_insert_with(HashSet::new)
                    .extend(found.iter().copied());
            }
            Response::Done {
                tag: reply_tag,
                status,
                ..
            } if *reply_tag == tag => {
                return match status {
                    Status::Ok => uids.ok_or_else(|| {
                        ParseError::ExpectedResponseNotFound("SEARCH".into()).into()
                    }),
                    Status::No => Err(ImapError::No("UID SEARCH".into())),
                    Status::Bad => Err(ImapError::Bad("UID SEARCH".into())),
                    _ => Err(ImapError::ConnectionLost),
                };
            }
            Response::Data {
                status: Status::Bye,
                ..
            } => return Err(ImapError::ConnectionLost),
            _ => {}
        }
    }
    Err(ImapError::ConnectionLost)
}

async fn read_greeting<T>(client: &mut Client<T>) -> Result<()>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + std::fmt::Debug + Send,
{
    let greeting = client.read_response().await.ok().flatten();
    if !matches!(
        greeting.as_ref().map(|response| response.parsed()),
        Some(Response::Data {
            status: Status::Ok,
            ..
        })
    ) {
        return Err(CoreError::Network(
            i18n::pick(
                "IMAP 服务器未返回可用的欢迎响应",
                "The IMAP server did not send a valid greeting",
            )
            .into(),
        ));
    }
    Ok(())
}

struct Xoauth2 {
    response: Zeroizing<String>,
    sent: bool,
}

impl Authenticator for Xoauth2 {
    type Response = SaslResponse;

    fn process(&mut self, _: &[u8]) -> Self::Response {
        if std::mem::replace(&mut self.sent, true) {
            SaslResponse(Zeroizing::new(Vec::new()))
        } else {
            SaslResponse(Zeroizing::new(self.response.as_bytes().to_vec()))
        }
    }
}

struct SaslResponse(Zeroizing<Vec<u8>>);

impl AsRef<[u8]> for SaslResponse {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

pub fn imap_error(error: ImapError) -> CoreError {
    match error {
        ImapError::Validate(_) => CoreError::InvalidInput(
            i18n::pick(
                "IMAP 请求含有无效字符",
                "The IMAP request contains invalid characters",
            )
            .into(),
        ),
        ImapError::No(_) | ImapError::Bad(_) => CoreError::Network(
            i18n::pick(
                "IMAP 服务器拒绝了请求",
                "The IMAP server rejected the request",
            )
            .into(),
        ),
        ImapError::Parse(ParseError::ExpectedResponseNotFound(_)) => CoreError::Network(
            i18n::pick(
                "IMAP 服务器未返回预期的响应",
                "The IMAP server did not return the expected response",
            )
            .into(),
        ),
        ImapError::Parse(_) => CoreError::Network(
            i18n::pick(
                "IMAP 服务器返回了无法解析的响应",
                "The IMAP server returned a response that could not be parsed",
            )
            .into(),
        ),
        ImapError::Io(error) if error.kind() == io::ErrorKind::TimedOut => {
            CoreError::Network(i18n::pick("IMAP 请求超时", "The IMAP request timed out").into())
        }
        ImapError::Io(error) => {
            if let Some(kind) = imap_decode_error(&error) {
                CoreError::Network(i18n::format!(
                    "IMAP 服务器响应无法解析（{kind}）",
                    "Could not parse the IMAP response ({kind})"
                ))
            } else {
                CoreError::Network(
                    i18n::pick("IMAP 连接中断", "The IMAP connection was interrupted").into(),
                )
            }
        }
        _ => CoreError::Network(
            i18n::pick(
                "IMAP 连接中断或服务器响应无效",
                "The IMAP connection was interrupted or the server response was invalid",
            )
            .into(),
        ),
    }
}

fn imap_decode_error(error: &io::Error) -> Option<&'static str> {
    if error.kind() != io::ErrorKind::Other {
        return None;
    }
    // async-imap includes wire data in decoder errors. Report only fixed response names.
    let error = error.to_string();
    let (_, response) = error.split_once(" during parsing of ")?;
    let mut atoms = response.trim_start_matches('"').split_ascii_whitespace();
    if atoms.next() != Some("*") {
        return Some(i18n::pick("命令状态", "Command status"));
    }
    let first = atoms.next().unwrap_or_default();
    let keyword = if !first.is_empty() && first.bytes().all(|byte| byte.is_ascii_digit()) {
        atoms.next().unwrap_or_default()
    } else {
        first
    };
    let keyword = keyword
        .split(|character: char| !character.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default();
    Some(match keyword.to_ascii_uppercase().as_str() {
        "FETCH" => "FETCH",
        "SEARCH" => "SEARCH",
        "ESEARCH" => "ESEARCH",
        "FLAGS" => "FLAGS",
        "OK" => "OK",
        "LIST" => "LIST",
        "STATUS" => "STATUS",
        _ => i18n::pick("未识别的响应", "Unknown response"),
    })
}

pub(crate) fn incompatible_fetch(error: &ImapError) -> bool {
    match error {
        ImapError::Io(error) => imap_decode_error(error) == Some("FETCH"),
        ImapError::Parse(ParseError::ExpectedResponseNotFound(command)) => command == "FETCH",
        _ => false,
    }
}

pub(crate) async fn imap_command<T>(
    command: impl Future<Output = async_imap::error::Result<T>>,
) -> async_imap::error::Result<T> {
    tokio::time::timeout(NETWORK_TIMEOUT, command)
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

pub async fn imap_request<T>(
    command: impl Future<Output = async_imap::error::Result<T>>,
) -> Result<T> {
    imap_command(command).await.map_err(imap_error)
}

pub fn smtp_transport(
    endpoint: &Endpoint,
    username: &str,
    kind: AuthType,
    secret: &Secret,
) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
    let builder = match endpoint.tls {
        TlsMode::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&endpoint.host),
        TlsMode::Starttls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&endpoint.host),
    }
    .map_err(smtp_error)?;
    let authentication = match kind {
        AuthType::Password => vec![Mechanism::Plain, Mechanism::Login],
        AuthType::Oauth2 => vec![Mechanism::Xoauth2],
    };
    Ok(builder
        .port(endpoint.port)
        .timeout(Some(NETWORK_TIMEOUT))
        .authentication(authentication)
        .credentials(Credentials::new(username.into(), secret.expose().into()))
        .build())
}

pub fn smtp_error(error: lettre::transport::smtp::Error) -> CoreError {
    match error.status().map(u16::from) {
        Some(530 | 534 | 535 | 538) => CoreError::Authentication(
            i18n::pick("SMTP 登录被拒绝，请检查账户凭据并确保服务商已启用 SMTP AUTH", "SMTP rejected the sign-in. Check the account credentials and confirm that the provider has enabled SMTP AUTH.").into(),
        ),
        Some(code @ 500..=599) => {
            CoreError::InvalidInput(i18n::format!("SMTP 服务器拒绝请求（状态码 {code}）", "The SMTP server rejected the request (status code {code})"))
        }
        _ => {
            CoreError::Network(i18n::pick("SMTP 连接或请求失败，请检查服务器地址、端口、加密方式及网络", "The SMTP connection or request failed. Check the address, port, encryption and network.").into())
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{duplex, AsyncBufReadExt, AsyncWriteExt, BufReader};

    pub(crate) async fn serve_commands(
        stream: impl AsyncRead + AsyncWrite + Unpin,
        commands: &[(&str, &str, &str)],
    ) {
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        let login = line.split_ascii_whitespace().next().unwrap();
        stream
            .write_all(format!("{login} OK Login complete\r\n").as_bytes())
            .await
            .unwrap();
        for (command, results, status) in commands {
            line.clear();
            stream.read_line(&mut line).await.unwrap();
            let (tag, request) = line.split_once(' ').unwrap();
            assert_eq!(request.trim_end(), *command);
            if status.is_empty() {
                stream.write_all(results.as_bytes()).await.unwrap();
                return;
            }
            stream
                .write_all(format!("{results}{tag} {status}\r\n").as_bytes())
                .await
                .unwrap();
        }
    }

    pub(crate) async fn connect_fixture(port: u16, tls: TlsConnector) -> ImapConnection {
        let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let stream = tls.connect("imap.example.test", stream).await.unwrap();
        let mut session = Client::new(stream).login("fixture", "fake").await.unwrap();
        let capabilities = session.capabilities().await.unwrap();
        ImapConnection {
            session,
            capabilities,
            metadata_fetch: MetadataFetch::BodyStructure,
            fetch_delivery_headers: true,
            gmail_extensions: false,
        }
    }

    async fn simulate_search(
        results: &str,
        status: &str,
    ) -> async_imap::error::Result<HashSet<u32>> {
        let (client, stream) = duplex(1024);
        let commands = [("UID SEARCH ALL", results, status)];
        let server = serve_commands(stream, &commands);
        let client = async {
            let mut session = Client::new(client).login("fixture", "fake").await.unwrap();
            search_uids(&mut session, "ALL").await
        };
        let (_, result) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        result
    }

    #[tokio::test]
    async fn malformed_structure_requires_a_metadata_fallback() {
        let (client, stream) = duplex(1024);
        let commands = [
            (
                "UID FETCH 7 (UID ENVELOPE BODYSTRUCTURE)",
                "* 1 FETCH (UID 7 ENVELOPE (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL) BODYSTRUCTURE NIL)\r\n",
                "OK UID FETCH complete",
            ),
            ("UID SEARCH UID 7", "* SEARCH 7\r\n", "OK UID SEARCH complete"),
        ];
        let server = serve_commands(stream, &commands);
        let client = async {
            let mut session = Client::new(client).login("fixture", "fake").await.unwrap();
            metadata_items(
                &mut session,
                &[7],
                "(UID ENVELOPE BODYSTRUCTURE)",
                MetadataFetch::BodyStructure,
            )
            .await
        };
        let (_, result) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        assert!(incompatible_fetch(&result.unwrap_err()));
    }

    #[tokio::test]
    async fn header_fetch_ignores_unsolicited_flags_and_expunged_uids() {
        let (client, stream) = duplex(1024);
        let commands = [
            (
                "UID FETCH 7,8 (UID FLAGS BODY.PEEK[HEADER])",
                "* 1 FETCH (UID 7 FLAGS ())\r\n* 1 FETCH (UID 7 FLAGS () BODY[HEADER] {17}\r\nSubject: Test\r\n\r\n)\r\n",
                "OK UID FETCH complete",
            ),
            ("UID SEARCH UID 8", "* SEARCH\r\n", "OK UID SEARCH complete"),
        ];
        let server = serve_commands(stream, &commands);
        let client = async {
            let mut session = Client::new(client).login("fixture", "fake").await.unwrap();
            metadata_items(
                &mut session,
                &[7, 8],
                "(UID FLAGS BODY.PEEK[HEADER])",
                MetadataFetch::Headers,
            )
            .await
        };
        let (_, result) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        let items = result.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].fetch.uid, Some(7));
        assert_eq!(
            items[0].headers().next(),
            Some(b"Subject: Test\r\n\r\n".as_slice())
        );
    }

    #[tokio::test]
    async fn requires_successful_and_complete_search() {
        assert_eq!(
            simulate_search("* SEARCH 3 8\r\n", "OK Search complete")
                .await
                .unwrap(),
            HashSet::from([3, 8])
        );
        assert!(simulate_search("* SEARCH\r\n", "OK Search complete")
            .await
            .unwrap()
            .is_empty());
        assert!(matches!(
            simulate_search("* SEARCH 3\r\n", "NO Search refused").await,
            Err(ImapError::No(_))
        ));
        assert!(matches!(
            simulate_search("", "OK No response supplied").await,
            Err(ImapError::Parse(_))
        ));
    }

    #[test]
    fn parser_error_only_exposes_response_type() {
        let error = ImapError::Io(io::Error::other(
            r#"Alt during parsing of "* 15 FETCH (ENVELOPE confidential)" "#,
        ));
        assert_eq!(
            imap_error(error).to_string(),
            "IMAP 服务器响应无法解析（FETCH）"
        );
    }
}
