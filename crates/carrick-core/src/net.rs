//! Building the iroh endpoint a transfer runs on.

use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use iroh::{
    address_lookup::MemoryLookup,
    endpoint::{presets, Connection},
    Endpoint, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr, Watcher,
};
use iroh_relay::{
    quic::{QuicClient, QUIC_ADDR_DISC_CLOSE_CODE, QUIC_ADDR_DISC_CLOSE_REASON},
    tls::CaTlsConfig,
};
use n0_future::{task::AbortOnDropHandle, StreamExt};
use rustls_pki_types::{pem::PemObject, CertificateDer};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::{date::DateAware, events::Route, proto::ALPN};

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
    /// Addresses on which this computer can be reached from outside, such as
    /// the router's public IP with the forwarded port. They go into tickets
    /// and are announced to the other side, so it can connect directly even
    /// when its own network would not let a direct path be found.
    pub public_addrs: Vec<SocketAddr>,
}

impl NetOptions {
    /// Options from the environment: `CARRICK_RELAY`, `CARRICK_RELAY_CA`,
    /// `CARRICK_RELAY_ONLY`, `CARRICK_PORT` and `CARRICK_PUBLIC_ADDR`.
    pub fn from_env() -> Result<Self> {
        let relay = match std::env::var("CARRICK_RELAY") {
            Ok(value) => RelayChoice::parse(&value)?,
            Err(_) => RelayChoice::Default,
        };
        let relay_only = std::env::var("CARRICK_RELAY_ONLY").is_ok_and(|v| v == "1");
        let relay_ca = std::env::var_os("CARRICK_RELAY_CA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let port = match std::env::var("CARRICK_PORT") {
            Ok(v) if !v.trim().is_empty() => Some(parse_port(&v)?),
            _ => None,
        };
        let public_addrs = match std::env::var("CARRICK_PUBLIC_ADDR") {
            Ok(v) => parse_public_addrs(&v, port)?,
            Err(_) => Vec::new(),
        };
        Ok(Self { relay, relay_only, relay_ca, port, public_addrs })
    }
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
            .map_err(|e| anyhow::anyhow!("cannot use port {port}: {e}"))?;
    }
    if !opts.relay_only {
        for addr in &opts.public_addrs {
            builder = builder.external_addr(*addr);
        }
    }
    Ok(builder)
}

/// When a fixed port was asked for but another program holds it, what to tell
/// the person: the transfer works, but the port opened on the router does not
/// help this time.
pub fn port_note(endpoint: &Endpoint, opts: &NetOptions) -> Option<String> {
    let wanted = opts.port.filter(|_| !opts.relay_only)?;
    let sockets = endpoint.bound_sockets();
    if sockets.iter().any(|s| s.is_ipv4() && s.port() == wanted) {
        return None;
    }
    let used = sockets.iter().find(|s| s.is_ipv4()).map(|s| s.port().to_string()).unwrap_or_else(|| "another".into());
    Some(format!(
        "Port {wanted} is in use by another program, so this transfer listens on port {used}. \
         It still works, but the port opened on the router does not help; choose another with --port."
    ))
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
}

/// Keeps an endpoint's list of addresses complete for as long as it lives.
///
/// iroh asks the relays which public address they see, keeps the first answer
/// and drops the others. A network that goes out to the Internet by several
/// lines answers with a different address to each relay, and the one kept may
/// not be the line the other computer is reached by: then the direct path is
/// never found and everything goes through the relay. So the relays are asked
/// once more here, and every address they see is announced, on the public
/// port iroh found.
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

/// Starts watching the network of `endpoint` in the background.
pub fn watch_exits(endpoint: &Endpoint, opts: &NetOptions) -> NetWatch {
    let (tx, rx) = watch::channel(NetSummary::default());
    let relays = relays_to_ask(opts);
    let fixed_port = opts.port.filter(|_| !opts.relay_only);
    let endpoint = endpoint.clone();
    let task = tokio::spawn(async move {
        if relays.is_empty() {
            return;
        }
        let mut reports = endpoint.net_report().stream();
        let mut asked_for: Option<Option<SocketAddrV4>> = None;
        let mut probed: Vec<Ipv4Addr> = Vec::new();
        let mut announced: BTreeSet<SocketAddr> = BTreeSet::new();
        while let Some(report) = reports.next().await {
            let Some(report) = report else { continue };
            let global = report.global_v4;
            // Ask again when the address iroh sees changes, and while asking
            // found nothing although UDP gets out.
            if asked_for != Some(global) || (report.udp_v4 && probed.is_empty()) {
                asked_for = Some(global);
                probed = if report.udp_v4 { probe_exits(&endpoint, &relays).await } else { Vec::new() };
                let wanted = extra_addrs(global, &probed, fixed_port);
                for gone in announced.difference(&wanted) {
                    endpoint.remove_external_addr(gone).await;
                }
                for new in wanted.difference(&announced) {
                    tracing::info!("this network also goes out by {new}; announcing it");
                    endpoint.add_external_addr(*new).await;
                }
                announced = wanted;
            }
            tx.send_replace(NetSummary { udp: Some(report.udp_v4), exits: exits(global, &probed) });
        }
    });
    NetWatch { summary: rx, _task: AbortOnDropHandle::new(task) }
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

/// The public addresses seen, the one iroh keeps first.
fn exits(global: Option<SocketAddrV4>, probed: &[Ipv4Addr]) -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = global.map(|g| IpAddr::V4(*g.ip())).into_iter().collect();
    for ip in probed {
        if !out.contains(&IpAddr::V4(*ip)) {
            out.push(IpAddr::V4(*ip));
        }
    }
    out
}

/// What to announce besides what iroh announces by itself: every other public
/// address of this network, on the public port iroh found and on the fixed
/// port if there is one. Where the network keeps the port the same on every
/// line, as some office networks do, these are exactly right; where it
/// does not, they are wrong guesses that cost nothing.
pub(crate) fn extra_addrs(global: Option<SocketAddrV4>, probed: &[Ipv4Addr], fixed_port: Option<u16>) -> BTreeSet<SocketAddr> {
    let Some(global) = global else { return BTreeSet::new() };
    let mut ports = vec![global.port()];
    ports.extend(fixed_port.filter(|p| *p != global.port()));
    probed
        .iter()
        .filter(|ip| *ip != global.ip())
        .flat_map(|ip| ports.iter().map(move |port| SocketAddr::from((*ip, *port))))
        .collect()
}

/// How long one relay is given to say which address it sees.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Asks every relay, the way iroh does (QUIC address discovery), which
/// public IPv4 address it sees this computer coming from.
async fn probe_exits(endpoint: &Endpoint, relays: &[Arc<RelayConfig>]) -> Vec<Ipv4Addr> {
    let socket = match noq::Endpoint::client(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))) {
        Ok(socket) => socket,
        Err(e) => {
            tracing::debug!("cannot open a socket to ask the relays: {e}");
            return Vec::new();
        }
    };
    let client = QuicClient::new(socket.clone(), endpoint.tls_config().clone());
    let asks = relays.iter().filter_map(|relay| {
        let port = relay.quic.as_ref()?.port;
        let host = relay.url.host_str()?.trim_matches(['[', ']']).to_string();
        Some(probe_one(client.clone(), host, port))
    });
    let seen = n0_future::join_all(asks).await;
    socket.close(QUIC_ADDR_DISC_CLOSE_CODE, QUIC_ADDR_DISC_CLOSE_REASON);
    let mut ips: Vec<Ipv4Addr> = seen.into_iter().flatten().collect();
    ips.sort();
    ips.dedup();
    tracing::debug!("the relays see this computer as {ips:?}");
    ips
}

async fn probe_one(client: QuicClient, host: String, port: u16) -> Option<Ipv4Addr> {
    let ask = async {
        let server = tokio::net::lookup_host((host.as_str(), port)).await.ok()?.find(SocketAddr::is_ipv4)?;
        let conn = client.create_conn(server, &host).await.ok()?;
        let seen = conn.observed_external_addr().next().await;
        conn.close(QUIC_ADDR_DISC_CLOSE_CODE, QUIC_ADDR_DISC_CLOSE_REASON);
        match seen?.ip().to_canonical() {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => None,
        }
    };
    tokio::time::timeout(PROBE_TIMEOUT, ask).await.ok().flatten()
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
        let extra = extra_addrs(Some(global), &probed, None);
        assert_eq!(extra, BTreeSet::from(["203.0.113.45:63319".parse().unwrap()]));
        // With a fixed port, that port on every other line too.
        let extra = extra_addrs(Some(global), &probed, Some(43217));
        assert_eq!(
            extra,
            BTreeSet::from(["203.0.113.45:63319".parse().unwrap(), "203.0.113.45:43217".parse().unwrap()])
        );
        assert_eq!(exits(Some(global), &probed), vec![IpAddr::V4(*global.ip()), IpAddr::V4(other)]);
    }

    #[test]
    fn a_network_with_one_exit_adds_nothing() {
        let global: SocketAddrV4 = "203.0.113.7:51403".parse().unwrap();
        assert!(extra_addrs(Some(global), &[*global.ip()], None).is_empty());
        assert!(extra_addrs(Some(global), &[], Some(43217)).is_empty());
        // Without UDP there is no public port to use.
        assert!(extra_addrs(None, &["203.0.113.7".parse().unwrap()], None).is_empty());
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
    }

    #[test]
    fn the_reason_for_the_relay_names_the_side_that_blocks() {
        let open = NetSummary { udp: Some(true), exits: vec!["203.0.113.7".parse().unwrap()] };
        let blocked = NetSummary { udp: Some(false), exits: vec![] };
        let two = NetSummary { udp: Some(true), exits: vec!["198.51.100.20".parse().unwrap(), "203.0.113.45".parse().unwrap()] };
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

    #[tokio::test]
    async fn a_fixed_port_is_used_and_a_busy_one_falls_back() {
        // A port that is free right now, then taken by the first endpoint.
        let port = std::net::UdpSocket::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        let opts = NetOptions { relay: RelayChoice::Disabled, port: Some(port), ..Default::default() };
        let (first, _) = bind(crate::access::SenderKeys::random().secret_key(), &opts).await.unwrap();
        assert!(first.bound_sockets().iter().any(|s| s.is_ipv4() && s.port() == port));
        let (second, _) = bind(crate::access::SenderKeys::random().secret_key(), &opts).await.unwrap();
        assert!(second.bound_sockets().iter().all(|s| s.port() != port));
        assert!(port_note(&first, &opts).is_none());
        let note = port_note(&second, &opts).expect("the busy port is told");
        assert!(note.contains(&format!("Port {port} is in use")), "{note}");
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
