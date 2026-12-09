use crate::i18n;
use crate::{
    protocol::mail_tls_connector,
    provider::{Endpoint, TlsMode},
    setup::{normalize_domain, SetupProfileId},
    CoreError, Result,
};
use futures_util::{stream, StreamExt};
use hickory_resolver::{config::LookupIpStrategy, proto::ProtoErrorKind, TokioResolver};
use rand::{seq::SliceRandom, Rng};
use serde::Serialize;
use std::{
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::Semaphore,
    time::{timeout, timeout_at, Instant},
};
use tokio_native_tls::TlsConnector;

mod probe;
#[cfg(test)]
pub(crate) mod tests;

const DISCOVERY_BUDGET: Duration = Duration::from_secs(6);
const CANDIDATE_BUDGET: Duration = Duration::from_secs(2);
const SRV_BUDGET: Duration = Duration::from_millis(1500);
const MAX_SRV_TARGETS: usize = 2;
static PROBES: Semaphore = Semaphore::const_new(4);

#[derive(Debug, Serialize)]
pub struct DomainDiscovery {
    pub imap: DiscoveredEndpoint,
    pub smtp: DiscoveredEndpoint,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DiscoveredEndpoint {
    Detected {
        endpoint: Endpoint,
        source: DiscoverySource,
    },
    External {
        endpoint: Endpoint,
    },
    Missing,
    TimedOut,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySource {
    DnsPublished,
    ProtocolDetected,
}

#[derive(Debug, Clone, Copy)]
enum Protocol {
    Imap,
    Smtp,
}

impl Protocol {
    fn services(self) -> [&'static str; 2] {
        match self {
            Self::Imap => ["_imaps._tcp", "_imap._tcp"],
            Self::Smtp => ["_submissions._tcp", "_submission._tcp"],
        }
    }

    fn conventional(self, domain: &str) -> Vec<Endpoint> {
        let candidates: &[(&str, u16, TlsMode)] = match self {
            Self::Imap => &[("imap", 993, TlsMode::Tls), ("mail", 993, TlsMode::Tls)],
            Self::Smtp => &[
                ("smtp", 465, TlsMode::Tls),
                ("smtp", 587, TlsMode::Starttls),
                ("mail", 465, TlsMode::Tls),
                ("mail", 587, TlsMode::Starttls),
            ],
        };
        candidates
            .iter()
            .filter_map(|(label, port, tls)| {
                let host = format!("{label}.{domain}");
                (host.len() <= 253).then_some(Endpoint {
                    host,
                    port: *port,
                    tls: *tls,
                })
            })
            .collect()
    }
}

enum Published {
    Available(Vec<Endpoint>),
    Unavailable,
    TimedOut,
}

impl Published {
    fn candidates(self) -> Vec<Endpoint> {
        match self {
            Self::Available(endpoints) => endpoints,
            _ => Vec::new(),
        }
    }
}

pub async fn discover_domain(domain: &str) -> Result<DomainDiscovery> {
    let domain = normalize_domain(domain)
        .filter(|domain| domain.contains('.') && SetupProfileId::matching(domain).is_none())
        .ok_or_else(|| {
            CoreError::InvalidInput(
                i18n::pick(
                    "请使用没有预设服务商的有效邮箱域名",
                    "Enter a valid mail domain without a preset provider",
                )
                .into(),
            )
        })?;
    let mut resolver = TokioResolver::builder_tokio().map_err(|_| {
        CoreError::Network(
            i18n::pick(
                "无法读取系统 DNS 设置，请手动填写服务器",
                "Could not read system DNS settings. Enter the server settings manually.",
            )
            .into(),
        )
    })?;
    let options = resolver.options_mut();
    options.timeout = CANDIDATE_BUDGET;
    options.attempts = 1;
    options.ip_strategy = LookupIpStrategy::Ipv4AndIpv6;
    let discovery = Discovery {
        resolver: resolver.build(),
        tls: mail_tls_connector().map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "无法初始化服务器检测所需的 TLS",
                    "Could not initialize TLS for server discovery",
                )
                .into(),
            )
        })?,
        dial: connect_remote,
    };
    Ok(discovery.run(&domain).await)
}

struct Discovery<Dial> {
    resolver: TokioResolver,
    tls: TlsConnector,
    dial: Dial,
}

impl<Dial, Connect> Discovery<Dial>
where
    Dial: Fn(SocketAddr) -> Connect,
    Connect: Future<Output = io::Result<(TcpStream, SocketAddr)>>,
{
    async fn run(&self, domain: &str) -> DomainDiscovery {
        let deadline = Instant::now() + DISCOVERY_BUDGET;
        let (imap, smtp) = tokio::join!(
            timeout_at(deadline, self.find(Protocol::Imap, domain)),
            timeout_at(deadline, self.find(Protocol::Smtp, domain)),
        );
        DomainDiscovery {
            imap: imap.unwrap_or(DiscoveredEndpoint::TimedOut),
            smtp: smtp.unwrap_or(DiscoveredEndpoint::TimedOut),
        }
    }

    async fn find(&self, protocol: Protocol, domain: &str) -> DiscoveredEndpoint {
        let [implicit, upgrade] = protocol.services();
        let (implicit, upgrade) = tokio::join!(
            self.lookup_service(implicit, domain, TlsMode::Tls),
            self.lookup_service(upgrade, domain, TlsMode::Starttls),
        );
        let implicit_unavailable = matches!(implicit, Published::Unavailable);
        let upgrade_unavailable = matches!(upgrade, Published::Unavailable);
        let mut timed_out =
            matches!(implicit, Published::TimedOut) || matches!(upgrade, Published::TimedOut);
        let published = implicit
            .candidates()
            .into_iter()
            .chain(upgrade.candidates())
            .take(MAX_SRV_TARGETS)
            .map(|endpoint| (endpoint, DiscoverySource::DnsPublished));
        let conventional = protocol
            .conventional(domain)
            .into_iter()
            .filter(|endpoint| match endpoint.tls {
                TlsMode::Tls => !implicit_unavailable,
                TlsMode::Starttls => !upgrade_unavailable,
            })
            .map(|endpoint| (endpoint, DiscoverySource::ProtocolDetected));
        for (endpoint, source) in published.chain(conventional) {
            let external = !within_domain(&endpoint.host, domain);
            match timeout(
                CANDIDATE_BUDGET,
                self.check_candidate(protocol, &endpoint, external),
            )
            .await
            {
                Ok(Some(true)) if external => return DiscoveredEndpoint::External { endpoint },
                Ok(Some(true)) => return DiscoveredEndpoint::Detected { endpoint, source },
                Ok(Some(false)) => {}
                Ok(None) | Err(_) => timed_out = true,
            }
        }
        if timed_out {
            DiscoveredEndpoint::TimedOut
        } else {
            DiscoveredEndpoint::Missing
        }
    }

    async fn lookup_service(&self, service: &str, domain: &str, tls: TlsMode) -> Published {
        let lookup = self.resolver.srv_lookup(format!("{service}.{domain}."));
        let records = match timeout(SRV_BUDGET, lookup).await {
            Err(_) => return Published::TimedOut,
            Ok(Err(error)) if dns_timed_out(&error) => return Published::TimedOut,
            Ok(Err(_)) => return Published::Available(Vec::new()),
            Ok(Ok(records)) => records,
        };
        if records.iter().any(|record| record.target().is_root()) {
            return Published::Unavailable;
        }
        let targets = records.iter().filter_map(|record| {
            let host = normalize_domain(record.target().to_ascii().trim_end_matches('.'))?;
            let port = record.port();
            (port != 0 && host.contains('.')).then_some((
                record.priority(),
                record.weight(),
                Endpoint { host, port, tls },
            ))
        });
        Published::Available(weighted_targets(targets.collect(), &mut rand::rng()))
    }

    // None represents a DNS timeout. A successful external lookup stops before dialing.
    async fn check_candidate(
        &self,
        protocol: Protocol,
        endpoint: &Endpoint,
        external: bool,
    ) -> Option<bool> {
        let addresses = match self.resolver.lookup_ip(format!("{}.", endpoint.host)).await {
            Ok(lookup) => lookup
                .iter()
                .map(|ip| ip.to_canonical())
                .filter(|ip| is_public(*ip))
                .take(8)
                .collect::<Vec<_>>(),
            Err(error) if dns_timed_out(&error) => return None,
            Err(_) => return Some(false),
        };
        if external {
            return Some(!addresses.is_empty());
        }
        let mut probes = stream::iter(addresses)
            .map(|ip| self.probe(protocol, endpoint, SocketAddr::new(ip, endpoint.port)))
            .buffer_unordered(2);
        while let Some(verified) = probes.next().await {
            if verified {
                return Some(true);
            }
        }
        Some(false)
    }

    async fn probe(&self, protocol: Protocol, endpoint: &Endpoint, address: SocketAddr) -> bool {
        let Ok(_permit) = PROBES.acquire().await else {
            return false;
        };
        let Ok((stream, peer)) = (self.dial)(address).await else {
            return false;
        };
        if peer != address || !is_public(peer.ip()) {
            return false;
        }
        let result = probe::verify(protocol, endpoint, stream, &self.tls).await;
        #[cfg(test)]
        if let Err(error) = &result {
            eprintln!("Failed to verify {endpoint:?}: {error}");
        }
        result.is_ok()
    }
}

fn dns_timed_out(error: &hickory_resolver::ResolveError) -> bool {
    error
        .proto()
        .is_some_and(|error| matches!(error.kind(), ProtoErrorKind::Timeout))
}

fn weighted_targets(
    mut records: Vec<(u16, u16, Endpoint)>,
    random: &mut impl Rng,
) -> Vec<Endpoint> {
    records.shuffle(random);
    records.sort_by_key(|(priority, weight, _)| (*priority, *weight != 0));
    let mut chosen = Vec::new();
    while chosen.len() < MAX_SRV_TARGETS {
        let Some((priority, _, _)) = records.first() else {
            break;
        };
        let mut same_priority = records.iter().take_while(|(other, _, _)| other == priority);
        let weight = same_priority
            .clone()
            .map(|(_, weight, _)| u32::from(*weight))
            .sum();
        // RFC 2782 includes zero in the draw and places zero weights first.
        let mut draw = random.random_range(0..=weight);
        let index = same_priority
            .position(|(_, weight, _)| {
                let weight = u32::from(*weight);
                if draw <= weight {
                    true
                } else {
                    draw -= weight;
                    false
                }
            })
            .expect("the draw is bounded by the total weight");
        let (_, _, endpoint) = records.remove(index);
        records.retain(|(_, _, other)| *other != endpoint);
        chosen.push(endpoint);
    }
    chosen
}

fn within_domain(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

async fn connect_remote(address: SocketAddr) -> io::Result<(TcpStream, SocketAddr)> {
    let stream = TcpStream::connect(address).await?;
    let peer = stream.peer_addr()?;
    Ok((stream, peer))
}

fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [first, second, third, _] = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && !matches!(
                    (first, second, third),
                    (0 | 224..=255, _, _)
                        | (100, 64..=127, _)
                        | (192, 0, 0)
                        | (192, 88, 99)
                        | (198, 18..=19, _)
                )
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
