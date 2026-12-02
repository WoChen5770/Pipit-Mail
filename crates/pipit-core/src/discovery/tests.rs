use super::*;
use hickory_resolver::{
    config::{NameServerConfig, ResolverConfig},
    name_server::TokioConnectionProvider,
    proto::{
        op::{Message, MessageType},
        rr::{
            rdata::{A, SRV},
            RData, Record,
        },
        xfer::Protocol as DnsProtocol,
    },
    Name,
};
use rand::{rngs::StdRng, SeedableRng};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose,
};
use std::{
    future::pending,
    net::Ipv4Addr,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, UdpSocket},
    task::JoinHandle,
};
use tokio_native_tls::native_tls;
use tokio_rustls::{
    rustls::{pki_types::PrivatePkcs8KeyDer, ServerConfig},
    TlsAcceptor,
};

const DOMAIN: &str = "example.test";
const PUBLIC: Ipv4Addr = Ipv4Addr::new(93, 184, 216, 34);
const PRIVATE: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 10);
const FIXTURE_BUDGET: Duration = Duration::from_secs(8);

struct DnsFixture {
    resolver: TokioResolver,
    queries: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl Drop for DnsFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn dns_fixture(records: Vec<(&str, RData)>) -> DnsFixture {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let config = ResolverConfig::from_parts(
        None,
        Vec::new(),
        vec![NameServerConfig::new(
            socket.local_addr().unwrap(),
            DnsProtocol::Udp,
        )],
    );
    let builder = TokioResolver::builder_with_config(config, TokioConnectionProvider::default());
    let resolver = builder.build();
    let records: Vec<_> = records
        .into_iter()
        .map(|(name, data)| Record::from_rdata(Name::from_ascii(name).unwrap(), 60, data))
        .collect();
    let queries = Arc::new(Mutex::new(Vec::new()));
    let received = queries.clone();
    let task = tokio::spawn(async move {
        let mut buffer = [0; 4096];
        loop {
            let (length, sender) = socket.recv_from(&mut buffer).await.unwrap();
            let request = Message::from_vec(&buffer[..length]).unwrap();
            let query = request.query().unwrap();
            received.lock().unwrap().push(query.name().to_ascii());
            let mut response = Message::new();
            response
                .set_id(request.id())
                .set_message_type(MessageType::Response)
                .set_recursion_desired(request.recursion_desired())
                .set_recursion_available(true)
                .add_query(query.clone());
            response.add_answers(
                records
                    .iter()
                    .filter(|record| {
                        record.name() == query.name() && record.record_type() == query.query_type()
                    })
                    .cloned(),
            );
            socket
                .send_to(&response.to_vec().unwrap(), sender)
                .await
                .unwrap();
        }
    });
    DnsFixture {
        resolver,
        queries,
        task,
    }
}

fn srv(priority: u16, weight: u16, port: u16, host: &str) -> RData {
    RData::SRV(SRV::new(
        priority,
        weight,
        port,
        Name::from_ascii(host).unwrap(),
    ))
}

pub(crate) fn tls_fixture() -> (TlsConnector, TlsAcceptor) {
    let now = time::OffsetDateTime::now_utc();
    let not_before = now - time::Duration::days(1);
    let not_after = now + time::Duration::days(1);
    let mut ca = CertificateParams::default();
    ca.distinguished_name
        .push(DnType::CommonName, "Pipit Mail test CA");
    ca.not_before = not_before;
    ca.not_after = not_after;
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let ca_key = KeyPair::generate().unwrap();
    let ca = ca.self_signed(&ca_key).unwrap();

    let mut server = CertificateParams::new(vec![
        "imap.example.test".into(),
        "incoming.example.test".into(),
        "smtp.example.test".into(),
    ])
    .unwrap();
    server
        .distinguished_name
        .push(DnType::CommonName, "Pipit Mail test server");
    server.not_before = not_before;
    server.not_after = not_after;
    server.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let server_key = KeyPair::generate().unwrap();
    let certificate = server.signed_by(&server_key, &ca, &ca_key).unwrap();
    let identity = PrivatePkcs8KeyDer::from(server_key.serialize_der());
    let server = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.der().clone()], identity.into())
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let mut client = native_tls::TlsConnector::builder();
    client.disable_built_in_roots(true);
    client.add_root_certificate(native_tls::Certificate::from_der(ca.der()).unwrap());
    (TlsConnector::from(client.build().unwrap()), acceptor)
}

async fn command(stream: &mut (impl tokio::io::AsyncBufRead + Unpin), expected: &str) {
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    assert_eq!(line, expected);
}

async fn preauth_mail(listener: TcpListener, tls: TlsAcceptor, protocol: Protocol, mode: TlsMode) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(socket);
    if mode == TlsMode::Starttls {
        match protocol {
            Protocol::Imap => {
                stream.write_all(b"* OK Ready\r\n").await.unwrap();
                command(&mut stream, "P1 STARTTLS\r\n").await;
                stream.write_all(b"P1 OK Begin TLS\r\n").await.unwrap();
            }
            Protocol::Smtp => {
                stream.write_all(b"220 fixture ESMTP\r\n").await.unwrap();
                command(&mut stream, "EHLO [127.0.0.1]\r\n").await;
                stream
                    .write_all(b"250-fixture\r\n250 STARTTLS\r\n")
                    .await
                    .unwrap();
                command(&mut stream, "STARTTLS\r\n").await;
                stream.write_all(b"220 Begin TLS\r\n").await.unwrap();
            }
        }
    }
    let mut stream = BufReader::new(tls.accept(stream.into_inner()).await.unwrap());
    match protocol {
        Protocol::Imap => {
            if mode == TlsMode::Tls {
                stream.write_all(b"* OK Ready\r\n").await.unwrap();
            }
            command(&mut stream, "P2 CAPABILITY\r\n").await;
            stream
                .write_all(b"* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\nP2 OK Done\r\n")
                .await
                .unwrap();
        }
        Protocol::Smtp => {
            if mode == TlsMode::Tls {
                stream.write_all(b"220 fixture ESMTP\r\n").await.unwrap();
            }
            command(&mut stream, "EHLO [127.0.0.1]\r\n").await;
            stream
                .write_all(b"250-fixture\r\n250 AUTH PLAIN\r\n")
                .await
                .unwrap();
        }
    }
    assert_disconnected_without_commands(&mut stream).await;
}

async fn assert_disconnected_without_commands(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) {
    let mut extra = Vec::new();
    let _ = timeout(Duration::from_secs(2), stream.read_to_end(&mut extra))
        .await
        .unwrap();
    assert!(
        extra.is_empty(),
        "discovery sent data after the pre-authentication exchange"
    );
}

#[tokio::test]
async fn internal_srv_uses_starttls_and_external_srv_is_only_suggested() {
    let dns = dns_fixture(vec![
        (
            "_imap._tcp.example.test.",
            srv(20, 0, 1143, "secondary.example.test."),
        ),
        (
            "_imap._tcp.example.test.",
            srv(10, 0, 143, "incoming.example.test."),
        ),
        (
            "_submission._tcp.example.test.",
            srv(10, 0, 1587, "submit.hosted.test."),
        ),
        ("incoming.example.test.", RData::A(A(PUBLIC))),
        ("secondary.example.test.", RData::A(A(PUBLIC))),
        ("submit.hosted.test.", RData::A(A(PUBLIC))),
    ])
    .await;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let local = listener.local_addr().unwrap();
    let (tls, acceptor) = tls_fixture();
    let dial = |requested: SocketAddr| async move {
        assert_eq!(requested, SocketAddr::new(PUBLIC.into(), 143));
        Ok((TcpStream::connect(local).await?, requested))
    };
    let discovery = Discovery {
        resolver: dns.resolver.clone(),
        tls,
        dial,
    };
    let serve = preauth_mail(listener, acceptor, Protocol::Imap, TlsMode::Starttls);
    let (result, ()) = timeout(FIXTURE_BUDGET, async {
        tokio::join!(discovery.run(DOMAIN), serve)
    })
    .await
    .unwrap();
    assert!(matches!(result.imap, DiscoveredEndpoint::Detected {
        endpoint, source: DiscoverySource::DnsPublished,
    } if endpoint == Endpoint::new("incoming.example.test", 143, TlsMode::Starttls)));
    assert!(
        matches!(result.smtp, DiscoveredEndpoint::External { endpoint }
        if endpoint == Endpoint::new("submit.hosted.test", 1587, TlsMode::Starttls))
    );
    assert!(!dns
        .queries
        .lock()
        .unwrap()
        .iter()
        .any(|name| { !(name.ends_with(".example.test.") || name == "submit.hosted.test.") }));
}

#[tokio::test]
async fn conventional_fallback_respects_unavailable_modes_and_keeps_partial_results() {
    let dns = dns_fixture(vec![
        ("_submissions._tcp.example.test.", srv(0, 0, 0, ".")),
        ("imap.example.test.", RData::A(A(PUBLIC))),
        ("smtp.example.test.", RData::A(A(PUBLIC))),
    ])
    .await;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let local = listener.local_addr().unwrap();
    let (tls, acceptor) = tls_fixture();
    let dial = |requested: SocketAddr| async move {
        match requested.port() {
            993 => pending().await,
            587 => Ok((TcpStream::connect(local).await?, requested)),
            _ => panic!("probed a disabled SMTP service"),
        }
    };
    let discovery = Discovery {
        resolver: dns.resolver.clone(),
        tls,
        dial,
    };
    let serve = preauth_mail(listener, acceptor, Protocol::Smtp, TlsMode::Starttls);
    let (result, ()) = timeout(FIXTURE_BUDGET, async {
        tokio::join!(discovery.run(DOMAIN), serve)
    })
    .await
    .unwrap();
    assert!(matches!(result.imap, DiscoveredEndpoint::TimedOut));
    assert!(matches!(result.smtp, DiscoveredEndpoint::Detected {
        endpoint, source: DiscoverySource::ProtocolDetected,
    } if endpoint == Endpoint::new("smtp.example.test", 587, TlsMode::Starttls)));
}

#[tokio::test]
async fn private_targets_and_unexpected_peer_addresses_are_discarded() {
    let dns = dns_fixture(vec![
        (
            "_imaps._tcp.example.test.",
            srv(10, 0, 993, "private.hosted.test."),
        ),
        ("private.hosted.test.", RData::A(A(PRIVATE))),
        ("imap.example.test.", RData::A(A(PRIVATE))),
        ("mail.example.test.", RData::A(A(PUBLIC))),
        ("_submissions._tcp.example.test.", srv(0, 0, 0, ".")),
        ("_submission._tcp.example.test.", srv(0, 0, 0, ".")),
    ])
    .await;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let local = listener.local_addr().unwrap();
    let dial = |requested: SocketAddr| async move {
        assert_eq!(requested, SocketAddr::new(PUBLIC.into(), 993));
        let stream = TcpStream::connect(local).await?;
        let peer = stream.peer_addr()?;
        Ok((stream, peer))
    };
    let discovery = Discovery {
        resolver: dns.resolver.clone(),
        tls: mail_tls_connector().unwrap(),
        dial,
    };
    let reject = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        assert_disconnected_without_commands(&mut stream).await;
    };
    let (result, ()) = timeout(FIXTURE_BUDGET, async {
        tokio::join!(discovery.run(DOMAIN), reject)
    })
    .await
    .unwrap();
    assert!(matches!(result.imap, DiscoveredEndpoint::Missing));
    assert!(matches!(result.smtp, DiscoveredEndpoint::Missing));
}

#[tokio::test]
async fn protocol_probes_reject_wrong_hostnames_untrusted_certificates_and_wrong_protocols() {
    for (host, trust, valid_tls) in [
        ("wrong.example.test", true, false),
        ("imap.example.test", false, false),
        ("imap.example.test", true, true),
    ] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let local = listener.local_addr().unwrap();
        let (mut tls, acceptor) = tls_fixture();
        if !trust {
            tls = mail_tls_connector().unwrap();
        }
        let serve = async move {
            let (socket, _) = listener.accept().await.unwrap();
            let result = acceptor.accept(socket).await;
            if valid_tls {
                let mut secured = result.unwrap();
                secured
                    .write_all(b"220 this is SMTP instead\r\n")
                    .await
                    .unwrap();
                assert_disconnected_without_commands(&mut secured).await;
            }
        };
        let check = async {
            let endpoint = Endpoint::new(host, local.port(), TlsMode::Tls);
            let stream = TcpStream::connect(local).await.unwrap();
            let result = probe::verify(Protocol::Imap, &endpoint, stream, &tls).await;
            if valid_tls {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            } else {
                assert!(result.is_err());
            }
        };
        timeout(CANDIDATE_BUDGET, async { tokio::join!(serve, check) })
            .await
            .unwrap();
    }
}

#[test]
fn public_address_check_covers_non_public_ipv4_and_ipv6_ranges() {
    for ip in [
        "0.1.0.1",
        "10.0.0.1",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.31.0.1",
        "192.0.0.1",
        "192.0.2.1",
        "192.168.1.10",
        "198.18.0.1",
        "203.0.113.1",
        "240.0.0.1",
        "::",
        "::1",
        "::ffff:127.0.0.1",
        "64:ff9b::a00:1",
        "fc00::1",
        "fe80::1",
        "ff01::1",
        "2001:db8::1",
        "2002:c0a8:101::1",
        "3fff::1",
    ] {
        assert!(!is_public(ip.parse().unwrap()), "{ip}");
    }
    assert!(is_public(IpAddr::V4(PUBLIC)));
    assert!(is_public("2606:4700:4700::1111".parse().unwrap()));
}

#[test]
fn srv_selection_prefers_lower_priority_and_applies_weights_within_it() {
    let mut random = StdRng::seed_from_u64(18);
    let endpoint = |host| Endpoint::new(host, 993, TlsMode::Tls);
    let records = vec![
        (20, u16::MAX, endpoint("backup.example.test")),
        (10, 0, endpoint("low-weight.example.test")),
        (10, u16::MAX, endpoint("high-weight.example.test")),
    ];
    let chosen = weighted_targets(records, &mut random);
    assert_eq!(chosen[0].host, "high-weight.example.test");
    assert_eq!(chosen[1].host, "low-weight.example.test");
}
