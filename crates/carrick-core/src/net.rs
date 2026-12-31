//! Building the iroh endpoint a transfer runs on.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use iroh::{
    address_lookup::MemoryLookup,
    endpoint::{presets, BindOpts, Connection, PortmapperConfig},
    Endpoint, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr, Watcher,
};
use iroh_relay::tls::CaTlsConfig;
use n0_future::{task::AbortOnDropHandle, StreamExt};
use rustls_pki_types::{pem::PemObject, CertificateDer};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::Instant,
};

use crate::{
    choices::Choices,
    date::DateAware,
    events::Route,
    exits::{self, Known, Memory, Source, StunChoice, MOST_EXITS},
    home::Home,
    proto::ALPN,
};

/// Which relay servers to use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RelayChoice {
    /// The public relays run by n0: free, rate-limited, no guarantees.
    #[default]
    Default,
    /// No relay at all: only direct connections, e.g. inside one network.
    Disabled,
    /// A relay you run yourself.
    Custom(RelayUrl),
}

impl RelayChoice {
    /// Reads `default`, `disabled`, or the URL of a relay.
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim() {
            "" | "default" => Ok(Self::Default),
            "disabled" | "none" | "off" => Ok(Self::Disabled),
            url => Ok(Self::Custom(
                url.parse().with_context(|| format!("`{url}` is not a relay URL"))?,
            )),
        }
    }

    /// The form stored in a transfer record.
    pub fn to_setting(&self) -> Option<String> {
        match self {
            Self::Default => None,
            Self::Disabled => Some("disabled".to_string()),
            Self::Custom(url) => Some(url.to_string()),
        }
    }

    pub fn from_setting(setting: Option<&str>) -> Result<Self> {
        match setting {
            None => Ok(Self::Default),
            Some(s) => Self::parse(s),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct NetOptions {
    pub relay: RelayChoice,
    /// For tests: never use a direct path, carry everything over the relay.
    pub relay_only: bool,
    /// A PEM file with certificate authorities to trust besides the public
    /// ones: for a relay of your own whose certificate comes from a private
    /// authority, as inside a company.
    pub relay_ca: Option<PathBuf>,
    /// A fixed UDP port to listen on, instead of a random one, so it can be
    /// opened (forwarded) on the router once. The router may also open it by
    /// itself (UPnP, NAT-PMP, PCP), which iroh tries on its own.
    pub port: Option<u16>,
    /// A random port was asked for on purpose (`auto`): the one saved in the
    /// choices of this computer is not used.
    pub any_port: bool,
    /// The router is not asked to open the port: no UPnP, NAT-PMP or PCP.
    pub no_upnp: bool,
    /// Addresses on which this computer can be reached from outside, such as
    /// the router's public IP with the forwarded port. They go into tickets
    /// and are announced to the other side, so it can connect directly even
    /// when its own network would not let a direct path be found.
    pub public_addrs: Vec<SocketAddr>,
    /// The servers asked, besides the relays, which public address they see.
    pub stun: StunChoice,
}

impl NetOptions {
    /// Options from the environment: `CARRICK_RELAY`, `CARRICK_RELAY_CA`,
    /// `CARRICK_RELAY_ONLY`, `CARRICK_PORT` (`auto`: a random one),
    /// `CARRICK_NO_UPNP`, `CARRICK_PUBLIC_ADDR` and `CARRICK_STUN`; where they
    /// say nothing, what was chosen for this computer (see `choices`).
    pub fn from_env(home: &Home) -> Result<Self> {
        let choices = Choices::read(home);
        Ok(Self::from_variables(&choices)?.with_choices(&choices))
    }

    /// What the variables say, and nothing else. `choices` only gives the
    /// port of a public address that comes without one.
    pub fn from_variables(choices: &Choices) -> Result<Self> {
        let relay = match std::env::var("CARRICK_RELAY") {
            Ok(value) => RelayChoice::parse(&value)?,
            Err(_) => RelayChoice::Default,
        };
        let relay_only = std::env::var("CARRICK_RELAY_ONLY").is_ok_and(|v| v == "1");
        let relay_ca = std::env::var_os("CARRICK_RELAY_CA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let (port, any_port) = match std::env::var("CARRICK_PORT") {
            Ok(v) if v.trim() == ANY_PORT => (None, true),
            Ok(v) if !v.trim().is_empty() => (Some(parse_port(&v)?), false),
            _ => (None, false),
        };
        let no_upnp = std::env::var("CARRICK_NO_UPNP").is_ok_and(|v| matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on"));
        let public_addrs = match std::env::var("CARRICK_PUBLIC_ADDR") {
            Ok(v) => parse_public_addrs(&v, port.or(choices.port.filter(|_| !any_port)))?,
            Err(_) => Vec::new(),
        };
        let stun = StunChoice::parse(&std::env::var("CARRICK_STUN").unwrap_or_default())?;
        Ok(Self { relay, relay_only, relay_ca, port, any_port, no_upnp, public_addrs, stun })
    }

    /// These options with what was chosen for this computer where they say
    /// nothing: an option or a variable goes before a choice.
    pub fn with_choices(mut self, choices: &Choices) -> Self {
        if self.port.is_none() && !self.any_port {
            self.port = choices.port;
        }
        self.no_upnp |= !choices.upnp;
        self
    }
}

/// How `--port` and `CARRICK_PORT` ask for a random port, whatever is chosen
/// for this computer.
pub const ANY_PORT: &str = "auto";

/// Reads `--port`: a number, or [`ANY_PORT`].
pub fn check_port(s: &str) -> Result<String> {
    if s.trim() != ANY_PORT {
        parse_port(s)?;
    }
    Ok(s.trim().to_string())
}

fn parse_port(s: &str) -> Result<u16> {
    let port: u16 = s.trim().parse().with_context(|| format!("`{}` is not a port number", s.trim()))?;
    anyhow::ensure!(port != 0, "the port cannot be 0");
    Ok(port)
}

/// Reads public addresses separated by commas or spaces. Each is `IP:port`,
/// or just an IP when a fixed port is set, which is then used with it.
pub fn parse_public_addrs(s: &str, port: Option<u16>) -> Result<Vec<SocketAddr>> {
    let mut out = Vec::new();
    for item in s.split([',', ' ']).map(str::trim).filter(|i| !i.is_empty()) {
        let addr = if let Ok(addr) = item.parse::<SocketAddr>() {
            addr
        } else if let Ok(ip) = item.parse::<IpAddr>() {
            let port = port.with_context(|| {
                format!("`{item}` has no port: write it as {item}:PORT, or set a fixed port with --port")
            })?;
            SocketAddr::new(ip, port)
        } else {
            anyhow::bail!("`{item}` is not an address: write it as IP:PORT, e.g. 203.0.113.7:43217");
        };
        if !out.contains(&addr) {
            out.push(addr);
        }
    }
    Ok(out)
}

/// Binds an endpoint that both dials and accepts Carrick connections.
///
/// The returned address book is where addresses learned from a ticket or
/// from the sender's list of receivers go, so they can be dialed by id.
/// How long a connection, and each of its paths, goes without a word from
/// the other side before it is given up (iroh's own limit for a path is
/// 15 s, and a connection's 30 s).
pub const GONE_AFTER: Duration = Duration::from_secs(10);

pub async fn bind(secret: SecretKey, opts: &NetOptions) -> Result<(Endpoint, MemoryLookup)> {
    let book = MemoryLookup::new();
    if let Some(port) = opts.port.filter(|_| !opts.relay_only) {
        match builder(secret.clone(), opts, &book, Some(port))?.bind().await {
            Ok(endpoint) => return Ok((endpoint, book)),
            // Most likely another transfer on this computer holds the port:
            // this one still works, only without the fixed port.
            Err(e) => tracing::warn!("cannot listen on port {port} ({e:#}); using a random port instead"),
        }
    }
    let endpoint = builder(secret, opts, &book, None)?
        .bind()
        .await
        .context("could not open the network endpoint")?;
    Ok((endpoint, book))
}

fn builder(secret: SecretKey, opts: &NetOptions, book: &MemoryLookup, port: Option<u16>) -> Result<iroh::endpoint::Builder> {
    // A computer that vanishes (a power cut, a killed program) says no
    // goodbye: the connection is given up after this long without a word
    // from it. QUIC takes the shorter of both sides' limits, so this holds
    // with older Carricks on the other side too. iroh sends a heartbeat every
    // 5 s, so a quiet but healthy connection is not given up.
    // Each path (direct, relay) has its own limit too, 15 s by default, and
    // the connection only ends with its last path: both go down to this.
    let idle = iroh::endpoint::QuicTransportConfig::builder()
        .max_idle_timeout(Some(GONE_AFTER.try_into().expect("a valid idle timeout")))
        .default_path_max_idle_timeout(GONE_AFTER)
        .build();
    let mut builder = Endpoint::builder(presets::N0)
        .secret_key(secret)
        .alpns(vec![ALPN.to_vec()])
        .address_lookup(book.clone())
        .transport_config(idle);
    builder = match &opts.relay {
        RelayChoice::Default => builder,
        RelayChoice::Disabled => builder.relay_mode(RelayMode::Disabled),
        RelayChoice::Custom(url) => builder.relay_mode(RelayMode::Custom(url.clone().into())),
    };
    if opts.relay_only {
        builder = builder.clear_ip_transports();
    }
    // The public authorities, and any added to them.
    let mut authorities = CaTlsConfig::embedded();
    if let Some(path) = &opts.relay_ca {
        let roots = CertificateDer::pem_file_iter(path)
            .map_err(|e| anyhow::anyhow!("cannot read the certificate file {}: {e}", path.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| anyhow::anyhow!("{} is not a PEM certificate file: {e}", path.display()))?;
        anyhow::ensure!(!roots.is_empty(), "{} holds no certificate", path.display());
        authorities = authorities.with_extra_roots(roots);
    }
    builder = builder.ca_tls_config(CaTlsConfig::custom_server_cert_verifier(Arc::new(move |crypto| {
        Ok(Arc::new(DateAware::new(authorities.server_cert_verifier(crypto)?)))
    })));
    if let Some(port) = port {
        builder = builder
            .bind_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port))
            .map_err(|e| anyhow::anyhow!("cannot use port {port}: {e}"))?
            // The same port over IPv6, so no other is left listening: as
            // iroh does with its own, a computer without IPv6 goes on.
            .bind_addr_with_opts(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port), BindOpts::default().set_is_required(false))
            .map_err(|e| anyhow::anyhow!("cannot use port {port} over IPv6: {e}"))?;
    }
    if opts.no_upnp {
        // Nothing at all is asked of the router: not even which of the
        // three it speaks.
        builder = builder.portmapper_config(PortmapperConfig::Disabled);
    }
    if !opts.relay_only {
        for addr in &opts.public_addrs {
            builder = builder.external_addr(*addr);
        }
    }
    Ok(builder)
}

/// When a fixed port was asked for: the one wanted, and the one this
/// transfer listens on. They differ when another program, or another
/// transfer, holds the first: the transfer works, but a port opened by hand on
/// the router does not help this time.
pub fn listens_on(endpoint: &Endpoint, opts: &NetOptions) -> Option<(u16, u16)> {
    let wanted = opts.port.filter(|_| !opts.relay_only)?;
    let used = endpoint.bound_sockets().iter().find(|s| s.is_ipv4()).map(SocketAddr::port)?;
    Some((wanted, used))
}

/// Waits until the endpoint has a relay to be reached through, up to `limit`.
/// Returns false if it is still offline; direct addresses may work anyway.
pub async fn wait_online(endpoint: &Endpoint, opts: &NetOptions, limit: Duration) -> bool {
    if opts.relay == RelayChoice::Disabled {
        return true;
    }
    tokio::time::timeout(limit, endpoint.online()).await.is_ok()
}

/// Calls `report` whenever data on this connection switches between a
/// direct path and the relay, and `address` whenever a direct path goes to
/// another address, for as long as the handle lives.
pub(crate) fn watch_route(
    conn: Connection,
    report: impl Fn(Route) + Send + 'static,
    address: impl Fn(IpAddr) + Send + 'static,
) -> AbortOnDropHandle<()> {
    AbortOnDropHandle::new(tokio::spawn(async move {
        let mut paths = conn.paths_stream();
        let mut last = None;
        let mut last_ip = None;
        while let Some(list) = paths.next().await {
            let ip = (&list).into_iter().find(|p| p.is_selected()).and_then(|p| match p.remote_addr() {
                TransportAddr::Ip(addr) => Some(addr.ip().to_canonical()),
                _ => None,
            });
            if let Some(ip) = ip.filter(|_| ip != last_ip) {
                address(ip);
                last_ip = Some(ip);
            }
            let relayed = (&list).into_iter().find(|p| p.is_selected()).map(|p| p.is_relay());
            if relayed.is_some() && relayed != last {
                report(if relayed == Some(true) { Route::Relay } else { Route::Direct });
                last = relayed;
            }
        }
    }))
}

/// How long a receive waits for a direct path before it starts through the
/// relay. It keeps looking afterwards and moves over by itself.
pub const DIRECT_WAIT: Duration = Duration::from_secs(10);

/// Waits until data on this connection goes straight to the other computer,
/// up to `limit`. True if it does.
pub(crate) async fn wait_direct(conn: &Connection, limit: Duration) -> bool {
    let mut paths = conn.paths_stream();
    let direct = async {
        while let Some(list) = paths.next().await {
            if (&list).into_iter().any(|p| p.is_selected() && !p.is_relay()) {
                return true;
            }
        }
        false
    };
    tokio::time::timeout(limit, direct).await.unwrap_or(false)
}

/// How one side's network looks from the Internet, as far as it knows.
/// Each side tells the other inside the encrypted connection, so that when
/// data has to go through the relay both can say why.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetSummary {
    /// Whether UDP gets out to the Internet, which direct connections need.
    /// `None` until known.
    pub udp: Option<bool>,
    /// The public addresses this network goes out by. More than one means
    /// several Internet lines shared out by destination, as in some offices.
    pub exits: Vec<IpAddr>,
    /// Those of `exits` only known from an earlier time. Not told to the
    /// other side, like what follows: it is for this computer's report.
    #[serde(skip)]
    pub remembered: Vec<Ipv4Addr>,
    /// Who was asked, and the addresses each saw; none if it did not answer.
    #[serde(skip)]
    pub asked: BTreeMap<String, Vec<Ipv4Addr>>,
}

/// Keeps an endpoint's list of addresses complete for as long as it lives.
///
/// iroh asks the relays which public address they see, keeps the first answer
/// and drops the others. A network that goes out to the Internet by several
/// lines answers with a different address to each relay, and the one kept may
/// not be the line the other computer is reached by: then the direct path is
/// never found and everything goes through the relay. So the relays and a few
/// other servers are asked here (see `exits`), from the first moment and more
/// than once, and every address they see is announced as soon as it is known,
/// with those this network showed other times.
#[derive(Debug)]
pub struct NetWatch {
    summary: watch::Receiver<NetSummary>,
    _task: AbortOnDropHandle<()>,
}

impl NetWatch {
    /// What is known now.
    pub fn summary(&self) -> NetSummary {
        self.summary.borrow().clone()
    }

    /// For whoever needs to read it later, such as a gate.
    pub fn subscribe(&self) -> watch::Receiver<NetSummary> {
        self.summary.clone()
    }
}

/// How often it is checked whether this is still the same network.
const SAME_NETWORK_EVERY: Duration = Duration::from_secs(5);

/// Starts watching the network of `endpoint` in the background.
pub fn watch_exits(endpoint: &Endpoint, opts: &NetOptions, home: &Home) -> NetWatch {
    let (tx, rx) = watch::channel(NetSummary::default());
    let sources = sources(opts);
    let fixed_port = opts.port.filter(|_| !opts.relay_only);
    let memory = Memory::new(home);
    let endpoint = endpoint.clone();
    let task = tokio::spawn(async move {
        if sources.is_empty() {
            return;
        }
        let listens_on = endpoint.bound_sockets().iter().find(|s| s.is_ipv4()).map(SocketAddr::port);
        let mut reports = endpoint.net_report().stream();
        let mut look = tokio::time::interval(SAME_NETWORK_EVERY);
        let mut announced: BTreeSet<SocketAddr> = BTreeSet::new();
        let mut way_out = exits::way_out();
        let mut known = Known::default();
        let mut remembered: Vec<Ipv4Addr> = Vec::new();
        let (mut said, mut answers) = mpsc::unbounded_channel();
        let (mut started, mut round) = (Instant::now(), 0);
        let mut asking: Vec<JoinSet<()>> = Vec::new();
        loop {
            let due = exits::due(started, round);
            tokio::select! {
                report = reports.next() => {
                    if report.is_none() {
                        return;
                    }
                    // An address nobody has shown yet: maybe another line, or
                    // the provider changed it. Everyone is asked again.
                    let (_, global) = exits::found_by_iroh(&endpoint);
                    if round == exits::ROUNDS.len() && global.is_some_and(|g| !known.seen.contains(g.ip())) {
                        known.asked.clear();
                        (started, round) = (Instant::now(), 0);
                    }
                }
                Some(answer) = answers.recv() => {
                    if known.take(answer) {
                        memory.remember(&known.seen);
                        remembered = memory.others(&known.seen);
                    }
                }
                _ = async { tokio::time::sleep_until(due.expect("a moment")).await }, if due.is_some() => {
                    round += 1;
                    // Still seen: remembered for longer.
                    if !known.seen.is_empty() {
                        memory.remember(&known.seen);
                    }
                    asking.retain_mut(|tasks| {
                        while tasks.try_join_next().is_some() {}
                        !tasks.is_empty()
                    });
                    asking.push(exits::ask(&endpoint, known.to_ask(&sources), &said));
                }
                _ = look.tick() => {
                    let now = exits::way_out();
                    if now.is_none() || now == way_out {
                        continue;
                    }
                    // Another network: what the last one showed is not of
                    // this one, nor are answers still on their way.
                    way_out = now;
                    known = Known::default();
                    remembered.clear();
                    asking.clear();
                    (said, answers) = mpsc::unbounded_channel();
                    (started, round) = (Instant::now(), 0);
                }
            }
            let (udp, global) = exits::found_by_iroh(&endpoint);
            // If only iroh found an address, it can still be a known network.
            if known.seen.is_empty() {
                remembered = global.map(|g| memory.others(&[*g.ip()])).unwrap_or_default();
            }
            let mut ips: Vec<Ipv4Addr> = known.seen.iter().rev().chain(&remembered).copied().collect();
            ips.truncate(MOST_EXITS);
            let wanted = extra_addrs(global, &ips, fixed_port, listens_on.filter(|_| known.keeps_port));
            for new in wanted.difference(&announced) {
                tracing::info!("this network also goes out by {new}; announcing it");
                endpoint.add_external_addr(*new).await;
            }
            for gone in announced.difference(&wanted) {
                endpoint.remove_external_addr(gone).await;
            }
            announced = wanted;
            let summary = NetSummary {
                // Whoever answered did it by UDP, whatever iroh found.
                udp: if known.seen.is_empty() { udp } else { Some(true) },
                exits: exits(global, &known.seen, &remembered),
                remembered: remembered.clone(),
                asked: known.asked.clone(),
            };
            tx.send_if_modified(|old| {
                let changed = *old != summary;
                *old = summary;
                changed
            });
        }
    });
    NetWatch { summary: rx, _task: AbortOnDropHandle::new(task) }
}

/// Everyone to ask which address they see.
fn sources(opts: &NetOptions) -> Vec<Source> {
    if opts.relay_only {
        return Vec::new();
    }
    let stun = opts.stun.servers(opts.relay == RelayChoice::Default);
    relays_to_ask(opts).into_iter().map(Source::Relay).chain(stun.into_iter().map(|(host, port)| Source::Stun(host, port))).collect()
}

/// The relays this endpoint uses, which are the ones to ask.
fn relays_to_ask(opts: &NetOptions) -> Vec<Arc<RelayConfig>> {
    if opts.relay_only {
        return Vec::new();
    }
    match &opts.relay {
        RelayChoice::Default => RelayMode::Default.relay_map().relays(),
        RelayChoice::Disabled => Vec::new(),
        RelayChoice::Custom(url) => RelayMap::from(url.clone()).relays(),
    }
}

/// The public addresses known, the one iroh keeps first and those from
/// earlier times last.
fn exits(global: Option<SocketAddrV4>, seen: &[Ipv4Addr], remembered: &[Ipv4Addr]) -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = Vec::new();
    for ip in global.iter().map(|g| g.ip()).chain(seen).chain(remembered) {
        if !out.contains(&IpAddr::V4(*ip)) {
            out.push(IpAddr::V4(*ip));
        }
    }
    out
}

/// What to announce besides what iroh announces by itself: every other public
/// address of this network, on the public port iroh found and on the fixed
/// port if there is one. If the router lets ports out as they are
/// (`kept_port`, the one Carrick listens on), every address on that one too:
/// it is known before iroh has found any. Where the network keeps the port the
/// same on every line, as some office networks do, these are exactly right;
/// where it does not, they are wrong guesses that cost nothing.
pub(crate) fn extra_addrs(
    global: Option<SocketAddrV4>,
    ips: &[Ipv4Addr],
    fixed_port: Option<u16>,
    kept_port: Option<u16>,
) -> BTreeSet<SocketAddr> {
    let mut out: BTreeSet<SocketAddr> = BTreeSet::new();
    for ip in ips {
        out.extend(kept_port.map(|port| SocketAddr::from((*ip, port))));
        if let Some(global) = global.filter(|g| g.ip() != ip) {
            out.insert(SocketAddr::from((*ip, global.port())));
            out.extend(fixed_port.map(|port| SocketAddr::from((*ip, port))));
        }
    }
    out
}

/// Why data goes through the relay, in a sentence or two, from what each side
/// knows of its own network. `theirs` is `None` when the other computer runs a
/// Carrick from before it told.
pub fn relay_why(mine: &NetSummary, theirs: Option<&NetSummary>) -> String {
    if mine.udp == Some(false) {
        "This computer's network does not let direct connections out (it blocks UDP), so the data goes through the relay.".to_string()
    } else if theirs.is_some_and(|t| t.udp == Some(false)) {
        "The other computer's network does not let direct connections out (it blocks UDP), so the data goes through the relay.".to_string()
    } else {
        let mut text = "No direct path was found yet, so it started through the relay; Carrick keeps looking and moves over by itself if one appears.".to_string();
        for (whose, summary) in [("This computer's", Some(mine)), ("The other computer's", theirs)] {
            if let Some(summary) = summary.filter(|s| s.exits.len() > 1) {
                text.push_str(&format!(
                    " {whose} network goes out to the Internet by {} addresses; all of them were announced.",
                    summary.exits.len()
                ));
            }
        }
        if theirs.is_none() {
            text.push_str(" The other computer runs an older Carrick, which does not tell how its network is.");
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_other_exit_is_announced_on_the_public_port() {
        // An office with two Internet lines, the same port on both.
        let global: SocketAddrV4 = "198.51.100.20:63319".parse().unwrap();
        let other: Ipv4Addr = "203.0.113.45".parse().unwrap();
        let probed = [*global.ip(), other];
        let extra = extra_addrs(Some(global), &probed, None, None);
        assert_eq!(extra, BTreeSet::from(["203.0.113.45:63319".parse().unwrap()]));
        // With a fixed port, that port on every other line too.
        let extra = extra_addrs(Some(global), &probed, Some(43217), None);
        assert_eq!(
            extra,
            BTreeSet::from(["203.0.113.45:63319".parse().unwrap(), "203.0.113.45:43217".parse().unwrap()])
        );
        assert_eq!(exits(Some(global), &probed, &[]), vec![IpAddr::V4(*global.ip()), IpAddr::V4(other)]);
    }

    #[test]
    fn a_network_with_one_exit_adds_nothing() {
        let global: SocketAddrV4 = "203.0.113.7:51403".parse().unwrap();
        assert!(extra_addrs(Some(global), &[*global.ip()], None, None).is_empty());
        assert!(extra_addrs(Some(global), &[], Some(43217), None).is_empty());
        // Until a public port is known there is none to use.
        assert!(extra_addrs(None, &["203.0.113.7".parse().unwrap()], None, None).is_empty());
    }

    #[test]
    fn a_router_that_keeps_ports_lets_the_addresses_be_told_at_once() {
        let (a, b): (Ipv4Addr, Ipv4Addr) = ("198.51.100.20".parse().unwrap(), "203.0.113.45".parse().unwrap());
        let told = BTreeSet::from(["198.51.100.20:63319".parse().unwrap(), "203.0.113.45:63319".parse().unwrap()]);
        assert_eq!(extra_addrs(None, &[a, b], None, Some(63319)), told);
        // Once iroh finds the same, nothing changes.
        assert_eq!(extra_addrs(Some(SocketAddrV4::new(a, 63319)), &[a, b], None, Some(63319)), told);
        // Those of other times go last, and no address goes twice.
        assert_eq!(exits(None, &[a], &[b, a]), vec![IpAddr::V4(a), IpAddr::V4(b)]);
    }

    #[test]
    fn what_was_asked_stays_on_this_computer() {
        let mine = NetSummary {
            udp: Some(true),
            exits: vec!["203.0.113.7".parse().unwrap()],
            remembered: vec!["203.0.113.7".parse().unwrap()],
            asked: BTreeMap::from([("stun.example".to_string(), vec![])]),
        };
        let told: NetSummary = postcard::from_bytes(&postcard::to_stdvec(&mine).unwrap()).unwrap();
        assert_eq!(told, NetSummary { udp: mine.udp, exits: mine.exits, ..Default::default() });
    }

    #[test]
    fn no_relay_means_nobody_to_ask() {
        let disabled = NetOptions { relay: RelayChoice::Disabled, ..Default::default() };
        assert!(relays_to_ask(&disabled).is_empty());
        let only = NetOptions { relay_only: true, ..Default::default() };
        assert!(relays_to_ask(&only).is_empty());
        assert!(!relays_to_ask(&NetOptions::default()).is_empty());
        let own = NetOptions { relay: RelayChoice::parse("https://relay.example.test").unwrap(), ..Default::default() };
        assert_eq!(relays_to_ask(&own).len(), 1);
        // The STUN servers go with the public relays, and with nothing else.
        assert!(sources(&disabled).is_empty() && sources(&only).is_empty());
        assert_eq!(sources(&own).len(), 1);
        assert_eq!(sources(&NetOptions::default()).len(), relays_to_ask(&NetOptions::default()).len() + 4);
    }

    #[test]
    fn the_reason_for_the_relay_names_the_side_that_blocks() {
        let open = NetSummary { udp: Some(true), exits: vec!["203.0.113.7".parse().unwrap()], ..Default::default() };
        let blocked = NetSummary { udp: Some(false), exits: vec![], ..Default::default() };
        let two = NetSummary { udp: Some(true), exits: vec!["198.51.100.20".parse().unwrap(), "203.0.113.45".parse().unwrap()], ..Default::default() };
        assert!(relay_why(&blocked, Some(&open)).starts_with("This computer's network does not let"));
        assert!(relay_why(&open, Some(&blocked)).starts_with("The other computer's network does not let"));
        let why = relay_why(&open, Some(&two));
        assert!(why.contains("The other computer's network goes out to the Internet by 2 addresses"), "{why}");
        assert!(!why.contains("older Carrick"), "{why}");
        assert!(relay_why(&open, None).contains("older Carrick"));
    }

    #[test]
    fn public_addresses_are_read_with_or_without_port() {
        let addrs = parse_public_addrs("203.0.113.7, 198.51.100.2:5000 203.0.113.7:43217", Some(43217)).unwrap();
        assert_eq!(
            addrs,
            vec!["203.0.113.7:43217".parse::<SocketAddr>().unwrap(), "198.51.100.2:5000".parse().unwrap()]
        );
        assert!(parse_public_addrs("203.0.113.7", None).is_err(), "an IP alone needs a fixed port");
        assert!(parse_public_addrs("router.example", Some(1)).is_err());
        assert!(parse_port("0").is_err());
        assert_eq!(parse_port(" 43217 ").unwrap(), 43217);
    }

    fn offline() -> NetOptions {
        NetOptions { relay: RelayChoice::Disabled, ..Default::default() }
    }

    #[test]
    fn an_option_goes_before_what_was_chosen_for_this_computer() {
        let chosen = Choices { port: Some(41641), upnp: false, ..Default::default() };
        let opts = NetOptions::default().with_choices(&chosen);
        assert_eq!((opts.port, opts.no_upnp), (Some(41641), true));
        let opts = NetOptions { port: Some(5000), ..Default::default() }.with_choices(&chosen);
        assert_eq!(opts.port, Some(5000));
        let opts = NetOptions { any_port: true, ..Default::default() }.with_choices(&chosen);
        assert_eq!(opts.port, None, "a random port was asked for");
        // Nothing chosen: as always.
        let opts = NetOptions::default().with_choices(&Choices::default());
        assert_eq!((opts.port, opts.no_upnp), (None, false));
        assert!(check_port("auto").is_ok() && check_port("41641").is_ok());
        assert!(check_port("0").is_err() && check_port("any").is_err() && check_port("70000").is_err());
    }

    #[tokio::test]
    async fn a_fixed_port_is_used_and_a_busy_one_falls_back() {
        // A port that is free right now, then taken by the first endpoint.
        let port = std::net::UdpSocket::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        let opts = NetOptions { relay: RelayChoice::Disabled, port: Some(port), ..Default::default() };
        let (first, _) = bind(crate::access::SenderKeys::random().secret_key(), &opts).await.unwrap();
        assert!(first.bound_sockets().iter().any(|s| s.is_ipv4() && s.port() == port));
        let (second, _) = bind(crate::access::SenderKeys::random().secret_key(), &opts).await.unwrap();
        assert!(second.bound_sockets().iter().all(|s| s.port() != port));
        // Over IPv6 too, where there is IPv6: no other port is left open.
        assert!(first.bound_sockets().iter().all(|s| s.port() == port), "{:?}", first.bound_sockets());
        assert_eq!(listens_on(&first, &opts), Some((port, port)));
        let (wanted, used) = listens_on(&second, &opts).expect("the busy port is told");
        assert_eq!(wanted, port);
        assert!(used != port && second.bound_sockets().iter().any(|s| s.port() == used));
        assert_eq!(listens_on(&second, &offline()), None, "nothing to say with a random port");
        first.close().await;
        second.close().await;
    }

    #[tokio::test]
    async fn a_public_address_is_announced() {
        let public: SocketAddr = "203.0.113.7:43217".parse().unwrap();
        let opts = NetOptions { relay: RelayChoice::Disabled, public_addrs: vec![public], ..Default::default() };
        let (endpoint, _) = bind(crate::access::SenderKeys::random().secret_key(), &opts).await.unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !endpoint.addr().ip_addrs().any(|a| *a == public) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(endpoint.addr().ip_addrs().any(|a| *a == public), "{:?}", endpoint.addr());
        endpoint.close().await;
    }
}
