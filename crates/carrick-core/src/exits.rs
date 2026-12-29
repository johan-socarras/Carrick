//! Finding every public address a network goes out to the Internet by.
//!
//! An office with two Internet lines shares them out by destination: asking
//! one server shows one line, and the other computer may be reached by the
//! other. So several are asked: the relays, and a few public STUN servers
//! (RFC 5389), which answer one question: what address do you see me coming
//! from? What each network showed is remembered, for the next time.

use std::{
    collections::{BTreeMap, HashMap},
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use iroh::{Endpoint, RelayConfig, Watcher};
use iroh_relay::quic::{QuicClient, QUIC_ADDR_DISC_CLOSE_CODE, QUIC_ADDR_DISC_CLOSE_REASON};
use n0_future::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::{sync::mpsc, task::JoinSet, time::Instant};

use crate::home::{now_secs, Home};

/// The public STUN servers asked by default, besides the relays.
const PUBLIC_STUN: [(&str, u16); 4] = [
    ("stun.cloudflare.com", 3478),
    ("stun.l.google.com", 19302),
    ("global.stun.twilio.com", 3478),
    ("stun.nextcloud.com", 3478),
];

/// Which STUN servers to ask.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum StunChoice {
    /// The public ones, with the public relays. Whoever uses a relay of their
    /// own, or none, asks no other server.
    #[default]
    Default,
    Disabled,
    Custom(Vec<(String, u16)>),
}

impl StunChoice {
    /// Reads `default`, `disabled`, or servers as `host:port` separated by
    /// commas or spaces.
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim() {
            "" | "default" => Ok(Self::Default),
            "disabled" | "none" | "off" => Ok(Self::Disabled),
            list => list
                .split([',', ' '])
                .filter(|i| !i.is_empty())
                .map(|item| {
                    let (host, port) = item.rsplit_once(':').with_context(|| format!("`{item}` is not a STUN server: write it as HOST:PORT"))?;
                    Ok((host.to_string(), port.parse().with_context(|| format!("`{port}` is not a port number"))?))
                })
                .collect::<Result<_>>()
                .map(Self::Custom),
        }
    }

    pub(crate) fn servers(&self, public_relays: bool) -> Vec<(String, u16)> {
        match self {
            Self::Default if public_relays => PUBLIC_STUN.iter().map(|(h, p)| (h.to_string(), *p)).collect(),
            Self::Default | Self::Disabled => Vec::new(),
            Self::Custom(servers) => servers.clone(),
        }
    }
}

/// Someone to ask.
#[derive(Debug, Clone)]
pub(crate) enum Source {
    Relay(Arc<RelayConfig>),
    Stun(String, u16),
}

impl Source {
    pub(crate) fn name(&self) -> String {
        match self {
            Self::Relay(relay) => format!("relay {}", relay.url.host_str().unwrap_or("?").trim_end_matches('.')),
            Self::Stun(host, _) => host.clone(),
        }
    }
}

/// What someone said: the address seen, and the port the question left by.
#[derive(Debug, Clone)]
pub(crate) struct Answer {
    pub who: String,
    pub saw: Option<SocketAddrV4>,
    pub from_port: u16,
}

/// When everyone is asked, counted from the start. More than once, because a
/// server may miss a question, and because some routers choose the line for
/// each conversation: asked again from another port, another line may show.
pub(crate) const ROUNDS: [Duration; 5] =
    [Duration::ZERO, Duration::from_secs(3), Duration::from_secs(9), Duration::from_secs(30), Duration::from_secs(90)];

/// How long one of them is given to answer.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);
/// A question is one packet, which can be lost: it is repeated this often.
const STUN_REPEAT: Duration = Duration::from_millis(500);

/// Asks everyone at once; each answer is sent on as it comes. Dropping the
/// returned set stops the asking.
pub(crate) fn ask(endpoint: &Endpoint, sources: Vec<Source>, answers: &mpsc::UnboundedSender<Answer>) -> JoinSet<()> {
    let mut tasks = JoinSet::new();
    let relay_socket = sources
        .iter()
        .any(|s| matches!(s, Source::Relay(_)))
        .then(|| noq::Endpoint::client(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))))
        .and_then(|socket| socket.inspect_err(|e| tracing::debug!("cannot open a socket to ask the relays: {e}")).ok());
    let relay_port = relay_socket.as_ref().and_then(|s| s.local_addr().ok()).map_or(0, |a| a.port());
    let client = relay_socket.map(|socket| QuicClient::new(socket, endpoint.tls_config().clone()));
    for source in sources {
        let (client, answers) = (client.clone(), answers.clone());
        tasks.spawn(async move {
            let who = source.name();
            let ask = async {
                match source {
                    Source::Relay(relay) => ask_relay(client?, &relay).await.map(|saw| (saw, relay_port)),
                    Source::Stun(host, port) => ask_stun(&host, port).await,
                }
            };
            let said = tokio::time::timeout(ANSWER_LIMIT, ask).await.ok().flatten();
            tracing::debug!("{who} sees this computer as {said:?}");
            let _ = answers.send(Answer { who, saw: said.map(|s| s.0), from_port: said.map_or(0, |s| s.1) });
        });
    }
    tasks
}

/// Asks a relay the way iroh does (QUIC address discovery).
async fn ask_relay(client: QuicClient, relay: &RelayConfig) -> Option<SocketAddrV4> {
    let port = relay.quic.as_ref()?.port;
    let host = relay.url.host_str()?.trim_matches(['[', ']']);
    let server = tokio::net::lookup_host((host, port)).await.ok()?.find(SocketAddr::is_ipv4)?;
    let conn = client.create_conn(server, host).await.ok()?;
    let seen = conn.observed_external_addr().next().await;
    conn.close(QUIC_ADDR_DISC_CLOSE_CODE, QUIC_ADDR_DISC_CLOSE_REASON);
    let seen = seen?;
    match seen.ip().to_canonical() {
        IpAddr::V4(ip) => Some(SocketAddrV4::new(ip, seen.port())),
        IpAddr::V6(_) => None,
    }
}

/// Asks a STUN server, from a port of its own.
async fn ask_stun(host: &str, port: u16) -> Option<(SocketAddrV4, u16)> {
    let server = tokio::net::lookup_host((host, port)).await.ok()?.find(SocketAddr::is_ipv4)?;
    let socket = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok()?;
    let from_port = socket.local_addr().ok()?.port();
    let id: [u8; 12] = rand::random();
    let question = stun_question(&id);
    let mut buf = [0u8; 1500];
    let mut repeat = tokio::time::interval(STUN_REPEAT);
    loop {
        tokio::select! {
            _ = repeat.tick() => { let _ = socket.send_to(&question, server).await; }
            got = socket.recv_from(&mut buf) => match got {
                Ok((len, from)) if from == server => {
                    if let Some(saw) = stun_answer(&buf[..len], &id) {
                        return Some((saw, from_port));
                    }
                }
                Ok(_) => {}
                // Windows tells here of an earlier packet that was refused.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    }
}

const STUN_COOKIE: u32 = 0x2112_A442;

fn stun_question(id: &[u8; 12]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out[1] = 1; // a Binding request, with no attributes
    out[4..8].copy_from_slice(&STUN_COOKIE.to_be_bytes());
    out[8..].copy_from_slice(id);
    out
}

/// The IPv4 address in the answer to the question `id`, if it is one.
fn stun_answer(packet: &[u8], id: &[u8; 12]) -> Option<SocketAddrV4> {
    let cookie = STUN_COOKIE.to_be_bytes();
    if packet.get(..2)? != [1, 1] || packet.get(4..8)? != cookie || packet.get(8..20)? != id {
        return None;
    }
    let mut rest = packet.get(20..20 + usize::from(u16::from_be_bytes([packet[2], packet[3]])))?;
    while let Some(head) = rest.get(..4) {
        let kind = u16::from_be_bytes([head[0], head[1]]);
        let len = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let value = rest.get(4..4 + len)?;
        // XOR-MAPPED-ADDRESS, or MAPPED-ADDRESS from an old server; IPv4.
        if (kind == 0x0020 || kind == 0x0001) && len == 8 && value[1] == 1 {
            let hide = if kind == 0x0020 { cookie } else { [0; 4] };
            let port = u16::from_be_bytes([value[2] ^ hide[0], value[3] ^ hide[1]]);
            let ip = Ipv4Addr::new(value[4] ^ hide[0], value[5] ^ hide[1], value[6] ^ hide[2], value[7] ^ hide[3]);
            return Some(SocketAddrV4::new(ip, port));
        }
        rest = rest.get(4 + len.next_multiple_of(4)..)?;
    }
    None
}

/// The address of this computer the system sends to the Internet from; when it
/// changes, this is another network. Nothing is sent to find out.
pub(crate) fn way_out() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(1, 1, 1, 1), 53)).ok()?;
    socket.local_addr().ok().map(|a| a.ip())
}

/// What is learned about the network this computer is on now.
#[derive(Debug, Default)]
pub(crate) struct Known {
    /// The addresses seen, in the order they were.
    pub seen: Vec<Ipv4Addr>,
    /// What each one asked has said; nothing, if it did not answer.
    pub asked: BTreeMap<String, Vec<Ipv4Addr>>,
    /// Whether the router lets a port out as it is, as far as was seen.
    pub keeps_port: bool,
}

impl Known {
    /// Takes an answer in. True if it shows a line not seen before.
    pub(crate) fn take(&mut self, answer: Answer) -> bool {
        let said = self.asked.entry(answer.who).or_default();
        let Some(saw) = answer.saw else { return false };
        if !said.contains(saw.ip()) {
            said.push(*saw.ip());
        }
        self.keeps_port |= saw.port() == answer.from_port;
        let new = !self.seen.contains(saw.ip());
        if new {
            self.seen.push(*saw.ip());
        }
        new
    }

    /// Those worth asking again: STUN servers always, as each question may
    /// leave by another line, and the relays that did not answer.
    pub(crate) fn to_ask(&self, sources: &[Source]) -> Vec<Source> {
        sources
            .iter()
            .filter(|s| matches!(s, Source::Stun(..)) || self.asked.get(&s.name()).is_none_or(Vec::is_empty))
            .cloned()
            .collect()
    }
}

/// How long an address is remembered since it was last seen.
const REMEMBERED: u64 = 30 * 24 * 3600;
/// The most addresses of one network that are remembered and announced.
pub(crate) const MOST_EXITS: usize = 6;
/// The most networks remembered.
const MOST_NETWORKS: usize = 20;

/// The public addresses of one network, and when each was last seen.
type Network = HashMap<Ipv4Addr, u64>;

/// The networks that showed more than one public address, kept in Carrick's
/// data folder. A network is recognized by any of its addresses.
#[derive(Debug, Clone)]
pub(crate) struct Memory {
    file: PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    networks: Vec<Network>,
}

impl Memory {
    pub(crate) fn new(home: &Home) -> Self {
        Self { file: home.root().join("networks.json") }
    }

    fn load(&self, now: u64) -> Saved {
        let mut saved: Saved = std::fs::read(&self.file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        for network in &mut saved.networks {
            network.retain(|_, last| now.saturating_sub(*last) < REMEMBERED);
        }
        saved.networks.retain(|n| n.len() > 1);
        saved
    }

    /// The other addresses of the network that has one of these.
    pub(crate) fn others(&self, seen: &[Ipv4Addr]) -> Vec<Ipv4Addr> {
        self.others_at(seen, now_secs())
    }

    fn others_at(&self, seen: &[Ipv4Addr], now: u64) -> Vec<Ipv4Addr> {
        let mut found: Vec<(u64, Ipv4Addr)> = self
            .load(now)
            .networks
            .into_iter()
            .filter(|n| seen.iter().any(|ip| n.contains_key(ip)))
            .flatten()
            .filter(|(ip, _)| !seen.contains(ip))
            .map(|(ip, last)| (last, ip))
            .collect();
        found.sort_by(|a, b| b.cmp(a));
        found.into_iter().map(|(_, ip)| ip).collect()
    }

    /// Remembers that these are of one network.
    pub(crate) fn remember(&self, seen: &[Ipv4Addr]) {
        if let Err(e) = self.remember_at(seen, now_secs()) {
            tracing::debug!("cannot remember the addresses of this network: {e:#}");
        }
    }

    fn remember_at(&self, seen: &[Ipv4Addr], now: u64) -> Result<()> {
        let mut saved = self.load(now);
        // One address alone says nothing new, unless its network is known.
        if seen.len() < 2 && !saved.networks.iter().any(|n| seen.iter().any(|ip| n.contains_key(ip))) {
            return Ok(());
        }
        let (same, mut networks): (Vec<_>, Vec<_>) = saved.networks.drain(..).partition(|n| seen.iter().any(|ip| n.contains_key(ip)));
        let mut network: Network = HashMap::new();
        for (ip, last) in same.into_iter().flatten() {
            let kept = network.entry(ip).or_default();
            *kept = last.max(*kept);
        }
        network.extend(seen.iter().map(|ip| (*ip, now)));
        let mut newest: Vec<(Ipv4Addr, u64)> = network.into_iter().collect();
        newest.sort_by_key(|(_, last)| std::cmp::Reverse(*last));
        newest.truncate(MOST_EXITS);
        networks.insert(0, newest.into_iter().collect());
        networks.truncate(MOST_NETWORKS);
        // Written apart and moved, so a crash leaves the old one or the new.
        let part = self.file.with_extension(format!("{}.part", std::process::id()));
        std::fs::write(&part, serde_json::to_vec_pretty(&Saved { networks })?)?;
        std::fs::rename(&part, &self.file)?;
        Ok(())
    }
}

/// When the next round is due, or never.
pub(crate) fn due(started: Instant, round: usize) -> Option<Instant> {
    ROUNDS.get(round).map(|after| started + *after)
}

/// The public address and port iroh knows by itself.
pub(crate) fn found_by_iroh(endpoint: &Endpoint) -> (Option<bool>, Option<SocketAddrV4>) {
    match endpoint.net_report().get() {
        Some(report) => (Some(report.udp_v4), report.global_v4),
        None => (None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 20);
    const B: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 45);
    const C: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 7);

    fn answer(who: &str, saw: Option<(Ipv4Addr, u16)>) -> Answer {
        Answer { who: who.into(), saw: saw.map(|(ip, port)| SocketAddrV4::new(ip, port)), from_port: 5000 }
    }

    /// The answer a STUN server gives.
    fn stun_reply(id: &[u8], saw: SocketAddrV4) -> Vec<u8> {
        let cookie = STUN_COOKIE.to_be_bytes();
        // An attribute to skip first (SOFTWARE, 5 bytes and its padding).
        let mut attributes = vec![0x80, 0x22, 0, 5, b'h', b'e', b'l', b'l', b'o', 0, 0, 0];
        attributes.extend([0, 0x20, 0, 8, 0, 1]);
        attributes.extend(saw.port().to_be_bytes().iter().zip(cookie).map(|(a, b)| a ^ b));
        attributes.extend(saw.ip().octets().iter().zip(cookie).map(|(a, b)| a ^ b));
        let mut out = vec![1, 1, 0, attributes.len() as u8];
        out.extend(cookie);
        out.extend(id);
        out.extend(attributes);
        out
    }

    #[test]
    fn a_stun_answer_is_read_and_others_are_not() {
        let id = [7u8; 12];
        let saw = SocketAddrV4::new(B, 63319);
        let good = stun_reply(&id, saw);
        assert_eq!(stun_answer(&good, &id), Some(saw));
        assert_eq!(stun_answer(&good, &[8u8; 12]), None, "the answer to another question");
        for len in 0..good.len() {
            assert_eq!(stun_answer(&good[..len], &id), None, "cut at {len}");
        }
        assert_eq!(stun_answer(&stun_question(&id), &id), None, "a question is no answer");
    }

    #[tokio::test]
    async fn a_stun_server_is_asked_again_when_it_misses_the_first_question() {
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut buf = [0u8; 100];
            server.recv_from(&mut buf).await.unwrap();
            let (_, from) = server.recv_from(&mut buf).await.unwrap();
            let SocketAddr::V4(from) = from else { panic!("IPv4") };
            server.send_to(&stun_reply(&buf[8..20], from), from).await.unwrap();
        });
        let (saw, from_port) = tokio::time::timeout(ANSWER_LIMIT, ask_stun("127.0.0.1", port)).await.unwrap().unwrap();
        assert_eq!(saw, SocketAddrV4::new(Ipv4Addr::LOCALHOST, from_port));
    }

    #[test]
    fn whoever_did_not_answer_is_asked_again() {
        let relay = |url: &str| Source::Relay(iroh::RelayMap::from(url.parse::<iroh::RelayUrl>().unwrap()).relays::<Vec<_>>().remove(0));
        let sources = [relay("https://a.example"), relay("https://b.example"), Source::Stun("stun.example".into(), 3478)];
        let mut known = Known::default();
        assert_eq!(known.to_ask(&sources).len(), 3);
        assert!(known.take(answer("relay a.example", Some((A, 5000)))));
        assert!(known.keeps_port);
        assert!(!known.take(answer("relay b.example", None)));
        assert!(known.take(answer("stun.example", Some((B, 9)))));
        assert!(!known.take(answer("stun.example", Some((A, 9)))));
        assert_eq!(known.seen, [A, B]);
        assert_eq!(known.asked["stun.example"], [B, A]);
        let again: Vec<String> = known.to_ask(&sources).iter().map(Source::name).collect();
        assert_eq!(again, ["relay b.example", "stun.example"]);
    }

    #[test]
    fn a_network_is_known_again_by_any_of_its_addresses() {
        let tmp = tempfile::tempdir().unwrap();
        let memory = Memory::new(&Home::at(tmp.path()).unwrap());
        memory.remember_at(&[C], 1000).unwrap();
        assert!(!memory.file.exists(), "a network with one line is not written down");
        memory.remember_at(&[A, B], 1000).unwrap();
        assert_eq!(memory.others_at(&[A], 2000), [B]);
        assert_eq!(memory.others_at(&[B], 2000), [A]);
        assert!(memory.others_at(&[C], 2000).is_empty(), "another network");
        // Only the line still seen stays.
        memory.remember_at(&[A], REMEMBERED).unwrap();
        assert_eq!(memory.others_at(&[A], REMEMBERED), [B]);
        assert!(memory.others_at(&[A], REMEMBERED + 1000).is_empty());
        // A damaged file is as none.
        std::fs::write(&memory.file, "{").unwrap();
        assert!(memory.others_at(&[A], 2000).is_empty());
        memory.remember_at(&[A, B], 2000).unwrap();
        assert_eq!(memory.others_at(&[A], 2000), [B]);
    }

    #[test]
    fn only_so_many_addresses_are_remembered() {
        let tmp = tempfile::tempdir().unwrap();
        let memory = Memory::new(&Home::at(tmp.path()).unwrap());
        for n in 0..20u8 {
            memory.remember_at(&[A, Ipv4Addr::new(203, 0, 113, n)], 1000 + u64::from(n)).unwrap();
        }
        let others = memory.others_at(&[A], 1100);
        assert_eq!(others.len(), MOST_EXITS - 1);
        assert_eq!(others[0], Ipv4Addr::new(203, 0, 113, 19), "the newest first");
    }

    #[test]
    fn stun_servers_are_chosen() {
        assert_eq!(StunChoice::parse("").unwrap(), StunChoice::Default);
        assert_eq!(StunChoice::parse("off").unwrap(), StunChoice::Disabled);
        let own = StunChoice::parse("stun.example:3478, 192.0.2.1:19302").unwrap();
        assert_eq!(own.servers(false), [("stun.example".to_string(), 3478), ("192.0.2.1".to_string(), 19302)]);
        assert!(StunChoice::parse("stun.example").is_err());
        assert_eq!(StunChoice::Default.servers(true).len(), PUBLIC_STUN.len());
        assert!(StunChoice::Default.servers(false).is_empty(), "with a relay of one's own, nobody else is asked");
        assert!(StunChoice::Disabled.servers(true).is_empty());
    }
}
